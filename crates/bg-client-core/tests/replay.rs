mod common;

use bg_client_core::{GenericReplayPlayer, ReplayPlayer, SimState};
use bg_proto::Frame;
use bg_proto::replay::ReplayWriter;
use bg_sim::{Input, MatchConfig};
use common::{FakeSim, match_config};
use std::path::PathBuf;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("bg-cc-{}-{name}.bgr", std::process::id()))
}

fn write_replay(path: &PathBuf, config: &MatchConfig, ticks: u32) {
    let f = std::fs::File::create(path).unwrap();
    let mut w = ReplayWriter::new(f, "test", 0, config).unwrap();
    let n = config.slot_count as usize;
    for t in 1..=ticks {
        let inputs = (0..n)
            .map(|s| {
                let k = (t / 7 + s as u32) % 5;
                Input(match k {
                    0 => Input::LEFT,
                    1 => Input::RIGHT,
                    2 => Input::BOMB,
                    3 => Input::RIGHT | Input::BOMB,
                    _ => 0,
                })
            })
            .collect();
        w.push(&Frame {
            tick: t,
            inputs,
            commands: vec![],
            checksum: 0,
        })
        .unwrap();
    }
    w.finish().unwrap();
}

#[test]
fn seek_equals_linear_play() {
    let path = temp_path("seek");
    write_replay(&path, &match_config(3), 2000);
    let mut linear = GenericReplayPlayer::<FakeSim>::open(&path).unwrap();
    assert_eq!(linear.last_tick(), 2000);
    let mut sums = vec![linear.world().checksum()];
    let mut events = 0;
    for _ in 0..2000 {
        events += linear.step().len();
        sums.push(linear.world().checksum());
    }
    assert!(events > 0);
    assert!(linear.step().is_empty(), "no-op at end");
    assert_eq!(linear.world().tick, 2000);

    let mut p = GenericReplayPlayer::<FakeSim>::open(&path).unwrap();
    for &t in &[1500u32, 10, 1999, 600, 601, 0, 1200, 1800, 5000, 3] {
        p.seek(t);
        let t = t.min(2000);
        assert_eq!(p.world().tick, t);
        assert_eq!(p.world().checksum(), sums[t as usize], "tick {t}");
    }
    std::fs::remove_file(&path).ok();
}

#[test]
fn truncated_replay_keeps_complete_frames() {
    let path = temp_path("trunc");
    write_replay(&path, &match_config(2), 100);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
    let p = GenericReplayPlayer::<FakeSim>::open(&path).unwrap();
    assert_eq!(p.last_tick(), 99);
    std::fs::write(&path, b"nope").unwrap();
    assert!(GenericReplayPlayer::<FakeSim>::open(&path).is_err());
    std::fs::remove_file(&path).ok();
}

#[test]
#[ignore = "needs sim"]
fn real_world_replay_seek_equals_linear() {
    let path = temp_path("world");
    write_replay(&path, &match_config(4), 1300);
    let mut linear = ReplayPlayer::open(&path).unwrap();
    let mut sums = vec![linear.world().checksum()];
    for _ in 0..linear.last_tick() {
        linear.step();
        sums.push(linear.world().checksum());
    }
    let mut p = ReplayPlayer::open(&path).unwrap();
    for &t in &[1000u32, 5, 1299, 600, 0, 1250] {
        p.seek(t);
        assert_eq!(p.world().tick, t);
        assert_eq!(p.world().checksum(), sums[t as usize]);
    }
    std::fs::remove_file(&path).ok();
}
