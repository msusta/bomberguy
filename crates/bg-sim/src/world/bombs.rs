//! Bombs: placement, line bomb, glove, kick, punch, remote, motion and explosions.

use super::players::{DIRS, delta, ground_bomb_at, overlaps, tile_at};
use super::*;

pub(super) fn decay_flames(w: &mut World) {
    let g = &mut w.grid;
    for i in 0..g.flames.len() {
        if g.flames[i] > 0 {
            g.flames[i] -= 1;
            if g.flames[i] == 0 {
                g.flame_shape[i] = FlameShape::None;
                g.flame_owner[i] = None;
            }
        }
    }
}

/// Living players whose body overlaps the tile at `(x, y)` (sub-unit tile center).
fn overlapping_players(w: &World, x: i32, y: i32) -> Vec<PlayerId> {
    w.players
        .iter()
        .flatten()
        .filter(|p| p.is_alive() && overlaps(p.x, p.y, x, y))
        .map(|p| p.id)
        .collect()
}

/// Make every ground bomb overlapping player `pid` passable for them (after teleports).
pub(super) fn make_passable(w: &mut World, pid: PlayerId) {
    let Some(p) = w.player(pid) else { return };
    let (px, py) = (p.x, p.y);
    for b in w.bombs.iter_mut() {
        if b.on_ground() && overlaps(px, py, b.x, b.y) && !b.passable_for.contains(&pid) {
            b.passable_for.push(pid);
        }
    }
}

pub(super) fn cleanup_passable(w: &mut World) {
    let players = &w.players;
    for b in w.bombs.iter_mut() {
        let (bx, by) = (b.x, b.y);
        b.passable_for.retain(|&id| {
            players
                .get(id as usize)
                .and_then(|p| p.as_ref())
                .is_some_and(|p| p.is_alive() && overlaps(p.x, p.y, bx, by))
        });
    }
}

fn alloc_id(w: &mut World) -> EntityId {
    let id = w.next_entity;
    w.next_entity = w.next_entity.wrapping_add(1);
    id
}

/// Put a bomb of player `id` on tile `(tx, ty)` (caller checked it is free).
fn spawn_bomb(w: &mut World, id: usize, tx: i32, ty: i32, ev: &mut Vec<Event>) {
    let r = &w.config.rules;
    let p = w.players[id].as_ref().expect("present");
    let curse = p.curse_kind();
    let kind = if p.has_remote {
        BombKind::Remote
    } else if p.has_pierce {
        BombKind::Pierce
    } else {
        BombKind::Normal
    };
    let power = if curse == Some(Curse::SmallFire) {
        1
    } else {
        p.fire
    };
    let fuse = if curse == Some(Curse::ShortFuse) {
        r.short_fuse_ticks
    } else {
        r.bomb_fuse_ticks
    };
    let explode_at = if kind == BombKind::Remote {
        u32::MAX
    } else {
        w.tick.saturating_add(fuse)
    };
    let owner = p.id;
    let (x, y) = (tile_center(tx), tile_center(ty));
    let passable_for = overlapping_players(w, x, y);
    let bid = alloc_id(w);
    w.bombs.push(Bomb {
        id: bid,
        owner,
        kind,
        power,
        x,
        y,
        explode_at,
        motion: BombMotion::Still,
        passable_for,
        from_ghost: false,
        kicked_by: None,
    });
    let p = w.players[id].as_mut().expect("present");
    p.bombs_active += 1;
    ev.push(Event::BombPlaced {
        bomb: bid,
        owner,
        x: tx as u8,
        y: ty as u8,
    });
}

fn can_place(p: &Player) -> bool {
    p.is_alive()
        && p.carrying.is_none()
        && p.curse_kind() != Some(Curse::NoBomb)
        && p.bombs_active < p.bomb_cap
}

