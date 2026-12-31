//! `bomberguy-bots`: headless bot clients over the real network, for soak and load
//! testing (see docs/ARCHITECTURE.md §9).
//!
//! Every client is a `bg_client_core::Client` driven by `bg_bot::Bot`s on its
//! predicted world. One loop polls all clients every few milliseconds. With
//! `--start-match` the host client (first to connect, or anyone holding the admin
//! password) starts a new match whenever the lobby is idle.
//!
//! Exit code: 0 on success, 1 if any desync was detected, 2 on setup errors.

use anyhow::{Context, bail};
use bg_bot::{Bot, BotDifficulty};
use bg_client_core::{Client, ClientEvent, ConnectOptions, GameEvent, NetStats};
use bg_proto::netsim::NetConditions;
use bg_proto::{C2S, LobbyPhase, LocalPlayerInfo, RejectReason};
use bg_sim::Event;
use clap::Parser;
use std::net::{SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
#[command(
    name = "bomberguy-bots",
    version,
    about = "Headless Bomberguy bot clients"
)]
struct Args {
    /// Server game address (TCP/UDP), `host[:port]`.
    #[arg(long, default_value = "127.0.0.1:47801")]
    server: String,
    /// Number of network clients.
    #[arg(long, default_value_t = 20)]
    clients: u16,
    /// Local players (bots) per client.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=4))]
    locals_per_client: u8,
    /// Run time in minutes (fractions allowed).
    #[arg(long, default_value_t = 5.0)]
    minutes: f64,
    /// Bot difficulty: easy, medium or hard.
    #[arg(long, default_value = "medium", value_parser = parse_difficulty)]
    difficulty: BotDifficulty,
    /// Impair outgoing UDP: "latency_ms,jitter_ms,loss_pct,dup_pct".
    #[arg(long, value_parser = parse_netsim)]
    netsim: Option<NetConditions>,
    /// Host client starts a match whenever the lobby is idle.
    #[arg(long)]
    start_match: bool,
    /// Present this password to become host.
    #[arg(long)]
    admin_password: Option<String>,
    /// With --start-match: round length in seconds before sudden death (shorter
    /// rounds give more rounds per soak). 0 keeps the server's rules.
    #[arg(long, default_value_t = 0)]
    round_secs: u32,
    /// Seconds between reports.
    #[arg(long, default_value_t = 10)]
    report_secs: u64,
    /// Poll interval in milliseconds.
    #[arg(long, default_value_t = 4)]
    poll_ms: u64,
    /// Player name prefix.
    #[arg(long, default_value = "bot")]
    name: String,
    /// Seed for the bots' own randomness.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn parse_difficulty(s: &str) -> Result<BotDifficulty, String> {
    match s.to_ascii_lowercase().as_str() {
        "easy" => Ok(BotDifficulty::Easy),
        "medium" => Ok(BotDifficulty::Medium),
        "hard" => Ok(BotDifficulty::Hard),
        _ => Err(format!("unknown difficulty {s:?} (easy, medium, hard)")),
    }
}

fn parse_netsim(s: &str) -> Result<NetConditions, String> {
    NetConditions::parse(s).ok_or_else(|| format!("bad netsim {s:?}, want lat,jitter,loss,dup"))
}

/// One network client and its bots.
struct BotClient {
    client: Client,
    opts: ConnectOptions,
    /// Earliest time to retry after a rejection (e.g. server full).
    retry_at: Option<Instant>,
    bots: Vec<Bot>,
    connected: bool,
    host: bool,
    last_tick: u32,
    disconnects: u32,
    rejects: u32,
    desync_events: u32,
    reconnects: u32,
}

/// Running totals for the report.
#[derive(Default)]
struct Totals {
    matches_started: u32,
    matches_ended: u32,
    rounds: u32,
    lead_sum: f64,
    lead_samples: u64,
    lead_max: f32,
    lead_err_max: f32,
    pred_sum: u64,
    pred_samples: u64,
    pred_max: u32,
    decide_us: Vec<u32>,
    settings_sent: bool,
    last_start_request: Option<Instant>,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match run(Args::parse()) {
        Ok(0) => {}
        Ok(desyncs) => {
            log::error!("{desyncs} desync(s) detected");
            std::process::exit(1);
        }
        Err(e) => {
            log::error!("{e:#}");
            std::process::exit(2);
        }
    }
}

