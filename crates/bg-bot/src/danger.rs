//! Danger map: for every tile, the tick intervals during which it will be deadly.
//!
//! Own fast model of the sim's bomb rules (see bg-sim `world/bombs.rs`): fuses, cross
//! flames stopped by hard blocks, soft blocks (unless pierce), powerups and other bombs,
//! chain reactions (a bomb hit by flames explodes on the same tick), lingering flames,
//! sliding/flying bombs (approximated by where they will be), and sudden-death blocks.

use crate::ctx::Ctx;
use bg_sim::{BombKind, BombMotion, Dir, Phase, SUB, Tile, to_tile};

pub(crate) const INF: u32 = u32::MAX;
const MAXIV: usize = 4;
/// How far ahead (ticks) sudden-death drops are predicted.
pub(crate) const HORIZON: u32 = 300;
/// A tile that stays safe this long counts as safe.
pub(crate) const SAFE_WINDOW: u32 = 200;

/// Up to four disjoint deadly intervals `[start, end]` (inclusive ticks).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cell {
    n: u8,
    iv: [(u32, u32); MAXIV],
}

impl Cell {
    pub(crate) fn add(&mut self, a: u32, b: u32) {
        let (mut a, mut b) = (a, b);
        let mut out = [(0u32, 0u32); MAXIV];
        let mut k = 0;
        for &(x, y) in &self.iv[..self.n as usize] {
            if x <= b.saturating_add(1) && a <= y.saturating_add(1) {
                a = a.min(x);
                b = b.max(y);
            } else {
                out[k] = (x, y);
                k += 1;
            }
        }
        if k == MAXIV {
            let (x, y) = out[k - 1];
            out[k - 1] = (x.min(a), y.max(b));
        } else {
            out[k] = (a, b);
            k += 1;
        }
        self.iv = out;
        self.n = k as u8;
    }

    /// Any deadly tick in `[a, b]`.
    #[inline]
    pub(crate) fn hits(&self, a: u32, b: u32) -> bool {
        let mut k = 0;
        while k < self.n as usize {
            let (x, y) = self.iv[k];
            if x <= b && a <= y {
                return true;
            }
            k += 1;
        }
        false
    }

    /// Earliest deadly tick at or after `t`.
    pub(crate) fn first_at_or_after(&self, t: u32) -> u32 {
        self.iv[..self.n as usize]
            .iter()
            .filter(|&&(_, y)| y >= t)
            .map(|&(x, _)| x.max(t))
            .min()
            .unwrap_or(INF)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.n == 0
    }
}

/// A hypothetical bomb added to the model (bomb placement planning).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExtraBomb {
    pub tile: usize,
    pub power: i32,
    pub pierce: bool,
    pub explode: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DangerOpts {
    /// Assumed explosion tick of my own remote bombs.
    pub my_remote: u32,
    /// Assumed explosion tick of other players' remote bombs.
    pub other_remote: u32,
}

pub(crate) struct Danger {
    pub cells: Vec<Cell>,
    /// Soft blocks that some known bomb will destroy.
    pub doomed: Vec<bool>,
}

impl Danger {
    /// Tile is free of danger from `t` for long enough to count as a refuge
    /// (`SAFE_WINDOW` ticks; longer than any fuse).
    pub(crate) fn safe_from(&self, i: usize, t: u32) -> bool {
        !self.cells[i].hits(t, t.saturating_add(SAFE_WINDOW))
    }
}

struct ModelBomb {
    tile: usize,
    power: i32,
    pierce: bool,
    t: u32,
    /// Someone else's remote (or chained to one): may go off any time from `t` on.
    persist: bool,
    done: bool,
}

/// How long an enemy remote bomb's blast counts as dangerous (it can go off any time).
const REMOTE_PERSIST: u32 = 240;

pub(crate) struct BlastEnv<'a> {
    /// Tick each soft block is destroyed (`INF` = standing). `None` = all standing.
    pub soft_gone: Option<&'a [u32]>,
    /// Tiles holding a bomb (flames stop there).
    pub bomb_here: &'a [bool],
}