/// Place a bomb on the player's tile if allowed. Returns true if placed.
pub(super) fn place_bomb(w: &mut World, id: usize, ev: &mut Vec<Event>) -> bool {
    let p = w.players[id].as_ref().expect("present");
    if !can_place(p) {
        return false;
    }
    let (tx, ty) = p.tile();
    if !matches!(tile_at(w, tx, ty), Some(Tile::Floor | Tile::Powerup(_)))
        || ground_bomb_at(w, tx, ty).is_some()
    {
        return false;
    }
    spawn_bomb(w, id, tx, ty, ev);
    true
}

/// Line bomb: place all remaining bombs in a row in the facing direction.
pub(super) fn line_bomb(w: &mut World, id: usize, ev: &mut Vec<Event>) {
    let p = w.players[id].as_ref().expect("present");
    let (tx, ty) = p.tile();
    let (dx, dy) = delta(p.facing);
    let mut k = 1;
    loop {
        let p = w.players[id].as_ref().expect("present");
        if !can_place(p) {
            return;
        }
        let (x, y) = (tx + dx * k, ty + dy * k);
        if tile_at(w, x, y) != Some(Tile::Floor) || ground_bomb_at(w, x, y).is_some() {
            return;
        }
        spawn_bomb(w, id, x, y, ev);
        k += 1;
    }
}

pub(super) fn pick_up(w: &mut World, id: usize, bi: usize, ev: &mut Vec<Event>) {
    let p = w.players[id].as_mut().expect("present");
    let b = &mut w.bombs[bi];
    b.motion = BombMotion::Carried { by: p.id };
    b.passable_for.clear();
    b.kicked_by = None;
    b.x = p.x;
    b.y = p.y;
    p.carrying = Some(b.id);
    ev.push(Event::BombPickedUp {
        bomb: b.id,
        by: p.id,
    });
}

/// Keep a carried bomb on top of its carrier.
pub(super) fn sync_carried(w: &mut World, id: usize) {
    let Some(p) = w.players[id].as_ref() else {
        return;
    };
    if let Some(bid) = p.carrying {
        let (x, y) = (p.x, p.y);
        if let Some(b) = w.bombs.iter_mut().find(|b| b.id == bid) {
            b.x = x;
            b.y = y;
        }
    }
}

/// Start a flight of `dist` tiles from tile `(fx, fy)`.
pub(super) fn launch(w: &mut World, bi: usize, from: (i32, i32), dir: Dir, dist: i32, ticks: u32) {
    let (dx, dy) = delta(dir);
    let (fx, fy) = (tile_center(from.0), tile_center(from.1));
    let tick = w.tick;
    let b = &mut w.bombs[bi];
    b.x = fx;
    b.y = fy;
    b.passable_for.clear();
    b.kicked_by = None;
    b.motion = BombMotion::Flying {
        dir,
        from_x: fx,
        from_y: fy,
        to_x: fx + dx * dist * SUB,
        to_y: fy + dy * dist * SUB,
        start_tick: tick,
        land_tick: tick.saturating_add(ticks.max(1)),
    };
}

pub(super) fn throw(w: &mut World, id: usize, bid: EntityId, ev: &mut Vec<Event>) {
    let r = &w.config.rules;
    let (dist, ticks) = (r.throw_distance as i32, r.throw_flight_ticks);
    let p = w.players[id].as_mut().expect("present");
    p.carrying = None;
    let (pid, facing, tile) = (p.id, p.facing, p.tile());
    let Some(bi) = w.bombs.iter().position(|b| b.id == bid) else {
        return;
    };
    launch(w, bi, tile, facing, dist, ticks);
    ev.push(Event::BombThrown {
        bomb: bid,
        by: pid,
        dir: facing,
    });
}

