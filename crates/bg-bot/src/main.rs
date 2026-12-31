//! `bomberguy-bots`: headless bot clients over the real network, for soak and load
//! testing (see docs/ARCHITECTURE.md §9).
//!
//! Every client is a `bg_client_core::Client` driven by `bg_bot::Bot`s on its
//! predicted world. Clients are spread over `--threads` worker threads; each worker
//! polls its clients every few milliseconds. With `--start-match` the host client
//! (first to connect, or anyone holding the admin password) starts a new match
//! whenever the lobby is idle.
//!
//! Exit code: 0 on success, 1 if any desync was detected, 2 on errors (including
//! every client being rejected).

use anyhow::{Context, bail};
use bg_bot::{Bot, BotDifficulty};
use bg_client_core::{Client, ClientEvent, ConnectOptions, GameEvent, NetStats};
use bg_proto::netsim::NetConditions;
use bg_proto::{C2S, LobbyPhase, LocalPlayerInfo, RejectReason};
use bg_sim::Event;
use clap::Parser;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Parser, Debug, Clone)]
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
    /// With --start-match: rounds needed to win a match (0 keeps the server's
    /// rules). 1 restarts matches often.
    #[arg(long, default_value_t = 0)]
    rounds_to_win: u8,
    /// Seconds between reports.
    #[arg(long, default_value_t = 10)]
    report_secs: u64,
    /// Poll interval in milliseconds.
    #[arg(long, default_value_t = 4)]
    poll_ms: u64,
    /// Worker threads (0 = number of CPUs).
    #[arg(long, default_value_t = 0)]
    threads: usize,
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

/// `host:port`, or just `host` for the default game port.
fn resolve(server: &str) -> anyhow::Result<SocketAddr> {
    let has_port = server
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        && !server.ends_with(']');
    let full = if has_port {
        server.to_string()
    } else {
        format!("{server}:{}", bg_proto::GAME_PORT)
    };
    full.to_socket_addrs()
        .with_context(|| format!("resolving {full}"))?
        .next()
        .with_context(|| format!("no address for {full}"))
}

/// One network client and its bots.
struct BotClient {
    index: usize,
    client: Client,
    opts: ConnectOptions,
    bots: Vec<Bot>,
    /// Earliest time to retry after a rejection (e.g. server full).
    retry_at: Option<Instant>,
    connected: bool,
    last_tick: u32,
    counters: Counters,
}

#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    disconnects: u32,
    rejects: u32,
    reconnects: u32,
    desync_events: u32,
    slow_polls: u32,
    max_poll_ms: u32,
    /// Prediction depth sampled after every in-match poll.
    pred_sum: u64,
    pred_n: u64,
    pred_max: u32,
    /// Largest `confirmed_behind_ticks` seen.
    behind_max: u32,
}

/// What a worker publishes about one client for the reports.
#[derive(Clone, Copy, Debug, Default)]
struct Snapshot {
    connected: bool,
    trying: bool,
    in_match: bool,
    stats: NetStats,
    counters: Counters,
}

/// State shared by workers and the reporting thread.
struct Shared {
    snapshots: Mutex<Vec<Snapshot>>,
    decide_us: Mutex<Vec<u32>>,
    matches_started: AtomicU32,
    matches_ended: AtomicU32,
    rounds: AtomicU32,
    settings_sent: AtomicBool,
    last_start: Mutex<Option<Instant>>,
    stop: AtomicBool,
}

