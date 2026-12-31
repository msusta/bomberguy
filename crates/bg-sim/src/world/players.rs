//! Player movement (with corner assist and kick), BOMB/ACTION handling, powerups,
//! curses, flame deaths and player contact.

use super::bombs;
use super::*;

pub(super) const DIRS: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

/// Distance below which two players touch (curse spreading, swap), per axis.
pub(super) const CONTACT: i32 = SUB * 3 / 4;

pub(super) fn delta(d: Dir) -> (i32, i32) {
    match d {
        Dir::Up => (0, -1),
        Dir::Down => (0, 1),
        Dir::Left => (-1, 0),
        Dir::Right => (1, 0),
    }
}

pub(super) fn opposite(d: Dir) -> Dir {
    match d {
        Dir::Up => Dir::Down,
        Dir::Down => Dir::Up,
        Dir::Left => Dir::Right,
        Dir::Right => Dir::Left,
    }
}

fn bit(d: Dir) -> u8 {
    match d {
        Dir::Up => Input::UP,
        Dir::Down => Input::DOWN,
        Dir::Left => Input::LEFT,
        Dir::Right => Input::RIGHT,
    }
}

/// Reverse curse: swap opposite directions.
fn reversed(i: Input) -> Input {
    let mut o = Input(i.0 & !(Input::UP | Input::DOWN | Input::LEFT | Input::RIGHT));
    for d in DIRS {
        if i.has(bit(d)) {
            o = o.with(bit(opposite(d)), true);
        }
    }
    o
}

/// Update `last_dir` from the newest pressed direction and return held directions,
/// newest first.
pub(super) fn held_dirs(p: &mut Player, inp: Input, prev: Input) -> Vec<Dir> {
    let newly = inp.0 & !prev.0;
    if let Some(&d) = DIRS.iter().find(|&&d| newly & bit(d) != 0) {
        p.last_dir = Some(d);
    } else if !p.last_dir.is_some_and(|d| inp.has(bit(d))) {
        p.last_dir = DIRS.iter().copied().find(|&d| inp.has(bit(d)));
    }
    let mut v = Vec::with_capacity(4);
    if let Some(d) = p.last_dir {
        v.push(d);
    }
    for d in DIRS {
        if inp.has(bit(d)) && Some(d) != p.last_dir {
            v.push(d);
        }
    }
    v
}

/// Bodies (1 tile squares) overlap.
pub(super) fn overlaps(ax: i32, ay: i32, bx: i32, by: i32) -> bool {
    (ax - bx).abs() < SUB && (ay - by).abs() < SUB
}

/// Tile type, or `None` when out of bounds.
pub(super) fn tile_at(w: &World, tx: i32, ty: i32) -> Option<Tile> {
    w.grid
        .in_bounds(tx, ty)
        .then(|| w.grid.tile(tx as u8, ty as u8))
}

/// Index of the bomb lying (still or sliding) on a tile.
pub(super) fn ground_bomb_at(w: &World, tx: i32, ty: i32) -> Option<usize> {
    w.bombs
        .iter()
        .position(|b| b.on_ground() && b.tile() == (tx, ty))
}

pub(super) fn blocked_for_player(w: &World, pid: PlayerId, tx: i32, ty: i32) -> bool {
    match tile_at(w, tx, ty) {
        None | Some(Tile::Hard) | Some(Tile::Soft) => true,
        _ => w
            .bombs
            .iter()
            .any(|b| b.on_ground() && b.tile() == (tx, ty) && !b.passable_for.contains(&pid)),
    }
}

struct MoveResult {
    x: i32,
    y: i32,
    /// Bomb the player pushed against (touching, aligned, nothing else moved).
    kick: Option<usize>,
}