/// Punch the still bomb on the tile in front of the player. Returns true if punched.
pub(super) fn punch(w: &mut World, id: usize, ev: &mut Vec<Event>) -> bool {
    let r = &w.config.rules;
    let (dist, ticks) = (r.punch_distance as i32, r.throw_flight_ticks);
    let p = w.players[id].as_ref().expect("present");
    if !p.can_punch || p.carrying.is_some() {
        return false;
    }
    let (tx, ty) = p.tile();
    let (dx, dy) = delta(p.facing);
    let (pid, facing) = (p.id, p.facing);
    let target = (tx + dx, ty + dy);
    let Some(bi) =
        ground_bomb_at(w, target.0, target.1).filter(|&bi| w.bombs[bi].motion == BombMotion::Still)
    else {
        return false;
    };
    launch(w, bi, target, facing, dist, ticks);
    ev.push(Event::BombPunched {
        bomb: w.bombs[bi].id,
        by: pid,
        dir: facing,
    });
    true
}

pub(super) fn detonate_remotes(w: &mut World, pid: PlayerId) {
    let tick = w.tick;
    for b in w.bombs.iter_mut() {
        if b.owner == pid && !b.from_ghost && b.kind == BombKind::Remote && b.on_ground() {
            b.explode_at = tick;
        }
    }
}

/// Remote bombs of a dead/departed player get a normal fuse.
pub(super) fn arm_remote_bombs(w: &mut World, pid: PlayerId) {
    let at = w.tick.saturating_add(w.config.rules.bomb_fuse_ticks);
    for b in w.bombs.iter_mut() {
        if b.owner == pid && b.explode_at == u32::MAX {
            b.explode_at = at;
        }
    }
}

/// Drop a carried bomb on the carrier's tile (removed if that tile already has a bomb
/// or is a block, e.g. the carrier was crushed in sudden death).
pub(super) fn drop_carried(w: &mut World, id: usize) {
    let Some(p) = w.players[id].as_mut() else {
        return;
    };
    let Some(bid) = p.carrying.take() else {
        return;
    };
    let (tx, ty) = p.tile();
    let Some(bi) = w.bombs.iter().position(|b| b.id == bid) else {
        return;
    };
    let walkable = matches!(tile_at(w, tx, ty), Some(Tile::Floor | Tile::Powerup(_)));
    if !walkable || ground_bomb_at(w, tx, ty).is_some() {
        remove_bombs(w, &[bi]);
        return;
    }
    settle(w, bi, tx, ty);
}

/// Bomb becomes still on tile `(tx, ty)`.
fn settle(w: &mut World, bi: usize, tx: i32, ty: i32) {
    let (x, y) = (tile_center(tx), tile_center(ty));
    let passable = overlapping_players(w, x, y);
    let b = &mut w.bombs[bi];
    b.x = x;
    b.y = y;
    b.motion = BombMotion::Still;
    b.kicked_by = None;
    b.passable_for = passable;
}

/// Remove bombs (indices) and give the owners their bomb back.
pub(super) fn remove_bombs(w: &mut World, indices: &[usize]) {
    if indices.is_empty() {
        return;
    }
    let mut dead = vec![false; w.bombs.len()];
    for &i in indices {
        dead[i] = true;
        let b = &w.bombs[i];
        if !b.from_ghost
            && let Some(Some(p)) = w.players.get_mut(b.owner as usize)
        {
            p.bombs_active = p.bombs_active.saturating_sub(1);
        }
        if let BombMotion::Carried { by } = b.motion
            && let Some(Some(p)) = w.players.get_mut(by as usize)
            && p.carrying == Some(b.id)
        {
            p.carrying = None;
        }
    }
    let mut k = 0;
    w.bombs.retain(|_| {
        k += 1;
        !dead[k - 1]
    });
}

// ---------------------------------------------------------------------------
// Kick / slide
// ---------------------------------------------------------------------------

/// Can a sliding bomb enter tile `(tx, ty)`?
fn slide_blocked(w: &World, bi: usize, tx: i32, ty: i32) -> bool {
    if !matches!(tile_at(w, tx, ty), Some(Tile::Floor | Tile::Powerup(_))) {
        return true;
    }
    let other_bomb = w
        .bombs
        .iter()
        .enumerate()
        .any(|(i, b)| i != bi && b.on_ground() && b.tile() == (tx, ty));
    other_bomb
        || w.players
            .iter()
            .flatten()
            .any(|p| p.is_alive() && p.tile() == (tx, ty))
}

