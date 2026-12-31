//! `bomberguy-server`: dedicated LAN server.

use anyhow::Context;
use bg_proto::netsim::NetConditions;
use bg_server::ServerConfig;
use bg_sim::Rules;
use clap::Parser;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "bomberguy-server",
    version,
    about = "Bomberguy LAN game server"
)]
struct Args {
    /// Server name shown in the server browser.
    #[arg(long, default_value = "Bomberguy server")]
    name: String,
    /// Address to bind game and HTTP sockets to.
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// TCP control + UDP game port.
    #[arg(long, default_value_t = bg_proto::GAME_PORT)]
    port: u16,
    #[arg(long, default_value_t = bg_proto::DISCOVERY_PORT)]
    discovery_port: u16,
    #[arg(long, default_value_t = bg_proto::HTTP_PORT)]
    http_port: u16,
    /// Disable the LAN discovery responder.
    #[arg(long)]
    no_discovery: bool,
    /// Disable the HTTP server (downloads, scoreboard).
    #[arg(long)]
    no_http: bool,
    /// Directory with client builds served under /download/.
    #[arg(long)]
    dist_dir: Option<PathBuf>,
    /// Clients presenting this password become host.
    #[arg(long)]
    admin_password: Option<String>,
    /// Rules TOML file (defaults to built-in rules).
    #[arg(long)]
    rules: Option<PathBuf>,
    /// Map directory (default: assets/maps if it exists).
    #[arg(long)]
    maps: Option<PathBuf>,
    /// Replay directory.
    #[arg(long, default_value = "replays")]
    replays: PathBuf,
    /// Do not record replays.
    #[arg(long)]
    no_replays: bool,
    /// Persistent scoreboard file.
    #[arg(long, default_value = "stats.json")]
    stats: PathBuf,
    /// Bots added to the lobby at startup.
    #[arg(long, default_value_t = 0)]
    bots: u8,
    /// Start automatically when this many players are ready (0 = off).
    #[arg(long, default_value_t = 0)]
    autostart: u8,
    /// Seconds a disconnected player keeps their slot.
    #[arg(long, default_value_t = 30)]
    reconnect_grace: u64,
    /// Impair outgoing UDP: "latency_ms,jitter_ms,loss_pct,dup_pct".
    #[arg(long)]
    netsim: Option<String>,
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();

    let rules = match &args.rules {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .with_context(|| format!("reading rules {}", p.display()))?;
            Rules::from_toml(&text).with_context(|| format!("parsing rules {}", p.display()))?
        }
        None => Rules::default(),
    };
    let maps = args.maps.clone().or_else(|| {
        let p = PathBuf::from("assets/maps");
        p.is_dir().then_some(p)
    });
    let netsim = match &args.netsim {
        Some(s) => NetConditions::parse(s)
            .with_context(|| format!("bad --netsim {s:?}, expected lat,jitter,loss,dup"))?,
        None => NetConditions::default(),
    };

    let config = ServerConfig {
        name: args.name,
        bind: args.bind,
        game_port: args.port,
        discovery_port: (!args.no_discovery).then_some(args.discovery_port),
        http_port: (!args.no_http).then_some(args.http_port),
        dist_dir: args.dist_dir,
        admin_password: args.admin_password,
        rules,
        maps_dir: maps,
        replays_dir: (!args.no_replays).then_some(args.replays),
        stats_path: Some(args.stats),
        netsim,
        reconnect_grace: Duration::from_secs(args.reconnect_grace),
        initial_bots: args.bots,
        autostart_players: args.autostart,
    };

    let (tx, rx) = std::sync::mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = tx.send(());
    })
    .context("installing Ctrl-C handler")?;

    let mut server = bg_server::start(config).context("starting server")?;
    log::info!(
        "bomberguy-server {} ready on {} (http {:?})",
        bg_proto::BUILD_ID,
        server.game_addr,
        server.http_addr
    );
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(()) => {
                log::info!("shutting down");
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if !server.is_running() {
                    anyhow::bail!("server stopped unexpectedly");
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    server.shutdown();
    Ok(())
}
