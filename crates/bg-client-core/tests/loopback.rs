//! Loopback tests against a fake server, using the fake sim from `common`.

mod common;

use bg_client_core::ClientEvent;
use bg_proto::netsim::NetConditions;
use bg_proto::{C2S, RejectReason};
use bg_sim::{Event, Input};
use common::*;
use std::time::{Duration, Instant};

const S: Duration = Duration::from_secs(1);

fn connected(ev: &ClientEvent) -> bool {
    matches!(ev, ClientEvent::Connected { .. })
}

#[test]
fn handshake_lobby_and_bind() {
    let srv = FakeServer::start(ServerOpts {
        start_on_connect: false,
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    let ev = pump(&mut c, Duration::from_millis(600), |_, _| {});
    assert!(ev.iter().any(connected), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, ClientEvent::Lobby(_))));
    assert!(c.lobby().is_some());
    assert!(c.is_host());
    assert_eq!(c.client_id(), Some(1));
    let sh = srv.shared();
    match &sh.hellos[0] {
        C2S::Hello {
            protocol,
            build,
            players,
            ..
        } => {
            assert_eq!(*protocol, bg_proto::PROTOCOL_VERSION);
            assert_eq!(build, bg_proto::BUILD_ID);
            assert_eq!(players[0].name, "me");
        }
        other => panic!("{other:?}"),
    }
    // Server learned our UDP address via Bind; pings flow over TCP.
    assert!(sh.client_udp.is_some());
    assert!(sh.c2s.iter().any(|m| matches!(m, C2S::Ping { .. })));
    drop(sh);
    c.disconnect();
    assert!(c.is_closed());
    std::thread::sleep(Duration::from_millis(100));
    assert!(srv.shared().c2s.iter().any(|m| matches!(m, C2S::Leave)));
}

