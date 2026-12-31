//! Sprite/animation frame selection from world state. Pure functions of sim data and
//! render time (in ticks), so they are deterministic and testable.

use crate::manifest::{AnimDef, FLAME_ANIMS, POWERUP_ANIMS};
use bg_sim::{BombKind, Dir, FlameShape, LifeState, Phase, Player, PowerupKind, RoundOutcome};

/// Sheet row for a direction: down, up, left, right (ASSETS.md player sheet).
pub fn dir_row(d: Dir) -> u32 {
    match d {
        Dir::Down => 0,
        Dir::Up => 1,
        Dir::Left => 2,
        Dir::Right => 3,
    }
}

/// Ticks per frame for a time-driven anim (`fps` from the manifest, 60 Hz sim).
pub fn ticks_per_frame(a: AnimDef, default_fps: u32) -> u32 {
    let fps = if a.fps == 0 { default_fps } else { a.fps };
    (bg_sim::TICK_HZ / fps.max(1)).max(1)
}

/// Looping frame for elapsed ticks.
pub fn loop_frame(a: AnimDef, elapsed: u32, default_fps: u32) -> u32 {
    (elapsed / ticks_per_frame(a, default_fps)) % a.frames.max(1)
}

/// Non-looping frame (holds the last frame), or None when finished.
pub fn once_frame(a: AnimDef, elapsed: u32, default_fps: u32) -> Option<u32> {
    let f = elapsed / ticks_per_frame(a, default_fps);
    (f < a.frames.max(1)).then_some(f)
}

/// Length of a one-shot anim in ticks.
pub fn once_len(a: AnimDef, default_fps: u32) -> u32 {
    ticks_per_frame(a, default_fps) * a.frames.max(1)
}

/// What to draw for a player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerSprite {
    pub anim: &'static str,
    pub frame: u32,
    pub row: u32,
}

/// Per-player effect timing the renderer tracks from events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerFx {
    /// Tick of the confirmed PlayerDied event.
    pub died_at: Option<u32>,
    /// Tick of the last BombPlaced by this player.
    pub placed_at: Option<u32>,
}

pub const PLACE_BOMB_TICKS: u32 = 10;

/// Choose the player sprite. Returns None when nothing should be drawn (waiting, dead
/// after the death animation, ghosts, which use their own sheet).
pub fn player_sprite(
    p: &Player,
    phase: &Phase,
    tick: u32,
    fx: PlayerFx,
    anims: &dyn Fn(&str) -> AnimDef,
) -> Option<PlayerSprite> {
    let row = dir_row(p.facing);
    match p.life {
        LifeState::Waiting | LifeState::Ghost { .. } => None,
        LifeState::Dead => {
            let died = fx.died_at?;
            let a = anims("die");
            once_frame(a, tick.saturating_sub(died), 8).map(|frame| PlayerSprite {
                anim: "die",
                frame,
                row,
            })
        }
        LifeState::Alive => {
            let winner = match phase {
                Phase::RoundOver { outcome, .. } | Phase::MatchOver { outcome } => match outcome {
                    RoundOutcome::Winner(id) => *id == p.id,
                    RoundOutcome::TeamWinner(t) => p.setup.team == Some(*t),
                    RoundOutcome::Draw => false,
                },
                _ => false,
            };
            let (anim, frame) = if winner {
                ("victory", loop_frame(anims("victory"), tick, 4))
            } else if p.stunned_until > tick {
                ("stunned", 0)
            } else if p.carrying.is_some() {
                ("carry", 0)
            } else if fx
                .placed_at
                .is_some_and(|t| tick >= t && tick - t < PLACE_BOMB_TICKS)
            {
                ("place_bomb", 0)
            } else if p.moving {
                ("walk", loop_frame(anims("walk"), tick, 10))
            } else {
                ("idle", 0)
            };
            Some(PlayerSprite { anim, frame, row })
        }
    }
}

/// Cursed players blink (alpha 0..1).
pub fn curse_alpha(p: &Player, tick: u32) -> f32 {
    if p.curse.is_some() && (tick / 6) % 2 == 0 {
        0.55
    } else {
        1.0
    }
}

pub fn bomb_anim(kind: BombKind) -> &'static str {
    match kind {
        BombKind::Normal => "normal",
        BombKind::Remote => "remote",
        BombKind::Pierce => "pierce",
    }
}

