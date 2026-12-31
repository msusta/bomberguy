//! Match tests: tick loop, frames, inputs, state sync, reconnect, stats. Need a working sim.

mod common;

use bg_proto::netsim::NetConditions;
use bg_proto::replay::ReplayReader;
use bg_proto::{C2S, S2C};
use bg_sim::{Command, Input, TickInput, World};
use common::*;
use std::time::Duration;

const RIGHT: Input = Input(Input::RIGHT);

#[test]
fn match_start_and_inputs_land_at_their_tick() {
    let (_server, a, _b, config, slot_a, slot_b) = two_player_match(test_config());
    assert_ne!(slot_a, slot_b);
    assert!(config.slot_count as usize >= 20, "spare slots for joins");
    assert_eq!(config.players.len(), 2);

    let mut col = Collector::default();
    assert!(col.pump(&a, T, |c| c.server_tick >= 5));
    let s = col.server_tick;
    let first = s + 10;
    let sent: Vec<Vec<Input>> = (0..8)
        .map(|i| {
            vec![if i == 7 {
                Input(Input::RIGHT | Input::BOMB)
            } else {
                RIGHT
            }]
        })
        .collect();
    a.send_inputs(col.contiguous, first, sent.clone());
    // Duplicate packet is harmless.
    a.send_inputs(col.contiguous, first, sent.clone());
    assert!(col.pump(&a, T, |c| c.contiguous >= first + 20));
    for i in 0..8u32 {
        let f = &col.frames[&(first + i)];
        assert_eq!(f.inputs.len(), config.slot_count as usize);
        assert_eq!(
            f.inputs[slot_a as usize],
            sent[i as usize][0],
            "tick {}",
            first + i
        );
        assert_eq!(f.inputs[slot_b as usize], Input::NONE);
        assert_ne!(f.checksum, 0);
    }
    // Before: neutral. After: last input repeated without BOMB/ACTION.
    assert_eq!(
        col.frames[&(first - 1)].inputs[slot_a as usize],
        Input::NONE
    );
    for t in first + 8..first + 20 {
        assert_eq!(col.frames[&t].inputs[slot_a as usize], RIGHT, "tick {t}");
    }
    assert_eq!(col.input_ack, first + 7);
}

#[test]
fn lead_and_input_ack_semantics() {
    let (_server, a, _b, _config, slot_a, _) = two_player_match(test_config());
    let mut col = Collector::default();
    assert!(col.pump(&a, T, |c| c.server_tick >= 5));
    // Early by ~5 ticks.
    let s = col.server_tick;
    a.send_inputs(col.contiguous, s + 1, vec![vec![RIGHT]; 5]);
    assert!(col.pump(&a, T, |c| c.input_ack == s + 5));
    assert!((2..=5).contains(&col.lead), "lead {}", col.lead);

    // Late: ticks already simulated are dropped but acknowledged, lead goes negative.
    assert!(col.pump(&a, T, |c| c.server_tick >= s + 30));
    let s2 = col.server_tick;
    let late_first = s2 - 5;
    a.send_inputs(
        col.contiguous,
        late_first,
        vec![vec![Input(Input::UP | Input::BOMB)]; 3],
    );
    assert!(col.pump(&a, T, |c| c.input_ack == late_first + 2));
    assert!(col.lead < 0, "lead {}", col.lead);
    assert!(col.pump(&a, T, |c| c.contiguous >= s2 + 10));
    for t in late_first..s2 + 10 {
        assert_ne!(
            col.frames[&t].inputs[slot_a as usize].0 & Input::UP,
            Input::UP,
            "late input used at {t}"
        );
    }

    // Far future (> 2 s ahead) is dropped and not acknowledged.
    let s3 = col.server_tick;
    a.send_inputs(col.contiguous, s3 + 1000, vec![vec![RIGHT]; 2]);
    col.pump(&a, Duration::from_millis(300), |_| false);
    assert_eq!(col.input_ack, late_first + 2);
}

