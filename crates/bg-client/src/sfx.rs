//! Which sound to play for which game event, de-duplication of predicted vs confirmed
//! events, and which music slot each screen uses.

use bg_sim::{Event, Phase, PlayerId};

/// Sound slot for an event (None = silent).
pub fn sfx_for(ev: &Event) -> Option<&'static str> {
    Some(match ev {
        Event::CountdownStarted { .. } => "countdown",
        Event::RoundStarted { .. } => "round_start",
        Event::BombPlaced { .. } => "bomb_place",
        Event::BombKicked { .. } => "bomb_kick",
        Event::BombThrown { .. } | Event::BombPunched { .. } => "bomb_throw",
        Event::BombBounced { .. } | Event::BombLanded { .. } => "bomb_bounce",
        Event::BombExploded { .. } => "bomb_explode",
        Event::PowerupCollected { kind, .. } => {
            if *kind == bg_sim::PowerupKind::Skull {
                "skull"
            } else {
                "powerup"
            }
        }
        Event::CurseTransferred { .. } => "skull",
        Event::PlayerDied { .. } => "death",
        Event::GhostSpawned { .. } | Event::GhostRevived { .. } => "ghost",
        Event::BlockFell { .. } => "block_fall",
        Event::RoundEnded { .. } => "round_win",
        Event::MatchEnded { .. } => "match_win",
        _ => return None,
    })
}

/// Identity of an event for matching a predicted one with its later confirmation.
fn key(ev: &Event) -> Option<(u8, PlayerId, u8, u8)> {
    match ev {
        Event::BombPlaced { owner, x, y, .. } => Some((0, *owner, *x, *y)),
        Event::BombKicked { by, dir, .. } => Some((1, *by, *dir as u8, 0)),
        Event::BombThrown { by, dir, .. } => Some((2, *by, *dir as u8, 0)),
        Event::BombPunched { by, dir, .. } => Some((3, *by, *dir as u8, 0)),
        Event::BombPickedUp { by, .. } => Some((4, *by, 0, 0)),
        Event::PowerupCollected { kind, by } => Some((5, *by, *kind as u8, 0)),
        _ => None,
    }
}

/// Plays predicted events immediately and suppresses the matching confirmed event
/// later (within `WINDOW` ticks), so each sound plays once.
#[derive(Clone, Debug, Default)]
pub struct SfxFilter {
    recent: Vec<((u8, PlayerId, u8, u8), u32)>,
}

pub const WINDOW: u32 = 45;

impl SfxFilter {
    pub fn clear(&mut self) {
        self.recent.clear();
    }

    /// Returns the sound to play for this event, if any.
    pub fn filter(&mut self, tick: u32, ev: &Event, predicted: bool) -> Option<&'static str> {
        self.recent
            .retain(|(_, t)| tick.saturating_sub(*t) <= WINDOW && *t <= tick + WINDOW);
        let sound = sfx_for(ev)?;
        let Some(k) = key(ev) else {
            // Events without identity are only played when confirmed.
            return (!predicted).then_some(sound);
        };
        if predicted {
            if self.recent.iter().any(|(rk, _)| *rk == k) {
                return None; // re-prediction of the same event
            }
            self.recent.push((k, tick));
            Some(sound)
        } else if let Some(i) = self.recent.iter().position(|(rk, _)| *rk == k) {
            self.recent.remove(i);
            None
        } else {
            Some(sound)
        }
    }
}

/// Music slot per situation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicCue {
    Menu,
    Battle,
    SuddenDeath,
    Victory,
    Silence,
}

impl MusicCue {
    pub fn slot(self) -> Option<&'static str> {
        match self {
            MusicCue::Menu => Some("menu"),
            MusicCue::Battle => Some("battle"),
            MusicCue::SuddenDeath => Some("sudden_death"),
            MusicCue::Victory => Some("victory"),
            MusicCue::Silence => None,
        }
    }
}

pub fn music_for_phase(phase: &Phase) -> MusicCue {
    match phase {
        Phase::Countdown { .. } | Phase::Playing | Phase::RoundOver { .. } => MusicCue::Battle,
        Phase::SuddenDeath { .. } => MusicCue::SuddenDeath,
        Phase::MatchOver { .. } => MusicCue::Victory,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(owner: u8) -> Event {
        Event::BombPlaced {
            bomb: 9,
            owner,
            x: 3,
            y: 5,
        }
    }

    #[test]
    fn predicted_then_confirmed_plays_once() {
        let mut f = SfxFilter::default();
        assert_eq!(f.filter(10, &placed(1), true), Some("bomb_place"));
        assert_eq!(f.filter(10, &placed(1), true), None, "re-predicted");
        assert_eq!(f.filter(13, &placed(1), false), None, "confirmed");
        // Another player's confirmed bomb plays.
        assert_eq!(f.filter(13, &placed(2), false), Some("bomb_place"));
    }

    #[test]
    fn unconfirmed_prediction_expires() {
        let mut f = SfxFilter::default();
        f.filter(10, &placed(1), true);
        assert_eq!(f.filter(10 + WINDOW + 1, &placed(1), false), Some("bomb_place"));
    }

    #[test]
    fn deaths_only_confirmed() {
        let mut f = SfxFilter::default();
        let d = Event::PlayerDied {
            player: 1,
            killer: Some(2),
        };
        assert_eq!(f.filter(5, &d, true), None);
        assert_eq!(f.filter(5, &d, false), Some("death"));
        assert_eq!(f.filter(5, &Event::PlayerLeft { player: 1 }, false), None);
    }

    #[test]
    fn music_cues() {
        assert_eq!(music_for_phase(&Phase::Playing), MusicCue::Battle);
        assert_eq!(
            music_for_phase(&Phase::SuddenDeath {
                next_drop: 0,
                step: 0
            }),
            MusicCue::SuddenDeath
        );
        assert_eq!(MusicCue::Silence.slot(), None);
    }
}
