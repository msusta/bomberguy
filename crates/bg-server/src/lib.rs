//! Bomberguy server library. Used by the `bomberguy-server` binary and embedded in the client.
//! See docs/ARCHITECTURE.md §5 and §7. Owned by the server agent; the public API below is frozen.
#![forbid(unsafe_code)]

mod bots;
mod discovery;
mod frames;
mod game;
mod http;
mod net;
mod replays;
mod stats;
mod util;

use bg_proto::netsim::NetConditions;
use bg_proto::{ScoreEntry, ServerInfo};
use bg_sim::Rules;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub name: String,
    pub bind: IpAddr,
    /// TCP control + UDP game. 0 = pick a free port (tests, embedded).
    pub game_port: u16,
    /// UDP discovery responder. `None` = disabled.
    pub discovery_port: Option<u16>,
    /// HTTP downloads/scoreboard. `None` = disabled. Some(0) = free port.
    pub http_port: Option<u16>,
    /// Files served under /download/ (client builds).
    pub dist_dir: Option<PathBuf>,
    /// Clients presenting this become host. The embedded server uses a random one.
    pub admin_password: Option<String>,
    /// Default rules for the lobby (host can edit).
    pub rules: Rules,
    /// Directory of `*.txt` maps.
    pub maps_dir: Option<PathBuf>,
    /// Write replays here. `None` = off.
    pub replays_dir: Option<PathBuf>,
    /// Persistent scoreboard JSON. `None` = in-memory only.
    pub stats_path: Option<PathBuf>,
    /// Impair outgoing UDP (testing).
    pub netsim: NetConditions,
    pub reconnect_grace: Duration,
    /// Bots added to the lobby at startup.
    pub initial_bots: u8,
    /// Start a match automatically when the lobby has this many ready players (0 = off).
    pub autostart_players: u8,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            name: "Bomberguy server".into(),
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            game_port: bg_proto::GAME_PORT,
            discovery_port: Some(bg_proto::DISCOVERY_PORT),
            http_port: Some(bg_proto::HTTP_PORT),
            dist_dir: None,
            admin_password: None,
            rules: Rules::default(),
            maps_dir: None,
            replays_dir: None,
            stats_path: None,
            netsim: NetConditions::default(),
            reconnect_grace: Duration::from_secs(30),
            initial_bots: 0,
            autostart_players: 0,
        }
    }
}

/// Snapshot published by the game thread for the discovery and HTTP threads.
pub(crate) struct Published {
    info: RwLock<ServerInfo>,
    scoreboard: RwLock<Vec<ScoreEntry>>,
}

impl Published {
    pub(crate) fn info(&self) -> ServerInfo {
        self.info.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(crate) fn set_info(&self, info: ServerInfo) {
        *self.info.write().unwrap_or_else(|e| e.into_inner()) = info;
    }
    pub(crate) fn scoreboard(&self) -> Vec<ScoreEntry> {
        self.scoreboard
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub(crate) fn set_scoreboard(&self, s: Vec<ScoreEntry>) {
        *self.scoreboard.write().unwrap_or_else(|e| e.into_inner()) = s;
    }
}

/// Running server. Dropping it shuts the server down.
pub struct ServerHandle {
    /// Actual bound TCP/UDP game address.
    pub game_addr: SocketAddr,
    pub http_addr: Option<SocketAddr>,
    /// Actual bound discovery address, if the responder is enabled.
    pub discovery_addr: Option<SocketAddr>,
    stop: Arc<AtomicBool>,
    game: Option<JoinHandle<()>>,
    threads: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    /// Stop all threads and close sockets. Idempotent; also called on drop.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(g) = self.game.take() {
            let _ = g.join();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::SeqCst) && self.game.as_ref().is_some_and(|g| !g.is_finished())
    }

