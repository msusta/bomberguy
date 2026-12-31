//! Test harness: a fake sim and a fake server built only on bg-proto.
#![allow(dead_code)]

use bg_client_core::{ClientEvent, ConnectOptions, GenericClient, SimState};
use bg_proto::codec;
use bg_proto::netsim::{ImpairedSender, NetConditions};
use bg_proto::{
    C2S, Frame, LobbyPhase, LobbySettings, LobbyState, LocalPlayerInfo, PROTOCOL_VERSION,
    ReconnectToken, RejectReason, S2C, ServerInfo, UdpC2S, UdpS2C,
};
use bg_sim::{Event, Input, MapSpec, MatchConfig, Mode, PlayerId, PlayerSetup, Rules, TickInput};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Fake sim
// ---------------------------------------------------------------------------

/// Each slot has a 1-D position moved by LEFT/RIGHT; BOMB places a bomb at the position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FakeSim {
    pub tick: u32,
    pub pos: Vec<i32>,
    pub next_bomb: u32,
}

impl SimState for FakeSim {
    fn from_config(config: MatchConfig) -> anyhow::Result<Self> {
        Ok(FakeSim {
            tick: 0,
            pos: vec![100; config.slot_count as usize],
            next_bomb: 1,
        })
    }
    fn tick(&self) -> u32 {
        self.tick
    }
    fn slot_count(&self) -> usize {
        self.pos.len()
    }
    fn step(&mut self, input: &TickInput, events: &mut Vec<Event>) {
        self.tick += 1;
        for (s, p) in self.pos.iter_mut().enumerate() {
            let i = input.inputs.get(s).copied().unwrap_or_default();
            if i.has(Input::RIGHT) {
                *p += 1;
            }
            if i.has(Input::LEFT) {
                *p -= 1;
            }
            if i.has(Input::BOMB) {
                events.push(Event::BombPlaced {
                    bomb: self.next_bomb,
                    owner: s as PlayerId,
                    x: p.rem_euclid(256) as u8,
                    y: 0,
                });
                self.next_bomb += 1;
            }
        }
    }
    fn checksum(&self) -> u64 {
        let mut b = Vec::new();
        b.extend_from_slice(&self.tick.to_le_bytes());
        b.extend_from_slice(&self.next_bomb.to_le_bytes());
        for p in &self.pos {
            b.extend_from_slice(&p.to_le_bytes());
        }
        bg_sim::fnv1a64(&b)
    }
}

pub fn match_config(slot_count: u8) -> MatchConfig {
    MatchConfig {
        rules: Rules::default(),
        mode: Mode::FreeForAll,
        map: MapSpec::Auto,
        seed: 7,
        slot_count,
        players: (0..slot_count)
            .map(|s| {
                (
                    s,
                    PlayerSetup {
                        name: format!("p{s}"),
                        skin: 0,
                        color: s,
                        team: None,
                    },
                )
            })
            .collect(),
    }
}

// ---------------------------------------------------------------------------
// Fake server
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ServerOpts {
    pub reject: Option<RejectReason>,
    pub slot_count: u8,
    /// `(local index, slot)` for the playing client.
    pub client_slots: Vec<(u8, PlayerId)>,
    /// Constant input of every slot not controlled by the client.
    pub other_input: Input,
    /// Impairment for server -> client UDP.
    pub down: NetConditions,
    /// Send MatchStart to the first non-spectator client right after Welcome.
    pub start_on_connect: bool,
    /// Start ticking at server start (for spectator / late join tests).
    pub start_immediately: bool,
    pub corrupt_checksum_at: Option<u32>,
    /// Send only the newest MAX_FRAMES_PER_PACKET frames instead of the oldest.
    pub newest_only: bool,
    /// Server ticks during which no Frames are sent.
    pub blackout: Option<(u32, u32)>,
    /// Send this many garbage datagrams to the client per tick.
    pub garbage_per_tick: u32,
}

impl Default for ServerOpts {
    fn default() -> Self {
        ServerOpts {
            reject: None,
            slot_count: 4,
            client_slots: vec![(0, 1)],
            other_input: Input::NONE,
            down: NetConditions::default(),
            start_on_connect: true,
            start_immediately: false,
            corrupt_checksum_at: None,
            newest_only: false,
            blackout: None,
            garbage_per_tick: 0,
        }
    }
}

