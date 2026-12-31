//! Revenge ghosts riding the outer border ring.
//!
//! The ring runs through the centers of the outer (hard) tiles, clockwise from the
//! top-left corner: top side (moving right), right side (down), bottom (left),
//! left (up). `border_pos` is the distance along it in sub-units.

use super::bombs;
use super::players::{held_dirs, opposite};
use super::*;

/// Clockwise tangent of each side.
const CW: [Dir; 4] = [Dir::Right, Dir::Down, Dir::Left, Dir::Up];
/// Inward direction of each side.
const INWARD: [Dir; 4] = [Dir::Down, Dir::Left, Dir::Up, Dir::Right];

pub(crate) fn border_side_lengths(g: &Grid) -> [i32; 4] {
    side_lens(g)
}

fn side_lens(g: &Grid) -> [i32; 4] {
    let wl = (g.width as i32 - 1) * SUB;
    let hl = (g.height as i32 - 1) * SUB;
    [wl, hl, wl, hl]
}

pub(crate) fn border_length(g: &Grid) -> i32 {
    side_lens(g).iter().sum()
}

pub(crate) fn border_side(g: &Grid, pos: i32) -> (usize, i32) {
    side_of(g, pos)
}

/// `(side, offset within side)` for a border position.
fn side_of(g: &Grid, pos: i32) -> (usize, i32) {
    let lens = side_lens(g);
    let total: i32 = lens.iter().sum();
    let mut s = pos.rem_euclid(total.max(1));
    for (i, &l) in lens.iter().enumerate() {
        if s < l {
            return (i, s);
        }
        s -= l;
    }
    (0, 0)
}

fn side_start(g: &Grid, side: usize) -> i32 {
    side_lens(g)[..side].iter().sum()
}

pub(crate) fn ghost_position(g: &Grid, pos: i32) -> (i32, i32) {
    let (side, off) = side_of(g, pos);
    let h = SUB / 2;
    let right = (g.width as i32 - 1) * SUB + h;
    let bottom = (g.height as i32 - 1) * SUB + h;
    match side {
        0 => (h + off, h),
        1 => (right, h + off),
        2 => (right - off, bottom),
        _ => (h, bottom - off),
    }
}

/// Border position closest to a point inside the map.
pub(super) fn nearest_border_pos(g: &Grid, x: i32, y: i32) -> i32 {
    let (tx, ty) = (to_tile(x), to_tile(y));
    let (w, hh) = (g.width as i32, g.height as i32);
    let d = [ty, w - 1 - tx, hh - 1 - ty, tx];
    let side = (0..4).min_by_key(|&i| (d[i], i)).unwrap_or(0);
    let lens = side_lens(g);
    let h = SUB / 2;
    let off = match side {
        0 => x - h,
        1 => y - h,
        2 => (w - 1) * SUB + h - x,
        _ => (hh - 1) * SUB + h - y,
    };
    side_start(g, side) + off.clamp(0, lens[side] - 1)
}

/// Move along the ring. At a corner (offset 0) only the two directions that lie on
/// the ring are accepted; elsewhere only the side's tangent directions.
fn ring_step(g: &Grid, pos: i32, d: Dir, speed: i32) -> Option<i32> {
    let (side, off) = side_of(g, pos);
    let lens = side_lens(g);
    let start = side_start(g, side);
    let total = border_length(g);
    if d == CW[side] {
        let n = (off + speed).min(lens[side]);
        return Some((start + n).rem_euclid(total));
    }
    let prev = (side + 3) % 4;
    if off == 0 {
        if d == opposite(CW[prev]) {
            return Some((start - speed).rem_euclid(total));
        }
        return None;
    }
    if d == opposite(CW[side]) {
        return Some(start + (off - speed).max(0));
    }
    None
}

/// Ghost `id` would throw if it pressed BOMB now: cooldown is over, it has no ghost
/// bomb of its own on the field, and fewer than `max_ghost_bombs` are active overall.
pub(crate) fn ghost_can_throw(w: &World, id: PlayerId) -> bool {
    let Some(p) = w.player(id) else {
        return false;
    };
    let LifeState::Ghost { cooldown, .. } = p.life else {
        return false;
    };
    cooldown == 0 && ghost_bomb_slot_free(w, id)
}

fn ghost_bomb_slot_free(w: &World, id: PlayerId) -> bool {
    let mut total = 0usize;
    for b in w.bombs.iter().filter(|b| b.from_ghost) {
        if b.owner == id {
            return false;
        }
        total += 1;
    }
    total < w.config.rules.max_ghost_bombs as usize
}

