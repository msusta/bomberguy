//! Command line flags.

use bg_proto::netsim::NetConditions;
use clap::Parser;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;

#[derive(Debug, Parser, Clone, Default)]
#[command(name = "bomberguy", version, about = "Bomberguy LAN party game")]
pub struct Cli {
    /// Connect directly to a server (`ip:port` or `host:port`; port defaults to 47801).
    #[arg(long, value_name = "ADDR", value_parser = parse_addr)]
    pub connect: Option<SocketAddr>,
    /// Player name (overrides the saved one for this session).
    #[arg(long)]
    pub name: Option<String>,
    /// Join as spectator (projector mode).
    #[arg(long)]
    pub spectate: bool,
    /// Host a LAN game immediately.
    #[arg(long, conflicts_with = "connect")]
    pub host: bool,
    /// Start an offline practice game with bots immediately.
    #[arg(long, conflicts_with_all = ["connect", "host"])]
    pub practice: bool,
    #[arg(long, conflicts_with = "fullscreen")]
    pub windowed: bool,
    #[arg(long)]
    pub fullscreen: bool,
    /// Impair our UDP traffic: "latency_ms,jitter_ms,loss_pct,dup_pct", e.g. "20,10,5,1".
    #[arg(long, value_name = "SPEC", value_parser = parse_netsim)]
    pub netsim: Option<NetConditions>,
    /// Write placeholder sprites/sounds and a manifest into DIR, then exit.
    #[arg(long, value_name = "DIR")]
    pub generate_placeholders: Option<PathBuf>,
    /// Assets directory (default: next to the executable, else ./assets).
    #[arg(long, value_name = "DIR")]
    pub assets: Option<PathBuf>,
}

pub fn parse_addr(s: &str) -> Result<SocketAddr, String> {
    let s = s.trim();
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Ok(a);
    }
    if let Ok(ip) = s.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, bg_proto::GAME_PORT));
    }
    let with_port = if s.contains(':') {
        s.to_string()
    } else {
        format!("{s}:{}", bg_proto::GAME_PORT)
    };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("{s}: {e}"))?
        .find(|a| a.is_ipv4())
        .ok_or_else(|| format!("{s}: no IPv4 address"))
}

fn parse_netsim(s: &str) -> Result<NetConditions, String> {
    NetConditions::parse(s).ok_or_else(|| "expected \"latency,jitter,loss,dup\"".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses_flags() {
        let c = Cli::try_parse_from([
            "bomberguy",
            "--connect",
            "192.168.1.10:5000",
            "--name",
            "Ann",
            "--spectate",
            "--fullscreen",
            "--netsim",
            "20,10,5,1",
        ])
        .unwrap();
        assert_eq!(c.connect, Some("192.168.1.10:5000".parse().unwrap()));
        assert_eq!(c.name.as_deref(), Some("Ann"));
        assert!(c.spectate && c.fullscreen && !c.windowed);
        let n = c.netsim.unwrap();
        assert_eq!(n.latency, Duration::from_millis(20));
        assert!((n.loss - 0.05).abs() < 1e-9);
        assert!(Cli::try_parse_from(["bomberguy", "--host", "--connect", "1.2.3.4"]).is_err());
        assert!(Cli::try_parse_from(["bomberguy", "--netsim", "1,2"]).is_err());
        assert!(Cli::try_parse_from(["bomberguy", "--windowed", "--fullscreen"]).is_err());
        let g = Cli::try_parse_from(["bomberguy", "--generate-placeholders", "out"]).unwrap();
        assert_eq!(g.generate_placeholders, Some(PathBuf::from("out")));
    }

    #[test]
    fn addr_forms() {
        assert_eq!(
            parse_addr("10.0.0.2").unwrap(),
            "10.0.0.2:47801".parse().unwrap()
        );
        assert_eq!(
            parse_addr(" 10.0.0.2:1 ").unwrap(),
            "10.0.0.2:1".parse().unwrap()
        );
        assert_eq!(parse_addr("localhost").unwrap().port(), 47801);
        assert!(parse_addr("").is_err());
        assert!(parse_addr("10.0.0.2:99999").is_err());
    }
}