/// `host:port`, or just `host` for the default game port.
fn resolve(server: &str) -> anyhow::Result<SocketAddr> {
    let with_port;
    let server = if server
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        && !server.ends_with(']')
    {
        server
    } else {
        with_port = format!("{server}:{}", bg_proto::GAME_PORT);
        &with_port
    };
    server
        .to_socket_addrs()
        .with_context(|| format!("resolving {server}"))?
        .next()
        .with_context(|| format!("no address for {server}"))
}

fn run(args: Args) -> anyhow::Result<u32> {
    let addr = resolve(&args.server)?;
    if args.clients == 0 {
        bail!("--clients must be at least 1");
    }
    let netsim = args.netsim.unwrap_or_default();
    let mut clients = Vec::with_capacity(args.clients as usize);
    for c in 0..args.clients {
        let players = (0..args.locals_per_client)
            .map(|l| LocalPlayerInfo {
                name: format!("{}{c}-{l}", args.name),
                skin: (c + l as u16) % 8,
                color: ((c as usize * 4 + l as usize) % 32) as u8,
                team: None,
            })
            .collect();
        let opts = ConnectOptions {
            addr,
            players,
            admin_password: args.admin_password.clone(),
            spectator: false,
            reconnect: None,
            netsim,
            auto_reconnect: true,
        };
        let client = Client::connect(opts.clone()).with_context(|| format!("client {c}"))?;
        let bots = (0..args.locals_per_client)
            .map(|l| {
                let seed = args
                    .seed
                    .wrapping_mul(1000)
                    .wrapping_add(c as u64 * 4 + l as u64);
                Bot::new(args.difficulty, seed)
            })
            .collect();
        clients.push(BotClient {
            client,
            opts,
            retry_at: None,
            bots,
            connected: false,
            host: false,
            last_tick: 0,
            disconnects: 0,
            rejects: 0,
            desync_events: 0,
            reconnects: 0,
        });
    }
    log::info!(
        "{} clients x {} bots ({:?}) -> {addr}, netsim {:?}",
        args.clients,
        args.locals_per_client,
        args.difficulty,
        args.netsim
    );

    let start = Instant::now();
    let end = start + Duration::from_secs_f64(args.minutes.max(0.0) * 60.0);
    let report_every = Duration::from_secs(args.report_secs.max(1));
    let mut next_report = start + report_every;
    let poll = Duration::from_millis(args.poll_ms.max(1));
    let mut t = Totals::default();
    loop {
        let now = Instant::now();
        if now >= end {
            break;
        }
        for (i, bc) in clients.iter_mut().enumerate() {
            if bc.retry_at.is_some_and(|at| now >= at) {
                bc.retry_at = None;
                match Client::connect(bc.opts.clone()) {
                    Ok(c) => bc.client = c,
                    Err(e) => log::warn!("client {i} reconnect failed: {e:#}"),
                }
            }
            let events = bc.client.poll(now);
            handle_events(i, bc, events, &mut t);
            drive_bots(bc, &mut t);
        }
        if args.start_match {
            host_duties(&args, &mut clients, &mut t, now, start);
        }
        if now >= next_report {
            next_report += report_every;
            report(&clients, &mut t, start.elapsed(), false);
        }
        let spent = now.elapsed();
        if spent < poll {
            std::thread::sleep(poll - spent);
        }
    }
    report(&clients, &mut t, start.elapsed(), true);
    let desyncs = total_desyncs(&clients);
    for bc in &mut clients {
        bc.client.disconnect();
    }
    // Give the I/O threads time to send `Leave` before the process exits, so the
    // server frees the slots instead of holding them for a reconnect.
    std::thread::sleep(Duration::from_millis(500));
    Ok(desyncs)
}

