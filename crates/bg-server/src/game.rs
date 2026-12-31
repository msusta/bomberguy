//! The game thread: sole owner of the lobby and the `World`.
//!
//! Timing definitions (see also the crate docs in lib.rs):
//! - `server tick` S = `world.tick`, the newest simulated tick. The next step builds S+1.
//! - An input for tick T is usable iff it is processed while S < T, i.e. before tick T is
//!   simulated. Inputs for T <= S are late and dropped; T > S + `MAX_INPUT_AHEAD` dropped.
//! - `lead` = newest input tick in the packet that advanced `input_ack`, minus S at the
//!   moment the game thread processed it. lead >= 1 means "arrived in time".
//! - `input_ack` = newest input tick received from the client (late ones included).
//! - `frame_ack` (from the client) = highest contiguous frame it holds; we send frames
//!   after it.

use crate::bots::SafeBot;
use crate::frames::FrameHistory;
use crate::net::{ConnId, CtrlMsg, OutFrame, UdpMsg, encode_frame, try_queue};
use crate::replays::Recorder;
use crate::stats::{MatchLine, Stats};
use crate::util::{dedupe_name, random_u64, sanitize_name, sanitize_text};
use crate::{Published, ServerConfig};
use bg_proto::codec::encode_udp;
use bg_proto::netsim::ImpairedSender;
use bg_proto::{
    BotDifficulty, C2S, ClientId, LobbyBot, LobbyClient, LobbyPhase, LobbyPlayer, LobbySettings,
    LobbyState, LocalPlayerInfo, MapChoice, MatchResult, ReconnectToken, RejectReason, S2C,
    ServerInfo, UdpC2S, UdpS2C,
};
use bg_sim::{
    Command, Event, Input, MapData, MapSpec, MatchConfig, Mode, Phase, PlayerId, PlayerSetup,
    RoundOutcome, TICK_HZ, TickInput, World,
};
use crossbeam_channel::{Receiver, Sender};
use std::collections::BTreeMap;
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const TICK: Duration = Duration::from_nanos(1_000_000_000 / TICK_HZ as u64);
/// Final part of each tick wait is spent spinning for low jitter.
const SPIN: Duration = Duration::from_micros(1200);
/// Idle wake-up interval when no match runs.
const IDLE_WAIT: Duration = Duration::from_millis(20);
/// Ticks stepped per wake-up when behind, before frames are sent.
const MAX_CATCHUP: u32 = 5;
/// Behind by more than this: give up catching up and reset the clock.
const MAX_BEHIND: u32 = 30;
/// Inputs more than this many ticks ahead of the server are dropped (2 s).
pub const MAX_INPUT_AHEAD: u32 = 2 * TICK_HZ;
const MAX_CLIENTS: usize = 64;
const STATE_SYNC_INTERVAL: Duration = Duration::from_millis(500);
const PING_BROADCAST_INTERVAL: Duration = Duration::from_secs(1);
/// `S2C::Ping` interval (lobby RTT measurement over TCP).
const PING_INTERVAL: Duration = Duration::from_secs(1);
/// A UDP frame-ack RTT measured within this long takes precedence over TCP pings.
const UDP_PING_FRESH: Duration = Duration::from_secs(3);
/// After a match ends, keep re-sending the tail frames to clients that miss them.
const LINGER: Duration = Duration::from_secs(1);
const CHAT_BURST: f64 = 5.0;
const CHAT_PER_SEC: f64 = 1.0;

pub struct GameInit {
    pub config: ServerConfig,
    pub game_addr: SocketAddr,
    pub http_port: Option<u16>,
    pub udp: Arc<UdpSocket>,
    pub ctrl_rx: Receiver<CtrlMsg>,
    pub udp_rx: Receiver<UdpMsg>,
    pub published: Arc<Published>,
    pub stop: Arc<AtomicBool>,
}

struct Conn {
    id: ConnId,
    out: Sender<OutFrame>,
    stream: TcpStream,
    local: SocketAddr,
}

impl Conn {
    /// Dropping `out` lets the writer flush queued frames (e.g. a Reject), then it shuts
    /// the socket down; the reader notices and exits.
    fn close(self) {
        drop(self);
    }
}

struct Client {
    id: ClientId,
    conn: Option<Conn>,
    udp_token: u64,
    reconnect: ReconnectToken,
    players: Vec<LocalPlayerInfo>,
    ready: bool,
    spectator: bool,
    admin: bool,
    ping_ms: u16,
    udp_addr: Option<SocketAddr>,
    disconnected_at: Option<Instant>,
    chat_allowance: f64,
    chat_at: Instant,
    last_sync: Option<Instant>,
    sync_pending: bool,
    // Per match:
    slots: Vec<(u8, PlayerId)>,
    frame_ack: u32,
    input_ack: u32,
    lead: i16,
    inputs: BTreeMap<u32, Vec<Input>>,
    late_inputs: u64,
    rtt_min: Option<Duration>,
    rtt_window: Instant,
    /// When `ping_ms` was last set from UDP frame acks (in-match measurement).
    udp_ping_at: Option<Instant>,
}

impl Client {
    fn connected(&self) -> bool {
        self.conn.is_some()
    }
    fn display_name(&self) -> String {
        self.players
            .first()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| format!("Spectator {}", self.id))
    }
    fn reset_match_state(&mut self) {
        self.slots.clear();
        self.frame_ack = 0;
        self.input_ack = 0;
        self.lead = 0;
        self.inputs.clear();
        self.late_inputs = 0;
        self.sync_pending = false;
    }
}

struct BotEntry {
    name: String,
    difficulty: BotDifficulty,
    /// Added by `fill_bots_to`; removed when the match ends.
    temporary: bool,
    slot: Option<PlayerId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Human { client: ClientId, local: u8 },
    Bot,
}

struct SlotRecord {
    name: String,
    human: bool,
    team: Option<u8>,
}

struct Match {
    world: World,
    history: FrameHistory,
    pending_commands: Vec<Command>,
    owners: Vec<Option<Owner>>,
    /// Everyone who ever held a slot this match (for results). Last holder wins.
    records: Vec<Option<SlotRecord>>,
    last_input: Vec<Input>,
    bots: BTreeMap<PlayerId, SafeBot>,
    recorder: Option<Recorder>,
    events: Vec<Event>,
    round: u16,
    sync_cache: Option<(u32, Vec<u8>)>,
    max_late: Duration,
}

struct Linger {
    history: FrameHistory,
    last_tick: u32,
    until: Instant,
}

struct Game {
    config: ServerConfig,
    game_addr: SocketAddr,
    http_port: Option<u16>,
    sender: ImpairedSender,
    published: Arc<Published>,
    stop: Arc<AtomicBool>,

    pending: BTreeMap<ConnId, Conn>,
    clients: BTreeMap<ClientId, Client>,
    conn_to_client: BTreeMap<ConnId, ClientId>,
    token_to_client: BTreeMap<u64, ClientId>,
    next_client: ClientId,
    host: Option<ClientId>,
    settings: LobbySettings,
    bots: Vec<BotEntry>,
    bot_counter: u32,
    maps: BTreeMap<String, MapData>,
    stats: Stats,

    m: Option<Match>,
    linger: Option<Linger>,
    next_tick_at: Instant,

    lobby_dirty: bool,
    ping_dirty: bool,
    last_lobby_broadcast: Instant,
    /// Time base of `S2C::Ping` timestamps.
    epoch: Instant,
    next_ping: Instant,
}

