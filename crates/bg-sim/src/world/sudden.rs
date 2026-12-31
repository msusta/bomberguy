//! Sudden death: hard blocks fall in an inward clockwise spiral from the top-left
//! inner corner. Already-hard tiles (pillars) are skipped without costing time.
//! A falling block crushes living players, removes bombs (no explosion), powerups,
//! soft blocks and flames on its tile. The spiral stops once only
//! `Rules::sudden_death_keep_tiles` non-hard tiles are left in the inner area;
//! `Rules::sudden_death_max_ticks` after sudden death started the round is a draw.

use super::bombs;
use super::*;

/// The `step`-th tile of the spiral over the inner area `1..w-1 x 1..h-1`.
pub(crate) fn spiral_tile(w: u8, h: u8, step: u32) -> Option<(u8, u8)> {
    let (mut x0, mut y0) = (1i32, 1i32);
    let (mut x1, mut y1) = (w as i32 - 2, h as i32 - 2);
    let mut s = step as i64;
    while x0 <= x1 && y0 <= y1 {
        let rw = (x1 - x0 + 1) as i64;
        let rh = (y1 - y0 + 1) as i64;
        let ring = if rw == 1 || rh == 1 {
            rw * rh
        } else {
            2 * (rw + rh) - 4
        };
        if s < ring {
            let (x, y) = if rh == 1 {
                (x0 + s as i32, y0)
            } else if rw == 1 {
                (x0, y0 + s as i32)
            } else if s < rw {
                (x0 + s as i32, y0)
            } else if s < rw + rh - 1 {
                (x1, y0 + (s - rw + 1) as i32)
            } else if s < 2 * rw + rh - 2 {
                (x1 - (s - (rw + rh - 1) + 1) as i32, y1)
            } else {
                (x0, y1 - (s - (2 * rw + rh - 2) + 1) as i32)
            };
            return Some((x as u8, y as u8));
        }
        s -= ring;
        x0 += 1;
        y0 += 1;
        x1 -= 1;
        y1 -= 1;
    }
    None
}

/// Non-hard tiles in the inner area (everything the spiral could still fill).
fn free_inner_tiles(g: &Grid) -> u32 {
    let mut n = 0;
    for y in 1..g.height.saturating_sub(1) {
        for x in 1..g.width.saturating_sub(1) {
            if g.tile(x, y) != Tile::Hard {
                n += 1;
            }
        }
    }
    n
}

/// Next spiral tile at or after `step` that is not hard yet: `(x, y, step after it)`.
fn next_target(g: &Grid, mut step: u32) -> Option<(u8, u8, u32)> {
    loop {
        let (x, y) = spiral_tile(g.width, g.height, step)?;
        step += 1;
        if g.tile(x, y) != Tile::Hard {
            return Some((x, y, step));
        }
    }
}

/// Tick at which sudden death started (or will start) this round, if it is enabled.
pub(crate) fn start_tick(w: &World) -> Option<u32> {
    let r = &w.config.rules;
    (r.sudden_death && r.round_time_ticks > 0)
        .then(|| w.round_start_tick.saturating_add(r.round_time_ticks))
}

/// Predicted `(x, y, tick)` of the blocks that fall at ticks `<= until`, assuming no
/// other hard tiles appear (only falling blocks create them).
pub(crate) fn upcoming_drops(w: &World, until: u32) -> Vec<(u8, u8, u32)> {
    let r = &w.config.rules;
    let (mut t, mut step) = match w.phase {
        Phase::SuddenDeath { next_drop, step } => (next_drop.max(w.tick.saturating_add(1)), step),
        // check_time switches phase at the start tick; the first block falls one tick later.
        Phase::Playing => match start_tick(w) {
            Some(s) => (s.saturating_add(1).max(w.tick.saturating_add(1)), 0),
            None => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut free = free_inner_tiles(&w.grid);
    let keep = r.sudden_death_keep_tiles as u32;
    let mut hard: Vec<usize> = Vec::new();
    while t <= until && t != u32::MAX && free > keep {
        // Same as next_target, also skipping tiles predicted to have fallen already.
        let next = loop {
            let Some((x, y)) = spiral_tile(w.grid.width, w.grid.height, step) else {
                break None;
            };
            step += 1;
            let i = w.grid.idx(x, y);
            if w.grid.tiles[i] != Tile::Hard && !hard.contains(&i) {
                hard.push(i);
                break Some((x, y));
            }
        };
        let Some((x, y)) = next else { break };
        out.push((x, y, t));
        free -= 1;
        t = t.saturating_add(r.sudden_death_interval);
    }
    out
}

pub(super) fn update(w: &mut World, ev: &mut Vec<Event>) {
    let Phase::SuddenDeath { next_drop, step } = w.phase else {
        return;
    };
    if w.tick < next_drop {
        return;
    }
    let keep = w.config.rules.sudden_death_keep_tiles as u32;
    let next = if free_inner_tiles(&w.grid) > keep {
        next_target(&w.grid, step)
    } else {
        None
    };
    let Some((x, y, s)) = next else {
        // Spiral finished: the remaining central area stays free.
        w.phase = Phase::SuddenDeath {
            next_drop: u32::MAX,
            step,
        };
        return;
    };
    drop_block(w, x, y, ev);
    w.phase = Phase::SuddenDeath {
        next_drop: w.tick.saturating_add(w.config.rules.sudden_death_interval),
        step: s,
    };
}

fn drop_block(w: &mut World, x: u8, y: u8, ev: &mut Vec<Event>) {
    let i = w.grid.idx(x, y);
    w.grid.tiles[i] = Tile::Hard;
    w.grid.flames[i] = 0;
    w.grid.flame_shape[i] = FlameShape::None;
    w.grid.flame_owner[i] = None;
    ev.push(Event::BlockFell { x, y });
    let crushed: Vec<usize> = w
        .bombs
        .iter()
        .enumerate()
        .filter(|(_, b)| b.on_ground() && b.tile() == (x as i32, y as i32))
        .map(|(i, _)| i)
        .collect();
    bombs::remove_bombs(w, &crushed);
    let victims: Vec<usize> = w
        .players
        .iter()
        .flatten()
        .filter(|p| p.is_alive() && p.tile() == (x as i32, y as i32))
        .map(|p| p.id as usize)
        .collect();
    for id in victims {
        kill_player(w, id, None, true, true, ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spiral_covers_inner_area_once_clockwise() {
        for (w, h) in [(7u8, 7u8), (15, 13), (9, 7), (31, 23)] {
            let n = (w as u32 - 2) * (h as u32 - 2);
            let mut seen = vec![false; w as usize * h as usize];
            let mut prev: Option<(u8, u8)> = None;
            for s in 0..n {
                let (x, y) = spiral_tile(w, h, s).unwrap();
                assert!(x >= 1 && y >= 1 && x <= w - 2 && y <= h - 2);
                let i = y as usize * w as usize + x as usize;
                assert!(!seen[i], "{w}x{h} step {s} repeats {x},{y}");
                seen[i] = true;
                if let Some((px, py)) = prev {
                    assert_eq!(px.abs_diff(x) + py.abs_diff(y), 1, "spiral is contiguous");
                }
                prev = Some((x, y));
            }
            assert_eq!(spiral_tile(w, h, n), None);
        }
        assert_eq!(spiral_tile(15, 13, 0), Some((1, 1)));
        assert_eq!(spiral_tile(15, 13, 1), Some((2, 1)));
        assert_eq!(spiral_tile(15, 13, 12), Some((13, 1)));
        assert_eq!(spiral_tile(15, 13, 13), Some((13, 2)));
    }
}