pub(super) fn update_ghosts(w: &mut World, inputs: &[Input], ev: &mut Vec<Event>) {
    let r = &w.config.rules;
    let (speed, cooldown_max, power, fuse, flight) = (
        r.ghost_speed,
        r.ghost_bomb_cooldown,
        r.ghost_bomb_power,
        r.bomb_fuse_ticks,
        r.throw_flight_ticks,
    );
    for id in 0..w.players.len() {
        let Some(p) = w.players[id].as_mut() else {
            continue;
        };
        let LifeState::Ghost {
            border_pos,
            cooldown,
        } = p.life
        else {
            continue;
        };
        let raw = inputs[id];
        let prev = p.prev_input;
        let dirs = held_dirs(p, raw, prev);
        let mut pos = border_pos;
        p.moving = false;
        for d in dirs {
            if let Some(n) = ring_step(&w.grid, pos, d, speed)
                && n != pos
            {
                pos = n;
                p.facing = d;
                p.moving = true;
                break;
            }
        }
        let mut cooldown = cooldown.saturating_sub(1);
        let (gx, gy) = ghost_position(&w.grid, pos);
        p.x = gx;
        p.y = gy;
        let pressed = raw.has(Input::BOMB) && !prev.has(Input::BOMB);
        let pid = p.id;
        if pressed && cooldown == 0 && ghost_bomb_slot_free(w, pid) {
            cooldown = cooldown_max;
            let (side, _) = side_of(&w.grid, pos);
            let (gw, gh) = (w.grid.width as i32, w.grid.height as i32);
            let (mut tx, mut ty) = (to_tile(gx), to_tile(gy));
            if side % 2 == 0 {
                tx = tx.clamp(1, gw - 2);
            } else {
                ty = ty.clamp(1, gh - 2);
            }
            let dir = INWARD[side];
            let dist = 1 + w.rng.below(3) as i32;
            let bid = w.next_entity;
            w.next_entity = w.next_entity.wrapping_add(1);
            w.bombs.push(Bomb {
                id: bid,
                owner: pid,
                kind: BombKind::Normal,
                power,
                x: tile_center(tx),
                y: tile_center(ty),
                explode_at: w.tick.saturating_add(fuse),
                motion: BombMotion::Still,
                passable_for: Vec::new(),
                from_ghost: true,
                kicked_by: None,
            });
            let bi = w.bombs.len() - 1;
            bombs::launch(w, bi, (tx, ty), dir, dist, flight);
            ev.push(Event::BombThrown {
                bomb: bid,
                by: pid,
                dir,
            });
        }
        let p = w.players[id].as_mut().expect("present");
        p.life = LifeState::Ghost {
            border_pos: pos,
            cooldown,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Grid {
        super::super::mapgen::empty_grid(15, 13)
    }

    #[test]
    fn ring_geometry() {
        let g = grid();
        assert_eq!(border_length(&g), 2 * (14 + 12) * SUB);
        assert_eq!(ghost_position(&g, 0), (SUB / 2, SUB / 2));
        assert_eq!(ghost_position(&g, 14 * SUB), (14 * SUB + SUB / 2, SUB / 2));
        assert_eq!(
            ghost_position(&g, 26 * SUB),
            (14 * SUB + SUB / 2, 12 * SUB + SUB / 2)
        );
        assert_eq!(ghost_position(&g, 40 * SUB), (SUB / 2, 12 * SUB + SUB / 2));
        assert_eq!(ghost_position(&g, border_length(&g)), (SUB / 2, SUB / 2));
        // nearest point projection
        let p = nearest_border_pos(&g, tile_center(3), tile_center(1));
        assert_eq!(ghost_position(&g, p), (tile_center(3), SUB / 2));
        let p = nearest_border_pos(&g, tile_center(13), tile_center(6));
        assert_eq!(ghost_position(&g, p), (tile_center(14), tile_center(6)));
        let p = nearest_border_pos(&g, tile_center(5), tile_center(11));
        assert_eq!(ghost_position(&g, p), (tile_center(5), tile_center(12)));
        let p = nearest_border_pos(&g, tile_center(1), tile_center(6));
        assert_eq!(ghost_position(&g, p), (tile_center(0), tile_center(6)));
    }

    #[test]
    fn ring_steps_turn_corners_only_with_matching_direction() {
        let g = grid();
        // Moving right along the top stops at the top-right corner.
        let near = 14 * SUB - 10;
        assert_eq!(ring_step(&g, near, Dir::Right, 96), Some(14 * SUB));
        assert_eq!(ring_step(&g, 14 * SUB, Dir::Right, 96), None);
        assert_eq!(ring_step(&g, 14 * SUB, Dir::Down, 96), Some(14 * SUB + 96));
        assert_eq!(ring_step(&g, 14 * SUB, Dir::Left, 96), Some(14 * SUB - 96));
        // Top-left corner: Down goes counter-clockwise onto the left side.
        let total = border_length(&g);
        assert_eq!(ring_step(&g, 0, Dir::Down, 96), Some(total - 96));
        assert_eq!(ring_step(&g, 0, Dir::Up, 96), None);
        // Perpendicular input on a side does nothing.
        assert_eq!(ring_step(&g, 5 * SUB, Dir::Up, 96), None);
        assert_eq!(ring_step(&g, 5 * SUB, Dir::Left, 96), Some(5 * SUB - 96));
    }
}