fn handle_events(i: usize, bc: &mut BotClient, events: Vec<ClientEvent>, t: &mut Totals) {
    for ev in events {
        match ev {
            ClientEvent::Connected { is_host, .. } => {
                if bc.connected {
                    bc.reconnects += 1;
                }
                bc.connected = true;
                bc.host = is_host;
                log::debug!("client {i} connected (host: {is_host})");
            }
            ClientEvent::Rejected {
                reason, message, ..
            } => {
                bc.rejects += 1;
                log::warn!("client {i} rejected: {reason:?} {message}");
                if reason == RejectReason::ServerFull && bc.rejects < 20 {
                    bc.retry_at = Some(Instant::now() + Duration::from_secs(5));
                }
            }
            ClientEvent::Desync { tick } => {
                bc.desync_events += 1;
                log::error!("client {i} desync at tick {tick}");
            }
            ClientEvent::Reconnecting => {
                bc.disconnects += 1;
                log::warn!("client {i} lost connection, reconnecting");
            }
            ClientEvent::Disconnected { reason } => {
                bc.disconnects += 1;
                bc.connected = false;
                log::warn!("client {i} disconnected: {reason}");
            }
            // Count match flow once, from the first client.
            ClientEvent::MatchStarted if i == 0 => t.matches_started += 1,
            ClientEvent::MatchEnded(_) if i == 0 => t.matches_ended += 1,
            ClientEvent::Game(GameEvent {
                event: Event::RoundEnded { .. },
                predicted: false,
                ..
            }) if i == 0 => t.rounds += 1,
            ClientEvent::Notice(n) => log::debug!("client {i} notice: {n}"),
            _ => {}
        }
    }
    bc.host = bc.client.is_host();
}

/// Feed each local bot once per new local tick.
fn drive_bots(bc: &mut BotClient, t: &mut Totals) {
    if !bc.client.in_match() {
        return;
    }
    let tick = bc.client.local_tick();
    if tick == bc.last_tick {
        return;
    }
    bc.last_tick = tick;
    let slots: Vec<(u8, u8)> = bc.client.my_slots().to_vec();
    let Some(world) = bc.client.predicted() else {
        return;
    };
    let mut inputs = Vec::with_capacity(slots.len());
    for (local, slot) in slots {
        let Some(bot) = bc.bots.get_mut(local as usize) else {
            continue;
        };
        let t0 = Instant::now();
        let input = bot.decide(world, slot);
        let us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
        if t.decide_us.len() < 2_000_000 {
            t.decide_us.push(us);
        }
        inputs.push((local, input));
    }
    for (local, input) in inputs {
        bc.client.set_input(local, input);
    }
}

fn host_duties(
    args: &Args,
    clients: &mut [BotClient],
    t: &mut Totals,
    now: Instant,
    started: Instant,
) {
    // Wait (up to 15 s) until every client that is still trying has connected, so
    // nobody joins mid-match.
    let pending = clients
        .iter()
        .any(|c| !c.connected && (!c.client.is_closed() || c.retry_at.is_some()));
    if pending && now.duration_since(started) < Duration::from_secs(15) {
        return;
    }
    let Some(host) = clients.iter_mut().find(|c| c.connected && c.host) else {
        return;
    };
    let Some(lobby) = host.client.lobby().cloned() else {
        return;
    };
    if lobby.phase != LobbyPhase::Lobby {
        return;
    }
    if args.round_secs > 0 && !t.settings_sent {
        let mut s = lobby.settings.clone();
        s.rules.round_time_ticks = args.round_secs * bg_sim::TICK_HZ;
        s.rules.countdown_ticks = 60;
        s.rules.round_over_ticks = 90;
        host.client.send(C2S::UpdateSettings(s));
        t.settings_sent = true;
        return;
    }
    // Retry at most every 3 s (e.g. while clients are still joining).
    if t.last_start_request
        .is_some_and(|at| now.duration_since(at) < Duration::from_secs(3))
    {
        return;
    }
    t.last_start_request = Some(now);
    log::info!("host: starting match");
    host.client.send(C2S::StartMatch);
}

