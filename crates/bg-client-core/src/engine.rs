//! The client state machine, generic over the simulation so it can be tested with a
//! fake sim. `crate::Client` is `GenericClient<World>` behind the frozen API.
//!
//! Timing conventions (see also the crate docs):
//! - Frame `T` holds the inputs the server applied to step the world from tick `T-1`
//!   to `T`. `World::new` is tick 0, the first frame is tick 1.
//! - Our input for local tick `L` is meant for frame `L`.
//! - `frame_ack` we send = tick of the confirmed world (highest contiguous frame applied).
//! - `input_ack` from the server = highest input tick it holds from us; we resend
//!   `input_ack+1..=L` (capped at `MAX_INPUT_REDUNDANCY` and `MAX_UDP_PAYLOAD`).
//! - `lead` from the server = newest input tick minus the server's latest stepped tick
//!   when it arrived. We steer the local clock to keep it near `target_lead`.

pub use crate::replay::GenericReplayPlayer;
pub use crate::sim::SimState;

use crate::clock::{Clock, DEFAULT_TARGET_LEAD, Snap};
use crate::input::{InputHistory, InputLatch};
use crate::net::{TcpConn, TcpEvent, UdpLink};
use crate::{ClientEvent, ConnectOptions, GameEvent, NetStats};
use bg_proto::codec;
use bg_proto::{
    BUILD_ID, C2S, ClientId, Frame, LobbyState, LocalPlayerInfo, MAX_FRAMES_PER_PACKET,
    MAX_INPUT_REDUNDANCY, MAX_LOCAL_PLAYERS, PROTOCOL_VERSION, ReconnectToken, S2C, ServerInfo,
    UdpC2S, UdpS2C,
};
use bg_sim::{EntityId, Event, Input, MatchConfig, PlayerId, TICK_HZ, TickInput};
use crossbeam_channel::TryRecvError;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Maximum ticks predicted ahead of the confirmed world.
pub const MAX_PREDICTION_TICKS: u32 = 30;
/// Frames further ahead than this are not buffered.
const MAX_PENDING_AHEAD: u32 = 256;
/// Confirmed frames applied per `poll`; the rest stay buffered for the next poll.
/// Normal play needs one or two per poll, so this only limits catch-up bursts.
pub const MAX_APPLY_PER_POLL: u32 = 8;
/// Prediction steps simulated per `poll`. A deeper prediction (slow polls, long
/// round trip) is completed over the following polls instead of in one burst.
pub const MAX_PREDICT_STEPS_PER_POLL: u32 = 16;
/// Confirmed world further behind the newest server tick than this: request a
/// `StateSync` instead of simulating the whole backlog.
pub const CATCHUP_SYNC_TICKS: u32 = 60;
const BIND_INTERVAL: Duration = Duration::from_millis(100);
const BIND_KEEPALIVE: Duration = Duration::from_secs(1);
const PING_INTERVAL: Duration = Duration::from_millis(500);
const SYNC_RETRY: Duration = Duration::from_secs(1);
const STALL_SYNC: Duration = Duration::from_secs(1);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);
pub const RECONNECT_WINDOW: Duration = Duration::from_secs(30);
/// `disconnect()` waits at most this long for `Leave` to be written and the socket shut.
pub const DISCONNECT_FLUSH: Duration = Duration::from_millis(200);
/// A predicted and a confirmed `BombPlaced` of the same owner and tile within this many
/// ticks are the same placement.
pub const BOMB_MATCH_TICKS: u32 = 8;
const SHOWN_RING: usize = 128;
/// More new local ticks than this in one poll are not individually sampled; the input
/// history gap-fills them with the previous movement (those inputs are late anyway).
const MAX_SAMPLES_PER_POLL: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnState {
    /// Hello sent, waiting for Welcome. `reconnect_since` is set on reconnect attempts.
    Handshake {
        started: Instant,
        reconnect_since: Option<Instant>,
    },
    Connected,
    Reconnecting {
        since: Instant,
        next_try: Instant,
    },
    Closed,
}

#[derive(Clone, Copy, Debug)]
struct PredBomb {
    tick: u32,
    owner: PlayerId,
    x: u8,
    y: u8,
    confirmed: bool,
}

pub struct GenericClient<S: SimState> {
    addr: std::net::SocketAddr,
    admin_password: Option<String>,
    auto_reconnect: bool,
    epoch: Instant,
    players: Vec<LocalPlayerInfo>,
    spectator: bool,