pub fn run(init: GameInit) {
    let GameInit {
        config,
        game_addr,
        http_port,
        udp,
        mut ctrl_rx,
        mut udp_rx,
        published,
        stop,
    } = init;
    let maps = load_maps(config.maps_dir.as_deref());
    let stats = Stats::load(config.stats_path.clone());
    published.set_scoreboard(stats.sorted());
    let settings = LobbySettings {
        rules: config.rules.clone(),
        ..Default::default()
    };
    let sender = ImpairedSender::new(udp, config.netsim);
    let mut g = Game {
        game_addr,
        http_port,
        sender,
        published,
        stop: stop.clone(),
        pending: BTreeMap::new(),
        clients: BTreeMap::new(),
        conn_to_client: BTreeMap::new(),
        token_to_client: BTreeMap::new(),
        next_client: 1,
        host: None,
        bots: Vec::new(),
        bot_counter: 0,
        maps,
        stats,
        m: None,
        linger: None,
        next_tick_at: Instant::now(),
        lobby_dirty: true,
        ping_dirty: false,
        last_lobby_broadcast: Instant::now(),
        epoch: Instant::now(),
        next_ping: Instant::now(),
        settings,
        config,
    };
    for _ in 0..g.config.initial_bots {
        let d = g.settings.bot_difficulty;
        g.add_bot(d, false);
    }
    g.flush();

    while !stop.load(Ordering::Relaxed) {
        let deadline = if g.m.is_some() || g.linger.is_some() {
            g.next_tick_at
        } else {
            Instant::now() + IDLE_WAIT
        };
        g.wait_until(deadline, &mut ctrl_rx, &mut udp_rx);
        if stop.load(Ordering::Relaxed) {
            break;
        }
        g.on_wake();
        g.housekeeping();
        g.flush();
    }
    g.shutdown();
}

fn load_maps(dir: Option<&std::path::Path>) -> BTreeMap<String, MapData> {
    let mut maps = BTreeMap::new();
    let Some(dir) = dir else { return maps };
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            log::warn!("cannot read maps dir {}: {e}", dir.display());
            return maps;
        }
    };
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|s| s.to_str()) != Some("txt") {
            continue;
        }
        let Some(stem) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("skipping map {}: {e}", path.display());
                continue;
            }
        };
        match catch_unwind(|| MapData::parse(&text)) {
            Ok(Ok(m)) => {
                maps.insert(stem, m);
            }
            Ok(Err(e)) => log::warn!("skipping map {}: {e}", path.display()),
            Err(_) => log::warn!("skipping map {}: parser panicked", path.display()),
        }
    }
    log::info!("loaded {} maps", maps.len());
    maps
}

/// Check settings without building a world. Shared by `UpdateSettings` and match start.
fn check_settings(s: &LobbySettings, maps: &BTreeMap<String, MapData>) -> Result<(), String> {
    s.rules.validate().map_err(|e| e.to_string())?;
    if let Mode::Teams { teams } = s.mode
        && !(2..=4).contains(&teams)
    {
        return Err("teams must be 2..=4".into());
    }
    match &s.map {
        MapChoice::Generated { width, height } => {
            if *width < 7
                || *height < 7
                || *width > 63
                || *height > 63
                || width % 2 == 0
                || height % 2 == 0
            {
                return Err("map size must be odd and 7..=63".into());
            }
        }
        MapChoice::Named(n) if !maps.contains_key(n) => return Err(format!("unknown map {n:?}")),
        _ => {}
    }
    if s.fill_bots_to > s.rules.max_players {
        return Err("fill_bots_to exceeds max_players".into());
    }
    Ok(())
}

fn validate_world(config: &MatchConfig) -> Result<(), String> {
    match catch_unwind(|| World::validate(config)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("simulation panicked while validating".into()),
    }
}

impl Game {
    // ------------------------------------------------------------------
    // Event loop plumbing
    // ------------------------------------------------------------------

    fn wait_until(
        &mut self,
        deadline: Instant,
        ctrl: &mut Receiver<CtrlMsg>,
        udp: &mut Receiver<UdpMsg>,
    ) {
        loop {
            let now = Instant::now();
            if now >= deadline || self.stop.load(Ordering::Relaxed) {
                return;
            }
            let rem = deadline - now;
            if rem > SPIN {
                crossbeam_channel::select! {
                    recv(ctrl) -> m => match m {
                        Ok(m) => self.on_ctrl(m),
                        Err(_) => *ctrl = crossbeam_channel::never(),
                    },
                    recv(udp) -> m => match m {
                        Ok(m) => self.on_udp(m),
                        Err(_) => *udp = crossbeam_channel::never(),
                    },
                    default(rem - SPIN) => {}
                }
                self.flush();
            } else {
                let mut any = false;
                while let Ok(m) = udp.try_recv() {
                    self.on_udp(m);
                    any = true;
                }
                while let Ok(m) = ctrl.try_recv() {
                    self.on_ctrl(m);
                    any = true;
                }
                if any {
                    self.flush();
                }
                std::hint::spin_loop();
            }
        }
    }

    fn on_wake(&mut self) {
        let now = Instant::now();
        if self.m.is_some() {
            let late = now.saturating_duration_since(self.next_tick_at);
            if let Some(m) = &mut self.m
                && late > m.max_late
            {
                m.max_late = late;
            }
            let mut stepped = 0;
            while self.m.is_some() && Instant::now() >= self.next_tick_at && stepped < MAX_CATCHUP {
                self.step_tick();
                self.next_tick_at += TICK;
                stepped += 1;
            }
            let behind = Instant::now().saturating_duration_since(self.next_tick_at);
            if behind > TICK * MAX_BEHIND {
                log::warn!(
                    "game thread fell behind by {} ticks; resetting tick clock",
                    behind.as_nanos() / TICK.as_nanos()
                );
                self.next_tick_at = Instant::now() + TICK;
            } else if stepped > 1 {
                log::debug!("caught up {stepped} ticks in one wake-up");
            }
            if self.m.is_some() {
                self.send_frames();
            }
        } else if let Some(l) = &self.linger {
            if now >= l.until {
                self.linger = None;
            } else {
                self.send_linger();
                self.next_tick_at = now + TICK;
            }
        }
    }

    fn housekeeping(&mut self) {
        let now = Instant::now();
        // Reconnect grace.
        let grace = self.config.reconnect_grace;
        let expired: Vec<ClientId> = self
            .clients
            .values()
            .filter(|c| {
                c.disconnected_at
                    .is_some_and(|t| now.duration_since(t) >= grace)
            })
            .map(|c| c.id)
            .collect();
        for id in expired {
            log::info!("client {id}: reconnect grace expired");
            self.remove_client(id, "timed out");
        }
        // Deferred (rate-limited) state syncs.
        let due: Vec<ClientId> = self
            .clients
            .values()
            .filter(|c| {
                c.sync_pending
                    && c.last_sync
                        .is_none_or(|t| now.duration_since(t) >= STATE_SYNC_INTERVAL)
            })
            .map(|c| c.id)
            .collect();
        for id in due {
            self.send_state_sync(id);
        }
        if now >= self.next_ping {
            self.next_ping = now + PING_INTERVAL;
            let server_time_us = now.saturating_duration_since(self.epoch).as_micros() as u64;
            self.broadcast(&S2C::Ping { server_time_us });
        }
        if self.ping_dirty
            && now.duration_since(self.last_lobby_broadcast) >= PING_BROADCAST_INTERVAL
        {
            self.lobby_dirty = true;
        }
        if self.m.is_none() {
            self.check_autostart();
        }
    }

