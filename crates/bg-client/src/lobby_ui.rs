//! Lobby menu model: which items exist, their labels and how left/right changes them.

use bg_proto::{BotDifficulty, LobbySettings, LobbyState, MapChoice};
use bg_sim::{Mode, PowerupWeights, TICK_HZ};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LobbyItem {
    Ready,
    Spectator,
    /// Team request for local player `i` (Teams mode only).
    Team(u8),
    Mode,
    Map,
    RoundsToWin,
    RoundTime,
    SuddenDeath,
    Ghosts,
    GhostRevive,
    FriendlyFire,
    Powerup(u8),
    FillBots,
    BotDifficulty,
    AddBot,
    RemoveBot,
    AutoStart,
    Start,
    Leave,
}

pub const POWERUP_LABELS: [&str; 11] = [
    "Bomb up",
    "Fire up",
    "Speed up",
    "Kick",
    "Punch",
    "Glove",
    "Remote",
    "Line bomb",
    "Pierce",
    "Full fire",
    "Skull",
];

/// Round time options in seconds (0 = no limit).
pub const ROUND_TIMES: [u32; 9] = [0, 60, 90, 120, 150, 180, 240, 300, 600];

pub fn items(is_host: bool, locals: usize, settings: &LobbySettings) -> Vec<LobbyItem> {
    use LobbyItem::*;
    let mut v = vec![Ready, Spectator];
    if matches!(settings.mode, bg_sim::Mode::Teams { .. }) {
        v.extend((0..locals.min(4) as u8).map(Team));
    }
    if is_host {
        v.extend([
            Mode,
            Map,
            RoundsToWin,
            RoundTime,
            SuddenDeath,
            Ghosts,
            GhostRevive,
            FriendlyFire,
        ]);
        v.extend((0..11).map(Powerup));
        v.extend([FillBots, BotDifficulty, AddBot, RemoveBot, AutoStart, Start]);
    }
    v.push(Leave);
    v
}

fn weight_mut(w: &mut PowerupWeights, i: u8) -> &mut u16 {
    match i {
        0 => &mut w.bomb_up,
        1 => &mut w.fire_up,
        2 => &mut w.speed_up,
        3 => &mut w.kick,
        4 => &mut w.punch,
        5 => &mut w.glove,
        6 => &mut w.remote,
        7 => &mut w.line_bomb,
        8 => &mut w.pierce,
        9 => &mut w.full_fire,
        _ => &mut w.skull,
    }
}

pub fn powerup_weight(w: &PowerupWeights, i: u8) -> u16 {
    let mut c = w.clone();
    *weight_mut(&mut c, i)
}

/// Map choices in cycling order.
pub fn map_choices(settings: &LobbySettings, maps: &[String]) -> Vec<MapChoice> {
    let mut v = vec![MapChoice::Auto];
    for &(_, w, h) in &settings.rules.map_size_table {
        let g = MapChoice::Generated {
            width: w,
            height: h,
        };
        if !v.contains(&g) {
            v.push(g);
        }
    }
    v.extend(maps.iter().map(|m| MapChoice::Named(m.clone())));
    if !maps.is_empty() {
        v.push(MapChoice::RandomNamed);
    }
    v
}

fn cycle<T: PartialEq + Clone>(list: &[T], cur: &T, delta: i32) -> T {
    let n = list.len() as i32;
    let i = list.iter().position(|x| x == cur).unwrap_or(0) as i32;
    list[(i + delta).rem_euclid(n.max(1)) as usize].clone()
}

