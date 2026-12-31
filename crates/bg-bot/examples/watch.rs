//! Watch an offline bot match as ASCII frames (debugging aid).
//!
//! `cargo run -p bg-bot --example watch -- [players] [every] [ticks] [difficulties] [seed]`
//! e.g. `-- 4 60 3000 mmhe` prints a frame every 60 ticks. Difficulties cycle over
//! slots (`e`asy, `m`edium, `h`ard). Seeds match `harness::run_offline_match`.
//!
//! Environment switches:
//! - `DEATHS=1`: only print deaths/draws, each with the frames leading up to it and
//!   every bot's danger view (see `Bot::debug_view`).
//! - `GOALS=1`: print each bot's goal every 20 ticks.
//! - `NOGHOSTS=1`: disable revenge ghosts.

use bg_bot::{Bot, BotDifficulty};
use bg_sim::{
    Event, Input, MapSpec, MatchConfig, Mode, PlayerSetup, RoundOutcome, Rules, TickInput, World,
};
use std::collections::VecDeque;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let arg = |i: usize, d: u32| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let n = arg(1, 4).clamp(1, 32) as u8;
    let every = arg(2, 60).max(1);
    let ticks = arg(3, 3000);
    let diffs: Vec<BotDifficulty> = a
        .get(4)
        .map(|s| s.as_str())
        .unwrap_or("m")
        .chars()
        .map(|c| match c {
            'e' => BotDifficulty::Easy,
            'h' => BotDifficulty::Hard,
            _ => BotDifficulty::Medium,
        })
        .collect();
    let seed = arg(5, 1) as u64;
    let deaths_only = std::env::var("DEATHS").is_ok();
    let goals = std::env::var("GOALS").is_ok();

    let rules = Rules {
        countdown_ticks: 10,
        round_over_ticks: 10,
        rounds_to_win: u8::MAX,
        ghosts: std::env::var("NOGHOSTS").is_err(),
        ..Rules::default()
    };
    let cfg = MatchConfig {
        rules,
        mode: Mode::FreeForAll,
        map: MapSpec::Generated {
            width: 15,
            height: 13,
        },
        seed,
        slot_count: n,
        players: (0..n)
            .map(|i| {
                let setup = PlayerSetup {
                    name: format!("b{i}"),
                    skin: 0,
                    color: i,
                    team: None,
                };
                (i, setup)
            })
            .collect(),
    };
    let mut w = World::new(cfg).expect("valid config");
    let mut bots: Vec<Bot> = (0..n as usize)
        .map(|i| {
            Bot::new(
                diffs[i % diffs.len()],
                seed.wrapping_mul(31).wrapping_add(i as u64),
            )
        })
        .collect();
    let mut ev = Vec::new();
    let mut input = TickInput {
        inputs: vec![Input::NONE; n as usize],
        commands: vec![],
    };
    let mut history: VecDeque<String> = VecDeque::new();
    for _ in 0..ticks {
        for (i, bot) in bots.iter_mut().enumerate() {
            input.inputs[i] = bot.decide(&w, i as u8);
        }
        ev.clear();
        w.step(&input, &mut ev);

        let frame = frame(&w, &bots, &input);
        if goals && w.tick.is_multiple_of(20) {
            for (i, bot) in bots.iter().enumerate() {
                if let (Some(goal), Some(p)) = (
                    bot.debug_view(&w, i as u8).lines().next(),
                    w.player(i as u8),
                ) {
                    println!("t{} {goal} at ({},{})", w.tick, p.x / 1024, p.y / 1024);
                }
            }
        }
        history.push_back(frame.clone());
        if history.len() > 31 {
            history.pop_front();
        }
        for e in &ev {
            let interesting = matches!(
                e,
                Event::PlayerDied { .. }
                    | Event::RoundEnded {
                        outcome: RoundOutcome::Draw,
                        ..
                    }
            );
            if deaths_only && interesting {
                println!("===== t{} {e:?}", w.tick);
                for h in history.iter().step_by(10) {
                    print!("{h}");
                }
            } else if !deaths_only && !goals {
                match e {
                    Event::PlayerDied { .. }
                    | Event::RoundEnded { .. }
                    | Event::BombPlaced { .. }
                    | Event::PowerupCollected { .. } => println!("t{} {e:?}", w.tick),
                    _ => {}
                }
            }
        }
        if !deaths_only && !goals && w.tick.is_multiple_of(every) {
            print!("{frame}");
        }
    }
}

fn frame(w: &World, bots: &[Bot], input: &TickInput) -> String {
    let mut s = w.debug_ascii();
    for (i, b) in bots.iter().enumerate() {
        s += &b.debug_view(w, i as u8);
    }
    for p in w.players.iter().flatten() {
        s += &format!(
            "  p{} {:?} ({},{}) in={:?} bombs {}/{} fire {} speed {} curse {:?}\n",
            p.id,
            p.life,
            p.x,
            p.y,
            input.inputs[p.id as usize],
            p.bombs_active,
            p.bomb_cap,
            p.fire,
            p.speed,
            p.curse
        );
    }
    for b in &w.bombs {
        s += &format!(
            "  bomb {} owner {} {:?} tile {:?} explode_at {} {:?} ghost {}\n",
            b.id,
            b.owner,
            b.kind,
            b.tile(),
            b.explode_at,
            b.motion,
            b.from_ghost
        );
    }
    s
}