    conn: Option<TcpConn>,
    state: ConnState,
    last_close_reason: String,
    user_closed: bool,
    udp: Option<UdpLink>,
    client_id: Option<ClientId>,
    udp_token: Option<u64>,
    reconnect: Option<ReconnectToken>,
    is_host: bool,
    lobby: Option<LobbyState>,
    info: Option<ServerInfo>,
    bind_acked: bool,
    next_bind: Instant,
    next_ping: Instant,
    /// Round trip over TCP (Ping/Pong).
    rtt_ms: Option<f64>,
    /// Round trip over the UDP game channel (input send -> input_ack), preferred.
    udp_rtt_ms: Option<f64>,
    /// `(newest input tick, send time)` of input packets not yet acked.
    sent_times: VecDeque<(u32, Instant)>,

    in_match: bool,
    slots: Vec<(u8, PlayerId)>,
    confirmed: Option<S>,
    confirmed_prev: Option<S>,
    predicted: Option<S>,
    predicted_prev: Option<S>,
    pred_dirty: bool,
    pending: BTreeMap<u32, Frame>,
    /// Confirmed frames that may still be applied in the current poll.
    apply_budget: u32,
    last_inputs: Vec<Input>,
    frozen: bool,
    sync_requested_at: Option<Instant>,
    last_progress: Instant,
    server_tick: u32,

    clock: Clock,
    latches: Vec<InputLatch>,
    history: InputHistory,
    last_sampled: Option<u32>,
    last_ack_sent: Option<u32>,
    input_ack: u32,
    last_late_tick: u32,

    pred_bombs: Vec<PredBomb>,
    shown: VecDeque<(u32, EntityId)>,
    stats: NetStats,
    out: Vec<ClientEvent>,
}

impl<S: SimState> GenericClient<S> {
    pub fn connect(opts: ConnectOptions) -> anyhow::Result<Self> {
        anyhow::ensure!(
            opts.players.len() <= MAX_LOCAL_PLAYERS,
            "at most {MAX_LOCAL_PLAYERS} local players"
        );
        let now = Instant::now();
        let udp = UdpLink::open(opts.addr, opts.netsim)?;
        let mut c = GenericClient {
            addr: opts.addr,
            admin_password: opts.admin_password,
            auto_reconnect: opts.auto_reconnect,
            epoch: now,
            players: opts.players,
            spectator: opts.spectator,
            conn: None,
            state: ConnState::Handshake {
                started: now,
                reconnect_since: None,
            },
            last_close_reason: String::new(),
            user_closed: false,
            udp: Some(udp),
            client_id: None,
            udp_token: None,
            reconnect: opts.reconnect,
            is_host: false,
            lobby: None,
            info: None,
            bind_acked: false,
            next_bind: now,
            next_ping: now,
            rtt_ms: None,
            udp_rtt_ms: None,
            sent_times: VecDeque::new(),
            in_match: false,
            slots: Vec::new(),
            confirmed: None,
            confirmed_prev: None,
            predicted: None,
            predicted_prev: None,
            pred_dirty: true,
            pending: BTreeMap::new(),
            apply_budget: MAX_APPLY_PER_POLL,
            last_inputs: Vec::new(),
            frozen: false,
            sync_requested_at: None,
            last_progress: now,
            server_tick: 0,
            clock: Clock::new(DEFAULT_TARGET_LEAD),
            latches: vec![InputLatch::default(); MAX_LOCAL_PLAYERS],
            history: InputHistory::default(),
            last_sampled: None,
            last_ack_sent: None,
            input_ack: 0,
            last_late_tick: 0,
            pred_bombs: Vec::new(),
            shown: VecDeque::new(),
            stats: NetStats::default(),
            out: Vec::new(),
        };
        c.conn = Some(TcpConn::spawn(c.addr, c.hello()));
        Ok(c)
    }

    fn hello(&self) -> C2S {
        C2S::Hello {
            protocol: PROTOCOL_VERSION,
            build: BUILD_ID.to_string(),
            players: self.players.clone(),
            reconnect: self.reconnect,
            admin_password: self.admin_password.clone(),
            spectator: self.spectator,
        }
    }

    // ------------------------------------------------------------------ accessors

