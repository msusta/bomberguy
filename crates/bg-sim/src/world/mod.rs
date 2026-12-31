//! Simulation implementation: validation, round setup, match flow and commands.
//!
//! Tick order inside `step` (Playing / SuddenDeath):
//! 1. commands, 2. flame decay, 3. curse expiry, 4. living players in ascending id
//!    (movement incl. kick, BOMB/ACTION, powerup pickup), 5. ghosts, 6. bomb motion
//!    (slide, flight, carry), 7. passable cleanup, 8. explosions (chain queue),
//!    9. sudden-death block, 10. flame deaths + ghost revives, 11. player contact
//!    (curse spreading, swap), 12. time limit, 13. round end check, 14. sudden-death
//!    time cap (draw).

use crate::*;

mod bombs;
mod ghosts;
mod mapgen;
mod players;
mod sudden;
#[cfg(test)]
mod tests;

pub(crate) use ghosts::{
    border_length, border_side, border_side_lengths, ghost_can_throw, ghost_position,
};
pub(crate) use sudden::{spiral_tile, upcoming_drops};

// ---------------------------------------------------------------------------
// Validation / construction
// ---------------------------------------------------------------------------

pub(crate) fn validate(config: &MatchConfig) -> Result<(), ConfigError> {
    if config.slot_count == 0 || config.slot_count as usize > MAX_PLAYERS {
        return Err(ConfigError::SlotCount(config.slot_count));
    }
    config
        .rules
        .validate()
        .map_err(|e| ConfigError::Rules(e.to_string()))?;
    if let Mode::Teams { teams } = config.mode
        && !(2..=4).contains(&teams)
    {
        return Err(ConfigError::Mode(format!(
            "teams must be 2..=4, got {teams}"
        )));
    }
    let mut seen = [false; MAX_PLAYERS];
    for (slot, setup) in &config.players {
        if *slot >= config.slot_count {
            return Err(ConfigError::Player(*slot, "slot out of range".into()));
        }
        if seen[*slot as usize] {
            return Err(ConfigError::Player(*slot, "duplicate slot".into()));
        }
        seen[*slot as usize] = true;
        check_setup(setup, config.mode).map_err(|m| ConfigError::Player(*slot, m))?;
    }
    match &config.map {
        MapSpec::Auto => {}
        MapSpec::Generated { width, height } => {
            let ok = |v: u8| (map::MIN_MAP_SIZE..=map::MAX_MAP_SIZE).contains(&v) && v % 2 == 1;
            if !ok(*width) || !ok(*height) {
                return Err(ConfigError::Map(format!(
                    "generated size {width}x{height} must be odd and in 7..=63"
                )));
            }
        }
        MapSpec::Fixed(m) => m.validate().map_err(ConfigError::Map)?,
    }
    Ok(())
}

fn check_setup(setup: &PlayerSetup, mode: Mode) -> Result<(), String> {
    match (mode, setup.team) {
        (Mode::Teams { teams }, Some(t)) if t < teams => Ok(()),
        (Mode::Teams { teams }, _) => Err(format!("team must be Some(0..{teams})")),
        (Mode::FreeForAll, _) => Ok(()),
    }
}

pub(crate) fn new_world(config: MatchConfig) -> Result<World, ConfigError> {
    validate(&config)?;
    let n = config.slot_count as usize;
    let teams = match config.mode {
        Mode::Teams { teams } => teams as usize,
        Mode::FreeForAll => 0,
    };
    let rng = Rng::new(config.seed, 0xB0B0_5EED);
    let mut players = vec![None; n];
    for (slot, setup) in &config.players {
        players[*slot as usize] = Some(new_player(*slot, setup.clone()));
    }
    let until = config.rules.countdown_ticks;
    let mut w = World {
        config,
        tick: 0,
        round: 1,
        round_start_tick: 0,
        phase: Phase::Countdown { until },
        grid: mapgen::empty_grid(7, 7),
        players,
        bombs: Vec::new(),
        scores: vec![0; n],
        team_scores: vec![0; teams],
        stats: vec![PlayerStats::default(); n],
        pending_joins: Vec::new(),
        rng,
        next_entity: 1,
        round_sides: 0,
    };
    setup_round(&mut w, until);
    Ok(w)
}

