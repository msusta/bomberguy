//! Offline match harness: bots only, no network. `World::new` + `step` with every
//! slot driven by a `Bot`. Used by tests, tuning and perf measurements.

use crate::{Bot, BotDifficulty};
use bg_sim::{
    Event, Input, MapSpec, MatchConfig, Mode, Phase, PlayerSetup, RoundOutcome, Rules, TickInput,
    World,
};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct OfflineMatch {
    /// One bot per slot, slot `i` gets `bots[i]`.
    pub bots: Vec<BotDifficulty>,
    pub rules: Rules,
    pub map: MapSpec,
    /// Teams mode: team of slot `i` is `i % teams`.
    pub mode: Mode,
    pub seed: u64,
    /// Stop after this many rounds have ended.
    pub rounds: u32,
    /// Hard stop (ticks), in case rounds never end.
    pub max_ticks: u32,
    /// Measure `decide` durations.
    pub time_decisions: bool,
}

impl OfflineMatch {
    /// FFA on a generated map, fast countdowns, rounds never reach a match end.
    pub fn new(bots: Vec<BotDifficulty>, width: u8, height: u8, rounds: u32, seed: u64) -> Self {
        OfflineMatch {
            bots,
            rules: Rules {
                countdown_ticks: 10,
                round_over_ticks: 10,
                rounds_to_win: u8::MAX,
                ..Rules::default()
            },
            map: MapSpec::Generated { width, height },
            mode: Mode::FreeForAll,
            seed,
            rounds,
            max_ticks: rounds.saturating_mul(200 * 60),
            time_decisions: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub rounds: u32,
    pub ticks: u32,
    /// Round wins per slot.
    pub wins: Vec<u32>,
    pub team_wins: Vec<u32>,
    pub draws: u32,
    /// Rounds that reached sudden death.
    pub sudden_deaths: u32,
    pub deaths: u32,
    /// Deaths credited by the sim to the victim's own bomb. The sim credits the owner
    /// of the last bomb in a chain, so this includes some traps set by others.
    pub suicides: u32,
    /// Suicides where no other player's bomb exploded on that tick (self-inflicted).
    pub pure_suicides: u32,
    /// Deaths without a killer (crushed by sudden death blocks).
    pub crushed: u32,
    pub kills: u32,
    /// Kills credited to ghosts' bombs.
    pub ghost_kills: u32,
    /// Per-slot deaths / suicides.
    pub slot_deaths: Vec<u32>,
    pub slot_suicides: Vec<u32>,
    /// Kills credited per slot (excluding suicides).
    pub slot_kills: Vec<u32>,
    /// Powerups collected per slot (skulls included).
    pub slot_powerups: Vec<u32>,
    /// Soft blocks destroyed by each slot's bombs.
    pub slot_blocks: Vec<u32>,
    /// Ticks alive in play without pressing a direction, per slot.
    pub slot_idle: Vec<u32>,
    /// Ticks whose direction is the reverse of the previous tick's, per slot.
    pub slot_reversals: Vec<u32>,
    /// Bombs placed per slot.
    pub slot_bombs: Vec<u32>,
    /// Per-slot deaths by sudden-death blocks.
    pub slot_crushed: Vec<u32>,
    /// `decide` timings in microseconds (only if `time_decisions`).
    pub decide_p50_us: u32,
    pub decide_p99_us: u32,
    pub decide_max_us: u32,
    pub decisions: u64,
    /// Mean round length in ticks.
    pub mean_round_ticks: u32,
}

impl Summary {
    pub fn suicide_rate(&self) -> f64 {
        if self.deaths == 0 {
            0.0
        } else {
            self.suicides as f64 / self.deaths as f64
        }
    }
}

pub fn run_offline_match(m: &OfflineMatch) -> anyhow::Result<Summary> {
    let n = m.bots.len();
    anyhow::ensure!(n > 0 && n <= bg_sim::MAX_PLAYERS, "bad bot count {n}");
    let teams = match m.mode {
        Mode::Teams { teams } => Some(teams),
        Mode::FreeForAll => None,
    };
    let players = (0..n)
        .map(|i| {
            (
                i as u8,
                PlayerSetup {
                    name: format!("bot{i}"),
                    skin: 0,
                    color: i as u8,
                    team: teams.map(|t| i as u8 % t),
                },
            )
        })
        .collect();
    let config = MatchConfig {
        rules: m.rules.clone(),
        mode: m.mode,
        map: m.map.clone(),
        seed: m.seed,
        slot_count: n as u8,
        players,
    };
    let mut world = World::new(config)?;
    let mut bots: Vec<Bot> = m
        .bots
        .iter()
        .enumerate()
        .map(|(i, &d)| Bot::new(d, m.seed.wrapping_mul(31).wrapping_add(i as u64)))
        .collect();
    let mut s = Summary {
        wins: vec![0; n],
        team_wins: vec![0; teams.unwrap_or(0) as usize],
        slot_deaths: vec![0; n],
        slot_suicides: vec![0; n],
        slot_kills: vec![0; n],
        slot_crushed: vec![0; n],
        slot_powerups: vec![0; n],
        slot_bombs: vec![0; n],
        slot_blocks: vec![0; n],
        slot_idle: vec![0; n],
        slot_reversals: vec![0; n],
        ..Summary::default()
    };
    let mut times: Vec<u32> = Vec::new();
    let mut events = Vec::new();
    let mut input = TickInput {
        inputs: vec![Input::NONE; n],
        commands: Vec::new(),
    };
    let mut round_start = 0u32;
    let mut prev_inputs = vec![0u8; n];
    let mut round_ticks_total = 0u64;
    while s.rounds < m.rounds && world.tick < m.max_ticks && !world.is_match_over() {
        let timed =
            m.time_decisions && matches!(world.phase, Phase::Playing | Phase::SuddenDeath { .. });
        for (i, bot) in bots.iter_mut().enumerate() {
            if timed {
                let t0 = Instant::now();
                input.inputs[i] = bot.decide(&world, i as u8);
                times.push(t0.elapsed().as_micros().min(u32::MAX as u128) as u32);
            } else {
                input.inputs[i] = bot.decide(&world, i as u8);
            }
        }
        if timed {
            for i in 0..n {
                if world.player(i as u8).is_some_and(|p| p.is_alive()) {
                    let cur = input.inputs[i].movement_only().0;
                    let prev = prev_inputs[i];
                    if cur == 0 {
                        s.slot_idle[i] += 1;
                    }
                    let rev = |a: u8| ((a & 0b0101) << 1) | ((a & 0b1010) >> 1);
                    if cur != 0 && rev(cur) == prev {
                        s.slot_reversals[i] += 1;
                    }
                    prev_inputs[i] = cur;
                }
            }
        }
        events.clear();
        let before = world.grid.tiles.clone();
        world.step(&input, &mut events);
        for e in &events {
            match e {
                Event::RoundStarted { .. } => round_start = world.tick,
                Event::SuddenDeathStarted => s.sudden_deaths += 1,
                Event::PowerupCollected { by, .. } => s.slot_powerups[*by as usize] += 1,
                Event::BombPlaced { owner, .. } => s.slot_bombs[*owner as usize] += 1,
                Event::BombExploded { owner, tiles, .. } => {
                    let w = world.grid.width as usize;
                    let soft = tiles
                        .iter()
                        .filter(|&&(x, y)| {
                            before.get(y as usize * w + x as usize) == Some(&bg_sim::Tile::Soft)
                        })
                        .count() as u32;
                    if let Some(c) = s.slot_blocks.get_mut(*owner as usize) {
                        *c += soft;
                    }
                }
                Event::PlayerDied { player, killer } => {
                    s.deaths += 1;
                    s.slot_deaths[*player as usize] += 1;
                    match killer {
                        Some(k) if k == player => {
                            s.suicides += 1;
                            let others = events.iter().any(|e| {
                                matches!(e, Event::BombExploded { owner, .. } if owner != player)
                            });
                            if !others {
                                s.pure_suicides += 1;
                            }
                            s.slot_suicides[*player as usize] += 1;
                        }
                        Some(k) => {
                            s.kills += 1;
                            if let Some(c) = s.slot_kills.get_mut(*k as usize) {
                                *c += 1;
                            }
                            let ghost_bomb = world
                                .player(*k)
                                .is_some_and(|p| p.is_alive() && p.invulnerable_until > world.tick)
                                || world.player(*k).is_some_and(|p| {
                                    matches!(p.life, bg_sim::LifeState::Ghost { .. })
                                });
                            if ghost_bomb {
                                s.ghost_kills += 1;
                            }
                        }
                        None => {
                            s.crushed += 1;
                            s.slot_crushed[*player as usize] += 1;
                        }
                    }
                }
                Event::RoundEnded { outcome, .. } => {
                    s.rounds += 1;
                    round_ticks_total += world.tick.saturating_sub(round_start) as u64;
                    match outcome {
                        RoundOutcome::Winner(p) => s.wins[*p as usize] += 1,
                        RoundOutcome::TeamWinner(t) => {
                            if let Some(w) = s.team_wins.get_mut(*t as usize) {
                                *w += 1;
                            }
                        }
                        RoundOutcome::Draw => s.draws += 1,
                    }
                }
                _ => {}
            }
        }
    }
    s.ticks = world.tick;
    if s.rounds > 0 {
        s.mean_round_ticks = (round_ticks_total / s.rounds as u64) as u32;
    }
    if !times.is_empty() {
        times.sort_unstable();
        let pick = |q: usize| times[(times.len() - 1) * q / 100];
        s.decide_p50_us = pick(50);
        s.decide_p99_us = pick(99);
        s.decide_max_us = *times.last().unwrap_or(&0);
        s.decisions = times.len() as u64;
    }
    Ok(s)
}