fn total_desyncs(clients: &[BotClient]) -> u32 {
    clients
        .iter()
        .map(|c| c.client.stats().desyncs.max(c.desync_events))
        .sum()
}

fn report(clients: &[BotClient], t: &mut Totals, elapsed: Duration, last: bool) {
    let stats: Vec<NetStats> = clients.iter().map(|c| c.client.stats()).collect();
    let connected = clients
        .iter()
        .filter(|c| c.connected && !c.client.is_closed())
        .count();
    let in_match = clients.iter().filter(|c| c.client.in_match()).count();
    for (c, s) in clients.iter().zip(&stats) {
        if c.client.in_match() {
            t.lead_sum += s.lead_ticks as f64;
            t.lead_samples += 1;
            t.lead_max = t.lead_max.max(s.lead_ticks);
            t.lead_err_max = t
                .lead_err_max
                .max((s.lead_ticks - s.target_lead_ticks).abs());
            t.pred_sum += s.prediction_ticks as u64;
            t.pred_samples += 1;
            t.pred_max = t.pred_max.max(s.prediction_ticks);
        }
    }
    let sum = |f: fn(&NetStats) -> u32| stats.iter().map(f).sum::<u32>();
    let mean = |s: f64, n: u64| if n == 0 { 0.0 } else { s / n as f64 };
    let mut us = t.decide_us.clone();
    us.sort_unstable();
    let pct = |q: usize| {
        us.get(us.len().saturating_sub(1) * q / 100)
            .copied()
            .unwrap_or(0)
    };
    let rtt = mean(
        stats.iter().map(|s| s.rtt_ms as f64).sum(),
        stats.len() as u64,
    );
    log::info!(
        "{}[{:>5.0}s] clients {connected}/{} (in match {in_match}) | matches {} started {} ended | \
         rounds {} | desyncs {} resyncs {} | lead mean {:.2} max {:.2} (max err {:.2}) | \
         prediction mean {:.1} max {} | late inputs {} | disconnects {} rejects {} reconnects {} | \
         rtt {:.1} ms | decide p50/p99/max {}/{}/{} us",
        if last { "FINAL " } else { "" },
        elapsed.as_secs_f64(),
        clients.len(),
        t.matches_started,
        t.matches_ended,
        t.rounds,
        total_desyncs(clients),
        sum(|s| s.resyncs),
        mean(t.lead_sum, t.lead_samples),
        t.lead_max,
        t.lead_err_max,
        mean(t.pred_sum as f64, t.pred_samples),
        t.pred_max,
        sum(|s| s.late_inputs),
        clients.iter().map(|c| c.disconnects).sum::<u32>(),
        clients.iter().map(|c| c.rejects).sum::<u32>(),
        clients.iter().map(|c| c.reconnects).sum::<u32>(),
        rtt,
        pct(50),
        pct(99),
        us.last().copied().unwrap_or(0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli() {
        let a = Args::try_parse_from([
            "bomberguy-bots",
            "--server",
            "127.0.0.1",
            "--clients",
            "3",
            "--difficulty",
            "HARD",
            "--netsim",
            "20,10,5,1",
            "--start-match",
        ])
        .unwrap();
        assert_eq!(a.clients, 3);
        assert_eq!(a.difficulty, BotDifficulty::Hard);
        assert!(a.netsim.is_some() && a.start_match);
        assert_eq!(
            resolve(&a.server).unwrap(),
            SocketAddr::from(([127, 0, 0, 1], bg_proto::GAME_PORT))
        );
        assert_eq!(resolve("127.0.0.1:5000").unwrap().port(), 5000);
        assert!(Args::try_parse_from(["x", "--difficulty", "insane"]).is_err());
        assert!(Args::try_parse_from(["x", "--netsim", "1,2"]).is_err());
        assert!(Args::try_parse_from(["x", "--locals-per-client", "5"]).is_err());
    }
}