fn new_player(id: PlayerId, setup: PlayerSetup) -> Player {
    Player {
        id,
        setup,
        life: LifeState::Waiting,
        x: SUB / 2,
        y: SUB / 2,
        facing: Dir::Down,
        moving: false,
        speed: 0,
        bomb_cap: 0,
        fire: 0,
        bombs_active: 0,
        can_kick: false,
        can_punch: false,
        has_glove: false,
        has_remote: false,
        has_line_bomb: false,
        has_pierce: false,
        curse: None,
        carrying: None,
        stunned_until: 0,
        prev_input: Input::NONE,
        last_dir: None,
        connected: true,
        invulnerable_until: 0,
        bomb_hold_ticks: 0,
    }
}

/// Reset a player to round-start stats (also used by ghost revive).
pub(super) fn reset_player(p: &mut Player, rules: &Rules) {
    p.life = LifeState::Alive;
    p.facing = Dir::Down;
    p.moving = false;
    p.speed = rules.base_speed;
    p.bomb_cap = rules.start_bombs;
    p.fire = rules.start_fire;
    p.bombs_active = 0;
    p.can_kick = rules.start_kick;
    p.can_punch = rules.start_punch;
    p.has_glove = rules.start_glove;
    p.has_remote = rules.start_remote;
    p.has_line_bomb = false;
    p.has_pierce = false;
    p.curse = None;
    p.carrying = None;
    p.stunned_until = 0;
    p.last_dir = None;
    p.invulnerable_until = 0;
    p.bomb_hold_ticks = 0;
}

/// Build the map and spawn every rostered player. Starts a countdown ending at `until`.
fn setup_round(w: &mut World, until: u32) {
    w.bombs.clear();
    w.pending_joins.clear();
    let ids: Vec<usize> = (0..w.players.len())
        .filter(|&i| w.players[i].is_some())
        .collect();
    let (grid, spawns) = mapgen::generate(&mut w.rng, &w.config, ids.len());
    w.grid = grid;
    for (k, &id) in ids.iter().enumerate() {
        let p = w.players[id].as_mut().expect("present");
        reset_player(p, &w.config.rules);
        let (sx, sy) = spawns[k];
        p.x = tile_center(sx as i32);
        p.y = tile_center(sy as i32);
    }
    w.phase = Phase::Countdown { until };
    w.round_sides = alive_sides(w).0;
}

// ---------------------------------------------------------------------------
// Step
// ---------------------------------------------------------------------------

pub(crate) fn step(w: &mut World, input: &TickInput, ev: &mut Vec<Event>) {
    w.tick = w.tick.wrapping_add(1);
    for c in &input.commands {
        apply_command(w, c, ev);
    }
    let inputs: Vec<Input> = (0..w.slot_count())
        .map(|i| input.inputs.get(i).copied().unwrap_or_default())
        .collect();

    match w.phase.clone() {
        Phase::Countdown { until } => {
            if w.tick >= until {
                w.phase = Phase::Playing;
                w.round_start_tick = w.tick;
                ev.push(Event::RoundStarted { round: w.round });
            }
        }
        Phase::Playing | Phase::SuddenDeath { .. } => gameplay(w, &inputs, ev),
        Phase::RoundOver { until, .. } => {
            bombs::decay_flames(w);
            if w.tick >= until {
                next_round_or_match_over(w, ev);
            }
        }
        Phase::MatchOver { .. } => {}
    }

    for (p, inp) in w.players.iter_mut().zip(&inputs) {
        if let Some(p) = p {
            p.prev_input = *inp;
        }
    }
}

