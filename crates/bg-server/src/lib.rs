//! Bomberguy server library. Used by the `bomberguy-server` binary and embedded in the client.
//! See docs/ARCHITECTURE.md §5 and §7. Owned by the server agent; the public API below is frozen.
#![forbid(unsafe_code)]

use bg_proto::netsim::NetConditions;
use bg_sim::Rules;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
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

/// Running server. Dropping it shuts the server down.
pub struct ServerHandle {
    /// Actual bound TCP/UDP game address.
    pub game_addr: SocketAddr,
    pub http_addr: Option<SocketAddr>,
}

impl ServerHandle {
    /// Stop all threads and close sockets. Idempotent; also called on drop.
    pub fn shutdown(&mut self) {
        todo!("server agent")
    }
    pub fn is_running(&self) -> bool {
        todo!("server agent")
    }
}

/// Bind sockets, spawn threads, return immediately.
pub fn start(config: ServerConfig) -> anyhow::Result<ServerHandle> {
    let _ = config;
    todo!("server agent")
}