#[test]
fn frame_redundancy_until_acked() {
    let (_server, a, _b, _config, _, _) = two_player_match(test_config());
    // Never ack: every packet repeats everything from tick 1 while <= 32 behind.
    let mut saw_multi = false;
    assert!(a.frames_until(T, |server_tick, _, _, frames| {
        if server_tick <= 32 && !frames.is_empty() {
            assert_eq!(frames[0].tick, 1);
            assert_eq!(frames.last().unwrap().tick, server_tick);
            assert_eq!(frames.len() as u32, server_tick);
            saw_multi |= frames.len() > 3;
        }
        server_tick > 40
    }));
    assert!(saw_multi);
    // Far behind: newest frames only.
    assert!(a.frames_until(T, |server_tick, _, _, frames| {
        !frames.is_empty() && frames.last().unwrap().tick == server_tick && frames.len() == 32
    }));
    // Ack a recent tick: packets start right after it.
    let mut acked = 0;
    assert!(a.frames_until(T, |server_tick, _, _, frames| {
        if acked == 0 {
            acked = server_tick;
            a.send_inputs(acked, 0, vec![]);
            return false;
        }
        a.send_inputs(acked, 0, vec![]);
        frames.first().is_some_and(|f| f.tick == acked + 1)
    }));
}

/// Apply frames to a local world, compare checksums every tick, then state sync.
#[test]
fn local_sim_and_state_sync_match_server() {
    let (_server, mut a, _b, config, slot_a, _) = two_player_match(test_config());
    let mut world = World::new(config).unwrap();
    let mut col = Collector::default();
    let mut events = Vec::new();
    // Move a bit so the state is not trivial (after the countdown too).
    assert!(col.pump(&a, T, |c| c.server_tick >= 2));
    let inputs: Vec<Vec<Input>> = (0..16)
        .map(|i| {
            vec![if i % 2 == 0 {
                RIGHT
            } else {
                Input(Input::DOWN)
            }]
        })
        .collect();
    a.send_inputs(0, col.server_tick + 3, inputs);
    let mut checked = 0;
    assert!(col.pump(&a, Duration::from_secs(10), |c| {
        while world.tick < c.contiguous {
            let f = &c.frames[&(world.tick + 1)];
            world.step(
                &TickInput {
                    inputs: f.inputs.clone(),
                    commands: f.commands.clone(),
                },
                &mut events,
            );
            assert_eq!(world.tick, f.tick);
            assert_eq!(world.checksum(), f.checksum, "desync at tick {}", f.tick);
            checked += 1;
        }
        world.tick >= 240
    }));
    assert!(checked >= 240);

    a.send(&C2S::RequestStateSync);
    let Some(S2C::StateSync {
        tick,
        world_lz4,
        your_slots,
    }) = a.wait_for(T, |m| matches!(m, S2C::StateSync { .. }))
    else {
        panic!("no state sync")
    };
    assert_eq!(your_slots, vec![(0, slot_a)]);
    let synced: World = bg_proto::codec::decompress(&world_lz4).unwrap();
    assert_eq!(synced.tick, tick);
    assert!(col.pump(&a, T, |c| c.contiguous >= tick));
    assert_eq!(synced.checksum(), col.frames[&tick].checksum);
    while world.tick < tick {
        let f = &col.frames[&(world.tick + 1)];
        world.step(
            &TickInput {
                inputs: f.inputs.clone(),
                commands: f.commands.clone(),
            },
            &mut events,
        );
    }
    assert_eq!(world, synced);

    // Rate limit: two quick requests yield one immediate and one deferred sync.
    std::thread::sleep(Duration::from_millis(600));
    a.send(&C2S::RequestStateSync);
    a.send(&C2S::RequestStateSync);
    let t0 = std::time::Instant::now();
    assert!(
        a.wait_for(T, |m| matches!(m, S2C::StateSync { .. }))
            .is_some()
    );
    assert!(
        a.wait_for(T, |m| matches!(m, S2C::StateSync { .. }))
            .is_some()
    );
    assert!(
        t0.elapsed() >= Duration::from_millis(400),
        "second sync not deferred"
    );
    // Coalesced: no third one.
    assert!(
        a.wait_for(Duration::from_millis(700), |m| matches!(
            m,
            S2C::StateSync { .. }
        ))
        .is_none()
    );
}

