//! Minimal raw protocol client for integration tests (built on bg-proto only).
#![allow(dead_code)]

use bg_proto::codec::{decode_udp, encode_udp, read_frame, write_frame};
use bg_proto::netsim::{ImpairedSender, NetConditions};
use bg_proto::{C2S, LocalPlayerInfo, ReconnectToken, S2C, UdpC2S, UdpS2C};
use bg_server::{ServerConfig, ServerHandle};
use crossbeam_channel::{Receiver, RecvTimeoutError};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const T: Duration = Duration::from_secs(5);

pub fn test_config() -> ServerConfig {
    let _ = env_logger::builder().is_test(true).try_init();
    ServerConfig {
        name: "test".into(),
        bind: Ipv4Addr::LOCALHOST.into(),
        game_port: 0,
        discovery_port: None,
        http_port: None,
        reconnect_grace: Duration::from_millis(500),
        ..Default::default()
    }
}

pub fn start(config: ServerConfig) -> ServerHandle {
    bg_server::start(config).expect("server starts")
}

pub fn player(name: &str) -> LocalPlayerInfo {
    LocalPlayerInfo {
        name: name.into(),
        skin: 0,
        color: 0,
        team: None,
    }
}

pub fn hello(players: Vec<LocalPlayerInfo>) -> C2S {
    C2S::Hello {
        protocol: bg_proto::PROTOCOL_VERSION,
        build: bg_proto::BUILD_ID.to_string(),
        players,
        reconnect: None,
        admin_password: None,
        spectator: false,
    }
}

pub struct TestClient {
    pub tcp: TcpStream,
    pub rx: Receiver<S2C>,
    pub udp: UdpSocket,
    udp_send: ImpairedSender,
    pub server: SocketAddr,
    pub client_id: u32,
    pub udp_token: u64,
    pub reconnect: ReconnectToken,
    pub is_host: bool,
    /// Messages skipped by `wait_for`, for later inspection.
    pub seen: Vec<S2C>,
}

/// Open TCP and spawn a reader thread; no handshake.
pub fn raw_connect(server: SocketAddr) -> (TcpStream, Receiver<S2C>) {
    let tcp = TcpStream::connect(server).expect("connect");
    tcp.set_nodelay(true).unwrap();
    let mut r = tcp.try_clone().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        while let Ok(m) = read_frame::<_, S2C>(&mut r) {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    (tcp, rx)
}

impl TestClient {
    pub fn connect(server: SocketAddr, name: &str) -> TestClient {
        Self::connect_with(server, hello(vec![player(name)]), NetConditions::default())
    }

    pub fn connect_with(server: SocketAddr, hello: C2S, net: NetConditions) -> TestClient {
        Self::try_connect_with(server, hello, net).expect("welcome")
    }

    /// Ok(client) on Welcome, Err(first message) otherwise.
    #[allow(clippy::result_large_err)]
    pub fn try_connect_with(
        server: SocketAddr,
        hello: C2S,
        net: NetConditions,
    ) -> Result<TestClient, Option<S2C>> {
        let (mut tcp, rx) = raw_connect(server);
        write_frame(&mut tcp, &hello).unwrap();
        let first = rx.recv_timeout(T).ok();
        let Some(S2C::Welcome {
            client_id,
            udp_token,
            reconnect,
            is_host,
            ..
        }) = first
        else {
            return Err(first);
        };
        let udp = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
        udp.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let udp_send = ImpairedSender::new(udp.clone(), net);
        let udp = udp.try_clone().unwrap();
        Ok(TestClient {
            tcp,
            rx,
            udp,
            udp_send,
            server,
            client_id,
            udp_token,
            reconnect,
            is_host,
            seen: Vec::new(),
        })
    }

    pub fn send(&mut self, msg: &C2S) {
        write_frame(&mut self.tcp, msg).unwrap();
    }

    pub fn recv(&self, timeout: Duration) -> Option<S2C> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Wait for a message matching `f`, keeping the others in `seen`.
    pub fn wait_for(&mut self, timeout: Duration, f: impl Fn(&S2C) -> bool) -> Option<S2C> {
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(m) if f(&m) => return Some(m),
                Ok(m) => self.seen.push(m),
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return None;
                }
            }
        }
    }

    /// True if the server closed the TCP connection within `timeout`.
    pub fn wait_closed(&mut self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(m) => self.seen.push(m),
                Err(RecvTimeoutError::Disconnected) => return true,
                Err(RecvTimeoutError::Timeout) => return false,
            }
        }
    }

    pub fn udp_send(&self, msg: &UdpC2S) {
        let b = encode_udp(msg).unwrap();
        self.udp_send.send_to(&b, self.server).unwrap();
    }

    pub fn bind_udp(&self) {
        for _ in 0..50 {
            self.udp_send(&UdpC2S::Bind {
                token: self.udp_token,
            });
            if let Some(UdpS2C::BindAck) = self.udp_recv() {
                return;
            }
        }
        panic!("no BindAck");
    }

    /// One datagram or None after the socket timeout (50 ms).
    pub fn udp_recv(&self) -> Option<UdpS2C> {
        let mut buf = [0u8; 2048];
        let (n, _) = self.udp.recv_from(&mut buf).ok()?;
        decode_udp(&buf[..n]).ok()
    }

    pub fn send_inputs(&self, frame_ack: u32, first_tick: u32, inputs: Vec<Vec<bg_sim::Input>>) {
        self.udp_send(&UdpC2S::Input {
            token: self.udp_token,
            frame_ack,
            first_tick,
            inputs,
        });
    }

    /// Receive Frames packets until `f` returns true or timeout.
    pub fn frames_until(
        &self,
        timeout: Duration,
        mut f: impl FnMut(u32, u32, i16, &[bg_proto::Frame]) -> bool,
    ) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if let Some(UdpS2C::Frames {
                server_tick,
                input_ack,
                lead,
                frames,
            }) = self.udp_recv()
                && f(server_tick, input_ack, lead, &frames)
            {
                return true;
            }
        }
        false
    }
}