    pub fn confirmed(&self) -> Option<&S> {
        self.confirmed.as_ref()
    }
    pub fn predicted(&self) -> Option<&S> {
        self.predicted.as_ref().or(self.confirmed.as_ref())
    }
    pub fn predicted_prev(&self) -> Option<&S> {
        self.predicted_prev.as_ref().or_else(|| self.predicted())
    }
    pub fn interp_alpha(&self, now: Instant) -> f32 {
        self.clock.alpha(now)
    }
    pub fn my_slots(&self) -> &[(u8, PlayerId)] {
        &self.slots
    }
    pub fn lobby(&self) -> Option<&LobbyState> {
        self.lobby.as_ref()
    }
    pub fn is_host(&self) -> bool {
        self.is_host
    }
    pub fn client_id(&self) -> Option<ClientId> {
        self.client_id
    }
    pub fn server_info(&self) -> Option<&ServerInfo> {
        self.info.as_ref()
    }
    pub fn reconnect_token(&self) -> Option<ReconnectToken> {
        self.reconnect
    }
    pub fn in_match(&self) -> bool {
        self.in_match
    }
    pub fn is_closed(&self) -> bool {
        self.state == ConnState::Closed
    }
    /// Current local tick L (0 outside a match).
    pub fn local_tick(&self) -> u32 {
        if self.clock.running() {
            self.clock.tick()
        } else {
            0
        }
    }
    pub fn stats(&self) -> NetStats {
        let mut s = self.stats;
        s.rtt_ms = self.rtt_ms() as f32;
        s.lead_ticks = self.clock.lead() as f32;
        s.target_lead_ticks = self.clock.target_lead as f32;
        s.prediction_ticks = match (&self.predicted, &self.confirmed) {
            (Some(p), Some(c)) => p.tick().saturating_sub(c.tick()),
            _ => 0,
        };
        s.clock_rate = self.clock.rate() as f32;
        s.confirmed_behind_ticks = match &self.confirmed {
            Some(c) if self.in_match => self.server_tick.saturating_sub(c.tick()),
            _ => 0,
        };
        if let Some(u) = &self.udp {
            s.garbage_packets = u.garbage.load(Ordering::Relaxed);
            s.dropped_packets = u.dropped.load(Ordering::Relaxed);
        }
        s
    }

    /// True if `ev` is a confirmed event that was already delivered earlier as a
    /// predicted event (currently only own `BombPlaced`). Valid for recently delivered
    /// events (the last 128 matches are remembered).
    pub fn was_shown_predicted(&self, ev: &GameEvent) -> bool {
        if ev.predicted {
            return false;
        }
        match ev.event {
            Event::BombPlaced { bomb, .. } => self.shown.contains(&(ev.tick, bomb)),
            _ => false,
        }
    }

    // ------------------------------------------------------------------ input / control

    pub fn set_input(&mut self, local_index: u8, input: Input) {
        if let Some(l) = self.latches.get_mut(local_index as usize) {
            l.set(input);
        }
    }

    pub fn send(&mut self, msg: C2S) {
        match &msg {
            C2S::SetPlayers(p) => self.players = p.clone(),
            C2S::SetSpectator(b) => self.spectator = *b,
            _ => {}
        }
        self.send_tcp(msg);
    }

    fn send_tcp(&mut self, msg: C2S) {
        match &self.conn {
            Some(c) if c.tx.send(msg).is_ok() => {}
            _ => log::debug!("not connected; dropping control message"),
        }
    }

    pub fn disconnect(&mut self) {
        if self.state == ConnState::Closed {
            return;
        }
        self.send_tcp(C2S::Leave);
        if let Some(conn) = self.conn.take()
            && !conn.close_and_flush(DISCONNECT_FLUSH)
        {
            log::debug!("Leave not flushed within {DISCONNECT_FLUSH:?}");
        }
        self.close_quietly();
    }

    fn close_quietly(&mut self) {
        self.user_closed = true;
        self.conn = None;
        self.udp = None;
        self.state = ConnState::Closed;
        self.in_match = false;
        self.clock.stop();
    }

    fn close(&mut self, reason: String) {
        self.close_quietly();
        self.out.push(ClientEvent::Disconnected { reason });
    }

    // ------------------------------------------------------------------ poll

    /// One poll does bounded work however long ago the previous one was: at most
    /// `MAX_APPLY_PER_POLL` confirmed frames, `MAX_SAMPLES_PER_POLL` sampled local ticks
    /// and `MAX_PREDICT_STEPS_PER_POLL` prediction steps. A larger confirmed backlog is
    /// skipped with a `StateSync`.
    pub fn poll(&mut self, now: Instant) -> Vec<ClientEvent> {
        self.apply_budget = MAX_APPLY_PER_POLL;
        if self.state != ConnState::Closed {
            self.drain_tcp(now);
        }
        if self.state != ConnState::Closed {
            self.drain_udp(now);
            // Frames buffered by earlier polls (budget permitting).
            self.apply_pending(now);
            self.check_backlog(now);
            self.update_connection(now);
            self.housekeeping(now);
            self.run_clock(now);
        }
        self.update_prediction();
        std::mem::take(&mut self.out)
    }