pub(super) fn try_kick(
    w: &mut World,
    bi: usize,
    dir: Dir,
    by: PlayerId,
    ev: &mut Vec<Event>,
) -> bool {
    if w.bombs[bi].motion != BombMotion::Still {
        return false;
    }
    let (tx, ty) = w.bombs[bi].tile();
    let (dx, dy) = delta(dir);
    if slide_blocked(w, bi, tx + dx, ty + dy) {
        return false;
    }
    let b = &mut w.bombs[bi];
    b.motion = BombMotion::Sliding { dir };
    b.kicked_by = Some(by);
    ev.push(Event::BombKicked {
        bomb: b.id,
        by,
        dir,
    });
    true
}

/// ACTION: stop the bombs this player kicked, on the tile they are in.
pub(super) fn stop_kicked(w: &mut World, pid: PlayerId, ev: &mut Vec<Event>) {
    for bi in 0..w.bombs.len() {
        let b = &w.bombs[bi];
        if matches!(b.motion, BombMotion::Sliding { .. }) && b.kicked_by == Some(pid) {
            let (tx, ty) = b.tile();
            let id = b.id;
            settle(w, bi, tx, ty);
            ev.push(Event::BombStopped { bomb: id });
        }
    }
}

fn slide(w: &mut World, bi: usize, dir: Dir, ev: &mut Vec<Event>) {
    let (dx, dy) = delta(dir);
    let sign = dx + dy;
    let mut budget = w.config.rules.kick_speed;
    while budget > 0 {
        let b = &w.bombs[bi];
        let (tx, ty) = b.tile();
        let (a, ca) = if dx != 0 {
            (b.x, tile_center(tx))
        } else {
            (b.y, tile_center(ty))
        };
        let before = (ca - a) * sign;
        let m = if before > 0 {
            budget.min(before)
        } else {
            if slide_blocked(w, bi, tx + dx, ty + dy) {
                let id = b.id;
                settle(w, bi, tx, ty);
                ev.push(Event::BombStopped { bomb: id });
                return;
            }
            budget.min(SUB + before)
        };
        let b = &mut w.bombs[bi];
        b.x += dx * m;
        b.y += dy * m;
        budget -= m;
    }
}

// ---------------------------------------------------------------------------
// Flight
// ---------------------------------------------------------------------------

fn wrap(w: &World, x: i32, y: i32) -> (i32, i32) {
    (
        x.rem_euclid(w.grid.width as i32 * SUB),
        y.rem_euclid(w.grid.height as i32 * SUB),
    )
}

fn landing_blocked(w: &World, bi: usize, tx: i32, ty: i32) -> bool {
    !matches!(tile_at(w, tx, ty), Some(Tile::Floor | Tile::Powerup(_)))
        || w.bombs
            .iter()
            .enumerate()
            .any(|(i, b)| i != bi && b.on_ground() && b.tile() == (tx, ty))
}