/// Attempt to move `speed` sub-units in `dir`. See ARCHITECTURE §4 (movement).
fn try_move(w: &World, pid: PlayerId, x: i32, y: i32, dir: Dir, speed: i32) -> MoveResult {
    let (dx, dy) = delta(dir);
    let horiz = dx != 0;
    let sign = dx + dy;
    // a = movement axis, p = perpendicular axis
    let (a, p) = if horiz { (x, y) } else { (y, x) };
    let (ta, tp) = (to_tile(a), to_tile(p));
    let blocked = |aa: i32, pp: i32| {
        let (cx, cy) = if horiz { (aa, pp) } else { (pp, aa) };
        blocked_for_player(w, pid, cx, cy)
    };
    let out = |a: i32, p: i32, kick| {
        let (x, y) = if horiz { (a, p) } else { (p, a) };
        MoveResult { x, y, kick }
    };
    let mut budget = speed;
    let mut p_new = p;
    let off = p - tile_center(tp);
    if off != 0 {
        // Not on a lane: slide toward a lane leading into a free tile (corner assist).
        let s = off.signum();
        let d0 = off.abs();
        let d1 = SUB - d0;
        let assist = w.config.rules.corner_assist;
        let ahead0 = !blocked(ta + sign, tp);
        let ahead1 = !blocked(ta + sign, tp + s);
        let side1 = !blocked(ta, tp + s);
        let target = if ahead0 && (ahead1 || d0 <= assist) {
            Some((tile_center(tp), d0))
        } else if ahead1 && side1 && d1 <= assist {
            Some((tile_center(tp + s), d1))
        } else {
            None
        };
        let Some((lane, dist)) = target else {
            return out(a, p, None);
        };
        let step = budget.min(dist);
        p_new = p + (lane - p).signum() * step;
        budget -= step;
        if p_new != lane || budget == 0 {
            return out(a, p_new, None);
        }
    }
    let tp = to_tile(p_new);
    let ca = tile_center(ta);
    let next_blocked = blocked(ta + sign, tp);
    let limit = if next_blocked {
        ((ca - a) * sign).max(0)
    } else {
        budget
    };
    let m = budget.min(limit);
    let a_new = a + sign * m;
    let mut kick = None;
    if m == 0 && next_blocked && budget == speed {
        let (kx, ky) = if horiz {
            (ta + sign, tp)
        } else {
            (tp, ta + sign)
        };
        if matches!(tile_at(w, kx, ky), Some(Tile::Floor | Tile::Powerup(_))) {
            kick = ground_bomb_at(w, kx, ky);
        }
    }
    out(a_new, p_new, kick)
}

pub(super) fn update_players(w: &mut World, inputs: &[Input], ev: &mut Vec<Event>) {
    for id in 0..w.players.len() {
        let tick = w.tick;
        let Some(p) = w.players[id].as_mut() else {
            continue;
        };
        if !p.is_alive() {
            continue;
        }
        let raw = inputs[id];
        let (inp, prev) = if p.curse_kind() == Some(Curse::Reverse) {
            (reversed(raw), reversed(p.prev_input))
        } else {
            (raw, p.prev_input)
        };
        let dirs = held_dirs(p, inp, prev);
        if tick < p.stunned_until {
            p.moving = false;
            p.bomb_hold_ticks = 0;
            continue;
        }
        // BOMB/ACTION act on the position at the start of the tick (before movement),
        // facing the newest held direction, so a bomb never lands on the next tile.
        if let Some(&d) = dirs.first() {
            p.facing = d;
        }
        actions(w, id, raw, ev);
        movement(w, id, &dirs, ev);
        collect_powerup(w, id, ev);
    }
}

fn movement(w: &mut World, id: usize, dirs: &[Dir], ev: &mut Vec<Event>) {
    let p = w.players[id].as_ref().expect("present");
    let (x, y, pid, can_kick) = (p.x, p.y, p.id, p.can_kick);
    let speed = p.effective_speed(&w.config.rules);
    let mut result: Option<(i32, i32, Dir)> = None;
    let mut kicked: Option<Dir> = None;
    for &d in dirs {
        let r = try_move(w, pid, x, y, d, speed);
        if (r.x, r.y) != (x, y) {
            result = Some((r.x, r.y, d));
            break;
        }
        if let Some(bi) = r.kick.filter(|_| can_kick)
            && bombs::try_kick(w, bi, d, pid, ev)
        {
            kicked = Some(d);
            break;
        }
    }
    let p = w.players[id].as_mut().expect("present");
    match (result, kicked) {
        (Some((nx, ny, d)), _) => {
            p.x = nx;
            p.y = ny;
            p.facing = d;
            p.moving = true;
        }
        (None, Some(d)) => {
            p.facing = d;
            p.moving = false;
        }
        (None, None) => {
            if let Some(&d) = dirs.first() {
                p.facing = d;
            }
            p.moving = false;
        }
    }
    if let Some(bid) = p.carrying {
        let (px, py) = (p.x, p.y);
        if let Some(b) = w.bombs.iter_mut().find(|b| b.id == bid) {
            b.x = px;
            b.y = py;
        }
    }
}