/// Tiles covered by a blast from `center`, in the order the sim visits them.
pub(crate) fn blast(
    ctx: &Ctx,
    center: usize,
    power: i32,
    pierce: bool,
    t: u32,
    env: &BlastEnv,
    out: &mut Vec<usize>,
) {
    out.clear();
    out.push(center);
    let (cx, cy) = ctx.xy(center);
    for d in [Dir::Up, Dir::Down, Dir::Left, Dir::Right] {
        let (dx, dy) = crate::ctx::delta(d);
        for k in 1..=power {
            let (x, y) = (cx + dx * k, cy + dy * k);
            if !ctx.in_bounds(x, y) {
                break;
            }
            let i = ctx.idx(x, y);
            match ctx.tiles[i] {
                Tile::Hard => break,
                Tile::Soft => {
                    let gone = env.soft_gone.is_some_and(|g| g[i] < t);
                    out.push(i);
                    if !gone && !pierce {
                        break;
                    }
                }
                Tile::Powerup(_) => {
                    out.push(i);
                    break;
                }
                Tile::Floor => {
                    out.push(i);
                    if env.bomb_here[i] {
                        break;
                    }
                }
            }
        }
    }
}

/// Tile a sliding bomb will occupy at tick `t`.
fn slide_tile(ctx: &Ctx, bx: i32, by: i32, dir: Dir, speed: i32, now: u32, t: u32) -> usize {
    let (dx, dy) = crate::ctx::delta(dir);
    let (mut tx, mut ty) = (to_tile(bx), to_tile(by));
    let travel = (t.saturating_sub(now) as i64 * speed as i64 / SUB as i64).min(64) as i32;
    for _ in 0..travel {
        let (nx, ny) = (tx + dx, ty + dy);
        if !ctx.in_bounds(nx, ny) {
            break;
        }
        let i = ctx.idx(nx, ny);
        if !matches!(ctx.tiles[i], Tile::Floor | Tile::Powerup(_))
            || ctx.bomb_on[i]
            || ctx.player_on[i]
        {
            break;
        }
        tx = nx;
        ty = ny;
    }
    ctx.idx(tx, ty)
}