fn gameplay(w: &mut World, inputs: &[Input], ev: &mut Vec<Event>) {
    bombs::decay_flames(w);
    players::expire_curses(w, ev);
    players::update_players(w, inputs, ev);
    ghosts::update_ghosts(w, inputs, ev);
    bombs::update_motion(w, ev);
    bombs::cleanup_passable(w);
    bombs::explode(w, ev);
    sudden::update(w, ev);
    players::flame_deaths(w, ev);
    players::contacts(w, ev);
    check_time(w, ev);
    check_round_end(w, ev);
    check_sudden_death_cap(w, ev);
}

/// Hard cap: `sudden_death_max_ticks` after sudden death started the round is a draw.
fn check_sudden_death_cap(w: &mut World, ev: &mut Vec<Event>) {
    let max = w.config.rules.sudden_death_max_ticks;
    if max == 0 || !matches!(w.phase, Phase::SuddenDeath { .. }) {
        return;
    }
    if let Some(start) = sudden::start_tick(w)
        && w.tick >= start.saturating_add(max)
    {
        end_round(w, RoundOutcome::Draw, ev);
    }
}

fn check_time(w: &mut World, ev: &mut Vec<Event>) {
    let r = &w.config.rules;
    if w.phase != Phase::Playing || r.round_time_ticks == 0 {
        return;
    }
    if w.tick.wrapping_sub(w.round_start_tick) >= r.round_time_ticks {
        if r.sudden_death {
            w.phase = Phase::SuddenDeath {
                next_drop: w.tick,
                step: 0,
            };
            ev.push(Event::SuddenDeathStarted);
        } else {
            end_round(w, RoundOutcome::Draw, ev);
        }
    }
}

/// `(number of sides alive, last side seen)`. A side is a player id (FFA) or a team.
pub(super) fn alive_sides(w: &World) -> (u8, Option<u8>) {
    let alive = w.players.iter().flatten().filter(|p| p.is_alive());
    match w.config.mode {
        Mode::FreeForAll => {
            let mut n = 0;
            let mut last = None;
            for p in alive {
                n += 1;
                last = Some(p.id);
            }
            (n, last)
        }
        Mode::Teams { .. } => {
            let mut mask = 0u8;
            let mut last = None;
            for p in alive {
                let t = p.setup.team.unwrap_or(0).min(7);
                mask |= 1 << t;
                last = Some(t);
            }
            (mask.count_ones() as u8, last)
        }
    }
}

fn check_round_end(w: &mut World, ev: &mut Vec<Event>) {
    if !matches!(w.phase, Phase::Playing | Phase::SuddenDeath { .. }) {
        return;
    }
    let (n, last) = alive_sides(w);
    let competitive = w.round_sides >= 2;
    let over = if competitive {
        n <= 1
    } else {
        n == 0 || !w.pending_joins.is_empty()
    };
    if !over {
        return;
    }
    let outcome = match (competitive, n, last) {
        (true, 1, Some(side)) => match w.config.mode {
            Mode::FreeForAll => RoundOutcome::Winner(side),
            Mode::Teams { .. } => RoundOutcome::TeamWinner(side),
        },
        _ => RoundOutcome::Draw,
    };
    end_round(w, outcome, ev);
}

fn end_round(w: &mut World, outcome: RoundOutcome, ev: &mut Vec<Event>) {
    match outcome {
        RoundOutcome::Winner(id) => {
            if let Some(s) = w.scores.get_mut(id as usize) {
                *s += 1;
            }
            if let Some(s) = w.stats.get_mut(id as usize) {
                s.round_wins += 1;
            }
        }
        RoundOutcome::TeamWinner(t) => {
            if let Some(s) = w.team_scores.get_mut(t as usize) {
                *s += 1;
            }
            for p in w.players.iter().flatten() {
                if p.setup.team == Some(t) && p.life != LifeState::Waiting {
                    w.stats[p.id as usize].round_wins += 1;
                }
            }
        }
        RoundOutcome::Draw => {}
    }
    ev.push(Event::RoundEnded {
        round: w.round,
        outcome: outcome.clone(),
    });
    w.phase = Phase::RoundOver {
        outcome,
        until: w.tick.saturating_add(w.config.rules.round_over_ticks),
    };
}

