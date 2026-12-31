//! Event-driven visual effects: death animations, breaking blocks, falling blocks,
//! bomb-placement poses and screen shake.

use crate::anim::{FALL_TICKS, PlayerFx};
use bg_sim::{Event, PlayerId};

#[derive(Clone, Debug, Default)]
pub struct Effects {
    pub players: Vec<PlayerFx>,
    /// Death position (sub-units) per slot, captured when the event arrives.
    pub death_pos: Vec<Option<(i32, i32)>>,
    /// (x, y, tick)
    pub breaking: Vec<(u8, u8, u32)>,
    /// (x, y, tick)
    pub falling: Vec<(u8, u8, u32)>,
    /// Tiles filled by sudden-death blocks this round (drawn with their own sprite).
    pub fallen: Vec<(u8, u8)>,
    pub shake: Shake,
}

impl Effects {
    pub fn clear(&mut self) {
        *self = Effects::default();
    }

    fn slot(&mut self, p: PlayerId) -> &mut PlayerFx {
        let i = p as usize;
        if self.players.len() <= i {
            self.players.resize(i + 1, PlayerFx::default());
            self.death_pos.resize(i + 1, None);
        }
        &mut self.players[i]
    }

    pub fn fx(&self, p: PlayerId) -> PlayerFx {
        self.players.get(p as usize).copied().unwrap_or_default()
    }

    /// Feed one event. `pos_of` returns a player's current position (sub-units) for
    /// anchoring the death animation.
    pub fn on_event(
        &mut self,
        tick: u32,
        ev: &Event,
        predicted: bool,
        pos_of: &dyn Fn(PlayerId) -> Option<(i32, i32)>,
    ) {
        match ev {
            Event::BombPlaced { owner, .. } => self.slot(*owner).placed_at = Some(tick),
            // Deaths, blocks and explosions only from confirmed events.
            _ if predicted => {}
            Event::PlayerDied { player, .. } => {
                let pos = pos_of(*player);
                self.slot(*player).died_at = Some(tick);
                self.death_pos[*player as usize] = pos;
            }
            Event::GhostSpawned { player } | Event::GhostRevived { player } => {
                self.slot(*player).died_at = None;
            }
            Event::RoundStarted { .. } | Event::CountdownStarted { .. } => {
                for p in &mut self.players {
                    p.died_at = None;
                }
                self.breaking.clear();
                self.falling.clear();
                self.fallen.clear();
            }
            Event::SoftBlockDestroyed { x, y } => self.breaking.push((*x, *y, tick)),
            Event::BlockFell { x, y } => {
                self.falling.push((*x, *y, tick));
                self.fallen.push((*x, *y));
                self.shake.add(0.15);
            }
            Event::BombExploded { tiles, .. } => {
                self.shake.add(0.12 + (tiles.len() as f32 * 0.01).min(0.2));
            }
            _ => {}
        }
    }

    /// Drop finished effects.
    pub fn prune(&mut self, tick: u32) {
        self.breaking.retain(|b| tick.saturating_sub(b.2) < 60);
        self.falling
            .retain(|b| tick.saturating_sub(b.2) < FALL_TICKS);
    }
}

/// Screen shake as "trauma" in 0..1 that decays over time; offset = trauma² × max.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shake {
    pub trauma: f32,
}

pub const SHAKE_MAX_PX: f32 = 6.0;
pub const SHAKE_DECAY_PER_SEC: f32 = 1.6;

impl Shake {
    pub fn add(&mut self, amount: f32) {
        self.trauma = (self.trauma + amount).min(1.0);
    }
    pub fn update(&mut self, dt: f32) {
        self.trauma = (self.trauma - SHAKE_DECAY_PER_SEC * dt).max(0.0);
    }
    /// Offset in screen pixels at time `t` (seconds). Smooth pseudo-noise from sines.
    pub fn offset(&self, t: f32, enabled: bool, ui_scale: f32) -> (f32, f32) {
        if !enabled || self.trauma <= 0.0 {
            return (0.0, 0.0);
        }
        let m = self.trauma * self.trauma * SHAKE_MAX_PX * ui_scale;
        (
            m * ((t * 47.0).sin() * 0.6 + (t * 83.0).sin() * 0.4),
            m * ((t * 59.0).cos() * 0.6 + (t * 97.0).sin() * 0.4),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deaths_only_when_confirmed() {
        let mut fx = Effects::default();
        let pos = |_| Some((100, 200));
        let died = Event::PlayerDied {
            player: 4,
            killer: None,
        };
        fx.on_event(50, &died, true, &pos);
        assert_eq!(fx.fx(4).died_at, None);
        fx.on_event(52, &died, false, &pos);
        assert_eq!(fx.fx(4).died_at, Some(52));
        assert_eq!(fx.death_pos[4], Some((100, 200)));
        fx.on_event(60, &Event::GhostSpawned { player: 4 }, false, &pos);
        assert_eq!(fx.fx(4).died_at, None);
    }

    #[test]
    fn predicted_bomb_place_counts() {
        let mut fx = Effects::default();
        let e = Event::BombPlaced {
            bomb: 1,
            owner: 2,
            x: 1,
            y: 1,
        };
        fx.on_event(10, &e, true, &|_| None);
        assert_eq!(fx.fx(2).placed_at, Some(10));
        assert_eq!(fx.fx(9), PlayerFx::default());
    }

    #[test]
    fn blocks_and_prune() {
        let mut fx = Effects::default();
        fx.on_event(5, &Event::SoftBlockDestroyed { x: 3, y: 4 }, false, &|_| {
            None
        });
        fx.on_event(5, &Event::BlockFell { x: 1, y: 1 }, false, &|_| None);
        assert_eq!(fx.breaking, vec![(3, 4, 5)]);
        assert!(fx.shake.trauma > 0.0);
        fx.prune(5 + FALL_TICKS);
        assert!(fx.falling.is_empty());
        assert_eq!(fx.breaking.len(), 1);
        fx.on_event(70, &Event::RoundStarted { round: 2 }, false, &|_| None);
        assert!(fx.breaking.is_empty());
    }

    #[test]
    fn shake_decays_and_can_be_disabled() {
        let mut s = Shake::default();
        for _ in 0..20 {
            s.add(0.2);
        }
        assert_eq!(s.trauma, 1.0);
        let (x, y) = s.offset(0.3, true, 1.0);
        assert!(x.abs() <= SHAKE_MAX_PX && y.abs() <= SHAKE_MAX_PX);
        assert!(x != 0.0 || y != 0.0);
        assert_eq!(s.offset(0.3, false, 1.0), (0.0, 0.0));
        s.update(1.0);
        assert!(s.trauma < 0.5);
        s.update(10.0);
        assert_eq!(s.offset(0.3, true, 1.0), (0.0, 0.0));
    }
}
