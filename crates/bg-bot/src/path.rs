//! Time-aware BFS: earliest arrival tick at every tile reachable without standing in
//! a flame, given the danger map and the mover's speed and position.

use crate::ctx::{Ctx, DIRS};
use crate::danger::{Danger, INF};
use bg_sim::{Dir, SUB, tile_center, to_tile};

pub(crate) struct Mover {
    pub x: i32,
    pub y: i32,
    pub speed: i32,
    pub start: u32,
    /// Safety margin (ticks) before entering a tile.
    pub margin: u32,
    /// Extra ticks a tile must stay safe after we leave it (avoid crossing blast
    /// lines just before they go off).
    pub linger: u32,
    pub avoid_skull: bool,
}

pub(crate) struct Reach {
    pub start: usize,
    pub arrive: Vec<u32>,
    pub parent: Vec<u32>,
    /// Reached tiles in BFS order (start first).
    pub order: Vec<usize>,
}

const NONE: u32 = u32::MAX;

fn ceil_div(a: i32, b: i32) -> u32 {
    ((a + b - 1) / b).max(1) as u32
}

/// Ticks until the center of a mover at `(x, y)` enters the neighbour in `d`.
fn first_cost(x: i32, y: i32, d: Dir, speed: i32) -> u32 {
    let cx = tile_center(to_tile(x));
    let cy = tile_center(to_tile(y));
    let h = SUB / 2;
    let (along, perp) = match d {
        Dir::Right => (cx + h - x, (y - cy).abs()),
        Dir::Left => (x - (cx - h) + 1, (y - cy).abs()),
        Dir::Down => (cy + h - y, (x - cx).abs()),
        Dir::Up => (y - (cy - h) + 1, (x - cx).abs()),
    };
    ceil_div(along.max(1) + perp, speed)
}

pub(crate) fn bfs(ctx: &Ctx, danger: &Danger, m: &Mover) -> Reach {
    let n = ctx.tiles.len();
    let mut r = Reach {
        start: usize::MAX,
        arrive: vec![INF; n],
        parent: vec![NONE; n],
        order: Vec::with_capacity(n),
    };
    let s = ctx.idx_of_pos(m.x, m.y);
    if s == usize::MAX {
        return r;
    }
    r.start = s;
    r.arrive[s] = m.start;
    r.order.push(s);
    let speed = m.speed.max(1);
    let step = ceil_div(SUB, speed);
    let pass: &[bool] = if m.avoid_skull {
        &ctx.walk_no_skull
    } else {
        &ctx.walk
    };
    let (before, after) = (m.margin, step + m.margin + m.linger);
    let cells = &danger.cells;
    let w = ctx.width as usize;

    // First ring: costs depend on the offset inside the start tile.
    let mut first: Vec<(u32, usize)> = Vec::with_capacity(4);
    for d in DIRS {
        if let Some(nb) = ctx.neighbor(s, d) {
            let t = m.start + first_cost(m.x, m.y, d, speed);
            if pass[nb] && !cells[nb].hits(t.saturating_sub(before), t + after) {
                first.push((t, nb));
            }
        }
    }
    first.sort_unstable();
    for &(t, nb) in &first {
        r.arrive[nb] = t;
        r.parent[nb] = s as u32;
        r.order.push(nb);
    }
    let limit = m.start + 600;
    let mut qi = 1;
    while qi < r.order.len() {
        let u = r.order[qi];
        qi += 1;
        let t = r.arrive[u] + step;
        if t > limit {
            continue;
        }
        // Walkable tiles are never on the grid edge of a valid map, but check anyway.
        let x = u % w;
        let nbs = [
            if u >= w { u - w } else { usize::MAX },
            if u + w < n { u + w } else { usize::MAX },
            if x > 0 { u - 1 } else { usize::MAX },
            if x + 1 < w { u + 1 } else { usize::MAX },
        ];
        let lo = t.saturating_sub(before);
        let hi = t + after;
        for v in nbs {
            if v == usize::MAX || r.arrive[v] != INF || !pass[v] || cells[v].hits(lo, hi) {
                continue;
            }
            r.arrive[v] = t;
            r.parent[v] = u as u32;
            r.order.push(v);
        }
    }
    r
}

impl Reach {
    /// First tile to walk to on the way to `goal` (`Some(start)` if already there).
    pub(crate) fn next_step(&self, goal: usize) -> Option<usize> {
        if goal >= self.arrive.len() || self.arrive[goal] == INF {
            return None;
        }
        let mut cur = goal;
        loop {
            let p = self.parent[cur];
            if p == NONE {
                return Some(cur);
            }
            if p as usize == self.start {
                return Some(cur);
            }
            cur = p as usize;
        }
    }

    pub(crate) fn reached(&self, i: usize) -> bool {
        self.arrive.get(i).is_some_and(|&t| t != INF)
    }
}

/// Emergency search over (tile, time) that may wait for flames to pass. Returns
/// `(goal tile, first tile to move to)`; the first tile equals the start tile when
/// the best move is to wait. `None` if no safe tile can be reached at all.
pub(crate) fn escape_with_waiting(ctx: &Ctx, danger: &Danger, m: &Mover) -> Option<(usize, usize)> {
    const Q: u32 = 4;
    const LAYERS: usize = 64;
    let n = ctx.tiles.len();
    let s = ctx.idx_of_pos(m.x, m.y);
    if s == usize::MAX {
        return None;
    }
    let speed = m.speed.max(1);
    let step_layers = ceil_div(SUB, speed).div_ceil(Q) as usize;
    let time = |k: usize| m.start + k as u32 * Q;
    // first[state] = first move (tile) + 1, 0 = unvisited.
    let mut first = vec![0u32; n * LAYERS];
    let mut queue: Vec<(usize, usize)> = Vec::with_capacity(1024);
    first[s * LAYERS] = s as u32 + 1;
    queue.push((s, 0));
    let mut qi = 0;
    while qi < queue.len() {
        let (u, k) = queue[qi];
        qi += 1;
        let f = first[u * LAYERS + k];
        let t = time(k);
        if danger.safe_from(u, t) {
            return Some((u, f as usize - 1));
        }
        // Wait one layer.
        if k + 1 < LAYERS && !danger.cells[u].hits(t, time(k + 1)) {
            let st = u * LAYERS + k + 1;
            if first[st] == 0 {
                first[st] = f;
                queue.push((u, k + 1));
            }
        }
        for d in DIRS {
            let Some(v) = ctx.neighbor(u, d) else {
                continue;
            };
            if !ctx.walk[v] {
                continue;
            }
            let c = if u == s {
                (first_cost(m.x, m.y, d, speed).div_ceil(Q) as usize).max(1)
            } else {
                step_layers.max(1)
            };
            let ka = k + c;
            if ka >= LAYERS {
                continue;
            }
            let ta = time(ka);
            if danger.cells[u].hits(t, ta) || danger.cells[v].hits(ta, ta + Q) {
                continue;
            }
            let st = v * LAYERS + ka;
            if first[st] == 0 {
                // Only a move straight from the root is a first move; anything
                // after a wait inherits "wait".
                first[st] = if u == s && k == 0 { v as u32 + 1 } else { f };
                queue.push((v, ka));
            }
        }
    }
    None
}