    fn drain_tcp(&mut self, now: Instant) {
        loop {
            let Some(conn) = &self.conn else { return };
            let ev = match conn.rx.try_recv() {
                Ok(ev) => ev,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => TcpEvent::Closed("connection lost".into()),
            };
            match ev {
                TcpEvent::Connected => {}
                TcpEvent::Garbage => self.stats.bad_messages += 1,
                TcpEvent::Msg(m) => self.on_s2c(*m, now),
                TcpEvent::Closed(reason) => {
                    self.on_tcp_closed(reason, now);
                    return;
                }
            }
            if self.state == ConnState::Closed {
                return;
            }
        }
    }

    fn on_tcp_closed(&mut self, reason: String, now: Instant) {
        log::info!("tcp closed: {reason}");
        self.conn = None;
        self.last_close_reason = reason.clone();
        match self.state {
            ConnState::Handshake {
                reconnect_since: None,
                ..
            } => self.close(reason),
            ConnState::Handshake {
                reconnect_since: Some(since),
                started,
            } => {
                self.state = ConnState::Reconnecting {
                    since,
                    next_try: (started + RECONNECT_INTERVAL).max(now),
                };
            }
            ConnState::Connected => {
                if self.auto_reconnect && self.reconnect.is_some() && !self.user_closed {
                    self.out.push(ClientEvent::Reconnecting);
                    self.state = ConnState::Reconnecting {
                        since: now,
                        next_try: now,
                    };
                } else {
                    self.close(reason);
                }
            }
            ConnState::Reconnecting { .. } | ConnState::Closed => {}
        }
    }

    fn update_connection(&mut self, now: Instant) {
        match self.state {
            ConnState::Reconnecting { since, next_try } => {
                if now.duration_since(since) >= RECONNECT_WINDOW {
                    let r = format!("reconnect failed: {}", self.last_close_reason);
                    self.close(r);
                } else if now >= next_try {
                    log::info!("reconnecting to {}", self.addr);
                    self.conn = Some(TcpConn::spawn(self.addr, self.hello()));
                    self.state = ConnState::Handshake {
                        started: now,
                        reconnect_since: Some(since),
                    };
                }
            }
            ConnState::Handshake { started, .. }
                if now.duration_since(started) >= HANDSHAKE_TIMEOUT =>
            {
                self.on_tcp_closed("handshake timed out".into(), now);
            }
            _ => {}
        }
    }

    /// Best round-trip estimate in ms: UDP game channel if measured, else TCP ping.
    fn rtt_ms(&self) -> f64 {
        self.udp_rtt_ms.or(self.rtt_ms).unwrap_or(0.0)
    }

    fn rtt_ticks(&self) -> f64 {
        self.rtt_ms() / 1000.0 * TICK_HZ as f64
    }

    /// RTT sample from the server acknowledging input tick `ack` (it acks in its next
    /// tick, so half a tick of average wait is subtracted).
    fn on_input_ack(&mut self, ack: u32, now: Instant) {
        let mut sample = None;
        while let Some(&(t, at)) = self.sent_times.front() {
            if t > ack {
                break;
            }
            if t == ack {
                sample = Some(now.saturating_duration_since(at).as_secs_f64() * 1000.0);
            }
            self.sent_times.pop_front();
        }
        if let Some(ms) = sample {
            let ms = (ms - 500.0 / TICK_HZ as f64).max(0.0);
            self.udp_rtt_ms = Some(match self.udp_rtt_ms {
                None => ms,
                Some(r) => r + 0.1 * (ms - r),
            });
        }
    }