#[test]
fn reconnect_within_grace_keeps_slot() {
    let (server, a, mut b, _config, slot_a, _) = two_player_match(bg_server::ServerConfig {
        reconnect_grace: Duration::from_secs(5),
        ..test_config()
    });
    let token = a.reconnect;
    let id = a.client_id;
    drop(a);
    lobby(&mut b, |l| {
        l.clients.iter().any(|c| c.id == id && c.reconnecting)
    })
    .unwrap();
    let mut h = hello(vec![player("alice")]);
    if let C2S::Hello { reconnect, .. } = &mut h {
        *reconnect = Some(token);
    }
    let mut a2 = TestClient::connect_with(server.game_addr, h, NetConditions::default());
    assert_eq!(a2.client_id, id);
    let Some(S2C::StateSync { your_slots, .. }) =
        a2.wait_for(T, |m| matches!(m, S2C::StateSync { .. }))
    else {
        panic!("no state sync after reconnect")
    };
    assert_eq!(your_slots, vec![(0, slot_a)]);
    lobby(&mut b, |l| {
        l.clients.iter().any(|c| c.id == id && !c.reconnecting)
    })
    .unwrap();
    // Inputs from the new connection are used.
    a2.bind_udp();
    let mut col = Collector::default();
    assert!(col.pump(&a2, T, |c| c.server_tick > 0));
    let t = col.server_tick + 5;
    a2.send_inputs(col.contiguous, t, vec![vec![RIGHT]]);
    assert!(col.pump(&a2, T, |c| c.frames.contains_key(&t)));
    assert_eq!(col.frames[&t].inputs[slot_a as usize], RIGHT);
    // No Leave was issued.
    assert!(
        col.frames
            .values()
            .all(|f| !f.commands.contains(&Command::Leave { slot: slot_a }))
    );
}

#[test]
fn leave_after_grace() {
    let (_server, a, mut b, _config, slot_a, _) = two_player_match(bg_server::ServerConfig {
        reconnect_grace: Duration::from_millis(300),
        ..test_config()
    });
    let id = a.client_id;
    drop(a);
    let mut col = Collector::default();
    assert!(col.pump(&b, T, |c| {
        c.frames
            .values()
            .any(|f| f.commands.contains(&Command::Leave { slot: slot_a }))
    }));
    lobby(&mut b, |l| l.clients.iter().all(|c| c.id != id)).unwrap();
}

#[test]
fn end_match_writes_stats_and_replay() {
    let dir = std::env::temp_dir().join(format!("bgend{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let stats = dir.join("stats.json");
    let replays = dir.join("replays");
    let (_server, mut a, mut b, config, _, _) = two_player_match(bg_server::ServerConfig {
        stats_path: Some(stats.clone()),
        replays_dir: Some(replays.clone()),
        ..test_config()
    });
    let mut col = Collector::default();
    assert!(col.pump(&a, T, |c| c.server_tick >= 30));
    // Non-host cannot end it.
    b.send(&C2S::EndMatch);
    assert!(
        b.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("only the host"))
        )
        .is_some()
    );
    a.send(&C2S::EndMatch);
    let Some(S2C::MatchEnd(result)) = a.wait_for(T, |m| matches!(m, S2C::MatchEnd(_))) else {
        panic!("no MatchEnd")
    };
    let names: Vec<&str> = result.players.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(names, vec!["alice", "bob"]);
    let Some(S2C::Scoreboard(sb)) =
        b.wait_for(T, |m| matches!(m, S2C::Scoreboard(v) if !v.is_empty()))
    else {
        panic!("no scoreboard")
    };
    assert_eq!(sb.len(), 2);
    assert!(sb.iter().all(|e| e.matches == 1));
    lobby(&mut a, |l| {
        l.phase == bg_proto::LobbyPhase::Lobby && l.clients.iter().all(|c| !c.ready)
    })
    .unwrap();

    let on_disk: Vec<bg_proto::ScoreEntry> =
        serde_json::from_slice(&std::fs::read(&stats).unwrap()).unwrap();
    assert_eq!(on_disk, sb);

    // Replay holds the config and contiguous frames.
    let files: Vec<_> = std::fs::read_dir(&replays).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    let name = files[0].file_name().into_string().unwrap();
    assert!(name.ends_with("Z.bgr"), "{name}");
    let mut r = ReplayReader::open(std::fs::File::open(files[0].path()).unwrap()).unwrap();
    assert_eq!(r.header.config, config);
    let mut n = 0;
    while let Some(f) = r.next_frame().unwrap() {
        n += 1;
        assert_eq!(f.tick, n);
    }
    assert!(n >= 30);
    assert!(n < 30 + 120, "{n}");
    std::fs::remove_dir_all(&dir).ok();

    // A new match can start afterwards.
    a.send(&C2S::StartMatch);
    assert!(
        a.wait_for(T, |m| matches!(m, S2C::MatchStart { .. }))
            .is_some()
    );
}