fn actions(w: &mut World, id: usize, raw: Input, ev: &mut Vec<Event>) {
    let rules = &w.config.rules;
    let glove_hold = rules.glove_hold_ticks;
    let p = w.players[id].as_mut().expect("present");
    let pressed = Input(raw.0 & !p.prev_input.0);
    let held = raw.has(Input::BOMB);
    p.bomb_hold_ticks = if held {
        p.bomb_hold_ticks.saturating_add(1)
    } else {
        0
    };
    let pid = p.id;
    let (tx, ty) = p.tile();
    let (glove, line, hold) = (p.has_glove, p.has_line_bomb, p.bomb_hold_ticks);
    let diarrhea = p.curse_kind() == Some(Curse::Diarrhea);

    if let Some(bid) = p.carrying {
        if !held {
            bombs::throw(w, id, bid, ev);
        }
    } else {
        let on = ground_bomb_at(w, tx, ty).filter(|&bi| w.bombs[bi].motion == BombMotion::Still);
        if pressed.has(Input::BOMB) {
            match on {
                Some(bi) if line && w.bombs[bi].owner == pid && !w.bombs[bi].from_ghost => {
                    bombs::line_bomb(w, id, ev);
                }
                Some(bi) if glove => bombs::pick_up(w, id, bi, ev),
                Some(_) => {}
                None => {
                    bombs::place_bomb(w, id, ev);
                }
            }
        } else if let Some(bi) = on.filter(|_| held && glove && hold >= glove_hold) {
            bombs::pick_up(w, id, bi, ev);
        }
        if diarrhea && w.players[id].as_ref().is_some_and(|p| p.carrying.is_none()) {
            bombs::place_bomb(w, id, ev);
        }
    }

    if pressed.has(Input::ACTION) {
        bombs::stop_kicked(w, pid, ev);
        if !bombs::punch(w, id, ev) {
            bombs::detonate_remotes(w, pid);
        }
    }
}

fn collect_powerup(w: &mut World, id: usize, ev: &mut Vec<Event>) {
    let p = w.players[id].as_ref().expect("present");
    let (tx, ty) = p.tile();
    let Some(Tile::Powerup(kind)) = tile_at(w, tx, ty) else {
        return;
    };
    let i = w.grid.idx(tx as u8, ty as u8);
    w.grid.tiles[i] = Tile::Floor;
    ev.push(Event::PowerupCollected { kind, by: p.id });
    apply_powerup(w, id, kind, ev);
}

pub(super) fn apply_powerup(w: &mut World, id: usize, kind: PowerupKind, ev: &mut Vec<Event>) {
    let r = &w.config.rules;
    let p = w.players[id].as_mut().expect("present");
    match kind {
        PowerupKind::BombUp => p.bomb_cap = p.bomb_cap.saturating_add(1).min(r.max_bombs),
        PowerupKind::FireUp => p.fire = p.fire.saturating_add(1).min(r.max_fire),
        PowerupKind::SpeedUp => p.speed = (p.speed + r.speed_step).min(r.max_speed),
        PowerupKind::Kick => p.can_kick = true,
        PowerupKind::Punch => p.can_punch = true,
        PowerupKind::Glove => p.has_glove = true,
        PowerupKind::Remote => {
            p.has_remote = true;
            p.has_pierce = false;
        }
        PowerupKind::LineBomb => p.has_line_bomb = true,
        PowerupKind::Pierce => {
            p.has_pierce = true;
            p.has_remote = false;
        }
        PowerupKind::FullFire => p.fire = r.max_fire,
        PowerupKind::Skull => {
            const ALL: [Curse; 8] = [
                Curse::Reverse,
                Curse::Slow,
                Curse::Fast,
                Curse::Diarrhea,
                Curse::NoBomb,
                Curse::ShortFuse,
                Curse::SmallFire,
                Curse::Swap,
            ];
            let c = ALL[w.rng.below(ALL.len() as u32) as usize];
            apply_curse(w, id, c, ev);
        }
    }
}

pub(super) fn apply_curse(w: &mut World, id: usize, curse: Curse, ev: &mut Vec<Event>) {
    set_curse(w, id, curse);
    ev.push(Event::CurseApplied {
        player: id as PlayerId,
        curse,
    });
}

fn set_curse(w: &mut World, id: usize, curse: Curse) {
    let until = w.tick.saturating_add(w.config.rules.curse_ticks);
    let p = w.players[id].as_mut().expect("present");
    p.curse = Some((curse, until));
}

pub(super) fn expire_curses(w: &mut World, ev: &mut Vec<Event>) {
    let tick = w.tick;
    for p in w.players.iter_mut().flatten() {
        if let Some((_, until)) = p.curse
            && tick >= until
        {
            p.curse = None;
            ev.push(Event::CurseEnded { player: p.id });
        }
    }
}