/// `disconnect()` returns only after `Leave` is written and the socket is shut down, so
/// a process exiting right after it does not leave its slot to the reconnect grace.
#[test]
fn disconnect_flushes_leave_and_closes_socket() {
    let srv = FakeServer::start(ServerOpts::default());
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    pump(&mut c, Duration::from_millis(400), |_, _| {});
    assert!(c.in_match());
    let t0 = Instant::now();
    c.disconnect();
    let took = t0.elapsed();
    // It returned on the server's close, well before the 200 ms limit.
    assert!(
        took < Duration::from_millis(150),
        "disconnect took {took:?}"
    );
    // Data and FIN are in the kernel already; give the server thread a moment to read.
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        let sh = srv.shared();
        let left = sh.c2s.iter().any(|m| matches!(m, C2S::Leave));
        if left && sh.tcp_closed == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "left {left}, closed {}",
            sh.tcp_closed
        );
        drop(sh);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn reject_reports_reason_then_disconnects() {
    let srv = FakeServer::start(ServerOpts {
        reject: Some(RejectReason::VersionMismatch),
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    let ev = pump(&mut c, Duration::from_millis(400), |_, _| {});
    match &ev[..] {
        [
            ClientEvent::Rejected {
                reason: RejectReason::VersionMismatch,
                download_url: Some(_),
                server_build,
                ..
            },
            ClientEvent::Disconnected { .. },
        ] => assert_eq!(server_build, "other"),
        other => panic!("{other:?}"),
    }
    assert!(c.is_closed());
}

#[test]
fn connection_refused_disconnects() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    let mut c = TestClient::connect(opts(addr)).unwrap();
    let e = wait_for(&mut c, 4 * S, |e| {
        matches!(e, ClientEvent::Disconnected { .. })
    });
    assert!(e.is_some());
}

#[test]
fn short_taps_are_never_lost_and_bomb_events_dedupe() {
    let srv = FakeServer::start(ServerOpts::default());
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    let mut all = pump(&mut c, Duration::from_millis(500), |_, _| {});
    assert!(all.iter().any(|e| matches!(e, ClientEvent::MatchStarted)));
    assert_eq!(c.my_slots(), &[(0, 1)]);
    for _ in 0..5 {
        // Press and release between two polls: the tick never sees BOMB "held".
        c.set_input(0, Input(Input::BOMB));
        c.set_input(0, Input::NONE);
        all.extend(pump(&mut c, Duration::from_millis(200), |_, _| {}));
    }
    all.extend(pump(&mut c, Duration::from_millis(300), |_, _| {}));
    let sh = srv.shared();
    let applied = sh
        .frames
        .iter()
        .filter(|f| f.inputs[1].has(Input::BOMB))
        .count();
    assert_eq!(applied, 5, "server applied BOMB on exactly 5 ticks");
    let mine = |e: &&ClientEvent| matches!(e, ClientEvent::Game(g) if matches!(g.event, Event::BombPlaced { owner: 1, .. }));
    let predicted: Vec<_> = all
        .iter()
        .filter(mine)
        .filter(|e| matches!(e, ClientEvent::Game(g) if g.predicted))
        .collect();
    let confirmed: Vec<_> = all
        .iter()
        .filter(mine)
        .filter_map(|e| match e {
            ClientEvent::Game(g) if !g.predicted => Some(g.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(predicted.len(), 5, "{predicted:?}");
    assert_eq!(confirmed.len(), 5);
    assert!(confirmed.iter().all(|g| c.was_shown_predicted(g)));
}

#[test]
fn redundancy_survives_twenty_percent_loss() {
    let srv = FakeServer::start(ServerOpts::default());
    let mut o = opts(srv.addr);
    o.netsim = NetConditions {
        loss: 0.2,
        ..Default::default()
    };
    let mut c = TestClient::connect(o).unwrap();
    let mut n = 0u32;
    pump(&mut c, 3 * S, |c, _| {
        n += 1;
        // Change input often so every tick's value matters.
        let dir = if (n / 3) % 2 == 0 {
            Input::LEFT
        } else {
            Input::RIGHT
        };
        c.set_input(0, Input(dir));
    });
    let sh = srv.shared();
    let first = *sh.received.keys().next().unwrap();
    let last = sh.server_tick;
    assert!(last > 120, "server ticked {last}");
    let missing: Vec<u32> = (first..=last - 20)
        .filter(|t| !sh.received.contains_key(t))
        .collect();
    assert!(missing.is_empty(), "missing inputs for ticks {missing:?}");
    let late = sh.received.values().filter(|(_, late)| *late).count();
    assert!(
        late * 10 < sh.received.len(),
        "too many late inputs: {late}/{}",
        sh.received.len()
    );
}

#[test]
fn clock_converges_under_latency_and_jitter() {
    let cond = NetConditions {
        latency: Duration::from_millis(15),
        jitter: Duration::from_millis(10),
        ..Default::default()
    };
    let srv = FakeServer::start(ServerOpts {
        down: cond,
        ..Default::default()
    });
    let mut o = opts(srv.addr);
    o.netsim = cond;
    let mut c = TestClient::connect(o).unwrap();
    pump(&mut c, 4 * S, |_, _| {});
    let st = c.stats();
    let sh = srv.shared();
    let since = sh.server_tick - 60;
    let tail: Vec<i16> = sh
        .leads
        .iter()
        .filter(|(t, _)| *t >= since)
        .map(|l| l.1)
        .collect();
    let mean = tail.iter().map(|&l| l as f64).sum::<f64>() / tail.len() as f64;
    assert!(
        mean >= 1.0 && mean <= st.target_lead_ticks as f64 + 2.0,
        "mean lead {mean}, stats {st:?}"
    );
    assert!(
        (st.lead_ticks - st.target_lead_ticks).abs() < 1.5,
        "stats {st:?}"
    );
    assert!(st.rtt_ms > 20.0 && st.rtt_ms < 120.0, "rtt {}", st.rtt_ms);
    // Late inputs only possible during the first alignment.
    let late_tail = sh
        .received
        .range(since..)
        .filter(|(_, (_, late))| *late)
        .count();
    assert_eq!(late_tail, 0);
}

#[test]
fn frames_with_loss_dupes_and_reordering_apply_in_order() {
    let srv = FakeServer::start(ServerOpts {
        other_input: Input(Input::RIGHT | Input::BOMB),
        down: NetConditions {
            latency: Duration::from_millis(5),
            jitter: Duration::from_millis(25),
            loss: 0.1,
            duplicate: 0.3,
        },
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    let ev = pump(&mut c, 3 * S, |c, _| c.set_input(0, Input(Input::LEFT)));
    let conf = c.confirmed().unwrap().clone();
    let sh = srv.shared();
    assert!(conf.tick > 100);
    assert_eq!(
        Some(&bg_client_core::SimState::checksum(&conf)),
        sh.checksums.get(&conf.tick)
    );
    let server_events: Vec<_> = sh
        .events
        .iter()
        .filter(|(t, _)| *t <= conf.tick)
        .cloned()
        .collect();
    assert_eq!(confirmed_events(&ev), server_events);
    assert_eq!(c.stats().desyncs, 0);
    assert_eq!(sh.state_sync_requests, 0);
}

#[test]
fn checksum_mismatch_desyncs_and_recovers_via_state_sync() {
    let srv = FakeServer::start(ServerOpts {
        corrupt_checksum_at: Some(40),
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    let ev = pump(&mut c, 2 * S, |_, _| {});
    assert!(
        ev.iter()
            .any(|e| matches!(e, ClientEvent::Desync { tick: 40 })),
        "{ev:?}"
    );
    let st = c.stats();
    assert_eq!(st.desyncs, 1);
    assert!(st.resyncs >= 1);
    let conf = c.confirmed().unwrap();
    let sh = srv.shared();
    assert!(sh.state_sync_requests >= 1);
    assert!(conf.tick > 80, "confirmed stuck at {}", conf.tick);
    assert_eq!(
        Some(&bg_client_core::SimState::checksum(conf)),
        sh.checksums.get(&conf.tick)
    );
}

#[test]
fn spectator_late_join_starts_from_state_sync() {
    let srv = FakeServer::start(ServerOpts {
        start_immediately: true,
        other_input: Input(Input::RIGHT),
        ..Default::default()
    });
    std::thread::sleep(Duration::from_millis(500));
    let mut o = opts(srv.addr);
    o.spectator = true;
    o.players.clear();
    let mut c = TestClient::connect(o).unwrap();
    let ev = pump(&mut c, 2 * S, |_, _| {});
    assert!(ev.iter().any(|e| matches!(e, ClientEvent::MatchStarted)));
    assert!(c.my_slots().is_empty());
    let conf = c.confirmed().unwrap().tick;
    let pred = c.predicted().unwrap().tick;
    let sh = srv.shared();
    assert!(
        conf + 10 >= sh.server_tick,
        "conf {conf} server {}",
        sh.server_tick
    );
    assert!(pred >= conf && pred <= conf + 10);
    assert!(sh.ack_only_packets > 30);
    assert!(sh.received.is_empty(), "spectators send no inputs");
}

#[test]
fn falling_too_far_behind_requests_state_sync() {
    let srv = FakeServer::start(ServerOpts {
        newest_only: true,
        blackout: Some((30, 100)),
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    pump(&mut c, Duration::from_millis(2500), |_, _| {});
    let conf = c.confirmed().unwrap().tick;
    let sh = srv.shared();
    assert!(sh.state_sync_requests >= 1);
    assert!(
        conf + 10 >= sh.server_tick,
        "conf {conf} server {}",
        sh.server_tick
    );
}

#[test]
fn prediction_matches_server_when_inputs_are_constant() {
    let srv = FakeServer::start(ServerOpts {
        other_input: Input(Input::LEFT),
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    c.set_input(0, Input(Input::RIGHT));
    let start = Instant::now();
    let mut seen = Vec::new();
    pump(&mut c, Duration::from_millis(2500), |c, _| {
        if start.elapsed() > S
            && let (Some(p), Some(conf)) = (c.predicted(), c.confirmed())
            && p.tick > conf.tick
        {
            seen.push((p.tick, bg_client_core::SimState::checksum(p)));
        }
    });
    assert!(seen.len() > 30, "only {} predicted samples", seen.len());
    let sh = srv.shared();
    let mut compared = 0;
    for (t, ck) in seen {
        if let Some(s) = sh.checksums.get(&t) {
            assert_eq!(*s, ck, "prediction diverged at tick {t}");
            compared += 1;
        }
    }
    assert!(compared > 30);
}

#[test]
fn reconnects_with_token_after_tcp_drop() {
    let srv = FakeServer::start(ServerOpts::default());
    let mut o = opts(srv.addr);
    o.auto_reconnect = true;
    let mut c = TestClient::connect(o).unwrap();
    pump(&mut c, Duration::from_millis(500), |_, _| {});
    srv.kill_tcp();
    let ev = pump(&mut c, Duration::from_millis(1500), |_, _| {});
    let pos_r = ev
        .iter()
        .position(|e| matches!(e, ClientEvent::Reconnecting))
        .expect("Reconnecting");
    let pos_c = ev.iter().position(connected).expect("Connected again");
    assert!(pos_r < pos_c);
    assert!(c.in_match());
    let sh = srv.shared();
    assert_eq!(sh.hellos.len(), 2);
    assert!(matches!(
        sh.hellos[1],
        C2S::Hello {
            reconnect: Some(RECONNECT),
            ..
        }
    ));
}

#[test]
fn tcp_drop_without_auto_reconnect_disconnects() {
    let srv = FakeServer::start(ServerOpts::default());
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    pump(&mut c, Duration::from_millis(300), |_, _| {});
    srv.kill_tcp();
    let e = wait_for(&mut c, S, |e| matches!(e, ClientEvent::Disconnected { .. }));
    assert!(e.is_some());
    assert!(c.is_closed());
}

#[test]
fn garbage_udp_is_ignored_and_counted() {
    let srv = FakeServer::start(ServerOpts {
        garbage_per_tick: 1,
        ..Default::default()
    });
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    pump(&mut c, S, |_, _| {});
    let st = c.stats();
    assert!(st.garbage_packets > 20, "{st:?}");
    assert!(c.confirmed().unwrap().tick > 30);
    assert_eq!(st.desyncs, 0);
}

/// A client whose polls stall does bounded work per poll and skips a large backlog with
/// a state sync instead of simulating it tick by tick (no catch-up death spiral).
#[test]
fn stalled_client_does_bounded_work_and_resyncs() {
    use bg_client_core::engine::{MAX_APPLY_PER_POLL, MAX_PREDICT_STEPS_PER_POLL};
    let srv = FakeServer::start(ServerOpts::default());
    let mut c = TestClient::connect(opts(srv.addr)).unwrap();
    pump(&mut c, Duration::from_millis(500), |_, _| {});
    let conf0 = c.confirmed().unwrap().tick;
    let pred0 = c.predicted().unwrap().tick;
    assert!(conf0 > 5);
    // Stall for 1.5 s (90 ticks).
    std::thread::sleep(Duration::from_millis(1500));
    c.poll(Instant::now());
    let conf1 = c.confirmed().unwrap().tick;
    let pred1 = c.predicted().unwrap().tick;
    assert!(
        conf1 <= conf0 + MAX_APPLY_PER_POLL,
        "applied {} frames in one poll",
        conf1 - conf0
    );
    // Prediction was rebased on the new confirmed world and stepped a bounded amount.
    assert!(
        pred1 <= conf1 + MAX_PREDICT_STEPS_PER_POLL,
        "{pred0} -> {pred1}"
    );
    assert!(c.local_tick() >= pred0 + 80, "the clock keeps real time");
    pump(&mut c, Duration::from_millis(1500), |_, _| {});
    let sh = srv.shared();
    assert!(sh.state_sync_requests >= 1, "backlog not skipped via sync");
    let conf = c.confirmed().unwrap().tick;
    assert!(
        conf + 10 >= sh.server_tick,
        "conf {conf} server {}",
        sh.server_tick
    );
    assert_eq!(c.stats().desyncs, 0);
}