fn match_winner(w: &World) -> Option<RoundOutcome> {
    let need = w.config.rules.rounds_to_win as u16;
    match w.config.mode {
        Mode::FreeForAll => w
            .scores
            .iter()
            .position(|&s| s >= need)
            .map(|i| RoundOutcome::Winner(i as PlayerId)),
        Mode::Teams { .. } => w
            .team_scores
            .iter()
            .position(|&s| s >= need)
            .map(|i| RoundOutcome::TeamWinner(i as u8)),
    }
}

/// Outcome by current scores (EndMatch): unique highest score wins, otherwise draw.
fn outcome_by_scores(w: &World) -> RoundOutcome {
    let scores = match w.config.mode {
        Mode::FreeForAll => &w.scores,
        Mode::Teams { .. } => &w.team_scores,
    };
    let best = scores.iter().copied().max().unwrap_or(0);
    let mut leaders = scores.iter().enumerate().filter(|(_, s)| **s == best);
    match (best, leaders.next(), leaders.next()) {
        (b, Some((i, _)), None) if b > 0 => match w.config.mode {
            Mode::FreeForAll => RoundOutcome::Winner(i as PlayerId),
            Mode::Teams { .. } => RoundOutcome::TeamWinner(i as u8),
        },
        _ => RoundOutcome::Draw,
    }
}