/// Apply left/right (`delta` = -1/+1) or confirm (`delta` = +1) to a host setting.
/// Returns the new settings if something changed.
pub fn adjust(
    s: &LobbySettings,
    item: LobbyItem,
    delta: i32,
    maps: &[String],
) -> Option<LobbySettings> {
    let mut n = s.clone();
    let r = &mut n.rules;
    match item {
        LobbyItem::Mode => {
            let modes = [
                Mode::FreeForAll,
                Mode::Teams { teams: 2 },
                Mode::Teams { teams: 3 },
                Mode::Teams { teams: 4 },
            ];
            n.mode = cycle(&modes, &s.mode, delta);
        }
        LobbyItem::Map => n.map = cycle(&map_choices(s, maps), &s.map, delta),
        LobbyItem::RoundsToWin => {
            r.rounds_to_win = (r.rounds_to_win as i32 + delta).clamp(1, 9) as u8;
        }
        LobbyItem::RoundTime => {
            let secs = r.round_time_ticks / TICK_HZ;
            let i = ROUND_TIMES
                .iter()
                .position(|t| *t >= secs)
                .unwrap_or(ROUND_TIMES.len() - 1) as i32;
            let j = (i + delta).clamp(0, ROUND_TIMES.len() as i32 - 1) as usize;
            r.round_time_ticks = ROUND_TIMES[j] * TICK_HZ;
        }
        LobbyItem::SuddenDeath => r.sudden_death = !r.sudden_death,
        LobbyItem::Ghosts => r.ghosts = !r.ghosts,
        LobbyItem::GhostRevive => r.ghost_revive_on_kill = !r.ghost_revive_on_kill,
        LobbyItem::FriendlyFire => r.friendly_fire = !r.friendly_fire,
        LobbyItem::Powerup(i) => {
            let def = powerup_weight(&PowerupWeights::default(), i).max(1);
            let w = weight_mut(&mut r.powerups, i);
            *w = if *w == 0 { def } else { 0 };
        }
        LobbyItem::FillBots => {
            let max = r.max_players as i32;
            n.fill_bots_to = (n.fill_bots_to as i32 + delta).clamp(0, max) as u8;
        }
        LobbyItem::BotDifficulty => {
            let d = [
                BotDifficulty::Easy,
                BotDifficulty::Medium,
                BotDifficulty::Hard,
            ];
            n.bot_difficulty = cycle(&d, &s.bot_difficulty, delta);
        }
        LobbyItem::AutoStart => n.auto_start = !n.auto_start,
        _ => return None,
    }
    (n != *s).then_some(n)
}

fn on_off(b: bool) -> String {
    if b { "On".into() } else { "Off".into() }
}

pub fn map_label(m: &MapChoice) -> String {
    match m {
        MapChoice::Auto => "Auto (by player count)".into(),
        MapChoice::Generated { width, height } => format!("Generated {width}x{height}"),
        MapChoice::Named(n) => n.clone(),
        MapChoice::RandomNamed => "Random map".into(),
    }
}

pub fn mode_label(m: &Mode) -> String {
    match m {
        Mode::FreeForAll => "Free for all".into(),
        Mode::Teams { teams } => format!("{teams} teams"),
    }
}

pub fn difficulty_label(d: BotDifficulty) -> &'static str {
    match d {
        BotDifficulty::Easy => "Easy",
        BotDifficulty::Medium => "Medium",
        BotDifficulty::Hard => "Hard",
    }
}

/// Context for labels that depends on the client's own state.
pub struct LabelCtx<'a> {
    pub lobby: &'a LobbyState,
    pub ready: bool,
    pub spectator: bool,
    pub teams: &'a [Option<u8>],
}

pub fn label(item: LobbyItem, c: &LabelCtx) -> (String, Option<String>) {
    let s = &c.lobby.settings;
    let r = &s.rules;
    let v = |x: String| Some(x);
    match item {
        LobbyItem::Ready => ("Ready".into(), v(on_off(c.ready))),
        LobbyItem::Spectator => ("Spectate".into(), v(on_off(c.spectator))),
        LobbyItem::Team(i) => (
            format!("Team (player {})", i + 1),
            v(match c.teams.get(i as usize).copied().flatten() {
                None => "Auto".into(),
                Some(t) => format!("Team {}", t + 1),
            }),
        ),
        LobbyItem::Mode => ("Mode".into(), v(mode_label(&s.mode))),
        LobbyItem::Map => ("Map".into(), v(map_label(&s.map))),
        LobbyItem::RoundsToWin => ("Rounds to win".into(), v(r.rounds_to_win.to_string())),
        LobbyItem::RoundTime => (
            "Round time".into(),
            v(if r.round_time_ticks == 0 {
                "No limit".into()
            } else {
                crate::anim::format_mmss(r.round_time_ticks / TICK_HZ)
            }),
        ),
        LobbyItem::SuddenDeath => ("Sudden death".into(), v(on_off(r.sudden_death))),
        LobbyItem::Ghosts => ("Revenge ghosts".into(), v(on_off(r.ghosts))),
        LobbyItem::GhostRevive => (
            "Ghost revive on kill".into(),
            v(on_off(r.ghost_revive_on_kill)),
        ),
        LobbyItem::FriendlyFire => ("Friendly fire".into(), v(on_off(r.friendly_fire))),
        LobbyItem::Powerup(i) => (
            format!("Powerup: {}", POWERUP_LABELS[i as usize % 11]),
            v(on_off(powerup_weight(&r.powerups, i) > 0)),
        ),
        LobbyItem::FillBots => (
            "Fill with bots to".into(),
            v(if s.fill_bots_to == 0 {
                "Off".into()
            } else {
                s.fill_bots_to.to_string()
            }),
        ),
        LobbyItem::BotDifficulty => (
            "Bot difficulty".into(),
            v(difficulty_label(s.bot_difficulty).into()),
        ),
        LobbyItem::AddBot => ("Add bot".into(), None),
        LobbyItem::RemoveBot => (format!("Remove bot ({})", c.lobby.bots.len()), None),
        LobbyItem::AutoStart => ("Auto start when ready".into(), v(on_off(s.auto_start))),
        LobbyItem::Start => ("START MATCH".into(), None),
        LobbyItem::Leave => ("Leave lobby".into(), None),
    }
}