    /// Game addresses other machines on the LAN can connect to: every non-loopback
    /// IPv4 interface address (private ranges first) with the game port. If the server
    /// is bound to one specific address, only that one. Empty if there is no network
    /// interface (only loopback), or the server is bound to loopback.
    pub fn lan_addrs(&self) -> Vec<SocketAddr> {
        let port = self.game_addr.port();
        match self.game_addr.ip() {
            ip if ip.is_loopback() => Vec::new(),
            ip if !ip.is_unspecified() => vec![self.game_addr],
            _ => bg_proto::lan::lan_ipv4()
                .into_iter()
                .map(|a| SocketAddr::new(IpAddr::V4(a.ip), port))
                .collect(),
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Bind TCP and UDP on the same port. Port 0 picks a port free for both.
fn bind_game(bind: IpAddr, port: u16) -> anyhow::Result<(TcpListener, UdpSocket)> {
    if port != 0 {
        let tcp = TcpListener::bind((bind, port))?;
        let udp = UdpSocket::bind((bind, port))?;
        return Ok((tcp, udp));
    }
    let mut last_err = None;
    for _ in 0..20 {
        let tcp = TcpListener::bind((bind, 0))?;
        let p = tcp.local_addr()?.port();
        match UdpSocket::bind((bind, p)) {
            Ok(udp) => return Ok((tcp, udp)),
            Err(e) => last_err = Some(e),
        }
    }
    Err(anyhow::anyhow!(
        "no port free for both TCP and UDP: {:?}",
        last_err
    ))
}

/// Bind sockets, spawn threads, return immediately.
pub fn start(config: ServerConfig) -> anyhow::Result<ServerHandle> {
    config
        .rules
        .validate()
        .map_err(|e| anyhow::anyhow!("server rules: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));

    let (tcp, udp) = bind_game(config.bind, config.game_port)?;
    let game_addr = tcp.local_addr()?;
    let udp = Arc::new(udp);

    let discovery = match config.discovery_port {
        Some(p) => {
            let any = match config.bind {
                IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            };
            Some(UdpSocket::bind((any, p))?)
        }
        None => None,
    };
    let discovery_addr = discovery.as_ref().map(|s| s.local_addr()).transpose()?;

    let http = match config.http_port {
        Some(p) => Some(
            tiny_http::Server::http(SocketAddr::new(config.bind, p))
                .map_err(|e| anyhow::anyhow!("http bind: {e}"))?,
        ),
        None => None,
    };
    let http_addr = http.as_ref().and_then(|s| s.server_addr().to_ip());

    let published = Arc::new(Published {
        info: RwLock::new(ServerInfo {
            protocol: bg_proto::PROTOCOL_VERSION,
            build: bg_proto::BUILD_ID.to_string(),
            name: config.name.clone(),
            players: 0,
            max_players: config.rules.max_players,
            in_match: false,
            game_port: game_addr.port(),
            http_port: http_addr.map(|a| a.port()).unwrap_or(0),
        }),
        scoreboard: RwLock::new(Vec::new()),
    });

    let (ctrl_tx, ctrl_rx) = crossbeam_channel::unbounded();
    let (udp_tx, udp_rx) = crossbeam_channel::bounded(4096);

    // Threads are collected in the handle so an early error shuts down what already runs.
    let mut handle = ServerHandle {
        game_addr,
        http_addr,
        discovery_addr,
        stop: stop.clone(),
        game: None,
        threads: Vec::new(),
    };
    handle
        .threads
        .push(net::spawn_acceptor(tcp, ctrl_tx, stop.clone())?);
    handle
        .threads
        .push(net::spawn_udp_receiver(udp.clone(), udp_tx, stop.clone())?);
    if let Some(s) = discovery {
        handle
            .threads
            .push(discovery::spawn(s, published.clone(), stop.clone())?);
    }
    if let Some(h) = http {
        handle.threads.push(http::spawn(
            h,
            config.dist_dir.clone(),
            published.clone(),
            stop.clone(),
        )?);
    }

    let game_ctx = game::GameInit {
        config,
        game_addr,
        http_port: http_addr.map(|a| a.port()),
        udp,
        ctrl_rx,
        udp_rx,
        published,
        stop: stop.clone(),
    };
    handle.game = Some(
        std::thread::Builder::new()
            .name("bg-game".into())
            .spawn(move || game::run(game_ctx))?,
    );

    log::info!(
        "server listening on {game_addr} (http {:?}, discovery {:?})",
        http_addr,
        discovery_addr
    );
    Ok(handle)
}
