//! HUD text and ordering helpers (pure).

use crate::anim::{countdown_number, format_mmss, round_time_left};
use bg_sim::{LifeState, Mode, Phase, PlayerId, RoundOutcome, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconState {
    Alive,
    Dead,
    Ghost,
    Waiting,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudPlayer {
    pub slot: PlayerId,
    pub name: String,
    pub color: u8,
    pub team: Option<u8>,
    pub state: IconState,
    pub score: u16,
    pub kills: u16,
    pub deaths: u16,
    pub connected: bool,
}

/// Players in slot order for the HUD bar.
pub fn hud_players(w: &World) -> Vec<HudPlayer> {
    w.players
        .iter()
        .flatten()
        .map(|p| {
            let st = w.stats.get(p.id as usize).copied().unwrap_or_default();
            HudPlayer {
                slot: p.id,
                name: p.setup.name.clone(),
                color: p.setup.color,
                team: p.setup.team,
                state: match p.life {
                    LifeState::Alive => IconState::Alive,
                    LifeState::Dead => IconState::Dead,
                    LifeState::Ghost { .. } => IconState::Ghost,
                    LifeState::Waiting => IconState::Waiting,
                },
                score: w.scores.get(p.id as usize).copied().unwrap_or(0),
                kills: st.kills,
                deaths: st.deaths,
                connected: p.connected,
            }
        })
        .collect()
}

/// Scoreboard order: round wins desc, kills desc, deaths asc, slot.
pub fn scoreboard(w: &World) -> Vec<HudPlayer> {
    let mut v = hud_players(w);
    v.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.kills.cmp(&a.kills))
            .then(a.deaths.cmp(&b.deaths))
            .then(a.slot.cmp(&b.slot))
    });
    v
}

pub fn player_name(w: &World, id: PlayerId) -> String {
    w.player(id)
        .map(|p| p.setup.name.clone())
        .unwrap_or_else(|| format!("Player {}", id + 1))
}

pub fn outcome_text(w: &World, o: &RoundOutcome) -> String {
    match o {
        RoundOutcome::Winner(id) => format!("{} wins", player_name(w, *id)),
        RoundOutcome::TeamWinner(t) => format!("Team {} wins", t + 1),
        RoundOutcome::Draw => "Draw".into(),
    }
}

/// Right side of the HUD bar: timer or phase.
pub fn timer_text(w: &World) -> String {
    let r = &w.config.rules;
    match &w.phase {
        Phase::Countdown { until } => format!("Get ready {}", countdown_number(*until, w.tick)),
        Phase::Playing => round_time_left(&w.phase, r.round_time_ticks, w.round_start_tick, w.tick)
            .map(format_mmss)
            .unwrap_or_else(|| "--:--".into()),
        Phase::SuddenDeath { .. } => "SUDDEN DEATH".into(),
        Phase::RoundOver { .. } => "Round over".into(),
        Phase::MatchOver { .. } => "Match over".into(),
    }
}

pub fn round_text(w: &World) -> String {
    let goal = w.config.rules.rounds_to_win;
    match w.config.mode {
        Mode::FreeForAll => format!("Round {}  (first to {goal})", w.round),
        Mode::Teams { .. } => {
            let scores: Vec<String> = w.team_scores.iter().map(|s| s.to_string()).collect();
            format!(
                "Round {}  Teams {}  (first to {goal})",
                w.round,
                scores.join("-")
            )
        }
    }
}

/// Big centered overlay text, if any.
pub fn overlay_text(w: &World) -> Option<String> {
    match &w.phase {
        Phase::Countdown { until } => {
            let n = countdown_number(*until, w.tick);
            Some(if n == 0 { "GO!".into() } else { n.to_string() })
        }
        Phase::RoundOver { outcome, .. } => Some(outcome_text(w, outcome) + " the round!"),
        Phase::MatchOver { outcome } => Some(outcome_text(w, outcome) + " the match!"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::tests::test_world;

    #[test]
    fn hud_and_scoreboard() {
        let mut w = test_world(15, 13);
        w.scores = vec![1, 2, 0, 0];
        w.players[0].as_mut().unwrap().life = LifeState::Ghost {
            border_pos: 0,
            cooldown: 0,
        };
        let h = hud_players(&w);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].state, IconState::Ghost);
        let sb = scoreboard(&w);
        assert_eq!(sb[0].slot, 1);
    }

    #[test]
    fn texts() {
        let mut w = test_world(15, 13);
        w.round_start_tick = w.tick;
        assert_eq!(timer_text(&w), "2:30");
        w.phase = Phase::Countdown { until: 150 };
        assert_eq!(overlay_text(&w).as_deref(), Some("1"));
        w.phase = Phase::RoundOver {
            outcome: RoundOutcome::Winner(1),
            until: 999,
        };
        assert_eq!(overlay_text(&w).as_deref(), Some("P1 wins the round!"));
        w.phase = Phase::MatchOver {
            outcome: RoundOutcome::Draw,
        };
        assert_eq!(overlay_text(&w).as_deref(), Some("Draw the match!"));
        assert!(round_text(&w).starts_with("Round 1"));
    }
}
