//! All gameplay tunables. `assets/rules/default.toml` must parse to `Rules::default()`.
//! Times are in ticks (60 per second), distances in sub-units (1024 per tile) unless noted.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    // --- match flow ---
    pub max_players: u8,
    pub rounds_to_win: u8,
    pub countdown_ticks: u32,
    /// Round length before sudden death (0 = never).
    pub round_time_ticks: u32,
    pub sudden_death: bool,
    /// Ticks between falling blocks in sudden death.
    pub sudden_death_interval: u32,
    /// The spiral stops when only this many non-hard tiles are left inside the outer
    /// wall (the central end of the spiral stays free).
    pub sudden_death_keep_tiles: u16,
    /// The round ends as a draw this many ticks after sudden death started (0 = no cap).
    pub sudden_death_max_ticks: u32,
    pub round_over_ticks: u32,
    pub friendly_fire: bool,

    // --- map ---
    /// `(max_players, width, height)` rows, ascending by max_players. Sizes are odd.
    pub map_size_table: Vec<(u8, u8, u8)>,
    /// Soft block fill of free tiles, per mille.
    pub soft_block_density: u16,
    /// Chance a destroyed soft block drops a powerup, per mille.
    pub powerup_drop_chance: u16,

    // --- player ---
    pub base_speed: i32,
    pub speed_step: i32,
    pub max_speed: i32,
    /// Max distance from a lane (sub-units) for corner sliding.
    pub corner_assist: i32,
    pub start_bombs: u8,
    pub max_bombs: u8,
    pub start_fire: u8,
    pub max_fire: u8,
    pub start_kick: bool,
    pub start_punch: bool,
    pub start_glove: bool,
    pub start_remote: bool,

    // --- bombs ---
    pub bomb_fuse_ticks: u32,
    pub short_fuse_ticks: u32,
    pub flame_ticks: u16,
    pub kick_speed: i32,
    /// Tiles a thrown bomb travels.
    pub throw_distance: u8,
    /// Tiles a punched bomb travels.
    pub punch_distance: u8,
    pub throw_flight_ticks: u32,
    pub stun_ticks: u32,
    /// A kicked/thrown bomb's fuse continues while moving.
    pub fuse_runs_while_moving: bool,
    /// Holding BOMB this many ticks while standing on a bomb picks it up (glove).
    pub glove_hold_ticks: u16,

    // --- powerups ---
    pub powerups: PowerupWeights,

    // --- curses ---
    pub curse_ticks: u32,
    pub slow_speed: i32,
    pub fast_speed: i32,

    // --- ghosts ---
    pub ghosts: bool,
    pub ghost_revive_on_kill: bool,
    pub ghost_bomb_cooldown: u16,
    pub ghost_speed: i32,
    pub ghost_bomb_power: u8,
    /// A ghost bomb landing on a living player stuns them (it bounces either way).
    pub ghost_bomb_stuns: bool,
    /// Max ghost bombs (flying or on the ground) on the field at once, over all ghosts.
    /// Each ghost also has at most one at a time. 0 = ghosts cannot throw.
    pub max_ghost_bombs: u8,
    /// Flame immunity after a ghost revives.
    pub revive_invulnerable_ticks: u32,
}

/// Relative drop weights. 0 disables a powerup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PowerupWeights {
    pub bomb_up: u16,
    pub fire_up: u16,
    pub speed_up: u16,
    pub kick: u16,
    pub punch: u16,
    pub glove: u16,
    pub remote: u16,
    pub line_bomb: u16,
    pub pierce: u16,
    pub full_fire: u16,
    pub skull: u16,
}

impl Default for PowerupWeights {
    fn default() -> Self {
        PowerupWeights {
            bomb_up: 20,
            fire_up: 20,
            speed_up: 14,
            kick: 8,
            punch: 5,
            glove: 5,
            remote: 3,
            line_bomb: 4,
            pierce: 3,
            full_fire: 2,
            skull: 6,
        }
    }
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            max_players: 20,
            rounds_to_win: 3,
            countdown_ticks: 180,
            round_time_ticks: 150 * 60,
            sudden_death: true,
            sudden_death_interval: 12,
            sudden_death_keep_tiles: 15,
            sudden_death_max_ticks: 150 * 60,
            round_over_ticks: 240,
            friendly_fire: true,