#[test]
fn mid_match_join_gets_slot_via_join_command() {
    let (server, a, _b, config, _, _) = two_player_match(test_config());
    let mut c = TestClient::connect(server.game_addr, "carol");
    let Some(S2C::StateSync { your_slots, .. }) =
        c.wait_for(T, |m| matches!(m, S2C::StateSync { .. }))
    else {
        panic!("no state sync for late joiner")
    };
    assert_eq!(your_slots.len(), 1);
    let slot = your_slots[0].1;
    assert!((slot as usize) < config.slot_count as usize);
    assert!(slot >= 2);
    let mut col = Collector::default();
    assert!(col.pump(&a, T, |c| {
        c.frames.values().any(|f| f.commands.iter().any(|cmd| matches!(cmd, Command::Join { slot: s, setup } if *s == slot && setup.name == "carol")))
    }));
    // Spectating releases the slot.
    c.send(&C2S::SetSpectator(true));
    assert!(
        c.wait_for(
            T,
            |m| matches!(m, S2C::SlotsChanged { your_slots } if your_slots.is_empty())
        )
        .is_some()
    );
    assert!(col.pump(&a, T, |c| {
        c.frames
            .values()
            .any(|f| f.commands.contains(&Command::Leave { slot }))
    }));
}

#[test]
fn autostart_when_ready() {
    let server = start(bg_server::ServerConfig {
        autostart_players: 2,
        ..test_config()
    });
    let mut a = TestClient::connect(server.game_addr, "a");
    let mut b = TestClient::connect(server.game_addr, "b");
    a.send(&C2S::SetReady(true));
    assert!(
        a.wait_for(Duration::from_millis(300), |m| matches!(
            m,
            S2C::MatchStart { .. }
        ))
        .is_none()
    );
    b.send(&C2S::SetReady(true));
    assert!(
        b.wait_for(T, |m| matches!(m, S2C::MatchStart { .. }))
            .is_some()
    );
}