    fn flush(&mut self) {
        if !self.lobby_dirty {
            return;
        }
        self.lobby_dirty = false;
        self.ping_dirty = false;
        self.last_lobby_broadcast = Instant::now();
        let state = self.lobby_state();
        self.broadcast(&S2C::Lobby(state));
        self.published.set_info(self.server_info());
    }

    fn shutdown(&mut self) {
        if let Some(m) = self.m.take()
            && let Some(r) = m.recorder
        {
            r.finish();
        }
        for (_, c) in std::mem::take(&mut self.pending) {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        for c in self.clients.values_mut() {
            if let Some(conn) = c.conn.take() {
                let _ = conn.stream.shutdown(Shutdown::Both);
            }
        }
        log::info!("game thread stopped");
    }

    // ------------------------------------------------------------------
    // Sending helpers
    // ------------------------------------------------------------------

    fn send_to(&mut self, id: ClientId, msg: &S2C) {
        if let Some(f) = encode_frame(msg) {
            self.send_frame(id, &f);
        }
    }

    fn send_frame(&mut self, id: ClientId, f: &OutFrame) {
        let ok = match self.clients.get(&id).and_then(|c| c.conn.as_ref()) {
            Some(conn) => try_queue(&conn.out, f),
            None => return,
        };
        if !ok {
            log::warn!("client {id}: send queue full or closed; dropping connection");
            self.drop_connection(id);
        }
    }

    fn broadcast(&mut self, msg: &S2C) {
        let Some(f) = encode_frame(msg) else { return };
        let ids: Vec<ClientId> = self.clients.keys().copied().collect();
        for id in ids {
            self.send_frame(id, &f);
        }
    }

    fn notice(&mut self, id: ClientId, text: &str) {
        self.send_to(id, &S2C::Notice(text.to_string()));
    }

    fn server_info(&self) -> ServerInfo {
        ServerInfo {
            protocol: bg_proto::PROTOCOL_VERSION,
            build: bg_proto::BUILD_ID.to_string(),
            name: self.config.name.clone(),
            players: self.participant_count().min(255) as u8,
            max_players: self.settings.rules.max_players,
            in_match: self.m.is_some(),
            game_port: self.game_addr.port(),
            http_port: self.http_port.unwrap_or(0),
        }
    }

    fn lobby_state(&self) -> LobbyState {
        LobbyState {
            server_name: self.config.name.clone(),
            settings: self.settings.clone(),
            clients: self
                .clients
                .values()
                .map(|c| LobbyClient {
                    id: c.id,
                    is_host: self.host == Some(c.id),
                    ready: c.ready,
                    spectator: c.spectator,
                    reconnecting: !c.connected(),
                    ping_ms: c.ping_ms,
                    players: c
                        .players
                        .iter()
                        .enumerate()
                        .map(|(i, p)| LobbyPlayer {
                            info: p.clone(),
                            slot: c.slots.iter().find(|(l, _)| *l as usize == i).map(|s| s.1),
                        })
                        .collect(),
                })
                .collect(),
            bots: self
                .bots
                .iter()
                .map(|b| LobbyBot {
                    name: b.name.clone(),
                    difficulty: b.difficulty,
                    slot: b.slot,
                })
                .collect(),
            phase: match &self.m {
                Some(m) => LobbyPhase::InMatch {
                    round: m.world.round,
                },
                None => LobbyPhase::Lobby,
            },
            maps: self.maps.keys().cloned().collect(),
        }
    }

    /// Humans (non-spectators) plus bots.
    fn participant_count(&self) -> usize {
        self.clients
            .values()
            .filter(|c| !c.spectator)
            .map(|c| c.players.len())
            .sum::<usize>()
            + self.bots.len()
    }

    fn all_names(&self, except: Option<ClientId>) -> Vec<String> {
        let mut v: Vec<String> = self
            .clients
            .values()
            .filter(|c| Some(c.id) != except)
            .flat_map(|c| c.players.iter().map(|p| p.name.clone()))
            .collect();
        v.extend(self.bots.iter().map(|b| b.name.clone()));
        v
    }

    fn sanitize_players(
        &self,
        players: &[LocalPlayerInfo],
        except: Option<ClientId>,
    ) -> Vec<LocalPlayerInfo> {
        let mut taken = self.all_names(except);
        players
            .iter()
            .map(|p| {
                let name = dedupe_name(&sanitize_name(&p.name), &taken);
                taken.push(name.clone());
                LocalPlayerInfo {
                    name,
                    skin: p.skin,
                    color: p.color,
                    team: p.team,
                }
            })
            .collect()
    }

    fn fix_host(&mut self) {
        if let Some(h) = self.host
            && self.clients.get(&h).is_some_and(|c| c.connected())
        {
            return;
        }
        let new = self
            .clients
            .values()
            .filter(|c| c.connected())
            .min_by_key(|c| (!c.admin, c.id))
            .map(|c| c.id);
        if new != self.host {
            self.host = new;
            self.lobby_dirty = true;
            if let Some(h) = new {
                log::info!("client {h} is now host");
            }
        }
    }

    fn is_host(&self, id: ClientId) -> bool {
        self.host == Some(id)
    }

    // ------------------------------------------------------------------
    // TCP control
    // ------------------------------------------------------------------

    fn on_ctrl(&mut self, m: CtrlMsg) {
        match m {
            CtrlMsg::Connected {
                conn,
                out,
                stream,
                peer,
                local,
            } => {
                log::debug!("conn {conn} from {peer}");
                self.pending.insert(
                    conn,
                    Conn {
                        id: conn,
                        out,
                        stream,
                        local,
                    },
                );
            }
            CtrlMsg::Closed { conn } => {
                if self.pending.remove(&conn).is_some() {
                    return;
                }
                if let Some(id) = self.conn_to_client.get(&conn).copied() {
                    self.on_disconnect(id);
                }
            }
            CtrlMsg::Message { conn, msg } => {
                if let Some(id) = self.conn_to_client.get(&conn).copied() {
                    self.on_client_msg(id, msg);
                } else if self.pending.contains_key(&conn) {
                    self.on_pending_msg(conn, msg);
                }
            }
        }
    }

    fn reject(&mut self, conn: Conn, reason: RejectReason, message: &str) {
        let download_url = if reason == RejectReason::VersionMismatch {
            self.download_url(conn.local.ip())
        } else {
            None
        };
        let msg = S2C::Reject {
            reason,
            message: message.to_string(),
            server_protocol: bg_proto::PROTOCOL_VERSION,
            server_build: bg_proto::BUILD_ID.to_string(),
            download_url,
        };
        log::info!("conn {}: rejected ({reason:?}: {message})", conn.id);
        if let Some(f) = encode_frame(&msg) {
            let _ = try_queue(&conn.out, &f);
        }
        drop(conn.out);
        // Reader thread will see the writer's shutdown and report Closed (ignored).
    }

    fn download_url(&self, local_ip: IpAddr) -> Option<String> {
        let port = self.http_port?;
        self.config.dist_dir.as_ref()?;
        let ip = match local_ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => format!("[{v6}]"),
            },
        };
        Some(format!("http://{ip}:{port}/"))
    }

    fn on_pending_msg(&mut self, conn_id: ConnId, msg: C2S) {
        let Some(conn) = self.pending.remove(&conn_id) else {
            return;
        };
        let C2S::Hello {
            protocol,
            build,
            players,
            reconnect,
            admin_password,
            spectator,
        } = msg
        else {
            self.reject(conn, RejectReason::BadRequest, "expected Hello");
            return;
        };
        if protocol != bg_proto::PROTOCOL_VERSION || build != bg_proto::BUILD_ID {
            let text = format!(
                "server runs protocol {} build {}, you have protocol {protocol} build {}",
                bg_proto::PROTOCOL_VERSION,
                bg_proto::BUILD_ID,
                sanitize_text(&build, 64)
            );
            self.reject(conn, RejectReason::VersionMismatch, &text);
            return;
        }
        let admin = match (&admin_password, &self.config.admin_password) {
            (None, _) => false,
            (Some(given), Some(real)) if given == real => true,
            (Some(_), _) => {
                self.reject(conn, RejectReason::WrongPassword, "wrong admin password");
                return;
            }
        };
        if players.len() > bg_proto::MAX_LOCAL_PLAYERS || (players.is_empty() && !spectator) {
            self.reject(conn, RejectReason::BadRequest, "bad local player count");
            return;
        }

        // Reconnect: resume an existing client (disconnected or not yet noticed).
        if let Some(tok) = reconnect
            && let Some(id) = self
                .clients
                .values()
                .find(|c| c.reconnect == tok)
                .map(|c| c.id)
        {
            self.resume_client(id, conn, admin);
            return;
        }

        if self.clients.len() >= MAX_CLIENTS {
            self.reject(conn, RejectReason::ServerFull, "too many clients");
            return;
        }
        if !spectator
            && self.participant_count() + players.len() > self.settings.rules.max_players as usize
        {
            self.reject(conn, RejectReason::ServerFull, "server is full");
            return;
        }

        let players = self.sanitize_players(&players, None);
        let id = self.next_client;
        self.next_client += 1;
        let udp_token = self.fresh_token();
        let client = Client {
            id,
            conn: Some(conn),
            udp_token,
            reconnect: ReconnectToken(random_u64()),
            players,
            ready: false,
            spectator,
            admin,
            ping_ms: 0,
            udp_addr: None,
            disconnected_at: None,
            chat_allowance: CHAT_BURST,
            chat_at: Instant::now(),
            last_sync: None,
            sync_pending: false,
            slots: Vec::new(),
            frame_ack: 0,
            input_ack: 0,
            lead: 0,
            inputs: BTreeMap::new(),
            late_inputs: 0,
            rtt_min: None,
            rtt_window: Instant::now(),
            udp_ping_at: None,
        };
        self.conn_to_client.insert(conn_id, id);
        self.token_to_client.insert(udp_token, id);
        let name = client.display_name();
        self.clients.insert(id, client);
        if admin {
            self.host = Some(id);
        }
        self.fix_host();
        log::info!(
            "client {id} ({name}) joined{}",
            if admin { " as admin" } else { "" }
        );
        self.welcome(id);
        self.broadcast(&S2C::Notice(format!("{name} joined")));
        self.lobby_dirty = true;
        if self.m.is_some() {
            self.assign_waiting();
            self.send_state_sync(id);
        }
    }

    fn fresh_token(&self) -> u64 {
        loop {
            let t = random_u64();
            if t != 0 && !self.token_to_client.contains_key(&t) {
                return t;
            }
        }
    }

    fn welcome(&mut self, id: ClientId) {
        let info = self.server_info();
        let is_host = self.is_host(id);
        let Some(c) = self.clients.get(&id) else {
            return;
        };
        let msg = S2C::Welcome {
            client_id: id,
            udp_token: c.udp_token,
            reconnect: c.reconnect,
            is_host,
            info,
        };
        self.send_to(id, &msg);
        let lobby = S2C::Lobby(self.lobby_state());
        self.send_to(id, &lobby);
        let sb = S2C::Scoreboard(self.stats.sorted());
        self.send_to(id, &sb);
    }

    fn resume_client(&mut self, id: ClientId, conn: Conn, admin: bool) {
        let new_token = self.fresh_token();
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        if let Some(old) = c.conn.take() {
            self.conn_to_client.remove(&old.id);
            old.close();
        }
        self.token_to_client.remove(&c.udp_token);
        c.udp_token = new_token;
        c.udp_addr = None;
        c.admin |= admin;
        let was_disconnected = c.disconnected_at.take().is_some();
        let slots: Vec<PlayerId> = c.slots.iter().map(|s| s.1).collect();
        c.inputs.clear();
        self.conn_to_client.insert(conn.id, id);
        c.conn = Some(conn);
        self.token_to_client.insert(new_token, id);
        if admin {
            self.host = Some(id);
        }
        self.fix_host();
        log::info!("client {id} reconnected");
        if was_disconnected {
            self.set_connected(&slots, true);
        }
        self.welcome(id);
        self.lobby_dirty = true;
        if self.m.is_some() {
            self.send_state_sync(id);
        }
    }

    /// TCP closed. During a match the client keeps its slots for the grace period.
    fn on_disconnect(&mut self, id: ClientId) {
        let in_match = self.m.is_some();
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        if let Some(conn) = c.conn.take() {
            self.conn_to_client.remove(&conn.id);
            conn.close();
        }
        if in_match && !c.slots.is_empty() {
            log::info!("client {id} disconnected; holding slots for reconnect");
            c.disconnected_at = Some(Instant::now());
            c.inputs.clear();
            c.udp_addr = None;
            let slots: Vec<PlayerId> = c.slots.iter().map(|s| s.1).collect();
            self.set_connected(&slots, false);
            self.lobby_dirty = true;
            self.fix_host();
        } else {
            self.remove_client(id, "left");
        }
    }

    /// Close the TCP connection after a send failure (slow or dead client).
    fn drop_connection(&mut self, id: ClientId) {
        if let Some(conn) = self.clients.get(&id).and_then(|c| c.conn.as_ref()) {
            let _ = conn.stream.shutdown(Shutdown::Both);
        }
        self.on_disconnect(id);
    }

    fn remove_client(&mut self, id: ClientId, why: &str) {
        let Some(mut c) = self.clients.remove(&id) else {
            return;
        };
        self.token_to_client.remove(&c.udp_token);
        if let Some(conn) = c.conn.take() {
            self.conn_to_client.remove(&conn.id);
            conn.close();
        }
        let slots = std::mem::take(&mut c.slots);
        for (_, slot) in slots {
            self.leave_slot(slot);
        }
        log::info!("client {id} removed ({why})");
        self.broadcast(&S2C::Notice(format!("{} {why}", c.display_name())));
        self.lobby_dirty = true;
        self.fix_host();
        if self.m.is_some() {
            self.assign_waiting();
        }
    }

    fn on_client_msg(&mut self, id: ClientId, msg: C2S) {
        match msg {
            C2S::Hello { .. } => self.notice(id, "already connected"),
            C2S::Ping { client_time_us } => self.send_to(id, &S2C::Pong { client_time_us }),
            C2S::Leave => self.remove_client(id, "left"),
            C2S::Pong { server_time_us } => self.on_pong(id, server_time_us),
            C2S::Chat(text) => self.on_chat(id, &text),
            C2S::SetReady(r) => {
                if let Some(c) = self.clients.get_mut(&id)
                    && c.ready != r
                {
                    c.ready = r;
                    self.lobby_dirty = true;
                }
            }
            C2S::SetSpectator(s) => self.on_set_spectator(id, s),
            C2S::SetPlayers(players) => self.on_set_players(id, players),
            C2S::UpdateSettings(s) => {
                if !self.is_host(id) {
                    return self.notice(id, "only the host can change settings");
                }
                match self.validate_settings(&s) {
                    Ok(()) => {
                        self.settings = s;
                        self.lobby_dirty = true;
                    }
                    Err(e) => self.notice(id, &format!("settings rejected: {e}")),
                }
            }
            C2S::StartMatch => {
                if !self.is_host(id) {
                    return self.notice(id, "only the host can start the match");
                }
                if self.m.is_some() {
                    return self.notice(id, "a match is already running");
                }
                if let Err(e) = self.start_match() {
                    self.notice(id, &format!("cannot start: {e}"));
                }
            }
            C2S::EndMatch => self.host_command(id, Command::EndMatch),
            C2S::AbortRound => self.host_command(id, Command::AbortRound),
            C2S::AddBot { difficulty } => {
                if !self.is_host(id) {
                    return self.notice(id, "only the host can add bots");
                }
                if self.participant_count() >= self.settings.rules.max_players as usize {
                    return self.notice(id, "lobby is full");
                }
                self.add_bot(difficulty, false);
            }
            C2S::RemoveBot { index } => {
                if !self.is_host(id) {
                    return self.notice(id, "only the host can remove bots");
                }
                let i = index as usize;
                if i >= self.bots.len() {
                    return self.notice(id, "no such bot");
                }
                let b = self.bots.remove(i);
                if let Some(slot) = b.slot {
                    self.leave_slot(slot);
                }
                self.lobby_dirty = true;
            }
            C2S::KickClient { id: target } => {
                if !self.is_host(id) {
                    return self.notice(id, "only the host can kick");
                }
                if target == id || !self.clients.contains_key(&target) {
                    return self.notice(id, "cannot kick that client");
                }
                self.kick(target);
            }
            C2S::RequestStateSync => {
                if self.m.is_none() {
                    return;
                }
                let now = Instant::now();
                let Some(c) = self.clients.get_mut(&id) else {
                    return;
                };
                if c.last_sync
                    .is_some_and(|t| now.duration_since(t) < STATE_SYNC_INTERVAL)
                {
                    c.sync_pending = true;
                } else {
                    self.send_state_sync(id);
                }
            }
        }
    }

    /// TCP round trip from our `S2C::Ping`. Used for `ping_ms` unless a fresh UDP
    /// measurement (frame acks, during a match) exists.
    fn on_pong(&mut self, id: ClientId, server_time_us: u64) {
        let now = Instant::now();
        let now_us = now.saturating_duration_since(self.epoch).as_micros() as u64;
        // Untrusted echo: ignore values from the future or older than 10 s.
        let Some(rtt_us) = now_us.checked_sub(server_time_us) else {
            return;
        };
        if rtt_us > 10_000_000 {
            return;
        }
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        if c.udp_ping_at
            .is_some_and(|t| now.duration_since(t) < UDP_PING_FRESH)
        {
            return;
        }
        let ms = (rtt_us / 1000).min(u16::MAX as u64) as u16;
        if ms != c.ping_ms {
            c.ping_ms = ms;
            self.ping_dirty = true;
        }
    }

    fn host_command(&mut self, id: ClientId, cmd: Command) {
        if !self.is_host(id) {
            return self.notice(id, "only the host can do that");
        }
        match &mut self.m {
            Some(m) => m.pending_commands.push(cmd),
            None => self.notice(id, "no match running"),
        }
    }

    fn kick(&mut self, target: ClientId) {
        if let Some(c) = self.clients.get_mut(&target)
            && let Some(conn) = c.conn.take()
        {
            self.conn_to_client.remove(&conn.id);
            self.reject(conn, RejectReason::Kicked, "kicked by host");
        }
        self.remove_client(target, "was kicked");
    }

    fn on_chat(&mut self, id: ClientId, text: &str) {
        let text = sanitize_text(text, bg_proto::MAX_CHAT_LEN);
        if text.is_empty() {
            return;
        }
        let now = Instant::now();
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        let dt = now.duration_since(c.chat_at).as_secs_f64();
        c.chat_at = now;
        c.chat_allowance = (c.chat_allowance + dt * CHAT_PER_SEC).min(CHAT_BURST);
        if c.chat_allowance < 1.0 {
            return self.notice(id, "you are sending messages too fast");
        }
        c.chat_allowance -= 1.0;
        let from = c.display_name();
        self.broadcast(&S2C::Chat { from, text });
    }

    fn on_set_spectator(&mut self, id: ClientId, s: bool) {
        let Some(c) = self.clients.get(&id) else {
            return;
        };
        if c.spectator == s {
            return;
        }
        if !s {
            if c.players.is_empty() {
                return self.notice(id, "set players first");
            }
            if self.participant_count() + c.players.len() > self.settings.rules.max_players as usize
            {
                return self.notice(id, "lobby is full");
            }
        }
        let c = self.clients.get_mut(&id).expect("checked");
        c.spectator = s;
        if s {
            c.ready = false;
        }
        let slots = if s {
            std::mem::take(&mut c.slots)
        } else {
            Vec::new()
        };
        for (_, slot) in slots {
            self.leave_slot(slot);
        }
        if s {
            self.send_to(id, &S2C::SlotsChanged { your_slots: vec![] });
        }
        self.lobby_dirty = true;
        if self.m.is_some() {
            self.assign_waiting();
        }
    }

    fn on_set_players(&mut self, id: ClientId, players: Vec<LocalPlayerInfo>) {
        if self.m.is_some() {
            return self.notice(id, "cannot change players during a match");
        }
        let Some(c) = self.clients.get(&id) else {
            return;
        };
        if players.len() > bg_proto::MAX_LOCAL_PLAYERS || (players.is_empty() && !c.spectator) {
            return self.notice(id, "bad local player count");
        }
        let others = self.participant_count() - if c.spectator { 0 } else { c.players.len() };
        if !c.spectator && others + players.len() > self.settings.rules.max_players as usize {
            return self.notice(id, "lobby is full");
        }
        let players = self.sanitize_players(&players, Some(id));
        if let Some(c) = self.clients.get_mut(&id) {
            c.players = players;
            self.lobby_dirty = true;
        }
    }

    fn validate_settings(&self, s: &LobbySettings) -> Result<(), String> {
        check_settings(s, &self.maps)?;
        if self.participant_count() > s.rules.max_players as usize {
            return Err("more players in the lobby than max_players".into());
        }
        // Let the sim judge the full config with the current roster (or two dummies).
        let mut roster = self.roster(s);
        if roster.len() < 2 {
            roster = (0..2)
                .map(|i| {
                    (
                        Owner::Bot,
                        PlayerSetup {
                            name: format!("check{i}"),
                            skin: 0,
                            color: 0,
                            team: None,
                        },
                    )
                })
                .collect();
        }
        let config = self.build_config(s, &roster, 0)?;
        validate_world(&config)
    }

    fn add_bot(&mut self, difficulty: BotDifficulty, temporary: bool) {
        self.bot_counter += 1;
        let name = dedupe_name(&format!("Bot {}", self.bot_counter), &self.all_names(None));
        self.bots.push(BotEntry {
            name,
            difficulty,
            temporary,
            slot: None,
        });
        self.lobby_dirty = true;
        if self.m.is_some() {
            self.assign_waiting();
        }
    }

    fn check_autostart(&mut self) {
        let active: Vec<&Client> = self
            .clients
            .values()
            .filter(|c| c.connected() && !c.spectator)
            .collect();
        let ready_players: usize = active
            .iter()
            .filter(|c| c.ready)
            .map(|c| c.players.len())
            .sum();
        let all_ready = !active.is_empty() && active.iter().all(|c| c.ready);
        let enough = self
            .participant_count()
            .max(self.settings.fill_bots_to as usize)
            >= 2;
        let by_setting = self.settings.auto_start && all_ready && enough;
        let n = self.config.autostart_players as usize;
        let by_config = n > 0 && ready_players >= n && enough;
        if (by_setting || by_config)
            && let Err(e) = self.start_match()
        {
            log::warn!("autostart failed: {e}");
            // Avoid retrying every loop: unready everyone and tell them.
            for c in self.clients.values_mut() {
                c.ready = false;
            }
            self.broadcast(&S2C::Notice(format!("cannot start: {e}")));
            self.lobby_dirty = true;
        }
    }

    // ------------------------------------------------------------------
    // Match lifecycle
    // ------------------------------------------------------------------

    /// Ordered participants for a new match: humans by client id, then bots.
    fn roster(&self, s: &LobbySettings) -> Vec<(Owner, PlayerSetup)> {
        let mut out = Vec::new();
        for c in self
            .clients
            .values()
            .filter(|c| c.connected() && !c.spectator)
        {
            for (i, p) in c.players.iter().enumerate() {
                out.push((
                    Owner::Human {
                        client: c.id,
                        local: i as u8,
                    },
                    PlayerSetup {
                        name: p.name.clone(),
                        skin: p.skin,
                        color: p.color,
                        team: p.team,
                    },
                ));
            }
        }
        for (i, b) in self.bots.iter().enumerate() {
            out.push((
                Owner::Bot,
                PlayerSetup {
                    name: b.name.clone(),
                    skin: (i % 8) as u16,
                    color: (i % 16) as u8,
                    team: None,
                },
            ));
        }
        assign_teams(s.mode, &mut out);
        out
    }

    fn build_config(
        &self,
        s: &LobbySettings,
        roster: &[(Owner, PlayerSetup)],
        seed: u64,
    ) -> Result<MatchConfig, String> {
        let map = match &s.map {
            MapChoice::Auto => MapSpec::Auto,
            MapChoice::Generated { width, height } => MapSpec::Generated {
                width: *width,
                height: *height,
            },
            MapChoice::Named(n) => MapSpec::Fixed(
                self.maps
                    .get(n)
                    .cloned()
                    .ok_or_else(|| format!("unknown map {n:?}"))?,
            ),
            MapChoice::RandomNamed => {
                if self.maps.is_empty() {
                    MapSpec::Auto
                } else {
                    let i = (seed % self.maps.len() as u64) as usize;
                    MapSpec::Fixed(self.maps.values().nth(i).cloned().expect("in range"))
                }
            }
        };
        let slot_count = roster
            .len()
            .max(s.rules.max_players as usize)
            .min(bg_sim::MAX_PLAYERS);
        if roster.len() > slot_count {
            return Err("too many players".into());
        }
        Ok(MatchConfig {
            rules: s.rules.clone(),
            mode: s.mode,
            map,
            seed,
            slot_count: slot_count as u8,
            players: roster
                .iter()
                .enumerate()
                .map(|(i, (_, p))| (i as PlayerId, p.clone()))
                .collect(),
        })
    }

    fn start_match(&mut self) -> Result<(), String> {
        let settings = self.settings.clone();
        check_settings(&settings, &self.maps)?;
        // Fill with temporary bots (removed again on failure or at match end).
        while self.participant_count() < settings.fill_bots_to as usize {
            self.add_bot(settings.bot_difficulty, true);
        }
        let roster = self.roster(&settings);
        let fail = |g: &mut Game, e: String| {
            g.bots.retain(|b| !b.temporary);
            g.lobby_dirty = true;
            Err(e)
        };
        if roster.len() < 2 {
            return fail(self, "need at least 2 players".into());
        }
        let seed = random_u64();
        let config = match self.build_config(&settings, &roster, seed) {
            Ok(c) => c,
            Err(e) => return fail(self, e),
        };
        if let Err(e) = validate_world(&config) {
            return fail(self, e);
        }
        let world = match catch_unwind(|| World::new(config.clone())) {
            Ok(Ok(w)) => w,
            Ok(Err(e)) => return fail(self, e.to_string()),
            Err(_) => return fail(self, "simulation panicked creating the world".into()),
        };

        let n = config.slot_count as usize;
        let mut owners = vec![None; n];
        let mut records: Vec<Option<SlotRecord>> = (0..n).map(|_| None).collect();
        let mut bots = BTreeMap::new();
        for c in self.clients.values_mut() {
            c.reset_match_state();
        }
        let mut bot_i = 0;
        for (slot, (owner, setup)) in roster.iter().enumerate() {
            let slot_id = slot as PlayerId;
            owners[slot] = Some(*owner);
            records[slot] = Some(SlotRecord {
                name: setup.name.clone(),
                human: matches!(owner, Owner::Human { .. }),
                team: setup.team,
            });
            match owner {
                Owner::Human { client, local } => {
                    if let Some(c) = self.clients.get_mut(client) {
                        c.slots.push((*local, slot_id));
                    }
                }
                Owner::Bot => {
                    let b = &mut self.bots[bot_i];
                    b.slot = Some(slot_id);
                    bots.insert(slot_id, SafeBot::new(b.difficulty, random_u64()));
                    bot_i += 1;
                }
            }
        }
        let recorder = self.config.replays_dir.as_ref().and_then(|dir| {
            Recorder::start(dir, &self.config.name, &config)
                .map_err(|e| log::error!("cannot record replay: {e}"))
                .ok()
        });
        log::info!(
            "match start: {} players, {} slots, seed {seed:#x}",
            roster.len(),
            n
        );
        self.linger = None;
        self.m = Some(Match {
            round: world.round,
            world,
            history: FrameHistory::default(),
            pending_commands: Vec::new(),
            owners,
            records,
            last_input: vec![Input::NONE; n],
            bots,
            recorder,
            events: Vec::new(),
            sync_cache: None,
            max_late: Duration::ZERO,
        });
        let ids: Vec<ClientId> = self.clients.keys().copied().collect();
        for id in ids {
            let your_slots = self.clients[&id].slots.clone();
            self.send_to(
                id,
                &S2C::MatchStart {
                    config: config.clone(),
                    your_slots,
                },
            );
        }
        self.next_tick_at = Instant::now() + TICK;
        self.lobby_dirty = true;
        Ok(())
    }

    /// Queue `Command::SetConnected` for slots of a client whose TCP dropped or resumed.
    fn set_connected(&mut self, slots: &[PlayerId], connected: bool) {
        let Some(m) = &mut self.m else { return };
        for &slot in slots {
            m.pending_commands
                .push(Command::SetConnected { slot, connected });
        }
    }

    /// Release a slot mid-match: `Command::Leave` and forget the owner.
    fn leave_slot(&mut self, slot: PlayerId) {
        for b in &mut self.bots {
            if b.slot == Some(slot) {
                b.slot = None;
            }
        }
        let Some(m) = &mut self.m else { return };
        if let Some(o) = m.owners.get_mut(slot as usize)
            && o.take().is_some()
        {
            m.pending_commands.push(Command::Leave { slot });
            m.last_input[slot as usize] = Input::NONE;
            m.bots.remove(&slot);
        }
    }

    fn free_slots(m: &Match) -> Vec<PlayerId> {
        (0..m.world.slot_count())
            .filter(|&s| {
                let s8 = s as PlayerId;
                m.owners[s].is_none()
                    && m.world.players.get(s).is_some_and(|p| p.is_none())
                    && !m.world.pending_joins.iter().any(|(p, _)| *p == s8)
                    && !m.pending_commands.iter().any(|c| match c {
                        Command::Join { slot, .. } | Command::Leave { slot } => *slot == s8,
                        _ => false,
                    })
            })
            .map(|s| s as PlayerId)
            .collect()
    }

    /// Give free slots to connected non-spectator clients and bots that have none.
    fn assign_waiting(&mut self) {
        let Some(m) = &self.m else { return };
        let mut free = Self::free_slots(m);
        let mode = m.world.config.mode;
        let waiting: Vec<ClientId> = self
            .clients
            .values()
            .filter(|c| {
                c.connected() && !c.spectator && c.slots.is_empty() && !c.players.is_empty()
            })
            .map(|c| c.id)
            .collect();
        for id in waiting {
            let need = self.clients[&id].players.len();
            if free.len() < need {
                continue;
            }
            let slots: Vec<PlayerId> = free.drain(..need).collect();
            let players = self.clients[&id].players.clone();
            let mut your = Vec::new();
            for (i, (p, slot)) in players.iter().zip(&slots).enumerate() {
                let setup = PlayerSetup {
                    name: p.name.clone(),
                    skin: p.skin,
                    color: p.color,
                    team: p.team,
                };
                self.join_slot(
                    *slot,
                    Owner::Human {
                        client: id,
                        local: i as u8,
                    },
                    setup,
                    mode,
                );
                your.push((i as u8, *slot));
            }
            if let Some(c) = self.clients.get_mut(&id) {
                c.slots = your.clone();
            }
            log::info!("client {id} gets slots {your:?} (from next round)");
            self.send_to(id, &S2C::SlotsChanged { your_slots: your });
            self.lobby_dirty = true;
        }
        for bi in 0..self.bots.len() {
            if self.bots[bi].slot.is_some() || free.is_empty() {
                continue;
            }
            let slot = free.remove(0);
            let setup = PlayerSetup {
                name: self.bots[bi].name.clone(),
                skin: (bi % 8) as u16,
                color: (bi % 16) as u8,
                team: None,
            };
            self.bots[bi].slot = Some(slot);
            let d = self.bots[bi].difficulty;
            if let Some(m) = &mut self.m {
                m.bots.insert(slot, SafeBot::new(d, random_u64()));
            }
            self.join_slot(slot, Owner::Bot, setup, mode);
            self.lobby_dirty = true;
        }
    }

    fn join_slot(&mut self, slot: PlayerId, owner: Owner, mut setup: PlayerSetup, mode: Mode) {
        let Some(m) = &mut self.m else { return };
        if let Mode::Teams { teams } = mode {
            let mut counts = vec![0usize; teams as usize];
            for r in m
                .records
                .iter()
                .zip(&m.owners)
                .filter_map(|(r, o)| o.and(r.as_ref()))
            {
                if let Some(t) = r.team
                    && (t as usize) < counts.len()
                {
                    counts[t as usize] += 1;
                }
            }
            let valid = setup.team.filter(|t| *t < teams);
            setup.team =
                Some(valid.unwrap_or_else(|| {
                    (0..teams).min_by_key(|t| counts[*t as usize]).unwrap_or(0)
                }));
        } else {
            setup.team = None;
        }
        m.owners[slot as usize] = Some(owner);
        m.records[slot as usize] = Some(SlotRecord {
            name: setup.name.clone(),
            human: matches!(owner, Owner::Human { .. }),
            team: setup.team,
        });
        m.last_input[slot as usize] = Input::NONE;
        m.pending_commands.push(Command::Join { slot, setup });
    }

    fn step_tick(&mut self) {
        let Some(m) = &mut self.m else { return };
        let t = m.world.tick + 1;
        let n = m.world.slot_count();
        let mut inputs = vec![Input::NONE; n];
        for (slot, input) in inputs.iter_mut().enumerate() {
            *input = match m.owners[slot] {
                None => Input::NONE,
                Some(Owner::Bot) => match m.bots.get_mut(&(slot as PlayerId)) {
                    Some(b) => b.decide(&m.world, slot as PlayerId),
                    None => Input::NONE,
                },
                Some(Owner::Human { client, local }) => match self.clients.get(&client) {
                    Some(c) if c.connected() => c
                        .inputs
                        .get(&t)
                        .and_then(|v| v.get(local as usize).copied())
                        .unwrap_or_else(|| m.last_input[slot].movement_only()),
                    _ => Input::NONE,
                },
            };
            m.last_input[slot] = *input;
        }
        for c in self.clients.values_mut() {
            // Drop everything up to and including t.
            c.inputs = c.inputs.split_off(&(t + 1));
        }
        let commands = std::mem::take(&mut m.pending_commands);
        let tick_input = TickInput { inputs, commands };
        m.events.clear();
        let stepped = catch_unwind(AssertUnwindSafe(|| {
            m.world.step(&tick_input, &mut m.events)
        }));
        if stepped.is_err() {
            log::error!("simulation panicked at tick {t}; aborting match");
            self.broadcast(&S2C::Notice("match aborted: simulation error".into()));
            self.end_match(false);
            return;
        }
        let checksum = m.world.checksum();
        let frame = bg_proto::Frame {
            tick: m.world.tick,
            inputs: tick_input.inputs,
            commands: tick_input.commands,
            checksum,
        };
        if let Some(r) = &m.recorder {
            r.push(&frame);
        }
        m.history.push(frame);
        if m.world.round != m.round {
            m.round = m.world.round;
            self.lobby_dirty = true;
        }
        if m.world.is_match_over() {
            self.end_match(true);
        }
    }

    fn send_frames(&mut self) {
        let Some(m) = &self.m else { return };
        let server_tick = m.world.tick;
        for c in self.clients.values() {
            let (Some(addr), true) = (c.udp_addr, c.connected()) else {
                continue;
            };
            let pkt = m
                .history
                .packet(server_tick, c.frame_ack, c.input_ack, c.lead);
            let _ = self.sender.send_to(&pkt, addr);
        }
    }

    fn send_linger(&mut self) {
        let Some(l) = &self.linger else { return };
        for c in self.clients.values() {
            let (Some(addr), true) = (c.udp_addr, c.connected()) else {
                continue;
            };
            if c.frame_ack >= l.last_tick {
                continue;
            }
            let pkt = l
                .history
                .packet(l.last_tick, c.frame_ack, c.input_ack, c.lead);
            let _ = self.sender.send_to(&pkt, addr);
        }
    }

    fn send_state_sync(&mut self, id: ClientId) {
        let Some(m) = &mut self.m else { return };
        let tick = m.world.tick;
        let world_lz4 = match &m.sync_cache {
            Some((t, bytes)) if *t == tick => bytes.clone(),
            _ => match bg_proto::codec::compress(&m.world) {
                Ok(b) => {
                    m.sync_cache = Some((tick, b.clone()));
                    b
                }
                Err(e) => {
                    log::error!("state sync encode failed: {e}");
                    return;
                }
            },
        };
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        c.last_sync = Some(Instant::now());
        c.sync_pending = false;
        c.frame_ack = c.frame_ack.max(tick);
        let msg = S2C::StateSync {
            tick,
            world_lz4,
            your_slots: c.slots.clone(),
        };
        log::debug!("client {id}: state sync at tick {tick}");
        self.send_to(id, &msg);
    }

    fn end_match(&mut self, record_stats: bool) {
        let Some(mut m) = self.m.take() else { return };
        let outcome = match &m.world.phase {
            Phase::MatchOver { outcome } => outcome.clone(),
            _ => RoundOutcome::Draw,
        };
        let stat = |s: usize| m.world.stats.get(s).copied().unwrap_or_default();
        let mut result = MatchResult {
            outcome: outcome.clone(),
            players: Vec::new(),
        };
        let mut lines = Vec::new();
        for (slot, r) in m.records.iter().enumerate() {
            let Some(r) = r else { continue };
            let st = stat(slot);
            result.players.push((
                r.name.clone(),
                slot as PlayerId,
                st.round_wins,
                st.kills,
                st.deaths,
                st.suicides,
            ));
            if r.human {
                let won = match outcome {
                    RoundOutcome::Winner(w) => w as usize == slot,
                    RoundOutcome::TeamWinner(t) => r.team == Some(t),
                    RoundOutcome::Draw => false,
                };
                lines.push(MatchLine {
                    name: r.name.clone(),
                    won_match: won,
                    round_wins: st.round_wins as u32,
                    kills: st.kills as u32,
                    deaths: st.deaths as u32,
                    suicides: st.suicides as u32,
                });
            }
        }
        if let Some(r) = m.recorder.take() {
            r.finish();
        }
        log::info!(
            "match over at tick {} ({outcome:?}); late-wake max {:?}",
            m.world.tick,
            m.max_late
        );
        if record_stats {
            self.stats.record_match(&lines);
            self.published.set_scoreboard(self.stats.sorted());
        }
        self.broadcast(&S2C::MatchEnd(result));
        self.broadcast(&S2C::Scoreboard(self.stats.sorted()));
        if let Some(last_tick) = m.history.newest_tick() {
            self.linger = Some(Linger {
                history: std::mem::take(&mut m.history),
                last_tick,
                until: Instant::now() + LINGER,
            });
            self.next_tick_at = Instant::now() + TICK;
        }
        self.bots.retain(|b| !b.temporary);
        for b in &mut self.bots {
            b.slot = None;
        }
        let gone: Vec<ClientId> = self
            .clients
            .values()
            .filter(|c| !c.connected())
            .map(|c| c.id)
            .collect();
        for c in self.clients.values_mut() {
            c.ready = false;
            c.slots.clear();
            c.inputs.clear();
            c.sync_pending = false;
        }
        for id in gone {
            self.remove_client(id, "left");
        }
        self.lobby_dirty = true;
    }

    // ------------------------------------------------------------------
    // UDP
    // ------------------------------------------------------------------

    fn on_udp(&mut self, UdpMsg { from, msg }: UdpMsg) {
        let token = match &msg {
            UdpC2S::Input { token, .. } | UdpC2S::Bind { token } => *token,
        };
        let Some(&id) = self.token_to_client.get(&token) else {
            return;
        };
        let server_tick = self.m.as_ref().map(|m| m.world.tick);
        let linger_tick = self.linger.as_ref().map(|l| l.last_tick);
        let now = Instant::now();
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        if !c.connected() {
            return;
        }
        match msg {
            UdpC2S::Bind { .. } => {
                c.udp_addr = Some(from);
                if let Ok(b) = encode_udp(&UdpS2C::BindAck) {
                    let _ = self.sender.send_to(&b, from);
                }
            }
            UdpC2S::Input {
                frame_ack,
                first_tick,
                inputs,
                ..
            } => {
                if inputs.len() > bg_proto::MAX_INPUT_REDUNDANCY
                    || inputs.iter().any(|v| v.len() != c.players.len())
                {
                    return;
                }
                c.udp_addr = Some(from);
                let Some(server_tick) = server_tick.or(linger_tick) else {
                    return;
                };
                // Frame ack (+ RTT sample from when that frame was first sent).
                if frame_ack > c.frame_ack && frame_ack <= server_tick {
                    c.frame_ack = frame_ack;
                    let history = match (&self.m, &self.linger) {
                        (Some(m), _) => Some(&m.history),
                        (None, Some(l)) => Some(&l.history),
                        _ => None,
                    };
                    if let Some(f) = history.and_then(|h| h.get(frame_ack)) {
                        let rtt = now.saturating_duration_since(f.sent_at);
                        c.rtt_min = Some(c.rtt_min.map_or(rtt, |m| m.min(rtt)));
                    }
                }
                if now.duration_since(c.rtt_window) >= PING_BROADCAST_INTERVAL {
                    c.rtt_window = now;
                    if let Some(rtt) = c.rtt_min.take() {
                        c.udp_ping_at = Some(now);
                        let ms = rtt.as_millis().min(u16::MAX as u128) as u16;
                        if ms != c.ping_ms {
                            c.ping_ms = ms;
                            self.ping_dirty = true;
                        }
                    }
                }
                if self.m.is_none() || inputs.is_empty() || c.slots.is_empty() {
                    return;
                }
                let mut newest = None;
                for (i, v) in inputs.into_iter().enumerate() {
                    let Some(t) = first_tick.checked_add(i as u32) else {
                        break;
                    };
                    if t > server_tick.saturating_add(MAX_INPUT_AHEAD) {
                        break;
                    }
                    newest = Some(t);
                    if t <= server_tick {
                        c.late_inputs += 1;
                        continue;
                    }
                    c.inputs.entry(t).or_insert(v);
                }
                if let Some(newest) = newest
                    && newest > c.input_ack
                {
                    c.input_ack = newest;
                    let lead = newest as i64 - server_tick as i64;
                    c.lead = lead.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
                }
            }
        }
    }
}