/// Returns false if the bomb fizzled and must be removed.
fn fly(w: &mut World, bi: usize, ev: &mut Vec<Event>) -> bool {
    let BombMotion::Flying {
        dir,
        from_x,
        from_y,
        to_x,
        to_y,
        start_tick,
        land_tick,
    } = w.bombs[bi].motion
    else {
        return true;
    };
    let tick = w.tick;
    if tick < land_tick {
        let t = (tick - start_tick) as i64;
        let d = (land_tick - start_tick).max(1) as i64;
        let x = from_x + ((to_x - from_x) as i64 * t / d) as i32;
        let y = from_y + ((to_y - from_y) as i64 * t / d) as i32;
        let (x, y) = wrap(w, x, y);
        let b = &mut w.bombs[bi];
        b.x = x;
        b.y = y;
        return true;
    }
    let (lx, ly) = wrap(w, to_x, to_y);
    let (tx, ty) = (to_tile(lx), to_tile(ly));
    let bid = w.bombs[bi].id;
    // Bounce off living players under the landing spot and stun them (ghost bombs
    // only stun with `ghost_bomb_stuns`).
    let mut hit_player = false;
    let stuns = !w.bombs[bi].from_ghost || w.config.rules.ghost_bomb_stuns;
    let stun_until = tick.saturating_add(w.config.rules.stun_ticks);
    for p in w.players.iter_mut().flatten() {
        if p.is_alive() && p.tile() == (tx, ty) {
            hit_player = true;
            if stuns {
                p.stunned_until = stun_until;
                p.moving = false;
                ev.push(Event::PlayerStunned { player: p.id });
            }
        }
    }
    if hit_player || landing_blocked(w, bi, tx, ty) {
        // Bounce one tile further (wrapping). Fizzle if the whole line is blocked.
        let (dx, dy) = delta(dir);
        let span = w.grid.width.max(w.grid.height) as i32;
        let any_free = (1..=span).any(|k| {
            let x = (tx + dx * k).rem_euclid(w.grid.width as i32);
            let y = (ty + dy * k).rem_euclid(w.grid.height as i32);
            !landing_blocked(w, bi, x, y)
        });
        if !any_free {
            return false;
        }
        let ticks = (w.config.rules.throw_flight_ticks / 2).max(1);
        launch(w, bi, (tx, ty), dir, 1, ticks);
        ev.push(Event::BombBounced {
            bomb: bid,
            x: tx as u8,
            y: ty as u8,
        });
        return true;
    }
    settle(w, bi, tx, ty);
    ev.push(Event::BombLanded {
        bomb: bid,
        x: tx as u8,
        y: ty as u8,
    });
    true
}

pub(super) fn update_motion(w: &mut World, ev: &mut Vec<Event>) {
    let pause_moving = !w.config.rules.fuse_runs_while_moving;
    let mut fizzled = Vec::new();
    for bi in 0..w.bombs.len() {
        let pause = match w.bombs[bi].motion {
            BombMotion::Still => false,
            BombMotion::Sliding { dir } => {
                slide(w, bi, dir, ev);
                pause_moving
            }
            BombMotion::Flying { .. } => {
                if !fly(w, bi, ev) {
                    fizzled.push(bi);
                }
                pause_moving
            }
            BombMotion::Carried { by } => {
                match w.players.get(by as usize).and_then(|p| p.as_ref()) {
                    Some(p) if p.carrying == Some(w.bombs[bi].id) => {
                        let (x, y) = (p.x, p.y);
                        w.bombs[bi].x = x;
                        w.bombs[bi].y = y;
                    }
                    _ => fizzled.push(bi),
                }
                true
            }
        };
        let b = &mut w.bombs[bi];
        if pause && b.explode_at != u32::MAX {
            b.explode_at = b.explode_at.saturating_add(1);
        }
    }
    remove_bombs(w, &fizzled);
}

// ---------------------------------------------------------------------------
// Explosions
// ---------------------------------------------------------------------------

fn combine(a: FlameShape, b: FlameShape) -> FlameShape {
    use FlameShape::*;
    let axis = |s: FlameShape| match s {
        Horizontal | EndLeft | EndRight => 0,
        Vertical | EndUp | EndDown => 1,
        _ => 2,
    };
    if a == None || a == b {
        return b;
    }
    if b == None {
        return a;
    }
    if a == Center || b == Center || axis(a) != axis(b) {
        return Center;
    }
    if axis(a) == 0 { Horizontal } else { Vertical }
}