/// Lossy, jittery, duplicating network in both directions: redundancy must deliver every
/// input that was sent early enough, and every frame.
#[test]
fn netsim_loss_and_jitter() {
    let net = NetConditions {
        latency: Duration::from_millis(15),
        jitter: Duration::from_millis(10),
        loss: 0.10,
        duplicate: 0.05,
    };
    let server = start(bg_server::ServerConfig {
        netsim: net,
        ..test_config()
    });
    let mut a = TestClient::connect_with(server.game_addr, hello(vec![player("a")]), net);
    let b = TestClient::connect(server.game_addr, "b");
    a.bind_udp();
    b.bind_udp();
    a.send(&C2S::StartMatch);
    let Some(S2C::MatchStart { your_slots, .. }) =
        a.wait_for(T, |m| matches!(m, S2C::MatchStart { .. }))
    else {
        panic!()
    };
    let slot = your_slots[0].1 as usize;
    let pattern = |t: u32| {
        if t % 3 == 0 {
            Input(Input::UP)
        } else {
            Input(Input::LEFT)
        }
    };
    let mut col = Collector::default();
    let mut start_tick = None;
    let ok = {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        let mut done = false;
        while std::time::Instant::now() < end {
            if let Some(bg_proto::UdpS2C::Frames {
                server_tick,
                input_ack,
                lead,
                frames,
            }) = a.udp_recv()
            {
                col.absorb(server_tick, input_ack, lead, &frames);
                let st = *start_tick.get_or_insert(server_tick + 10);
                // Send everything unacknowledged up to 8 ticks ahead (max 16).
                let target = col.server_tick + 8;
                let first = (col.input_ack + 1).max(st).max(target.saturating_sub(15));
                if target >= first {
                    a.send_inputs(
                        col.contiguous,
                        first,
                        (first..=target).map(|t| vec![pattern(t)]).collect(),
                    );
                }
                if col.contiguous >= st + 120 {
                    done = true;
                    break;
                }
            }
        }
        done
    };
    assert!(
        ok,
        "contiguous {} server {}",
        col.contiguous, col.server_tick
    );
    let st = start_tick.unwrap();
    let mut wrong = 0;
    for t in st..st + 120 {
        if col.frames[&t].inputs[slot] != pattern(t) {
            wrong += 1;
        }
    }
    // Inputs are sent ~8 ticks (133 ms) early with 15-25 ms one-way delay; with 16-fold
    // redundancy nothing should be missing.
    assert_eq!(wrong, 0, "{wrong} of 120 inputs missing");
}

/// Manual timing check: `cargo test -p bg-server --test game tick_jitter -- --ignored --nocapture`.
/// Measures arrival spacing of frame packets on loopback (includes client-side noise).
#[test]
#[ignore = "timing measurement; noisy on loaded machines"]
fn tick_jitter() {
    let (_server, a, _b, _config, _, _) = two_player_match(test_config());
    let mut col = Collector::default();
    let mut arrivals = Vec::new();
    let mut last_tick = 0;
    assert!(col.pump(&a, Duration::from_secs(10), |c| {
        if c.server_tick > last_tick {
            last_tick = c.server_tick;
            arrivals.push((c.server_tick, std::time::Instant::now()));
        }
        c.server_tick >= 600
    }));
    let (t0, i0) = arrivals[10];
    let mut max_dev = 0f64;
    let mut sum_sq = 0f64;
    let mut n = 0;
    for &(t, at) in &arrivals[10..] {
        let ideal = (t - t0) as f64 * 1000.0 / 60.0;
        let actual = at.duration_since(i0).as_secs_f64() * 1000.0;
        let dev = actual - ideal;
        max_dev = max_dev.max(dev.abs());
        sum_sq += dev * dev;
        n += 1;
    }
    println!(
        "ticks {n}: rms deviation {:.3} ms, max {:.3} ms",
        (sum_sq / n as f64).sqrt(),
        max_dev
    );
}

/// A TCP drop mid-match marks the slot disconnected in the sim; reconnecting marks it
/// connected again (both as `Command::SetConnected` in frames).
#[test]
fn tcp_drop_and_reconnect_issue_set_connected() {
    let (server, a, b, _config, slot_a, _) = two_player_match(bg_server::ServerConfig {
        reconnect_grace: Duration::from_secs(5),
        ..test_config()
    });
    let has = |c: &Collector, connected: bool| {
        c.frames.values().any(|f| {
            f.commands.contains(&Command::SetConnected {
                slot: slot_a,
                connected,
            })
        })
    };
    let token = a.reconnect;
    let mut col = Collector::default();
    assert!(col.pump(&b, T, |c| c.server_tick > 3));
    assert!(!has(&col, false));
    drop(a);
    assert!(col.pump(&b, T, |c| has(c, false)), "no SetConnected(false)");
    assert!(!has(&col, true));
    let mut h = hello(vec![player("alice")]);
    if let C2S::Hello { reconnect, .. } = &mut h {
        *reconnect = Some(token);
    }
    let _a2 = TestClient::connect_with(server.game_addr, h, NetConditions::default());
    assert!(col.pump(&b, T, |c| has(c, true)), "no SetConnected(true)");
    // The slot was kept, not released.
    assert!(
        col.frames
            .values()
            .all(|f| !f.commands.contains(&Command::Leave { slot: slot_a }))
    );
}