/// Teams mode: honour valid requests, then put everyone else in the smallest team.
fn assign_teams(mode: Mode, roster: &mut [(Owner, PlayerSetup)]) {
    let Mode::Teams { teams } = mode else {
        for (_, p) in roster.iter_mut() {
            p.team = None;
        }
        return;
    };
    let teams = teams.max(1);
    let mut counts = vec![0usize; teams as usize];
    for (_, p) in roster.iter_mut() {
        p.team = p.team.filter(|t| *t < teams);
        if let Some(t) = p.team {
            counts[t as usize] += 1;
        }
    }
    for (_, p) in roster.iter_mut() {
        if p.team.is_none() {
            let t = (0..teams).min_by_key(|t| counts[*t as usize]).unwrap_or(0);
            counts[t as usize] += 1;
            p.team = Some(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(team: Option<u8>) -> (Owner, PlayerSetup) {
        (
            Owner::Bot,
            PlayerSetup {
                name: "x".into(),
                skin: 0,
                color: 0,
                team,
            },
        )
    }

    #[test]
    fn teams_balance() {
        let mut r = vec![
            setup(Some(0)),
            setup(Some(0)),
            setup(None),
            setup(Some(9)),
            setup(None),
        ];
        assign_teams(Mode::Teams { teams: 2 }, &mut r);
        let teams: Vec<u8> = r.iter().map(|(_, p)| p.team.unwrap()).collect();
        assert_eq!(teams, vec![0, 0, 1, 1, 0]);
        assign_teams(Mode::FreeForAll, &mut r);
        assert!(r.iter().all(|(_, p)| p.team.is_none()));
    }

    #[test]
    fn tick_duration() {
        assert_eq!(TICK.as_micros(), 16_666);
    }
}