pub(crate) fn compute(ctx: &Ctx, opts: &DangerOpts, extra: &[ExtraBomb]) -> Danger {
    let w = ctx.w;
    let now = w.tick;
    let rules = &w.config.rules;
    let n = ctx.tiles.len();
    let mut cells = vec![Cell::default(); n];

    // Lingering flames: value f now is deadly for ticks now+1 ..= now+f-1.
    for (i, &f) in w.grid.flames.iter().enumerate().take(n) {
        if f > 1 {
            cells[i].add(now, now + f as u32 - 1);
        }
    }

    let mut bombs: Vec<ModelBomb> = Vec::with_capacity(w.bombs.len() + 1);
    for b in &w.bombs {
        let persist = b.explode_at == u32::MAX && !(b.owner == ctx.me && !b.from_ghost);
        let mut t = if b.explode_at == u32::MAX {
            if b.owner == ctx.me && !b.from_ghost {
                opts.my_remote
            } else {
                opts.other_remote
            }
        } else {
            b.explode_at.max(now + 1)
        };
        let tile = match b.motion {
            BombMotion::Still => ctx.idx_of_pos(b.x, b.y),
            BombMotion::Sliding { dir } => slide_tile(ctx, b.x, b.y, dir, rules.kick_speed, now, t),
            BombMotion::Flying {
                to_x,
                to_y,
                land_tick,
                ..
            } => {
                t = t.max(land_tick);
                let x = to_x.rem_euclid(ctx.width * SUB);
                let y = to_y.rem_euclid(ctx.height * SUB);
                let i = ctx.idx_of_pos(x, y);
                // A bomb landing on a player stuns them: avoid the landing spot.
                if i != usize::MAX {
                    cells[i].add(land_tick.saturating_sub(2), land_tick);
                }
                i
            }
            BombMotion::Carried { .. } => continue,
        };
        if tile == usize::MAX {
            continue;
        }
        if b.on_ground() && w.grid.flames.get(tile).is_some_and(|&f| f > 1) {
            t = now + 1;
        }
        bombs.push(ModelBomb {
            tile,
            power: b.power as i32,
            pierce: b.kind == BombKind::Pierce,
            t,
            persist,
            done: false,
        });
    }
    for e in extra {
        bombs.push(ModelBomb {
            tile: e.tile,
            power: e.power,
            pierce: e.pierce,
            t: e.explode,
            persist: false,
            done: false,
        });
    }

    let mut bomb_here = vec![false; n];
    for b in &bombs {
        bomb_here[b.tile] = true;
    }
    let mut soft_gone = vec![INF; n];
    let mut doomed = vec![false; n];
    let flame = rules.flame_ticks.max(1) as u32;
    let mut buf = Vec::with_capacity(64);
    // Process bombs in explosion order; flames ignite other bombs at the same tick.
    while let Some(bi) = (0..bombs.len())
        .filter(|&i| !bombs[i].done)
        .min_by_key(|&i| bombs[i].t)
    {
        bombs[bi].done = true;
        let (center, power, pierce, t, persist) = (
            bombs[bi].tile,
            bombs[bi].power,
            bombs[bi].pierce,
            bombs[bi].t,
            bombs[bi].persist,
        );
        let end = t.saturating_add(flame - 1 + if persist { REMOTE_PERSIST } else { 0 });
        if t == INF {
            continue;
        }
        bomb_here[center] = false;
        let env = BlastEnv {
            soft_gone: Some(&soft_gone),
            bomb_here: &bomb_here,
        };
        blast(ctx, center, power, pierce, t, &env, &mut buf);
        for &i in &buf {
            cells[i].add(t, end);
            if ctx.tiles[i] == Tile::Soft && soft_gone[i] == INF {
                soft_gone[i] = t;
                doomed[i] = true;
            }
            if bomb_here[i] {
                for ob in bombs.iter_mut().filter(|b| !b.done && b.tile == i) {
                    if t <= ob.t {
                        ob.persist |= persist;
                    }
                    ob.t = ob.t.min(t);
                }
            }
        }
    }

    // Sudden death: falling blocks (deadly forever once fallen).
    let interval = rules.sudden_death_interval.max(1);
    let sd = match w.phase {
        Phase::SuddenDeath { next_drop, step } => Some((next_drop.max(now + 1), step)),
        Phase::Playing if rules.sudden_death && rules.round_time_ticks > 0 => {
            let start = w.round_start_tick.saturating_add(rules.round_time_ticks) + 1;
            (start <= now + HORIZON).then_some((start.max(now + 1), 0))
        }
        _ => None,
    };
    if let Some((mut t, mut s)) = sd {
        let limit = now + HORIZON;
        while t <= limit {
            let Some((x, y)) = spiral_tile(ctx.width, ctx.height, s) else {
                break;
            };
            s += 1;
            let i = ctx.idx(x, y);
            if ctx.tiles[i] == Tile::Hard {
                continue;
            }
            cells[i].add(t, INF);
            t = t.saturating_add(interval);
        }
    }

    Danger { cells, doomed }
}

/// The `step`-th tile of the sudden-death spiral (mirror of bg-sim's private
/// `world::sudden::spiral_tile`).
pub(crate) fn spiral_tile(w: i32, h: i32, step: u32) -> Option<(i32, i32)> {
    let (mut x0, mut y0) = (1i32, 1i32);
    let (mut x1, mut y1) = (w - 2, h - 2);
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
            return Some((x, y));
        }
        s -= ring;
        x0 += 1;
        y0 += 1;
        x1 -= 1;
        y1 -= 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_merges_and_queries() {
        let mut c = Cell::default();
        assert!(c.is_empty());
        c.add(10, 20);
        c.add(30, 40);
        c.add(21, 25);
        assert!(c.hits(22, 22));
        assert!(!c.hits(26, 29));
        assert_eq!(c.first_at_or_after(26), 30);
        assert_eq!(c.first_at_or_after(15), 15);
        assert_eq!(c.first_at_or_after(41), INF);
        for k in 0..10 {
            c.add(100 + k * 10, 100 + k * 10 + 2);
        }
        assert!(c.hits(105, 105) || c.hits(100, 102));
    }

    #[test]
    fn spiral_matches_sim_order() {
        assert_eq!(spiral_tile(15, 13, 0), Some((1, 1)));
        assert_eq!(spiral_tile(15, 13, 12), Some((13, 1)));
        assert_eq!(spiral_tile(15, 13, 13), Some((13, 2)));
        assert_eq!(spiral_tile(15, 13, 13 * 11), None);
    }
}