fn next_round_or_match_over(w: &mut World, ev: &mut Vec<Event>) {
    if let Some(outcome) = match_winner(w) {
        ev.push(Event::MatchEnded {
            outcome: outcome.clone(),
        });
        w.phase = Phase::MatchOver { outcome };
        return;
    }
    w.round = w.round.saturating_add(1);
    let until = w.tick.saturating_add(w.config.rules.countdown_ticks);
    setup_round(w, until);
    ev.push(Event::CountdownStarted {
        round: w.round,
        until,
    });
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn first_countdown(w: &World) -> Option<u32> {
    match w.phase {
        Phase::Countdown { until } if w.round == 1 => Some(until),
        _ => None,
    }
}

fn apply_command(w: &mut World, c: &Command, ev: &mut Vec<Event>) {
    match c {
        Command::Join { slot, setup } => {
            let s = *slot as usize;
            if s >= w.slot_count() || w.players[s].is_some() {
                return;
            }
            if check_setup(setup, w.config.mode).is_err() {
                return;
            }
            w.players[s] = Some(new_player(*slot, setup.clone()));
            w.scores[s] = 0;
            w.stats[s] = PlayerStats::default();
            ev.push(Event::PlayerJoined { player: *slot });
            if let Some(until) = first_countdown(w) {
                setup_round(w, until);
            } else {
                w.pending_joins.push((*slot, setup.clone()));
            }
        }
        Command::Leave { slot } => {
            let s = *slot as usize;
            if s >= w.slot_count() || w.players[s].is_none() {
                return;
            }
            let in_round = matches!(w.phase, Phase::Playing | Phase::SuddenDeath { .. });
            if in_round && w.players[s].as_ref().is_some_and(|p| p.is_alive()) {
                kill_player(w, s, None, false, false, ev);
            }
            bombs::drop_carried(w, s);
            bombs::arm_remote_bombs(w, *slot);
            w.players[s] = None;
            w.pending_joins.retain(|(id, _)| id != slot);
            ev.push(Event::PlayerLeft { player: *slot });
            if let Some(until) = first_countdown(w) {
                setup_round(w, until);
            } else if matches!(w.phase, Phase::Countdown { .. }) {
                w.round_sides = alive_sides(w).0;
            }
        }
        Command::AbortRound => {
            if matches!(
                w.phase,
                Phase::Countdown { .. } | Phase::Playing | Phase::SuddenDeath { .. }
            ) {
                end_round(w, RoundOutcome::Draw, ev);
            }
        }
        Command::EndMatch => {
            if !w.is_match_over() {
                let outcome = outcome_by_scores(w);
                ev.push(Event::MatchEnded {
                    outcome: outcome.clone(),
                });
                w.phase = Phase::MatchOver { outcome };
            }
        }
        Command::SetConnected { slot, connected } => {
            if let Some(Some(p)) = w.players.get_mut(*slot as usize) {
                p.connected = *connected;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

pub(super) fn same_team(w: &World, a: PlayerId, b: PlayerId) -> bool {
    if !matches!(w.config.mode, Mode::Teams { .. }) {
        return false;
    }
    match (w.player(a), w.player(b)) {
        (Some(pa), Some(pb)) => pa.setup.team.is_some() && pa.setup.team == pb.setup.team,
        _ => false,
    }
}

/// Kill a living player. `killer` is the credited bomb owner (Some(self) = suicide).
pub(super) fn kill_player(
    w: &mut World,
    id: usize,
    killer: Option<PlayerId>,
    count_stats: bool,
    allow_ghost: bool,
    ev: &mut Vec<Event>,
) {
    let Some(p) = w.players[id].as_mut() else {
        return;
    };
    if !p.is_alive() {
        return;
    }
    p.life = LifeState::Dead;
    p.curse = None;
    p.moving = false;
    let (px, py) = (p.x, p.y);
    let pid = p.id;
    bombs::drop_carried(w, id);
    bombs::arm_remote_bombs(w, pid);
    ev.push(Event::PlayerDied {
        player: pid,
        killer,
    });
    if count_stats {
        w.stats[id].deaths += 1;
        match killer {
            Some(k) if k == pid => w.stats[id].suicides += 1,
            Some(k) if !same_team(w, k, pid) => {
                if let Some(s) = w.stats.get_mut(k as usize) {
                    s.kills += 1;
                }
            }
            _ => {}
        }
    }
    if allow_ghost && w.config.rules.ghosts {
        let border_pos = ghosts::nearest_border_pos(&w.grid, px, py);
        let cooldown = w.config.rules.ghost_bomb_cooldown;
        let (gx, gy) = ghost_position(&w.grid, border_pos);
        let p = w.players[id].as_mut().expect("present");
        p.life = LifeState::Ghost {
            border_pos,
            cooldown,
        };
        p.x = gx;
        p.y = gy;
        ev.push(Event::GhostSpawned { player: pid });
    }
}

pub(crate) fn debug_ascii(w: &World) -> String {
    let g = &w.grid;
    let mut rows: Vec<Vec<char>> = (0..g.height)
        .map(|y| {
            (0..g.width)
                .map(|x| {
                    let i = g.idx(x, y);
                    if g.flames[i] > 0 {
                        return '*';
                    }
                    match g.tiles[i] {
                        Tile::Floor => '.',
                        Tile::Hard => '#',
                        Tile::Soft => '+',
                        Tile::Powerup(k) => match k {
                            PowerupKind::BombUp => 'b',
                            PowerupKind::FireUp => 'f',
                            PowerupKind::SpeedUp => 's',
                            PowerupKind::Kick => 'k',
                            PowerupKind::Punch => 'p',
                            PowerupKind::Glove => 'g',
                            PowerupKind::Remote => 'r',
                            PowerupKind::LineBomb => 'l',
                            PowerupKind::Pierce => 'i',
                            PowerupKind::FullFire => 'F',
                            PowerupKind::Skull => 'x',
                        },
                    }
                })
                .collect()
        })
        .collect();
    let mut put = |x: i32, y: i32, c: char| {
        if g.in_bounds(x, y) {
            rows[y as usize][x as usize] = c;
        }
    };
    for b in w.bombs.iter().filter(|b| b.on_ground()) {
        let (x, y) = b.tile();
        put(x, y, 'o');
    }
    for p in w.players.iter().flatten().filter(|p| p.is_alive()) {
        let (x, y) = p.tile();
        let c = char::from_digit(p.id as u32, 32)
            .unwrap_or('?')
            .to_ascii_uppercase();
        put(x, y, c);
    }
    let mut s = format!("tick {} round {} {:?}\n", w.tick, w.round, w.phase);
    for r in rows {
        s.extend(r);
        s.push('\n');
    }
    s
}
