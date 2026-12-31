//! Loopback tests with the real `bg_sim::World` on both ends.

mod common;

use bg_client_core::ClientEvent;
use bg_proto::netsim::NetConditions;
use bg_sim::{Input, World};
use common::*;
use std::time::{Duration, Instant};

#[test]
fn real_world_prediction_matches_server_with_constant_inputs() {
    let srv = FakeServer::<World>::start_with(ServerOpts {
        other_input: Input(Input::DOWN),
        ..Default::default()
    });
    let mut c = WorldClient::connect(opts(srv.addr)).unwrap();
    c.set_input(0, Input(Input::RIGHT));
    let start = Instant::now();
    let mut seen = Vec::new();
    let ev = pump(&mut c, Duration::from_millis(2500), |c, _| {
        if start.elapsed() > Duration::from_secs(1)
            && let (Some(p), Some(conf)) = (c.predicted(), c.confirmed())
            && p.tick > conf.tick
        {
            seen.push((p.tick, p.checksum()));
        }
    });
    assert!(ev.iter().any(|e| matches!(e, ClientEvent::MatchStarted)));
    let sh = srv.shared();
    let mut compared = 0;
    for (t, ck) in seen {
        if let Some(s) = sh.checksums.get(&t) {
            assert_eq!(*s, ck, "prediction diverged at tick {t}");
            compared += 1;
        }
    }
    assert!(compared > 30, "compared {compared}");
    assert_eq!(c.stats().desyncs, 0);
}

#[test]
fn real_world_confirmed_state_and_events_match_under_impairment() {
    let srv = FakeServer::<World>::start_with(ServerOpts {
        other_input: Input(Input::LEFT | Input::BOMB),
        down: NetConditions {
            latency: Duration::from_millis(5),
            jitter: Duration::from_millis(25),
            loss: 0.1,
            duplicate: 0.2,
        },
        ..Default::default()
    });
    let mut o = opts(srv.addr);
    o.netsim = NetConditions {
        loss: 0.1,
        jitter: Duration::from_millis(10),
        ..Default::default()
    };
    let mut c = WorldClient::connect(o).unwrap();
    let mut n = 0u32;
    let ev = pump(&mut c, Duration::from_secs(5), |c, _| {
        n += 1;
        let i = match (n / 20) % 4 {
            0 => Input::UP,
            1 => Input::RIGHT | Input::BOMB,
            2 => Input::DOWN,
            _ => Input::LEFT,
        };
        c.set_input(0, Input(i));
    });
    let conf = c.confirmed().unwrap().clone();
    let sh = srv.shared();
    assert!(conf.tick > 200);
    assert_eq!(Some(&conf.checksum()), sh.checksums.get(&conf.tick));
    let server_events: Vec<_> = sh
        .events
        .iter()
        .filter(|(t, _)| *t <= conf.tick)
        .cloned()
        .collect();
    assert!(!server_events.is_empty());
    assert_eq!(confirmed_events(&ev), server_events);
    assert_eq!(c.stats().desyncs, 0);
}