/// Bomb pulse frame: faster in the last second of the fuse.
pub fn bomb_frame(a: AnimDef, tick: u32, explode_at: u32) -> u32 {
    let left = explode_at.saturating_sub(tick);
    let tpf = if left < 60 { 4 } else { 10 };
    (tick / tpf) % a.frames.max(1)
}

pub fn flame_anim(shape: FlameShape) -> &'static str {
    match shape {
        FlameShape::None | FlameShape::Center => FLAME_ANIMS[0],
        FlameShape::Horizontal => FLAME_ANIMS[1],
        FlameShape::Vertical => FLAME_ANIMS[2],
        FlameShape::EndUp => FLAME_ANIMS[3],
        FlameShape::EndDown => FLAME_ANIMS[4],
        FlameShape::EndLeft => FLAME_ANIMS[5],
        FlameShape::EndRight => FLAME_ANIMS[6],
    }
}

/// Flame frame from remaining ticks: grows in the first half, shrinks in the second
/// (frame sequence for 4 frames: 0,1,2,3 over the lifetime).
pub fn flame_frame(a: AnimDef, remaining: u16, flame_ticks: u16) -> u32 {
    let total = flame_ticks.max(1) as u32;
    let rem = (remaining as u32).min(total);
    let elapsed = total - rem;
    let n = a.frames.max(1);
    (elapsed * n / total).min(n - 1)
}

pub fn powerup_anim(k: PowerupKind) -> &'static str {
    POWERUP_ANIMS[k as usize]
}

pub fn powerup_frame(a: AnimDef, tick: u32) -> u32 {
    loop_frame(a, tick, 4)
}

/// Soft-block breaking frame after `elapsed` ticks, None when done.
pub fn breaking_frame(a: AnimDef, elapsed: u32) -> Option<u32> {
    once_frame(a, elapsed, 12)
}

/// Falling block: ticks the drop animation takes and its height above the tile (px).
pub const FALL_TICKS: u32 = 18;
pub fn fall_height(elapsed: u32) -> Option<f32> {
    if elapsed >= FALL_TICKS {
        return None;
    }
    let t = elapsed as f32 / FALL_TICKS as f32;
    // Accelerating fall from 6 tiles up.
    Some(6.0 * 32.0 * (1.0 - t * t))
}

/// Countdown number shown during `Phase::Countdown`.
pub fn countdown_number(until: u32, tick: u32) -> u32 {
    until.saturating_sub(tick).div_ceil(bg_sim::TICK_HZ)
}

/// Seconds left in the round (`None` = no limit or not playing).
pub fn round_time_left(phase: &Phase, round_time_ticks: u32, round_start: u32, tick: u32) -> Option<u32> {
    match phase {
        Phase::Playing if round_time_ticks > 0 => {
            let end = round_start + round_time_ticks;
            Some(end.saturating_sub(tick).div_ceil(bg_sim::TICK_HZ))
        }
        _ => None,
    }
}