impl Shared {
    fn pending_clients(&self) -> bool {
        let s = self.snapshots.lock().expect("snapshots");
        s.iter().any(|c| !c.connected && c.trying)
    }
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

fn run(args: Args) -> anyhow::Result<u32> {
    let addr = resolve(&args.server)?;
    if args.clients == 0 {
        bail!("--clients must be at least 1");
    }
    let n = args.clients as usize;
    let threads = match args.threads {
        0 => std::thread::available_parallelism().map_or(1, |p| p.get()),
        t => t,
    }
    .clamp(1, n);
    let mut clients = Vec::with_capacity(n);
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
            netsim: args.netsim.unwrap_or_default(),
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
            index: c as usize,
            client,
            opts,
            bots,
            retry_at: None,
            connected: false,
            last_tick: 0,
            counters: Counters::default(),
        });
    }
    log::info!(
        "{n} clients x {} bots ({:?}) on {threads} threads -> {addr}, netsim {:?}",
        args.locals_per_client,
        args.difficulty,
        args.netsim
    );

    let shared = Arc::new(Shared {
        snapshots: Mutex::new(vec![
            Snapshot {
                trying: true,
                ..Snapshot::default()
            };
            n
        ]),
        decide_us: Mutex::new(Vec::new()),
        matches_started: AtomicU32::new(0),
        matches_ended: AtomicU32::new(0),
        rounds: AtomicU32::new(0),
        settings_sent: AtomicBool::new(false),
        last_start: Mutex::new(None),
        stop: AtomicBool::new(false),
    });
    let start = Instant::now();
    let end = start + Duration::from_secs_f64(args.minutes.max(0.0) * 60.0);

    // Deal clients round-robin to workers.
    let mut groups: Vec<Vec<BotClient>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, c) in clients.into_iter().enumerate() {
        groups[i % threads].push(c);
    }
    let workers: Vec<_> = groups
        .into_iter()
        .enumerate()
        .map(|(w, group)| {
            let (args, shared) = (args.clone(), shared.clone());
            std::thread::Builder::new()
                .name(format!("bots-{w}"))
                .spawn(move || worker(args, group, shared, start, end))
                .expect("spawn worker")
        })
        .collect();

    let mut lead = LeadStats::default();
    let report_every = Duration::from_secs(args.report_secs.max(1));
    let mut next_report = start + report_every;
    let mut all_gone = false;
    while Instant::now() < end && !all_gone {
        std::thread::sleep(
            Duration::from_millis(100).min(end.saturating_duration_since(Instant::now())),
        );
        let snaps = shared.snapshots.lock().expect("snapshots").clone();
        all_gone = start.elapsed() > Duration::from_secs(2) && snaps.iter().all(|s| !s.trying);
        if Instant::now() >= next_report {
            next_report += report_every;
            report(&snaps, &shared, &mut lead, start.elapsed(), false);
        }
    }
    shared.stop.store(true, Ordering::Relaxed);
    for w in workers {
        if w.join().is_err() {
            log::error!("a worker thread panicked");
        }
    }
    let snaps = shared.snapshots.lock().expect("snapshots").clone();
    report(&snaps, &shared, &mut lead, start.elapsed(), true);
    if all_gone {
        bail!("all clients disconnected or were rejected");
    }
    Ok(total_desyncs(&snaps))
}

fn worker(
    args: Args,
    mut clients: Vec<BotClient>,
    shared: Arc<Shared>,
    start: Instant,
    end: Instant,
) {
    let poll = Duration::from_millis(args.poll_ms.max(1));
    let mut decide_us: Vec<u32> = Vec::new();
    let mut next_publish = Instant::now();
    loop {
        let now = Instant::now();
        if now >= end || shared.stop.load(Ordering::Relaxed) {
            break;
        }
        for bc in clients.iter_mut() {
            if bc.retry_at.is_some_and(|at| now >= at) {
                bc.retry_at = None;
                match Client::connect(bc.opts.clone()) {
                    Ok(c) => bc.client = c,
                    Err(e) => log::warn!("client {} reconnect failed: {e:#}", bc.index),
                }
            }
            let t0 = Instant::now();
            let events = bc.client.poll(Instant::now());
            let polled = t0.elapsed();
            handle_events(bc, events, &shared);
            if bc.client.in_match() && !bc.client.my_slots().is_empty() {
                let s = bc.client.stats();
                let c = &mut bc.counters;
                c.pred_sum += s.prediction_ticks as u64;
                c.pred_n += 1;
                c.pred_max = c.pred_max.max(s.prediction_ticks);
                c.behind_max = c.behind_max.max(s.confirmed_behind_ticks);
            }
            drive_bots(bc, &mut decide_us);
            let ms = polled.as_millis().min(u32::MAX as u128) as u32;
            bc.counters.max_poll_ms = bc.counters.max_poll_ms.max(ms);
            if polled > Duration::from_millis(100) {
                bc.counters.slow_polls += 1;
                let s = bc.client.stats();
                log::warn!(
                    "client {}: poll took {ms} ms (local tick {}, prediction {} ticks, \
                     lead {:.1}, clock rate {:.3})",
                    bc.index,
                    bc.client.local_tick(),
                    s.prediction_ticks,
                    s.lead_ticks,
                    s.clock_rate
                );
            }
            if args.start_match && bc.connected && bc.client.is_host() {
                host_duties(&args, bc, &shared, now, start);
            }
        }
        if now >= next_publish {
            next_publish = now + Duration::from_millis(250);
            publish(&clients, &shared, &mut decide_us);
        }
        let spent = now.elapsed();
        if spent < poll {
            std::thread::sleep(poll - spent);
        }
    }
    // `disconnect` waits (bounded) until `Leave` is written and the socket is shut, so
    // the server frees the slots instead of holding them for a reconnect.
    for bc in &mut clients {
        bc.client.disconnect();
    }
    publish(&clients, &shared, &mut decide_us);
}