/// `C2S::Leave` frees the slot at once (no reconnect grace), so a new client fits.
#[test]
fn leave_frees_slot_immediately() {
    let mut cfg = bg_server::ServerConfig {
        reconnect_grace: Duration::from_secs(60),
        ..test_config()
    };
    cfg.rules.max_players = 2;
    let (server, mut a, mut b, _config, slot_a, _) = two_player_match(cfg);
    let id = a.client_id;
    // Full: a third player is rejected.
    assert!(
        TestClient::try_connect_with(
            server.game_addr,
            hello(vec![player("carol")]),
            NetConditions::default()
        )
        .is_err()
    );
    a.send(&C2S::Leave);
    lobby(&mut b, |l| l.clients.iter().all(|c| c.id != id)).expect("a removed");
    let mut col = Collector::default();
    assert!(col.pump(&b, T, |c| {
        c.frames
            .values()
            .any(|f| f.commands.contains(&Command::Leave { slot: slot_a }))
    }));
    let c = TestClient::try_connect_with(
        server.game_addr,
        hello(vec![player("carol")]),
        NetConditions::default(),
    );
    assert!(c.is_ok(), "slot not freed: {:?}", c.err());
}

/// Real client: `disconnect()` mid-match frees the slot at once (the server must read
/// `Leave` before noticing the closed socket, never "holding slots for reconnect").
#[test]
fn client_disconnect_mid_match_is_a_clean_leave() {
    use bg_client_core::{Client, ClientEvent, ConnectOptions};
    let server = start(bg_server::ServerConfig {
        reconnect_grace: Duration::from_secs(60),
        ..test_config()
    });
    let opts = |name: &str| ConnectOptions {
        addr: server.game_addr,
        players: vec![player(name)],
        admin_password: None,
        spectator: false,
        reconnect: None,
        netsim: NetConditions::default(),
        auto_reconnect: true,
    };
    let mut a = Client::connect(opts("alice")).unwrap();
    let mut b = Client::connect(opts("bob")).unwrap();
    let end = std::time::Instant::now() + T;
    let mut started = false;
    while std::time::Instant::now() < end && !(a.in_match() && b.in_match()) {
        let now = std::time::Instant::now();
        a.poll(now);
        b.poll(now);
        // Both connect concurrently, so either may be host.
        if !started && b.lobby().is_some_and(|l| l.clients.len() == 2) {
            if a.is_host() {
                a.send(C2S::StartMatch);
                started = true;
            } else if b.is_host() {
                b.send(C2S::StartMatch);
                started = true;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        a.in_match() && b.in_match(),
        "{} {}",
        a.in_match(),
        b.in_match()
    );
    let a_id = a.client_id().unwrap();
    let end = std::time::Instant::now() + Duration::from_millis(300);
    while std::time::Instant::now() < end {
        let now = std::time::Instant::now();
        a.poll(now);
        b.poll(now);
        std::thread::sleep(Duration::from_millis(5));
    }
    a.disconnect();
    drop(a);
    let end = std::time::Instant::now() + T;
    let mut gone = false;
    while std::time::Instant::now() < end && !gone {
        for ev in b.poll(std::time::Instant::now()) {
            if let ClientEvent::Lobby(l) = ev {
                let me = l.clients.iter().find(|c| c.id == a_id);
                assert!(
                    me.is_none_or(|c| !c.reconnecting),
                    "slot held for reconnect"
                );
                gone = me.is_none();
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(gone, "alice not removed");
}
