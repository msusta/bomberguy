//! Revenge-ghost behaviour: ride the border ring toward the best throwing spot for the
//! nearest living enemy and throw when aligned.

use crate::ctx::{Ctx, bit, opposite};
use bg_sim::{Dir, Input, SUB, to_tile};

/// Clockwise tangent of each ring side (top, right, bottom, left).
const CW: [Dir; 4] = [Dir::Right, Dir::Down, Dir::Left, Dir::Up];

fn side_lens(w: i32, h: i32) -> [i32; 4] {
    let wl = (w - 1) * SUB;
    let hl = (h - 1) * SUB;
    [wl, hl, wl, hl]
}

/// `(side, offset)` for a border position (mirror of bg-sim `ghosts::side_of`).
fn side_of(w: i32, h: i32, pos: i32) -> (usize, i32) {
    let lens = side_lens(w, h);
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

/// Input for a ghost at `border_pos` with throw `cooldown`.
pub(crate) fn decide(ctx: &Ctx, border_pos: i32, cooldown: u16) -> Input {
    let (w, h) = (ctx.width, ctx.height);
    if w < 3 || h < 3 || ctx.enemies.is_empty() {
        return Input::NONE;
    }
    let lens = side_lens(w, h);
    let total: i32 = lens.iter().sum();
    let starts = [0, lens[0], lens[0] + lens[1], lens[0] + lens[1] + lens[2]];
    let (gx, gy) = ctx.w.ghost_position(border_pos);
    let (side, off) = side_of(w, h, border_pos);
    let (gtx, gty) = (to_tile(gx), to_tile(gy));

    // Candidate throw spots: (ring position, tile coordinate along the side, side,
    // distance of the enemy from that border, enemy id).
    let mut best: Option<(i32, i32, usize, i32)> = None; // (cost, target pos, side, coord)
    for e in &ctx.enemies {
        let (ex, ey) = (to_tile(e.x), to_tile(e.y));
        let cands = [
            (starts[0] + ex * SUB, 0usize, ey, ex),
            (starts[1] + ey * SUB, 1, w - 1 - ex, ey),
            (starts[2] + (w - 1 - ex) * SUB, 2, h - 1 - ey, ex),
            (starts[3] + (h - 1 - ey) * SUB, 3, ex, ey),
        ];
        for (pos, s, edge, coord) in cands {
            let edge_pen = match edge {
                ..=3 => 0,
                4 => 6,
                5 => 14,
                _ => continue,
            };
            let d = (pos - border_pos).rem_euclid(total);
            let ring = d.min(total - d) / SUB;
            let cost = ring + edge_pen;
            if best.is_none_or(|b| cost < b.0) {
                best = Some((cost, pos, s, coord));
            }
        }
    }
    let Some((_, target, tside, coord)) = best else {
        return Input::NONE;
    };
    let aligned = tside == side
        && match side {
            0 | 2 => gtx == coord,
            _ => gty == coord,
        };
    if aligned {
        return if cooldown == 0 {
            Input(Input::BOMB)
        } else {
            Input::NONE
        };
    }
    let d = (target - border_pos).rem_euclid(total);
    let clockwise = d <= total - d;
    let dir = if clockwise {
        CW[side]
    } else if off == 0 {
        opposite(CW[(side + 3) % 4])
    } else {
        opposite(CW[side])
    };
    Input(bit(dir))
}
