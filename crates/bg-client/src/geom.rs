//! Sim-space -> render-space geometry: ghost border ring, interpolation, bomb arcs.
//! Render positions are in logical map pixels (32 per tile) as `f32`.

use crate::layout::TILE_PX;
use bg_sim::{Bomb, BombMotion, Dir, SUB};

/// Sub-units -> logical pixels.
pub fn sub_to_px(v: i32) -> f32 {
    v as f32 * TILE_PX / SUB as f32
}

/// Length of the ghost border ring in sub-units. The ring runs through the centers of
/// the outermost tile row/column, clockwise from the top-left (same as
/// `World::ghost_position`, checked by a test).
pub fn border_ring_len(w: u8, h: u8) -> i32 {
    2 * ((w as i32 - 1) + (h as i32 - 1)) * SUB
}

/// Ghost position (sub-unit center) for `border_pos`, plus the inward-facing direction.
pub fn border_pos_to_sub(w: u8, h: u8, border_pos: i32) -> (i32, i32, Dir) {
    let len = border_ring_len(w, h);
    let c0 = SUB / 2;
    if len <= 0 {
        return (c0, c0, Dir::Down);
    }
    let top = (w as i32 - 1) * SUB;
    let side = (h as i32 - 1) * SUB;
    let right_x = c0 + top;
    let bottom_y = c0 + side;
    let p = border_pos.rem_euclid(len);
    if p < top {
        (c0 + p, c0, Dir::Down)
    } else if p < top + side {
        (right_x, c0 + (p - top), Dir::Left)
    } else if p < 2 * top + side {
        (right_x - (p - top - side), bottom_y, Dir::Up)
    } else {
        (c0, bottom_y - (p - 2 * top - side), Dir::Right)
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Interpolated position between two sim positions (sub-units). Snaps to `cur` if the
/// object moved more than one tile (teleport, swap, revive, new round).
pub fn interp_pos(prev: Option<(i32, i32)>, cur: (i32, i32), alpha: f32) -> (f32, f32) {
    match prev {
        Some((px, py)) if (cur.0 - px).abs() <= SUB && (cur.1 - py).abs() <= SUB => {
            let a = alpha.clamp(0.0, 1.0);
            (
                lerp(sub_to_px(px), sub_to_px(cur.0), a),
                lerp(sub_to_px(py), sub_to_px(cur.1), a),
            )
        }
        _ => (sub_to_px(cur.0), sub_to_px(cur.1)),
    }
}

/// Peak height of a thrown/punched bomb arc, in logical pixels.
pub const ARC_HEIGHT_PX: f32 = 40.0;

/// Ground position and height above ground (logical px) of a flying bomb at fractional
/// tick `t` (e.g. `tick - 1 + alpha`). Parabolic: `h = 4 * H * s * (1 - s)`.
pub fn flying_bomb(
    from: (i32, i32),
    to: (i32, i32),
    start_tick: u32,
    land_tick: u32,
    t: f32,
) -> ((f32, f32), f32) {
    let dur = land_tick.saturating_sub(start_tick).max(1) as f32;
    let s = ((t - start_tick as f32) / dur).clamp(0.0, 1.0);
    let x = lerp(sub_to_px(from.0), sub_to_px(to.0), s);
    let y = lerp(sub_to_px(from.1), sub_to_px(to.1), s);
    ((x, y), 4.0 * ARC_HEIGHT_PX * s * (1.0 - s))
}

/// Render position (logical px, bomb center) and height for any bomb.
/// `prev` = same bomb in the previous predicted world, if any.
pub fn bomb_render_pos(bomb: &Bomb, prev: Option<&Bomb>, t: f32, alpha: f32) -> ((f32, f32), f32) {
    match bomb.motion {
        BombMotion::Flying {
            from_x,
            from_y,
            to_x,
            to_y,
            start_tick,
            land_tick,
            ..
        } => flying_bomb((from_x, from_y), (to_x, to_y), start_tick, land_tick, t),
        _ => (
            interp_pos(prev.map(|p| (p.x, p.y)), (bomb.x, bomb.y), alpha),
            0.0,
        ),
    }
}

/// Smooths corrections of remote players: when re-prediction moves a player at a tick we
/// already rendered, the jump is turned into an offset that decays over a few frames.
#[derive(Clone, Debug, Default)]
pub struct CorrectionSmoother {
    /// Per slot: (tick, position seen at that tick in px, current offset px).
    slots: Vec<Option<SmoothSlot>>,
}

#[derive(Clone, Copy, Debug)]
struct SmoothSlot {
    tick: u32,
    pos: (f32, f32),
    offset: (f32, f32),
}

/// Offset decay per rendered frame.
pub const SMOOTH_DECAY: f32 = 0.75;

impl CorrectionSmoother {
    pub fn reset(&mut self) {
        self.slots.clear();
    }

    /// Feed the position of `slot` in the world at `prev_tick` (as rendered now) and
    /// remember its position at `cur_tick`. Returns the visual offset to add.
    pub fn update(
        &mut self,
        slot: usize,
        prev_tick: u32,
        prev_pos: (f32, f32),
        cur_tick: u32,
        cur_pos: (f32, f32),
    ) -> (f32, f32) {
        if self.slots.len() <= slot {
            self.slots.resize(slot + 1, None);
        }
        let mut offset = (0.0, 0.0);
        if let Some(s) = self.slots[slot] {
            offset = (s.offset.0 * SMOOTH_DECAY, s.offset.1 * SMOOTH_DECAY);
            // Compare with what we saw for the same tick last frame (the tick advanced
            // by one, or it is the same tick re-predicted without advancing).
            let reference = if s.tick == prev_tick {
                Some(prev_pos)
            } else if s.tick == cur_tick {
                Some(cur_pos)
            } else {
                None
            };
            if let Some(r) = reference {
                let dx = s.pos.0 - r.0;
                let dy = s.pos.1 - r.1;
                if dx.abs() <= TILE_PX && dy.abs() <= TILE_PX {
                    offset.0 += dx;
                    offset.1 += dy;
                } else {
                    offset = (0.0, 0.0);
                }
            }
        }
        if offset.0.abs() < 0.05 && offset.1.abs() < 0.05 {
            offset = (0.0, 0.0);
        }
        self.slots[slot] = Some(SmoothSlot {
            tick: cur_tick,
            pos: cur_pos,
            offset,
        });
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_ring_corners() {
        let (w, h) = (15u8, 13u8);
        let len = border_ring_len(w, h);
        assert_eq!(len, 2 * (14 + 12) * SUB);
        let c = SUB / 2;
        assert_eq!(border_pos_to_sub(w, h, 0), (c, c, Dir::Down));
        assert_eq!(
            border_pos_to_sub(w, h, 14 * SUB),
            (c + 14 * SUB, c, Dir::Left)
        );
        assert_eq!(
            border_pos_to_sub(w, h, 26 * SUB),
            (c + 14 * SUB, c + 12 * SUB, Dir::Up)
        );
        assert_eq!(
            border_pos_to_sub(w, h, 40 * SUB),
            (c, c + 12 * SUB, Dir::Right)
        );
        // Wraps both ways.
        assert_eq!(border_pos_to_sub(w, h, len), border_pos_to_sub(w, h, 0));
        assert_eq!(border_pos_to_sub(w, h, -SUB), (c, c + SUB, Dir::Right));
    }

    #[test]
    fn border_ring_is_continuous_and_on_edge() {
        let (w, h) = (19u8, 15u8);
        let len = border_ring_len(w, h);
        let mut prev = border_pos_to_sub(w, h, 0);
        for p in (16..=len).step_by(16) {
            let cur = border_pos_to_sub(w, h, p);
            assert!((cur.0 - prev.0).abs() + (cur.1 - prev.1).abs() <= 16);
            let tx = bg_sim::to_tile(cur.0);
            let ty = bg_sim::to_tile(cur.1);
            assert!(tx == 0 || ty == 0 || tx == w as i32 - 1 || ty == h as i32 - 1);
            prev = cur;
        }
    }

    #[test]
    fn matches_sim_ghost_position() {
        let mut w = crate::scene::tests::test_world(19, 15);
        w.grid.width = 19;
        let len = border_ring_len(19, 15);
        for p in (-SUB..len + SUB).step_by(97) {
            let (x, y, _) = border_pos_to_sub(19, 15, p);
            assert_eq!(w.ghost_position(p), (x, y), "border_pos {p}");
        }
    }

    #[test]
    fn interpolation_and_snap() {
        let p = interp_pos(Some((0, 0)), (SUB, 0), 0.5);
        assert_eq!(p, (16.0, 0.0));
        let p = interp_pos(Some((0, 0)), (3 * SUB, 0), 0.5);
        assert_eq!(p, (96.0, 0.0), "teleport snaps");
        assert_eq!(interp_pos(None, (SUB, SUB), 0.3), (32.0, 32.0));
        assert_eq!(interp_pos(Some((0, 0)), (SUB, 0), 7.0), (32.0, 0.0));
    }

    #[test]
    fn flying_arc() {
        let from = (512, 512);
        let to = (512 + 3 * SUB, 512);
        let ((x, _), h) = flying_bomb(from, to, 100, 124, 100.0);
        assert_eq!((x, h), (16.0, 0.0));
        let ((x, _), h) = flying_bomb(from, to, 100, 124, 112.0);
        assert_eq!(x, 16.0 + 48.0);
        assert_eq!(h, ARC_HEIGHT_PX);
        let ((x, _), h) = flying_bomb(from, to, 100, 124, 200.0);
        assert_eq!((x, h), (16.0 + 96.0, 0.0));
        // Zero duration is safe.
        let (_, h) = flying_bomb(from, to, 5, 5, 5.0);
        assert_eq!(h, 0.0);
    }

    #[test]
    fn smoother_turns_correction_into_decaying_offset() {
        let mut s = CorrectionSmoother::default();
        assert_eq!(s.update(2, 9, (0.0, 0.0), 10, (2.0, 0.0)), (0.0, 0.0));
        // Next frame: tick 10 is now prev, but re-prediction put it at 6 instead of 2.
        let o = s.update(2, 10, (6.0, 0.0), 11, (8.0, 0.0));
        assert_eq!(o, (-4.0, 0.0));
        // No new correction: decays.
        let o2 = s.update(2, 11, (8.0, 0.0), 12, (10.0, 0.0));
        assert!((o2.0 - -3.0).abs() < 1e-4);
        // Large jumps reset (teleport).
        let o3 = s.update(2, 12, (200.0, 0.0), 13, (202.0, 0.0));
        assert_eq!(o3, (0.0, 0.0));
    }
}