pub fn lobby(
    c: &mut TestClient,
    f: impl Fn(&bg_proto::LobbyState) -> bool,
) -> Option<bg_proto::LobbyState> {
    match c.wait_for(T, |m| matches!(m, S2C::Lobby(l) if f(l))) {
        Some(S2C::Lobby(l)) => Some(l),
        _ => None,
    }
}

impl Drop for TestClient {
    fn drop(&mut self) {
        // The reader thread holds a clone of the stream; shut down explicitly.
        let _ = self.tcp.shutdown(std::net::Shutdown::Both);
    }
}

/// Tracks received frames per tick and the highest contiguous tick.
#[derive(Default)]
pub struct Collector {
    pub frames: std::collections::BTreeMap<u32, bg_proto::Frame>,
    pub contiguous: u32,
    pub server_tick: u32,
    pub input_ack: u32,
    pub lead: i16,
    pub packets: u32,
}

impl Collector {
    pub fn absorb(
        &mut self,
        server_tick: u32,
        input_ack: u32,
        lead: i16,
        frames: &[bg_proto::Frame],
    ) {
        self.packets += 1;
        self.server_tick = self.server_tick.max(server_tick);
        self.input_ack = input_ack;
        self.lead = lead;
        for f in frames {
            self.frames.entry(f.tick).or_insert_with(|| f.clone());
        }
        while self.frames.contains_key(&(self.contiguous + 1)) {
            self.contiguous += 1;
        }
    }

    /// Receive and ack (empty inputs) until `done` or timeout.
    pub fn pump(
        &mut self,
        c: &TestClient,
        timeout: Duration,
        mut done: impl FnMut(&Collector) -> bool,
    ) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if let Some(UdpS2C::Frames {
                server_tick,
                input_ack,
                lead,
                frames,
            }) = c.udp_recv()
            {
                self.absorb(server_tick, input_ack, lead, &frames);
                c.send_inputs(self.contiguous, 0, vec![]);
            }
            if done(self) {
                return true;
            }
        }
        false
    }
}

/// Start a server and a 2-player match. Both clients are UDP-bound before the start.
pub fn two_player_match(
    config: ServerConfig,
) -> (
    ServerHandle,
    TestClient,
    TestClient,
    bg_sim::MatchConfig,
    u8,
    u8,
) {
    let server = start(config);
    let mut a = TestClient::connect(server.game_addr, "alice");
    let mut b = TestClient::connect(server.game_addr, "bob");
    a.bind_udp();
    b.bind_udp();
    a.send(&C2S::StartMatch);
    let Some(S2C::MatchStart { config, your_slots }) =
        a.wait_for(T, |m| matches!(m, S2C::MatchStart { .. }))
    else {
        panic!("no MatchStart for a: {:?}", a.seen)
    };
    let Some(S2C::MatchStart {
        your_slots: b_slots,
        ..
    }) = b.wait_for(T, |m| matches!(m, S2C::MatchStart { .. }))
    else {
        panic!("no MatchStart for b")
    };
    assert_eq!(your_slots.len(), 1);
    assert_eq!(b_slots.len(), 1);
    (server, a, b, config, your_slots[0].1, b_slots[0].1)
}