    fn now_us(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.epoch).as_micros() as u64
    }

    fn on_s2c(&mut self, msg: S2C, now: Instant) {
        match msg {
            S2C::Welcome {
                client_id,
                udp_token,
                reconnect,
                is_host,
                info,
            } => {
                let was_reconnect = matches!(
                    self.state,
                    ConnState::Handshake {
                        reconnect_since: Some(_),
                        ..
                    }
                );
                self.state = ConnState::Connected;
                self.client_id = Some(client_id);
                self.udp_token = Some(udp_token);
                self.reconnect = Some(reconnect);
                self.is_host = is_host;
                self.info = Some(info.clone());
                self.bind_acked = false;
                self.next_bind = now;
                self.next_ping = now;
                self.out.push(ClientEvent::Connected {
                    client_id,
                    is_host,
                    info,
                });
                if was_reconnect && self.in_match {
                    self.request_sync(now, true);
                }
            }
            S2C::Reject {
                reason,
                message,
                server_protocol: _,
                server_build,
                download_url,
            } => {
                self.out.push(ClientEvent::Rejected {
                    reason,
                    message: message.clone(),
                    server_build,
                    download_url,
                });
                self.close(format!("rejected: {message}"));
            }
            S2C::Lobby(l) => {
                if let Some(id) = self.client_id
                    && let Some(me) = l.clients.iter().find(|c| c.id == id)
                {
                    self.is_host = me.is_host;
                }
                self.lobby = Some(l.clone());
                self.out.push(ClientEvent::Lobby(l));
            }
            S2C::Chat { from, text } => self.out.push(ClientEvent::Chat { from, text }),
            S2C::Notice(n) => self.out.push(ClientEvent::Notice(n)),
            S2C::MatchStart { config, your_slots } => self.start_match(config, your_slots, now),
            S2C::StateSync {
                tick,
                world_lz4,
                your_slots,
            } => match codec::decompress::<S>(&world_lz4) {
                Ok(w) => self.install_state(tick, w, your_slots, now),
                Err(e) => {
                    log::warn!("bad StateSync: {e}");
                    self.stats.bad_messages += 1;
                    self.sync_requested_at = None;
                    self.request_sync(now, false);
                }
            },
            S2C::SlotsChanged { your_slots } => self.set_slots(your_slots),
            S2C::MatchEnd(r) => {
                // Keep applying frames that are still in flight; stop sending inputs.
                self.in_match = false;
                self.clock.stop();
                self.out.push(ClientEvent::MatchEnded(r));
            }
            S2C::Scoreboard(s) => self.out.push(ClientEvent::Scoreboard(s)),
            S2C::Ping { server_time_us } => self.send_tcp(C2S::Pong { server_time_us }),
            S2C::Pong { client_time_us } => {
                let now_us = self.now_us(now);
                if client_time_us <= now_us {
                    let sample = (now_us - client_time_us) as f64 / 1000.0;
                    if sample < 10_000.0 {
                        self.rtt_ms = Some(match self.rtt_ms {
                            None => sample,
                            Some(r) => r + 0.2 * (sample - r),
                        });
                    }
                }
            }
        }
    }

    fn reset_match_state(&mut self) {
        self.pending.clear();
        self.confirmed_prev = None;
        self.predicted = None;
        self.predicted_prev = None;
        self.pred_dirty = true;
        self.frozen = false;
        self.sync_requested_at = None;
        self.history.clear();
        self.last_sampled = None;
        self.last_ack_sent = None;
        self.input_ack = 0;
        self.sent_times.clear();
        self.last_late_tick = 0;
        self.pred_bombs.clear();
        self.server_tick = 0;
        for l in &mut self.latches {
            l.clear_latch();
        }
    }

    fn start_match(&mut self, config: MatchConfig, slots: Vec<(u8, PlayerId)>, now: Instant) {
        let world = match S::from_config(config) {
            Ok(w) => w,
            Err(e) => {
                log::error!("cannot build match world: {e:#}");
                self.out
                    .push(ClientEvent::Notice(format!("invalid match config: {e:#}")));
                return;
            }
        };
        self.reset_match_state();
        self.last_inputs = vec![Input::NONE; world.slot_count()];
        self.confirmed = Some(world);
        self.in_match = true;
        self.last_progress = now;
        self.slots.clear();
        self.out.push(ClientEvent::MatchStarted);
        self.set_slots(slots);
        // Assume the server is at tick 0 now; the first Frames packet re-aligns us.
        let start = if self.slots.is_empty() {
            self.rtt_ticks() / 2.0
        } else {
            self.rtt_ticks() + self.clock.target_lead
        };
        self.clock.start(now, start);
    }

    fn install_state(&mut self, tick: u32, world: S, slots: Vec<(u8, PlayerId)>, now: Instant) {
        if world.tick() != tick {
            log::warn!("StateSync tick {tick} != world tick {}", world.tick());
        }
        let tick = world.tick();
        if !self.in_match && self.confirmed.is_none() {
            self.out.push(ClientEvent::MatchStarted);
        }
        let fresh = !self.in_match;
        if fresh {
            self.reset_match_state();
        }
        if self.last_inputs.len() != world.slot_count() {
            self.last_inputs = vec![Input::NONE; world.slot_count()];
        }
        self.confirmed = Some(world);
        self.confirmed_prev = None;
        self.in_match = true;
        self.pending.retain(|&t, _| t > tick);
        self.frozen = false;
        self.sync_requested_at = None;
        self.pred_dirty = true;
        self.last_progress = now;
        self.stats.resyncs += 1;
        self.set_slots(slots);
        if fresh || !self.clock.running() {
            self.clock.start(now, tick as f64);
        }
        self.apply_pending(now);
    }

    fn set_slots(&mut self, slots: Vec<(u8, PlayerId)>) {
        let n = self.confirmed.as_ref().map(|w| w.slot_count());
        let valid: Vec<(u8, PlayerId)> = slots
            .into_iter()
            .filter(|&(li, s)| {
                (li as usize) < MAX_LOCAL_PLAYERS && n.is_none_or(|n| (s as usize) < n)
            })
            .collect();
        if valid != self.slots {
            let had = !self.slots.is_empty();
            self.slots = valid.clone();
            self.pred_dirty = true;
            if had != !self.slots.is_empty() {
                // Switching between player and spectator clock modes.
                self.clock.resync();
            }
            self.out.push(ClientEvent::SlotsChanged(valid));
        }
    }

    fn request_sync(&mut self, now: Instant, force: bool) {
        if !force
            && let Some(t) = self.sync_requested_at
            && now.duration_since(t) < SYNC_RETRY
        {
            return;
        }
        log::info!("requesting state sync");
        self.sync_requested_at = Some(now);
        self.send_tcp(C2S::RequestStateSync);
    }

    // ------------------------------------------------------------------ UDP

    fn drain_udp(&mut self, now: Instant) {
        loop {
            let Some(udp) = &self.udp else { return };
            let Ok(msg) = udp.rx.try_recv() else { return };
            match msg {
                UdpS2C::BindAck => self.bind_acked = true,
                UdpS2C::Frames {
                    server_tick,
                    input_ack,
                    lead,
                    frames,
                } => self.on_frames(server_tick, input_ack, lead, frames, now),
            }
        }
    }

    fn has_slots(&self) -> bool {
        self.in_match && !self.slots.is_empty()
    }

    fn on_frames(
        &mut self,
        server_tick: u32,
        input_ack: u32,
        lead: i16,
        frames: Vec<Frame>,
        now: Instant,
    ) {
        let Some(conf) = &self.confirmed else {
            return;
        };
        let c = conf.tick();
        let slot_count = conf.slot_count();
        self.bind_acked = true;
        self.stats.frames_received += frames.len() as u64;
        self.server_tick = self.server_tick.max(server_tick);
        if self.in_match {
            let player = self.has_slots();
            let rtt = self.rtt_ticks();
            if let Some(s) = self.clock.on_server_tick(server_tick, rtt, player) {
                self.on_snap(s);
            }
            if player {
                if input_ack > self.input_ack {
                    self.on_input_ack(input_ack, now);
                }
                self.input_ack = self.input_ack.max(input_ack);
                if let Some(s) = self.clock.on_lead(lead, input_ack) {
                    self.on_snap(s);
                }
            }
        }
        for f in frames {
            if f.tick <= c || f.tick > c + MAX_PENDING_AHEAD {
                continue;
            }
            if f.inputs.len() != slot_count {
                self.stats.bad_messages += 1;
                log::warn!(
                    "frame {} has {} inputs, expected {slot_count}",
                    f.tick,
                    f.inputs.len()
                );
                continue;
            }
            self.pending.entry(f.tick).or_insert(f);
        }
        self.apply_pending(now);
    }

    /// Ask for a `StateSync` when frames alone cannot (or should not) catch us up:
    /// - more than `MAX_FRAMES_PER_PACKET` behind with a gap (the server sends only the
    ///   newest frames then) or no progress for `STALL_SYNC`;
    /// - more than `CATCHUP_SYNC_TICKS` behind at all (a slow client would otherwise
    ///   spend every poll simulating the backlog and fall further behind).
    fn check_backlog(&mut self, now: Instant) {
        if self.frozen || !self.in_match {
            return;
        }
        let Some(c) = self.confirmed.as_ref().map(|w| w.tick()) else {
            return;
        };
        let behind = self.server_tick.saturating_sub(c);
        if behind <= MAX_FRAMES_PER_PACKET as u32 {
            return;
        }
        let gap = self
            .pending
            .first_key_value()
            .is_none_or(|(&first, _)| first > c + 1);
        if gap || behind > CATCHUP_SYNC_TICKS || now.duration_since(self.last_progress) > STALL_SYNC
        {
            self.request_sync(now, false);
        }
    }

    fn on_snap(&mut self, s: Snap) {
        log::debug!("clock snap {} -> {}", s.from, s.to);
        if s.to < s.from {
            self.history.truncate_after(s.to);
            self.sent_times.retain(|&(t, _)| t <= s.to);
            if let Some(ls) = self.last_sampled {
                self.last_sampled = Some(ls.min(s.to));
            }
        }
        self.pred_dirty = true;
    }

    fn apply_pending(&mut self, now: Instant) {
        if self.frozen {
            return;
        }
        let mut progressed = false;
        while self.apply_budget > 0 {
            let Some(conf) = self.confirmed.as_mut() else {
                return;
            };
            let next = conf.tick() + 1;
            let Some(f) = self.pending.remove(&next) else {
                break;
            };
            self.apply_budget -= 1;
            // Only the last frame of a batch needs the previous world (render
            // interpolation) and a checksum check: a divergence persists, so checking
            // the end of every batch still detects it, without hashing every tick of a
            // catch-up burst.
            let last = self.apply_budget == 0 || !self.pending.contains_key(&(next + 1));
            if last {
                self.confirmed_prev = Some(conf.clone());
            }
            let input = TickInput {
                inputs: f.inputs,
                commands: f.commands,
            };
            let mut events = Vec::new();
            conf.step(&input, &mut events);
            let ok = !last || f.checksum == 0 || conf.checksum() == f.checksum;
            progressed = true;
            self.detect_late(f.tick, &input.inputs);
            self.last_inputs = input.inputs;
            for e in events {
                self.on_confirmed_event(f.tick, e);
            }
            if !ok {
                log::warn!("checksum mismatch at tick {}", f.tick);
                self.stats.desyncs += 1;
                self.out.push(ClientEvent::Desync { tick: f.tick });
                self.frozen = true;
                self.request_sync(now, true);
                break;
            }
        }
        if progressed {
            self.last_progress = now;
            self.pred_dirty = true;
            let c = self.confirmed.as_ref().map_or(0, |w| w.tick());
            self.pending.retain(|&t, _| t > c);
            self.pred_bombs
                .retain(|b| b.tick + 2 * BOMB_MATCH_TICKS >= c);
            self.history.prune_before((self.input_ack + 1).min(c + 1));
        }
    }

    fn detect_late(&mut self, tick: u32, inputs: &[Input]) {
        let mut late = false;
        for &(li, slot) in &self.slots {
            if let (Some(mine), Some(&used)) =
                (self.history.local(tick, li), inputs.get(slot as usize))
                && mine != used
            {
                late = true;
            }
        }
        if late {
            self.stats.late_inputs += 1;
            if tick >= self.last_late_tick + 30 || self.last_late_tick == 0 {
                self.last_late_tick = tick;
                self.clock.on_late_input();
            }
        }
    }

    fn is_own_slot(&self, slot: PlayerId) -> bool {
        self.slots.iter().any(|&(_, s)| s == slot)
    }

    fn on_confirmed_event(&mut self, tick: u32, event: Event) {
        if let Event::BombPlaced { bomb, owner, x, y } = event
            && self.is_own_slot(owner)
        {
            if let Some(p) = self.pred_bombs.iter_mut().find(|p| {
                !p.confirmed
                    && p.owner == owner
                    && p.x == x
                    && p.y == y
                    && p.tick.abs_diff(tick) <= BOMB_MATCH_TICKS
            }) {
                p.confirmed = true;
                self.shown.push_back((tick, bomb));
                while self.shown.len() > SHOWN_RING {
                    self.shown.pop_front();
                }
            } else {
                // Not predicted (or mispredicted elsewhere): remember it so prediction does
                // not show it again.
                self.pred_bombs.push(PredBomb {
                    tick,
                    owner,
                    x,
                    y,
                    confirmed: true,
                });
            }
        }
        self.out.push(ClientEvent::Game(GameEvent {
            tick,
            event,
            predicted: false,
        }));
    }

    fn on_predicted_event(&mut self, tick: u32, event: Event) {
        let Event::BombPlaced { owner, x, y, .. } = event else {
            return;
        };
        if !self.is_own_slot(owner) {
            return;
        }
        let dup = self.pred_bombs.iter().any(|p| {
            p.owner == owner && p.x == x && p.y == y && p.tick.abs_diff(tick) <= BOMB_MATCH_TICKS
        });
        if dup {
            return;
        }
        self.pred_bombs.push(PredBomb {
            tick,
            owner,
            x,
            y,
            confirmed: false,
        });
        self.out.push(ClientEvent::Game(GameEvent {
            tick,
            event,
            predicted: true,
        }));
    }

    // ------------------------------------------------------------------ periodic

    fn housekeeping(&mut self, now: Instant) {
        if self.state != ConnState::Connected {
            return;
        }
        if let (Some(udp), Some(token)) = (&self.udp, self.udp_token)
            && now >= self.next_bind
        {
            let keepalive = self.bind_acked;
            if !keepalive || !self.has_slots() {
                udp.send(&UdpC2S::Bind { token });
            }
            self.next_bind = now
                + if keepalive {
                    BIND_KEEPALIVE
                } else {
                    BIND_INTERVAL
                };
        }
        if now >= self.next_ping {
            let t = self.now_us(now);
            self.send_tcp(C2S::Ping { client_time_us: t });
            self.next_ping = now + PING_INTERVAL;
        }
        if self.frozen {
            self.request_sync(now, false);
        }
    }

    fn local_count(&self) -> usize {
        let max_slot = self
            .slots
            .iter()
            .map(|&(li, _)| li as usize + 1)
            .max()
            .unwrap_or(0);
        self.players.len().max(max_slot).clamp(1, MAX_LOCAL_PLAYERS)
    }

    fn run_clock(&mut self, now: Instant) {
        if !self.in_match || self.confirmed.is_none() || !self.clock.running() {
            return;
        }
        self.clock.advance(now);
        let l = self.clock.tick();
        if !self.has_slots() {
            // Spectator: acknowledge frames once per local tick (empty input list).
            if self.last_ack_sent != Some(l) {
                self.last_ack_sent = Some(l);
                self.send_inputs(l, true);
            }
            return;
        }
        let start = match self.last_sampled {
            Some(s) => s + 1,
            None => l,
        };
        if l < start {
            return;
        }
        let n = self.local_count();
        let first = if l - start >= MAX_SAMPLES_PER_POLL {
            l
        } else {
            start
        };
        for t in first..=l {
            let v: Vec<Input> = self.latches[..n].iter_mut().map(|x| x.sample()).collect();
            self.history.push(t, v);
        }
        self.last_sampled = Some(l);
        if self.sent_times.back().is_none_or(|&(t, _)| t < l) {
            self.sent_times.push_back((l, now));
            if self.sent_times.len() > 256 {
                self.sent_times.pop_front();
            }
        }
        self.send_inputs(l, false);
    }

    fn send_inputs(&mut self, l: u32, ack_only: bool) {
        let (Some(udp), Some(token)) = (&self.udp, self.udp_token) else {
            return;
        };
        let frame_ack = self.confirmed.as_ref().map_or(0, |w| w.tick());
        if ack_only {
            udp.send(&UdpC2S::Input {
                token,
                frame_ack,
                first_tick: l,
                inputs: Vec::new(),
            });
            return;
        }
        let from = (self.input_ack + 1)
            .max((l + 1).saturating_sub(MAX_INPUT_REDUNDANCY as u32))
            .min(l);
        let (mut first_tick, mut inputs) = self.history.range(from, l);
        loop {
            let msg = UdpC2S::Input {
                token,
                frame_ack,
                first_tick,
                inputs,
            };
            let fits = codec::encode_udp(&msg).is_ok_and(|b| codec::fits_udp(&b));
            let UdpC2S::Input { inputs: back, .. } = msg else {
                unreachable!()
            };
            inputs = back;
            if fits || inputs.len() <= 1 {
                break;
            }
            inputs.remove(0);
            first_tick += 1;
        }
        if inputs.is_empty() {
            return;
        }
        udp.send(&UdpC2S::Input {
            token,
            frame_ack,
            first_tick,
            inputs,
        });
    }

    // ------------------------------------------------------------------ prediction

    fn predict_inputs(&self, tick: u32, slot_count: usize) -> Vec<Input> {
        let mut v: Vec<Input> = (0..slot_count)
            .map(|s| {
                self.last_inputs
                    .get(s)
                    .copied()
                    .unwrap_or_default()
                    .movement_only()
            })
            .collect();
        for &(li, slot) in &self.slots {
            if let (Some(i), Some(dst)) = (self.history.local(tick, li), v.get_mut(slot as usize)) {
                *dst = i;
            }
        }
        v
    }

    fn update_prediction(&mut self) {
        let Some(conf) = &self.confirmed else {
            self.predicted = None;
            self.predicted_prev = None;
            return;
        };
        let c = conf.tick();
        let l = if self.in_match && self.clock.running() {
            self.clock.tick()
        } else {
            c
        };
        let target = l.min(c + MAX_PREDICTION_TICKS).max(c);
        let stale = match &self.predicted {
            None => true,
            Some(p) => p.tick() > target || p.tick() < c,
        };
        if self.pred_dirty || stale {
            self.pred_dirty = false;
            self.predicted = Some(conf.clone());
            self.predicted_prev = self.confirmed_prev.clone();
        }
        let Some(mut p) = self.predicted.take() else {
            return;
        };
        let slot_count = p.slot_count();
        let mut events = Vec::new();
        // Bounded per poll; a deeper target is reached over the next polls.
        let stop = target.min(p.tick() + MAX_PREDICT_STEPS_PER_POLL);
        while p.tick() < stop {
            let t = p.tick() + 1;
            let input = TickInput {
                inputs: self.predict_inputs(t, slot_count),
                commands: Vec::new(),
            };
            if t == stop {
                self.predicted_prev = Some(p.clone());
            }
            events.clear();
            p.step(&input, &mut events);
            for e in events.drain(..) {
                self.on_predicted_event(t, e);
            }
        }
        self.predicted = Some(p);
    }
}