fn publish(clients: &[BotClient], shared: &Shared, decide_us: &mut Vec<u32>) {
    {
        let mut s = shared.snapshots.lock().expect("snapshots");
        for bc in clients {
            s[bc.index] = Snapshot {
                connected: bc.connected && !bc.client.is_closed(),
                trying: !bc.client.is_closed() || bc.retry_at.is_some(),
                in_match: bc.client.in_match(),
                stats: bc.client.stats(),
                counters: bc.counters,
            };
        }
    }
    let mut all = shared.decide_us.lock().expect("decide_us");
    if all.len() < 4_000_000 {
        all.append(decide_us);
    }
    decide_us.clear();
}

fn handle_events(bc: &mut BotClient, events: Vec<ClientEvent>, shared: &Shared) {
    let i = bc.index;
    for ev in events {
        match ev {
            ClientEvent::Connected { is_host, .. } => {
                if bc.connected {
                    bc.counters.reconnects += 1;
                }
                bc.connected = true;
                log::debug!("client {i} connected (host: {is_host})");
            }
            ClientEvent::Rejected {
                reason, message, ..
            } => {
                bc.counters.rejects += 1;
                log::warn!("client {i} rejected: {reason:?} {message}");
                if reason == RejectReason::ServerFull && bc.counters.rejects < 20 {
                    bc.retry_at = Some(Instant::now() + Duration::from_secs(5));
                }
            }
            ClientEvent::Desync { tick } => {
                bc.counters.desync_events += 1;
                log::error!("client {i} desync at tick {tick}");
            }
            ClientEvent::Reconnecting => {
                bc.counters.disconnects += 1;
                log::warn!("client {i} lost connection, reconnecting");
            }
            ClientEvent::Disconnected { reason } => {
                bc.counters.disconnects += 1;
                bc.connected = false;
                log::warn!("client {i} disconnected: {reason}");
            }
            // Count match flow once, from the first client.
            ClientEvent::MatchStarted if i == 0 => {
                shared.matches_started.fetch_add(1, Ordering::Relaxed);
            }
            ClientEvent::MatchEnded(_) if i == 0 => {
                shared.matches_ended.fetch_add(1, Ordering::Relaxed);
            }
            ClientEvent::Game(GameEvent {
                event: Event::RoundEnded { .. },
                predicted: false,
                ..
            }) if i == 0 => {
                shared.rounds.fetch_add(1, Ordering::Relaxed);
            }
            ClientEvent::Notice(n) => log::debug!("client {i} notice: {n}"),
            _ => {}
        }
    }
}

/// Feed each local bot once per new local tick.
fn drive_bots(bc: &mut BotClient, decide_us: &mut Vec<u32>) {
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
        decide_us.push(t0.elapsed().as_micros().min(u32::MAX as u128) as u32);
        inputs.push((local, input));
    }
    for (local, input) in inputs {
        bc.client.set_input(local, input);
    }
}

fn host_duties(args: &Args, bc: &mut BotClient, shared: &Shared, now: Instant, start: Instant) {
    let Some(lobby) = bc.client.lobby() else {
        return;
    };
    if lobby.phase != LobbyPhase::Lobby {
        return;
    }
    // Wait (up to 15 s) until every client that is still trying has connected, so
    // nobody joins mid-match.
    if shared.pending_clients() && now.duration_since(start) < Duration::from_secs(15) {
        return;
    }
    let tweak = args.round_secs > 0 || args.rounds_to_win > 0;
    if tweak && !shared.settings_sent.swap(true, Ordering::Relaxed) {
        let mut s = lobby.settings.clone();
        if args.round_secs > 0 {
            s.rules.round_time_ticks = args.round_secs * bg_sim::TICK_HZ;
            s.rules.countdown_ticks = 60;
            s.rules.round_over_ticks = 90;
        }
        if args.rounds_to_win > 0 {
            s.rules.rounds_to_win = args.rounds_to_win;
        }
        bc.client.send(C2S::UpdateSettings(s));
        return;
    }
    // Retry at most every 3 s.
    let mut last = shared.last_start.lock().expect("last_start");
    if last.is_some_and(|at| now.duration_since(at) < Duration::from_secs(3)) {
        return;
    }
    *last = Some(now);
    log::info!("host (client {}): starting match", bc.index);
    bc.client.send(C2S::StartMatch);
}