fn arm_shapes(d: Dir) -> (FlameShape, FlameShape) {
    match d {
        Dir::Up => (FlameShape::Vertical, FlameShape::EndUp),
        Dir::Down => (FlameShape::Vertical, FlameShape::EndDown),
        Dir::Left => (FlameShape::Horizontal, FlameShape::EndLeft),
        Dir::Right => (FlameShape::Horizontal, FlameShape::EndRight),
    }
}

/// Light tile `i`. Kill credit: the first flame set on a tile this tick keeps it
/// (`fresh[i]` marks tiles already lit this tick); a lingering flame from an earlier
/// tick is overwritten.
fn set_flame(w: &mut World, fresh: &mut [bool], i: usize, shape: FlameShape, owner: FlameOwner) {
    let g = &mut w.grid;
    let old = if g.flames[i] > 0 {
        g.flame_shape[i]
    } else {
        FlameShape::None
    };
    g.flames[i] = g.flames[i].max(w.config.rules.flame_ticks);
    g.flame_shape[i] = combine(old, shape);
    if !fresh[i] {
        fresh[i] = true;
        g.flame_owner[i] = Some(owner);
    }
}

const BURN_NONE: u8 = 0;
const BURN_SOFT: u8 = 1;
const BURN_POWERUP: u8 = 2;