pub fn format_mmss(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;
    use bg_sim::PlayerSetup;

    fn player() -> Player {
        Player {
            id: 3,
            setup: PlayerSetup {
                name: "p".into(),
                skin: 0,
                color: 0,
                team: Some(1),
            },
            life: LifeState::Alive,
            x: 0,
            y: 0,
            facing: Dir::Left,
            moving: false,
            speed: 64,
            bomb_cap: 1,
            fire: 2,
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
            prev_input: bg_sim::Input::NONE,
            last_dir: None,
            connected: true,
        }
    }

    fn sprite(p: &Player, phase: &Phase, tick: u32, fx: PlayerFx) -> Option<PlayerSprite> {
        let m = Manifest::default();
        player_sprite(p, phase, tick, fx, &|n| m.players.anim(n))
    }

    #[test]
    fn idle_walk_and_facing() {
        let mut p = player();
        let s = sprite(&p, &Phase::Playing, 0, PlayerFx::default()).unwrap();
        assert_eq!((s.anim, s.frame, s.row), ("idle", 0, 2));
        p.moving = true;
        p.facing = Dir::Up;
        let frames: Vec<u32> = (0..24)
            .map(|t| sprite(&p, &Phase::Playing, t, PlayerFx::default()).unwrap().frame)
            .collect();
        // walk fps 10 -> 6 ticks per frame, 4 frames.
        assert_eq!(&frames[..], &[[0u32; 6], [1; 6], [2; 6], [3; 6]].concat()[..]);
        assert_eq!(sprite(&p, &Phase::Playing, 24, PlayerFx::default()).unwrap().frame, 0);
        assert_eq!(sprite(&p, &Phase::Playing, 0, PlayerFx::default()).unwrap().row, 1);
    }

    #[test]
    fn priorities() {
        let mut p = player();
        p.moving = true;
        let fx = PlayerFx {
            placed_at: Some(100),
            died_at: None,
        };
        assert_eq!(sprite(&p, &Phase::Playing, 105, fx).unwrap().anim, "place_bomb");
        assert_eq!(sprite(&p, &Phase::Playing, 110, fx).unwrap().anim, "walk");
        p.carrying = Some(7);
        assert_eq!(sprite(&p, &Phase::Playing, 105, fx).unwrap().anim, "carry");
        p.stunned_until = 200;
        assert_eq!(sprite(&p, &Phase::Playing, 105, fx).unwrap().anim, "stunned");
        let won = Phase::RoundOver {
            outcome: RoundOutcome::Winner(3),
            until: 999,
        };
        assert_eq!(sprite(&p, &won, 105, fx).unwrap().anim, "victory");
        let team = Phase::MatchOver {
            outcome: RoundOutcome::TeamWinner(1),
        };
        assert_eq!(sprite(&p, &team, 105, fx).unwrap().anim, "victory");
        let other = Phase::MatchOver {
            outcome: RoundOutcome::Winner(4),
        };
        assert_eq!(sprite(&p, &other, 105, fx).unwrap().anim, "stunned");
    }

    #[test]
    fn death_animation_runs_once() {
        let mut p = player();
        p.life = LifeState::Dead;
        assert_eq!(sprite(&p, &Phase::Playing, 10, PlayerFx::default()), None);
        let fx = PlayerFx {
            died_at: Some(100),
            placed_at: None,
        };
        // die: 4 frames at 8 fps = 7 ticks/frame.
        let f = |t| sprite(&p, &Phase::Playing, t, fx).map(|s| s.frame);
        assert_eq!(f(100), Some(0));
        assert_eq!(f(107), Some(1));
        assert_eq!(f(127), Some(3));
        assert_eq!(f(128), None);
        p.life = LifeState::Ghost {
            border_pos: 0,
            cooldown: 0,
        };
        assert_eq!(sprite(&p, &Phase::Playing, 100, fx), None);
    }

    #[test]
    fn bomb_flame_powerup_frames() {
        let m = Manifest::default();
        let a = m.bomb.anim("normal");
        assert_eq!(bomb_frame(a, 0, 500), 0);
        assert_eq!(bomb_frame(a, 10, 500), 1);
        assert_eq!(bomb_frame(a, 40, 500), 0);
        assert_eq!(bomb_frame(a, 484, 500), 1, "fast pulse near explosion");
        let f = m.flames.anim("center");
        assert_eq!(flame_frame(f, 30, 30), 0);
        assert_eq!(flame_frame(f, 15, 30), 2);
        assert_eq!(flame_frame(f, 1, 30), 3);
        assert_eq!(flame_frame(f, 99, 30), 0);
        assert_eq!(flame_frame(f, 1, 0), 0, "zero flame_ticks is safe");
        assert_eq!(flame_anim(FlameShape::EndLeft), "end_left");
        assert_eq!(powerup_anim(PowerupKind::Skull), "skull");
        assert_eq!(powerup_anim(PowerupKind::BombUp), "bomb_up");
        let pa = m.powerups.anim("kick");
        assert_eq!(powerup_frame(pa, 0), 0);
        assert_eq!(powerup_frame(pa, 15), 1);
    }

    #[test]
    fn breaking_and_falling() {
        let a = Manifest::default().tiles.anim("soft_breaking");
        assert_eq!(breaking_frame(a, 0), Some(0));
        assert_eq!(breaking_frame(a, 19), Some(3));
        assert_eq!(breaking_frame(a, 20), None);
        assert_eq!(fall_height(0), Some(192.0));
        assert!(fall_height(FALL_TICKS - 1).unwrap() < 30.0);
        assert_eq!(fall_height(FALL_TICKS), None);
    }

    #[test]
    fn timers() {
        assert_eq!(countdown_number(180, 0), 3);
        assert_eq!(countdown_number(180, 121), 1);
        assert_eq!(countdown_number(180, 180), 0);
        assert_eq!(round_time_left(&Phase::Playing, 9000, 180, 180), Some(150));
        assert_eq!(round_time_left(&Phase::Playing, 0, 180, 180), None);
        assert_eq!(format_mmss(150), "2:30");
        assert_eq!(format_mmss(5), "0:05");
    }
}