            map_size_table: vec![
                (4, 15, 13),
                (8, 19, 15),
                (12, 23, 19),
                (16, 27, 21),
                (20, 31, 23),
                (32, 35, 27),
            ],
            soft_block_density: 700,
            powerup_drop_chance: 300,

            base_speed: 64,
            speed_step: 12,
            max_speed: 160,
            corner_assist: 400,
            start_bombs: 1,
            max_bombs: 10,
            start_fire: 2,
            max_fire: 12,
            start_kick: false,
            start_punch: false,
            start_glove: false,
            start_remote: false,

            bomb_fuse_ticks: 150,
            short_fuse_ticks: 60,
            flame_ticks: 30,
            kick_speed: 192,
            throw_distance: 3,
            punch_distance: 3,
            throw_flight_ticks: 24,
            stun_ticks: 60,
            fuse_runs_while_moving: true,
            glove_hold_ticks: 15,

            powerups: PowerupWeights::default(),

            curse_ticks: 600,
            slow_speed: 32,
            fast_speed: 200,

            ghosts: true,
            ghost_revive_on_kill: true,
            ghost_bomb_cooldown: 240,
            ghost_speed: 96,
            ghost_bomb_power: 2,
            ghost_bomb_stuns: false,
            max_ghost_bombs: 2,
            revive_invulnerable_ticks: 90,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    #[error("rules parse error: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid rules: {0}")]
    Invalid(String),
}

impl Rules {
    pub fn from_toml(text: &str) -> Result<Rules, RulesError> {
        let r: Rules = toml::from_str(text)?;
        r.validate()?;
        Ok(r)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("rules serialize")
    }

    /// Range checks. Must reject anything that could make the sim panic.
    pub fn validate(&self) -> Result<(), RulesError> {
        let bad = |m: &str| Err(RulesError::Invalid(m.to_string()));
        if self.max_players == 0 || self.max_players as usize > crate::MAX_PLAYERS {
            return bad("max_players out of range");
        }
        if self.rounds_to_win == 0 {
            return bad("rounds_to_win must be >= 1");
        }
        if self.map_size_table.is_empty() {
            return bad("map_size_table empty");
        }
        for &(_, w, h) in &self.map_size_table {
            if !(7..=63).contains(&w) || !(7..=63).contains(&h) || w % 2 == 0 || h % 2 == 0 {
                return bad("map sizes must be odd and in 7..=63");
            }
        }
        if self.base_speed <= 0
            || self.max_speed < self.base_speed
            || self.max_speed >= crate::SUB / 2
        {
            return bad("speed out of range");
        }
        if self.start_bombs == 0 || self.max_bombs < self.start_bombs {
            return bad("bomb counts out of range");
        }
        if self.start_fire == 0 || self.max_fire < self.start_fire {
            return bad("fire out of range");
        }
        let speed_ok = |v: i32| v > 0 && v < crate::SUB / 2;
        if self.speed_step < 0
            || !speed_ok(self.slow_speed)
            || !speed_ok(self.fast_speed)
            || !speed_ok(self.ghost_speed)
            || !speed_ok(self.kick_speed)
        {
            return bad("speeds must be in 1..512");
        }
        if !(0..=crate::SUB).contains(&self.corner_assist) {
            return bad("corner_assist must be in 0..=1024");
        }
        if self.bomb_fuse_ticks == 0 || self.short_fuse_ticks == 0 || self.flame_ticks == 0 {
            return bad("fuse and flame ticks must be >= 1");
        }
        if self.throw_distance == 0
            || self.punch_distance == 0
            || self.throw_distance > 63
            || self.punch_distance > 63
            || self.throw_flight_ticks == 0
        {
            return bad("throw/punch distance must be in 1..=63 and flight ticks >= 1");
        }
        if self.sudden_death_interval == 0 {
            return bad("sudden_death_interval must be >= 1");
        }
        if self.ghost_bomb_power == 0 {
            return bad("ghost_bomb_power must be >= 1");
        }
        if self.soft_block_density > 1000 || self.powerup_drop_chance > 1000 {
            return bad("per-mille values must be <= 1000");
        }
        Ok(())
    }
}