/// Explode every due bomb and their chain reactions (see ARCHITECTURE §4 "Kill credit").
///
/// Each exploding bomb carries a *credit* (`FlameOwner`) that is written into the
/// flames it creates:
/// - a bomb whose fuse ran out or that was remote-detonated: its own owner;
/// - a bomb set off by a lingering flame from an earlier tick: that flame's owner;
/// - a bomb hit by a flame this tick (chain): the credit of the bomb whose flame hit it.
///
/// Initial bombs are processed in bomb-list order (ascending id), chained bombs
/// breadth-first after them. Where flames overlap this tick the first one keeps credit.
pub(super) fn explode(w: &mut World, ev: &mut Vec<Event>) {
    let tick = w.tick;
    // (bomb index, credit)
    let mut queue: Vec<(usize, FlameOwner)> = Vec::new();
    for (i, b) in w.bombs.iter().enumerate() {
        if !b.on_ground() {
            continue;
        }
        let own = FlameOwner {
            player: b.owner,
            ghost: b.from_ghost,
        };
        let (tx, ty) = b.tile();
        let lit = w.grid.in_bounds(tx, ty) && w.grid.flames[w.grid.idx(tx as u8, ty as u8)] > 0;
        if b.explode_at <= tick {
            queue.push((i, own));
        } else if lit {
            let ti = w.grid.idx(tx as u8, ty as u8);
            queue.push((i, w.grid.flame_owner[ti].unwrap_or(own)));
        }
    }
    if queue.is_empty() {
        return;
    }
    let mut queued = vec![false; w.bombs.len()];
    for &(i, _) in &queue {
        queued[i] = true;
    }
    let mut fresh = vec![false; w.grid.tiles.len()];
    let mut burn = vec![BURN_NONE; w.grid.tiles.len()];
    let mut destroyed: Vec<(u8, u8)> = Vec::new();
    let mut qi = 0;
    while qi < queue.len() {
        let (bi, owner) = queue[qi];
        qi += 1;
        let b = &w.bombs[bi];
        let (tx, ty) = b.tile();
        let (bid, bomb_owner, power) = (b.id, b.owner, b.power as i32);
        let pierce = b.kind == BombKind::Pierce;
        if !w.grid.in_bounds(tx, ty) {
            continue;
        }
        let mut tiles = vec![(tx as u8, ty as u8)];
        let ci = w.grid.idx(tx as u8, ty as u8);
        set_flame(w, &mut fresh, ci, FlameShape::Center, owner);
        if let Tile::Powerup(kind) = w.grid.tiles[ci] {
            w.grid.tiles[ci] = Tile::Floor;
            burn[ci] = BURN_POWERUP;
            ev.push(Event::PowerupBurned {
                kind,
                x: tx as u8,
                y: ty as u8,
            });
        }
        for d in DIRS {
            let (dx, dy) = delta(d);
            let (mid, end) = arm_shapes(d);
            for k in 1..=power {
                let (x, y) = (tx + dx * k, ty + dy * k);
                if !w.grid.in_bounds(x, y) {
                    break;
                }
                let i = w.grid.idx(x as u8, y as u8);
                let tile = w.grid.tiles[i];
                if tile == Tile::Hard {
                    break;
                }
                let last = k == power;
                let shape = |stop: bool| if stop || last { end } else { mid };
                // Tiles burned earlier this tick still stop flames.
                if burn[i] == BURN_POWERUP {
                    set_flame(w, &mut fresh, i, end, owner);
                    tiles.push((x as u8, y as u8));
                    break;
                }
                if burn[i] == BURN_SOFT || tile == Tile::Soft {
                    set_flame(w, &mut fresh, i, shape(!pierce), owner);
                    tiles.push((x as u8, y as u8));
                    if tile == Tile::Soft {
                        w.grid.tiles[i] = Tile::Floor;
                        burn[i] = BURN_SOFT;
                        destroyed.push((x as u8, y as u8));
                        ev.push(Event::SoftBlockDestroyed {
                            x: x as u8,
                            y: y as u8,
                        });
                    }
                    if pierce {
                        continue;
                    }
                    break;
                }
                if let Tile::Powerup(kind) = tile {
                    set_flame(w, &mut fresh, i, end, owner);
                    tiles.push((x as u8, y as u8));
                    w.grid.tiles[i] = Tile::Floor;
                    burn[i] = BURN_POWERUP;
                    ev.push(Event::PowerupBurned {
                        kind,
                        x: x as u8,
                        y: y as u8,
                    });
                    break;
                }
                let hit = ground_bomb_at(w, x, y);
                set_flame(w, &mut fresh, i, shape(hit.is_some()), owner);
                tiles.push((x as u8, y as u8));
                if let Some(oi) = hit {
                    if !queued[oi] {
                        queued[oi] = true;
                        queue.push((oi, owner));
                    }
                    break;
                }
            }
        }
        ev.push(Event::BombExploded {
            bomb: bid,
            owner: bomb_owner,
            x: tx as u8,
            y: ty as u8,
            tiles,
        });
    }
    let mut gone: Vec<usize> = queue.iter().map(|q| q.0).collect();
    gone.sort_unstable();
    remove_bombs(w, &gone);
    for (x, y) in destroyed {
        if let Some(kind) = roll_drop(w) {
            let i = w.grid.idx(x, y);
            w.grid.tiles[i] = Tile::Powerup(kind);
            ev.push(Event::PowerupRevealed { kind, x, y });
        }
    }
}

/// Decide whether a destroyed soft block drops a powerup, and which.
fn roll_drop(w: &mut World) -> Option<PowerupKind> {
    let r = &w.config.rules;
    if !w.rng.chance(r.powerup_drop_chance) {
        return None;
    }
    let p = &r.powerups;
    let table = [
        (PowerupKind::BombUp, p.bomb_up),
        (PowerupKind::FireUp, p.fire_up),
        (PowerupKind::SpeedUp, p.speed_up),
        (PowerupKind::Kick, p.kick),
        (PowerupKind::Punch, p.punch),
        (PowerupKind::Glove, p.glove),
        (PowerupKind::Remote, p.remote),
        (PowerupKind::LineBomb, p.line_bomb),
        (PowerupKind::Pierce, p.pierce),
        (PowerupKind::FullFire, p.full_fire),
        (PowerupKind::Skull, p.skull),
    ];
    let total: u32 = table.iter().map(|t| t.1 as u32).sum();
    if total == 0 {
        return None;
    }
    let mut roll = w.rng.below(total);
    for (k, wgt) in table {
        if roll < wgt as u32 {
            return Some(k);
        }
        roll -= wgt as u32;
    }
    None
}