fn total_desyncs(snaps: &[Snapshot]) -> u32 {
    snaps
        .iter()
        .map(|s| s.stats.desyncs.max(s.counters.desync_events))
        .sum()
}

/// Lead / prediction samples taken at each report.
#[derive(Default)]
struct LeadStats {
    lead_sum: f64,
    lead_n: u64,
    lead_max: f32,
    lead_err_max: f32,
    pred_sum: u64,
    pred_n: u64,
    pred_max: u32,
}

fn report(snaps: &[Snapshot], shared: &Shared, l: &mut LeadStats, elapsed: Duration, last: bool) {
    for s in snaps.iter().filter(|s| s.in_match) {
        l.lead_sum += s.stats.lead_ticks as f64;
        l.lead_n += 1;
        l.lead_max = l.lead_max.max(s.stats.lead_ticks);
        l.lead_err_max = l
            .lead_err_max
            .max((s.stats.lead_ticks - s.stats.target_lead_ticks).abs());
        l.pred_sum += s.stats.prediction_ticks as u64;
        l.pred_n += 1;
        l.pred_max = l.pred_max.max(s.stats.prediction_ticks);
    }
    let connected = snaps.iter().filter(|s| s.connected).count();
    let in_match = snaps.iter().filter(|s| s.in_match).count();
    let sum = |f: fn(&Snapshot) -> u32| snaps.iter().map(f).sum::<u32>();
    let mean = |s: f64, n: u64| if n == 0 { 0.0 } else { s / n as f64 };
    let mut us = shared.decide_us.lock().expect("decide_us").clone();
    us.sort_unstable();
    let pct = |q: usize| {
        us.get(us.len().saturating_sub(1) * q / 100)
            .copied()
            .unwrap_or(0)
    };
    let live: Vec<&Snapshot> = snaps.iter().filter(|s| s.connected).collect();
    let rtt = mean(
        live.iter().map(|s| s.stats.rtt_ms as f64).sum(),
        live.len() as u64,
    );
    log::info!(
        "{}[{:>5.0}s] clients {connected}/{} (in match {in_match}) | matches {} started {} ended \
         | rounds {} | desyncs {} resyncs {} | lead mean {:.2} max {:.2} (max err {:.2}) | \
         prediction mean {:.1} max {} (per poll: mean {:.2} max {}) | confirmed behind max {} \
         | dropped packets {} | late inputs {} | disconnects {} rejects {} \
         reconnects {} | rtt {:.1} ms | slow polls {} (max {} ms) | decide p50/p99/max \
         {}/{}/{} us",
        if last { "FINAL " } else { "" },
        elapsed.as_secs_f64(),
        snaps.len(),
        shared.matches_started.load(Ordering::Relaxed),
        shared.matches_ended.load(Ordering::Relaxed),
        shared.rounds.load(Ordering::Relaxed),
        total_desyncs(snaps),
        sum(|s| s.stats.resyncs),
        mean(l.lead_sum, l.lead_n),
        l.lead_max,
        l.lead_err_max,
        mean(l.pred_sum as f64, l.pred_n),
        l.pred_max,
        mean(
            snaps.iter().map(|s| s.counters.pred_sum as f64).sum(),
            snaps.iter().map(|s| s.counters.pred_n).sum()
        ),
        snaps.iter().map(|s| s.counters.pred_max).max().unwrap_or(0),
        snaps
            .iter()
            .map(|s| s.counters.behind_max)
            .max()
            .unwrap_or(0),
        sum(|s| s.stats.dropped_packets),
        sum(|s| s.stats.late_inputs),
        sum(|s| s.counters.disconnects),
        sum(|s| s.counters.rejects),
        sum(|s| s.counters.reconnects),
        rtt,
        sum(|s| s.counters.slow_polls),
        snaps
            .iter()
            .map(|s| s.counters.max_poll_ms)
            .max()
            .unwrap_or(0),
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

    /// Against a closed port every client fails; the run ends early with an error.
    #[test]
    fn gives_up_when_nothing_connects() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let a = Args::try_parse_from([
            "bomberguy-bots",
            "--server",
            &format!("127.0.0.1:{port}"),
            "--clients",
            "2",
            "--minutes",
            "0.5",
            "--report-secs",
            "1",
        ])
        .unwrap();
        let t0 = Instant::now();
        let r = run(a);
        assert!(r.is_err());
        assert!(t0.elapsed() < Duration::from_secs(10));
    }
}