pub struct Shared<W = FakeSim> {
    pub hellos: Vec<C2S>,
    pub c2s: Vec<C2S>,
    pub connections: u32,
    pub started: bool,
    pub world: Option<W>,
    pub server_tick: u32,
    /// First copy of the client's inputs received per tick, and whether it was late.
    pub received: BTreeMap<u32, (Vec<Input>, bool)>,
    /// `(server tick, lead)` for every input packet.
    pub leads: Vec<(u32, i16)>,
    pub input_ack: u32,
    pub frame_ack: u32,
    pub frames: Vec<Frame>,
    pub checksums: BTreeMap<u32, u64>,
    pub events: Vec<(u32, Event)>,
    pub state_sync_requests: u32,
    pub ack_only_packets: u32,
    pub client_udp: Option<SocketAddr>,
    /// Connections whose read side reached EOF/error (the client closed the socket).
    pub tcp_closed: u32,
    tcp: Option<TcpStream>,
}

pub struct FakeServer<W: ServerSim = FakeSim> {
    pub addr: SocketAddr,
    shared: Arc<Mutex<Shared<W>>>,
    stop: Arc<AtomicBool>,
}

/// What the fake server needs from a sim (FakeSim or the real World).
pub trait ServerSim: SimState + Serialize + Send {}
impl<T: SimState + Serialize + Send> ServerSim for T {}

impl<W> Default for Shared<W> {
    fn default() -> Self {
        Shared {
            hellos: vec![],
            c2s: vec![],
            connections: 0,
            started: false,
            world: None,
            server_tick: 0,
            received: BTreeMap::new(),
            leads: vec![],
            input_ack: 0,
            frame_ack: 0,
            frames: vec![],
            checksums: BTreeMap::new(),
            events: vec![],
            state_sync_requests: 0,
            ack_only_packets: 0,
            client_udp: None,
            tcp_closed: 0,
            tcp: None,
        }
    }
}

pub const RECONNECT: ReconnectToken = ReconnectToken(77);

fn info(port: u16) -> ServerInfo {
    ServerInfo {
        protocol: PROTOCOL_VERSION,
        build: bg_proto::BUILD_ID.into(),
        name: "fake".into(),
        players: 1,
        max_players: 20,
        in_match: false,
        game_port: port,
        http_port: 47802,
    }
}

fn lobby() -> LobbyState {
    LobbyState {
        server_name: "fake".into(),
        settings: LobbySettings::default(),
        clients: vec![],
        bots: vec![],
        phase: LobbyPhase::Lobby,
        maps: vec![],
    }
}

fn state_sync<W: ServerSim>(sh: &Shared<W>, slots: Vec<(u8, PlayerId)>) -> S2C {
    let w = sh.world.clone().expect("world");
    S2C::StateSync {
        tick: w.tick(),
        world_lz4: codec::compress(&w).unwrap(),
        your_slots: slots,
    }
}

impl FakeServer<FakeSim> {
    pub fn start(opts: ServerOpts) -> FakeServer<FakeSim> {
        FakeServer::start_with(opts)
    }
}

impl<W: ServerSim> FakeServer<W> {
    pub fn start_with(opts: ServerOpts) -> FakeServer<W> {
        let (listener, udp) = (0..50)
            .find_map(|_| {
                let l = TcpListener::bind("127.0.0.1:0").ok()?;
                let port = l.local_addr().ok()?.port();
                let u = UdpSocket::bind(("127.0.0.1", port)).ok()?;
                Some((l, u))
            })
            .expect("bind tcp+udp on one port");
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Shared::<W>::default()));
        let stop = Arc::new(AtomicBool::new(false));
        if opts.start_immediately {
            let mut sh = shared.lock().unwrap();
            sh.started = true;
            sh.world = Some(W::from_config(match_config(opts.slot_count)).unwrap());
        }
        {
            let (sh, st, o) = (shared.clone(), stop.clone(), opts.clone());
            std::thread::spawn(move || accept_loop(listener, sh, st, o));
        }
        {
            let (sh, st, o) = (shared.clone(), stop.clone(), opts);
            std::thread::spawn(move || game_loop(udp, sh, st, o));
        }
        FakeServer { addr, shared, stop }
    }

    pub fn shared(&self) -> MutexGuard<'_, Shared<W>> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop the current TCP connection (simulates a cable pull / server-side drop).
    pub fn kill_tcp(&self) {
        if let Some(s) = self.shared().tcp.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

impl<W: ServerSim> Drop for FakeServer<W> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.kill_tcp();
    }
}