/// Kill living players standing in flames, then revive ghosts that scored a kill.
pub(super) fn flame_deaths(w: &mut World, ev: &mut Vec<Event>) {
    let ff = w.config.rules.friendly_fire;
    let teams = matches!(w.config.mode, Mode::Teams { .. });
    let mut victims: Vec<(usize, Option<FlameOwner>, i32, i32)> = Vec::new();
    for p in w.players.iter().flatten() {
        if !p.is_alive() || w.tick < p.invulnerable_until {
            continue;
        }
        let (tx, ty) = p.tile();
        if !w.grid.in_bounds(tx, ty) {
            continue;
        }
        let i = w.grid.idx(tx as u8, ty as u8);
        if w.grid.flames[i] == 0 {
            continue;
        }
        let owner = w.grid.flame_owner[i];
        if let Some(o) = owner
            && teams
            && !ff
            && o.player != p.id
            && same_team(w, o.player, p.id)
        {
            continue;
        }
        victims.push((p.id as usize, owner, p.x, p.y));
    }
    for &(id, owner, _, _) in &victims {
        kill_player(w, id, owner.map(|o| o.player), true, true, ev);
    }
    if !w.config.rules.ghost_revive_on_kill {
        return;
    }
    for &(vid, owner, vx, vy) in &victims {
        let Some(o) = owner.filter(|o| o.ghost && o.player as usize != vid) else {
            continue;
        };
        let gid = o.player as usize;
        let is_ghost = w
            .players
            .get(gid)
            .and_then(|p| p.as_ref())
            .is_some_and(|p| matches!(p.life, LifeState::Ghost { .. }));
        if !is_ghost {
            continue;
        }
        revive(w, gid, vx, vy, ev);
    }
}

/// Bring ghost `gid` back at the victim's death spot `(x, y)`.
fn revive(w: &mut World, gid: usize, x: i32, y: i32, ev: &mut Vec<Event>) {
    let rules = w.config.rules.clone();
    let tick = w.tick;
    let active = w
        .bombs
        .iter()
        .filter(|b| b.owner as usize == gid && !b.from_ghost)
        .count();
    let p = w.players[gid].as_mut().expect("ghost");
    reset_player(p, &rules);
    p.x = x;
    p.y = y;
    p.invulnerable_until = tick.saturating_add(rules.revive_invulnerable_ticks);
    p.bombs_active = (active.min(255) as u8).min(p.bomb_cap);
    let pid = p.id;
    bombs::make_passable(w, pid);
    ev.push(Event::GhostRevived { player: pid });
}

/// Curse spreading and swap between touching living players (pairs in id order).
pub(super) fn contacts(w: &mut World, ev: &mut Vec<Event>) {
    let alive: Vec<usize> = (0..w.players.len())
        .filter(|&i| w.players[i].as_ref().is_some_and(|p| p.is_alive()))
        .collect();
    if alive.len() < 2 {
        return;
    }
    let mut swapped = vec![false; w.players.len()];
    for (k, &i) in alive.iter().enumerate() {
        for &j in &alive[k + 1..] {
            let (pi, pj) = (
                w.players[i].as_ref().expect("alive"),
                w.players[j].as_ref().expect("alive"),
            );
            if (pi.x - pj.x).abs() >= CONTACT || (pi.y - pj.y).abs() >= CONTACT {
                continue;
            }
            let (ci, cj) = (pi.curse, pj.curse);
            let swap =
                ci.is_some_and(|c| c.0 == Curse::Swap) || cj.is_some_and(|c| c.0 == Curse::Swap);
            if swap {
                if swapped[i] || swapped[j] {
                    continue;
                }
                swapped[i] = true;
                swapped[j] = true;
                let (ix, iy) = (pi.x, pi.y);
                let (jx, jy) = (pj.x, pj.y);
                for (id, nx, ny) in [(i, jx, jy), (j, ix, iy)] {
                    let p = w.players[id].as_mut().expect("alive");
                    p.x = nx;
                    p.y = ny;
                    if p.curse_kind() == Some(Curse::Swap) {
                        p.curse = None;
                        ev.push(Event::CurseEnded { player: p.id });
                    }
                }
                bombs::make_passable(w, i as PlayerId);
                bombs::make_passable(w, j as PlayerId);
                bombs::sync_carried(w, i);
                bombs::sync_carried(w, j);
                ev.push(Event::PlayersSwapped {
                    a: i as PlayerId,
                    b: j as PlayerId,
                });
                continue;
            }
            let (from, to, c) = match (ci, cj) {
                (Some(c), None) => (i, j, c.0),
                (None, Some(c)) => (j, i, c.0),
                _ => continue,
            };
            set_curse(w, to, c);
            ev.push(Event::CurseTransferred {
                from: from as PlayerId,
                to: to as PlayerId,
                curse: c,
            });
        }
    }
}