/// Cycle a team request: Auto -> 1 -> .. -> teams -> Auto.
pub fn cycle_team(cur: Option<u8>, teams: u8, delta: i32) -> Option<u8> {
    let n = teams as i32 + 1;
    let i = cur.map(|t| t as i32 + 1).unwrap_or(0);
    let j = (i + delta).rem_euclid(n);
    if j == 0 { None } else { Some((j - 1) as u8) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_sees_settings_guest_does_not() {
        let s = LobbySettings::default();
        let guest = items(false, 1, &s);
        assert_eq!(
            guest,
            vec![LobbyItem::Ready, LobbyItem::Spectator, LobbyItem::Leave]
        );
        let host = items(true, 1, &s);
        assert!(host.contains(&LobbyItem::Start));
        assert!(host.contains(&LobbyItem::Powerup(10)));
        let mut t = s.clone();
        t.mode = Mode::Teams { teams: 2 };
        assert_eq!(
            items(false, 2, &t)[2..4],
            [LobbyItem::Team(0), LobbyItem::Team(1)]
        );
    }

    #[test]
    fn adjust_values() {
        let s = LobbySettings::default();
        let n = adjust(&s, LobbyItem::Mode, 1, &[]).unwrap();
        assert_eq!(n.mode, Mode::Teams { teams: 2 });
        let n = adjust(&s, LobbyItem::Mode, -1, &[]).unwrap();
        assert_eq!(n.mode, Mode::Teams { teams: 4 });
        let n = adjust(&s, LobbyItem::RoundsToWin, 1, &[]).unwrap();
        assert_eq!(n.rules.rounds_to_win, 4);
        let mut one = s.clone();
        one.rules.rounds_to_win = 1;
        assert_eq!(adjust(&one, LobbyItem::RoundsToWin, -1, &[]), None);
        let n = adjust(&s, LobbyItem::RoundTime, 1, &[]).unwrap();
        assert_eq!(n.rules.round_time_ticks, 180 * 60);
        let n = adjust(&s, LobbyItem::RoundTime, -1, &[]).unwrap();
        assert_eq!(n.rules.round_time_ticks, 120 * 60);
        let n = adjust(&s, LobbyItem::Powerup(10), 1, &[]).unwrap();
        assert_eq!(n.rules.powerups.skull, 0);
        let back = adjust(&n, LobbyItem::Powerup(10), 1, &[]).unwrap();
        assert_eq!(back.rules.powerups.skull, 6);
        let n = adjust(&s, LobbyItem::FillBots, -1, &[]);
        assert_eq!(n, None);
        let n = adjust(&s, LobbyItem::FillBots, 1, &[]).unwrap();
        assert_eq!(n.fill_bots_to, 1);
        assert!(n.rules.validate().is_ok());
        assert_eq!(adjust(&s, LobbyItem::Start, 1, &[]), None);
    }

    #[test]
    fn map_cycle() {
        let s = LobbySettings::default();
        let maps = vec!["arena".to_string()];
        let c = map_choices(&s, &maps);
        assert_eq!(c[0], MapChoice::Auto);
        assert_eq!(c.last(), Some(&MapChoice::RandomNamed));
        assert!(c.contains(&MapChoice::Named("arena".into())));
        let n = adjust(&s, LobbyItem::Map, -1, &maps).unwrap();
        assert_eq!(n.map, MapChoice::RandomNamed);
        let n = adjust(&s, LobbyItem::Map, 1, &[]).unwrap();
        assert_eq!(
            n.map,
            MapChoice::Generated {
                width: 15,
                height: 13
            }
        );
    }

    #[test]
    fn team_cycle() {
        assert_eq!(cycle_team(None, 2, 1), Some(0));
        assert_eq!(cycle_team(Some(1), 2, 1), None);
        assert_eq!(cycle_team(None, 3, -1), Some(2));
    }
}