fn accept_loop<W: ServerSim>(
    l: TcpListener,
    sh: Arc<Mutex<Shared<W>>>,
    stop: Arc<AtomicBool>,
    opts: ServerOpts,
) {
    l.set_nonblocking(true).unwrap();
    while !stop.load(Ordering::Relaxed) {
        match l.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).unwrap();
                let (sh, o, port) = (sh.clone(), opts.clone(), l.local_addr().unwrap().port());
                std::thread::spawn(move || handle_conn(s, sh, o, port));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn handle_conn<W: ServerSim>(
    mut s: TcpStream,
    sh: Arc<Mutex<Shared<W>>>,
    opts: ServerOpts,
    port: u16,
) {
    let _ = s.set_nodelay(true);
    let Ok(hello) = codec::read_frame::<_, C2S>(&mut s) else {
        return;
    };
    let spectator = matches!(
        hello,
        C2S::Hello {
            spectator: true,
            ..
        }
    );
    let id = {
        let mut g = sh.lock().unwrap();
        g.hellos.push(hello);
        g.connections += 1;
        g.connections
    };
    let mut w = s.try_clone().unwrap();
    if let Some(reason) = opts.reject {
        let _ = codec::write_frame(
            &mut w,
            &S2C::Reject {
                reason,
                message: "nope".into(),
                server_protocol: PROTOCOL_VERSION + 1,
                server_build: "other".into(),
                download_url: Some("http://127.0.0.1:47802/".into()),
            },
        );
        let _ = w.shutdown(Shutdown::Both);
        return;
    }
    let welcome = S2C::Welcome {
        client_id: id,
        udp_token: 1000 + id as u64,
        reconnect: RECONNECT,
        is_host: id == 1,
        info: info(port),
    };
    codec::write_frame(&mut w, &welcome).unwrap();
    codec::write_frame(&mut w, &S2C::Lobby(lobby())).unwrap();
    {
        let mut g = sh.lock().unwrap();
        g.tcp = Some(s.try_clone().unwrap());
        let slots = if spectator {
            vec![]
        } else {
            opts.client_slots.clone()
        };
        if !g.started && opts.start_on_connect && !spectator {
            g.world = Some(W::from_config(match_config(opts.slot_count)).unwrap());
            g.started = true;
            let _ = codec::write_frame(
                &mut w,
                &S2C::MatchStart {
                    config: match_config(opts.slot_count),
                    your_slots: slots,
                },
            );
        } else if g.started && spectator {
            let msg = state_sync(&g, slots);
            let _ = codec::write_frame(&mut w, &msg);
        }
    }
    while let Ok(msg) = codec::read_frame::<_, C2S>(&mut s) {
        let mut g = sh.lock().unwrap();
        g.c2s.push(msg.clone());
        match msg {
            C2S::Ping { client_time_us } => {
                let _ = codec::write_frame(&mut w, &S2C::Pong { client_time_us });
            }
            C2S::RequestStateSync => {
                g.state_sync_requests += 1;
                let slots = if spectator {
                    vec![]
                } else {
                    opts.client_slots.clone()
                };
                let m = state_sync(&g, slots);
                let _ = codec::write_frame(&mut w, &m);
            }
            _ => {}
        }
    }
    sh.lock().unwrap().tcp_closed += 1;
    // Like the real server: close our side once the client is gone.
    let _ = s.shutdown(Shutdown::Both);
}

fn game_loop<W: ServerSim>(
    udp: UdpSocket,
    sh: Arc<Mutex<Shared<W>>>,
    stop: Arc<AtomicBool>,
    opts: ServerOpts,
) {
    udp.set_nonblocking(true).unwrap();
    let udp = Arc::new(udp);
    let sender = ImpairedSender::new(udp.clone(), opts.down);
    let tick_len = Duration::from_micros(1_000_000 / 60);
    let mut next = Instant::now();
    let mut last_applied = vec![Input::NONE; opts.slot_count as usize];
    let mut buf = vec![0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
        next += tick_len;
        let mut g = sh.lock().unwrap();
        // Receive.
        while let Ok((n, from)) = udp.recv_from(&mut buf) {
            let Ok(msg) = codec::decode_udp::<UdpC2S>(&buf[..n]) else {
                continue;
            };
            g.client_udp = Some(from);
            match msg {
                UdpC2S::Bind { .. } => {
                    let _ = sender.send_to(&codec::encode_udp(&UdpS2C::BindAck).unwrap(), from);
                }
                UdpC2S::Input {
                    frame_ack,
                    first_tick,
                    inputs,
                    ..
                } => {
                    g.frame_ack = g.frame_ack.max(frame_ack);
                    if inputs.is_empty() {
                        g.ack_only_packets += 1;
                        continue;
                    }
                    let s = g.server_tick;
                    for (i, v) in inputs.iter().enumerate() {
                        let t = first_tick + i as u32;
                        g.received.entry(t).or_insert((v.clone(), t <= s));
                    }
                    let newest = first_tick + inputs.len() as u32 - 1;
                    g.leads.push((s, (newest as i64 - s as i64) as i16));
                    g.input_ack = g.input_ack.max(newest);
                }
            }
        }
        if !g.started || g.world.is_none() {
            continue;
        }
        // Step.
        let t = g.server_tick + 1;
        let mut inputs = vec![opts.other_input; opts.slot_count as usize];
        for &(li, slot) in &opts.client_slots {
            let v = g
                .received
                .get(&t)
                .filter(|(_, late)| !late)
                .and_then(|(v, _)| v.get(li as usize).copied())
                .unwrap_or(last_applied[slot as usize].movement_only());
            inputs[slot as usize] = v;
        }
        last_applied = inputs.clone();
        let mut events = Vec::new();
        let w = g.world.as_mut().unwrap();
        w.step(
            &TickInput {
                inputs: inputs.clone(),
                commands: vec![],
            },
            &mut events,
        );
        let mut checksum = w.checksum();
        g.checksums.insert(t, checksum);
        if opts.corrupt_checksum_at == Some(t) {
            checksum ^= 1;
        }
        g.events.extend(events.into_iter().map(|e| (t, e)));
        g.frames.push(Frame {
            tick: t,
            inputs,
            commands: vec![],
            checksum,
        });
        g.server_tick = t;
        // Send.
        let Some(to) = g.client_udp else { continue };
        for _ in 0..opts.garbage_per_tick {
            let _ = udp.send_to(b"BG\xff\xff\xff\xff\xff", to);
            let _ = udp.send_to(b"xx", to);
        }
        if opts.blackout.is_some_and(|(a, b)| (a..=b).contains(&t)) {
            continue;
        }
        let ack = g.frame_ack;
        let after: Vec<Frame> = g.frames[ack as usize..].to_vec();
        let max = bg_proto::MAX_FRAMES_PER_PACKET;
        let frames = if opts.newest_only {
            after[after.len().saturating_sub(max)..].to_vec()
        } else {
            after.into_iter().take(max).collect()
        };
        let lead = g.leads.last().map_or(0, |l| l.1);
        let msg = UdpS2C::Frames {
            server_tick: t,
            input_ack: g.input_ack,
            lead,
            frames,
        };
        let _ = sender.send_to(&codec::encode_udp(&msg).unwrap(), to);
    }
}

// ---------------------------------------------------------------------------
// Client helpers
// ---------------------------------------------------------------------------

pub fn player(name: &str) -> LocalPlayerInfo {
    LocalPlayerInfo {
        name: name.into(),
        skin: 0,
        color: 0,
        team: None,
    }
}

pub fn opts(addr: SocketAddr) -> ConnectOptions {
    ConnectOptions {
        addr,
        players: vec![player("me")],
        admin_password: None,
        spectator: false,
        reconnect: None,
        netsim: NetConditions::default(),
        auto_reconnect: false,
    }
}

pub type TestClient = GenericClient<FakeSim>;
pub type WorldClient = GenericClient<bg_sim::World>;

/// Poll every ~5 ms for `dur`, calling `f` after each poll. Returns all events.
pub fn pump<W: SimState>(
    c: &mut GenericClient<W>,
    dur: Duration,
    mut f: impl FnMut(&mut GenericClient<W>, &[ClientEvent]),
) -> Vec<ClientEvent> {
    let end = Instant::now() + dur;
    let mut all = Vec::new();
    while Instant::now() < end {
        let ev = c.poll(Instant::now());
        f(c, &ev);
        all.extend(ev);
        std::thread::sleep(Duration::from_millis(5));
    }
    all
}

/// Poll until `pred` holds for an event or `timeout` passes.
pub fn wait_for<W: SimState>(
    c: &mut GenericClient<W>,
    timeout: Duration,
    mut pred: impl FnMut(&ClientEvent) -> bool,
) -> Option<ClientEvent> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        for e in c.poll(Instant::now()) {
            if pred(&e) {
                return Some(e);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

pub fn confirmed_events(ev: &[ClientEvent]) -> Vec<(u32, Event)> {
    ev.iter()
        .filter_map(|e| match e {
            ClientEvent::Game(g) if !g.predicted => Some((g.tick, g.event.clone())),
            _ => None,
        })
        .collect()
}
