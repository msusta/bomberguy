//! Bomberguy deterministic simulation.
//!
//! CONTRACT (see docs/ARCHITECTURE.md §4): no floats, no HashMap iteration, no I/O,
//! no wall clock. All public items in this file are part of the frozen contract
//! that the server, client-core, bots and renderer are built against. Adding fields
//! or variants is fine. Renaming or removing them requires updating every user.
#![deny(clippy::float_arithmetic)]
#![forbid(unsafe_code)]

pub mod map;
pub mod rng;
pub mod rules;
mod world;

pub use map::{MapData, MapParseError};
pub use rng::Rng;
pub use rules::{PowerupWeights, Rules, RulesError};

use serde::{Deserialize, Serialize};

/// Simulation ticks per second.
pub const TICK_HZ: u32 = 60;
/// Sub-tile units per tile. Tile (x, y) center = (x*SUB + SUB/2, y*SUB + SUB/2).
pub const SUB: i32 = 1024;
/// Hard protocol/sim capacity. Lobby default cap is `Rules::max_players` (20).
pub const MAX_PLAYERS: usize = 32;

/// Player slot index, `0..MAX_PLAYERS`.
pub type PlayerId = u8;
/// Unique id for bombs within a match (monotonic, never reused).
pub type EntityId = u32;

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// One tick of controller state for one player. Bit flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Input(pub u8);

impl Input {
    pub const UP: u8 = 1 << 0;
    pub const DOWN: u8 = 1 << 1;
    pub const LEFT: u8 = 1 << 2;
    pub const RIGHT: u8 = 1 << 3;
    /// Place bomb (held = also pick up bomb with glove).
    pub const BOMB: u8 = 1 << 4;
    /// Secondary: detonate remote bombs / punch / stop kicked bomb.
    pub const ACTION: u8 = 1 << 5;

    pub const NONE: Input = Input(0);

    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
    pub fn with(self, bit: u8, on: bool) -> Input {
        if on {
            Input(self.0 | bit)
        } else {
            Input(self.0 & !bit)
        }
    }
    /// Same directions, BOMB/ACTION cleared. Used for repeated/predicted input.
    pub fn movement_only(self) -> Input {
        Input(self.0 & (Self::UP | Self::DOWN | Self::LEFT | Self::RIGHT))
    }
}

/// Everything the sim consumes for one tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickInput {
    /// Indexed by `PlayerId`. Length must be `World::slot_count()`.
    /// Inputs for empty or dead slots are ignored (ghosts do use theirs).
    pub inputs: Vec<Input>,
    /// Roster changes, applied in order at the start of this tick.
    pub commands: Vec<Command>,
}

/// Roster/admin commands. Issued only by the server, recorded in frames and replays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Add a player to `slot` (must be < slot_count and empty). Takes part from the
    /// next round start (or immediately if the match is still in its first countdown).
    Join { slot: PlayerId, setup: PlayerSetup },
    /// Remove a player. If alive in a round, they die (no killer credited).
    Leave { slot: PlayerId },
    /// Admin: end the current round as a draw and continue.
    AbortRound,
    /// Admin: end the match now (MatchOver with current scores).
    EndMatch,
    /// Set `Player::connected` for `slot` (informational only, no gameplay effect).
    /// Ignored if the slot is out of range or empty.
    SetConnected { slot: PlayerId, connected: bool },
}

// ---------------------------------------------------------------------------
// Match configuration
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    FreeForAll,
    /// 2..=4 teams. `PlayerSetup::team` must be `Some(0..teams)`.
    Teams { teams: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerSetup {
    pub name: String,
    /// Index into the client's skin list. Opaque to the sim.
    pub skin: u16,
    /// Palette color index. Opaque to the sim.
    pub color: u8,
    pub team: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MapSpec {
    /// Generated each round; size from `Rules::map_size_table` by player count.
    Auto,
    /// Generated each round with an explicit odd size (>= 7x7).
    Generated { width: u8, height: u8 },
    /// Fixed layout (soft blocks are still re-randomised per round if the map says so).
    Fixed(MapData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchConfig {
    pub rules: Rules,
    pub mode: Mode,
    pub map: MapSpec,
    pub seed: u64,
    /// Number of slots in this match (`<= MAX_PLAYERS`). Fixed for the whole match.
    /// Join-in-progress uses free slots, so servers allocate spare capacity.
    pub slot_count: u8,
    /// Initial roster: `(slot, setup)`.
    pub players: Vec<(PlayerId, PlayerSetup)>,
}

// ---------------------------------------------------------------------------
// World state (read model used by renderer, bots, server)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tile {
    #[default]
    Floor,
    /// Indestructible pillar/wall.
    Hard,
    /// Destructible block.
    Soft,
    /// Powerup lying on the floor.
    Powerup(PowerupKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PowerupKind {
    BombUp,
    FireUp,
    SpeedUp,
    Kick,
    Punch,
    Glove,
    Remote,
    LineBomb,
    Pierce,
    FullFire,
    Skull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Curse {
    Reverse,
    Slow,
    Fast,
    /// Drops bombs constantly.
    Diarrhea,
    NoBomb,
    ShortFuse,
    SmallFire,
    /// Touching another player swaps positions with them.
    Swap,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grid {
    pub width: u8,
    pub height: u8,
    /// Row-major, `y * width + x`.
    pub tiles: Vec<Tile>,
    /// Remaining flame ticks per tile (0 = no flame). Same indexing as `tiles`.
    pub flames: Vec<u16>,
    /// Flame visuals: orientation per tile, for rendering only.
    pub flame_shape: Vec<FlameShape>,
    /// Who owns the flame on each tile (for kill credit). `None` when no flame.
    pub flame_owner: Vec<Option<FlameOwner>>,
}

/// Owner of a flame tile: the bomb owner, and whether it was a ghost's bomb.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlameOwner {
    pub player: PlayerId,
    pub ghost: bool,
}

impl Grid {
    pub fn idx(&self, x: u8, y: u8) -> usize {
        y as usize * self.width as usize + x as usize
    }
    pub fn in_bounds(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.width as i32 && y < self.height as i32
    }
    pub fn tile(&self, x: u8, y: u8) -> Tile {
        self.tiles[self.idx(x, y)]
    }
    /// True if the tile has an active flame.
    pub fn flame_at(&self, x: u8, y: u8) -> bool {
        self.flames[self.idx(x, y)] > 0
    }
    /// The `step`-th tile (0-based) of the sudden-death spiral: clockwise and inward
    /// over the inner area `1..width-1 x 1..height-1`, starting at (1, 1) and moving
    /// right. `None` once the whole inner area is covered. Blocks skip tiles that are
    /// already hard (pillars) without waiting; see `World::upcoming_block_drops`.
    pub fn sudden_death_tile(&self, step: u32) -> Option<(u8, u8)> {
        world::spiral_tile(self.width, self.height, step)
    }
    /// Lengths in sub-units of the four sides of the ghost border ring, in ring order:
    /// top (moving right), right (down), bottom (left), left (up).
    pub fn border_side_lengths(&self) -> [i32; 4] {
        world::border_side_lengths(self)
    }
    /// `(side, offset)` of a ghost `border_pos` on the ring: side 0..4 as in
    /// `border_side_lengths`, offset in sub-units from that side's starting corner.
    /// Positions wrap around the ring.
    pub fn border_side(&self, border_pos: i32) -> (usize, i32) {
        world::border_side(self, border_pos)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlameShape {
    #[default]
    None,
    Center,
    Horizontal,
    Vertical,
    EndUp,
    EndDown,
    EndLeft,
    EndRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifeState {
    /// In the roster but waiting for next round (joined mid-round).
    Waiting,
    Alive,
    /// Dead, no ghost (ghosts disabled or round over).
    Dead,
    /// Revenge ghost riding the border. `border_pos` is the position along the border ring
    /// in sub-units, clockwise from the top-left corner.
    Ghost {
        border_pos: i32,
        cooldown: u16,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    pub id: PlayerId,
    pub setup: PlayerSetup,
    pub life: LifeState,
    /// Center position in sub-units.
    pub x: i32,
    pub y: i32,
    pub facing: Dir,
    /// True if the player moved this tick (for walk animation).
    pub moving: bool,
    /// Speed in sub-units per tick (already includes powerups, excludes curses).
    pub speed: i32,
    pub bomb_cap: u8,
    pub fire: u8,
    pub bombs_active: u8,
    pub can_kick: bool,
    pub can_punch: bool,
    pub has_glove: bool,
    pub has_remote: bool,
    pub has_line_bomb: bool,
    pub has_pierce: bool,
    pub curse: Option<(Curse, u32)>, // (curse, expires_at_tick)
    /// Bomb being carried overhead (glove).
    pub carrying: Option<EntityId>,
    /// Stunned (hit by a thrown bomb) until this tick.
    pub stunned_until: u32,
    /// Previous tick input, for edge detection.
    pub prev_input: Input,
    pub last_dir: Option<Dir>,
    /// Whether the controlling client is connected (set by `Command::SetConnected`).
    /// Informational for UIs; the sim ignores it.
    pub connected: bool,
    /// Flames cannot kill this player before this tick (set after a ghost revive).
    pub invulnerable_until: u32,
    /// Consecutive ticks BOMB has been held (glove pick-up by holding).
    pub bomb_hold_ticks: u16,
}

impl Player {
    pub fn is_alive(&self) -> bool {
        self.life == LifeState::Alive
    }
    /// Current curse, if any.
    pub fn curse_kind(&self) -> Option<Curse> {
        self.curse.map(|c| c.0)
    }
    /// Movement speed including curses.
    pub fn effective_speed(&self, rules: &Rules) -> i32 {
        match self.curse_kind() {
            Some(Curse::Slow) => rules.slow_speed,
            Some(Curse::Fast) => rules.fast_speed,
            _ => self.speed,
        }
    }
    /// Tile containing the player's center.
    pub fn tile(&self) -> (i32, i32) {
        (to_tile(self.x), to_tile(self.y))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BombKind {
    Normal,
    Remote,
    Pierce,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BombMotion {
    Still,
    /// Kicked, sliding until blocked.
    Sliding {
        dir: Dir,
    },
    /// Thrown/punched, flying over obstacles. Lands when `land_tick` reached.
    /// `from`/`to` are one unwrapped straight segment (each bounce starts a new one);
    /// `to` may lie outside the grid, in which case the bomb wraps around the map edge.
    /// `Bomb::x/y` is always the current position wrapped into the grid.
    Flying {
        dir: Dir,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        start_tick: u32,
        land_tick: u32,
    },
    /// Carried by a player (position follows player).
    Carried {
        by: PlayerId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bomb {
    pub id: EntityId,
    pub owner: PlayerId,
    pub kind: BombKind,
    pub power: u8,
    /// Center position in sub-units. Equal to tile center when `Still`.
    pub x: i32,
    pub y: i32,
    /// Explodes at this tick (remote bombs: `u32::MAX` until triggered).
    pub explode_at: u32,
    pub motion: BombMotion,
    /// Players currently allowed to overlap this bomb (they were on it when placed).
    pub passable_for: Vec<PlayerId>,
    /// Thrown by a ghost.
    pub from_ghost: bool,
    /// Player who kicked this bomb while it is `Sliding` (they can stop it with ACTION).
    pub kicked_by: Option<PlayerId>,
}

impl Bomb {
    /// Tile containing the bomb's center.
    pub fn tile(&self) -> (i32, i32) {
        (to_tile(self.x), to_tile(self.y))
    }
    /// Lies on the grid (still or sliding): blocks movement and is hit by flames.
    pub fn on_ground(&self) -> bool {
        matches!(self.motion, BombMotion::Still | BombMotion::Sliding { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundOutcome {
    Winner(PlayerId),
    TeamWinner(u8),
    Draw,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Players frozen until `until` tick.
    Countdown {
        until: u32,
    },
    Playing,
    /// Falling blocks. `next_drop` = tick of the next block, `step` = spiral index.
    SuddenDeath {
        next_drop: u32,
        step: u32,
    },
    RoundOver {
        outcome: RoundOutcome,
        until: u32,
    },
    MatchOver {
        outcome: RoundOutcome,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerStats {
    pub kills: u16,
    pub deaths: u16,
    pub suicides: u16,
    pub round_wins: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct World {
    pub config: MatchConfig,
    pub tick: u32,
    /// 1-based round number.
    pub round: u16,
    /// Tick at which the current round started playing (after countdown).
    pub round_start_tick: u32,
    pub phase: Phase,
    pub grid: Grid,
    /// Indexed by `PlayerId`, length `config.slot_count`.
    pub players: Vec<Option<Player>>,
    pub bombs: Vec<Bomb>,
    /// Round wins per slot (FFA) - index by PlayerId.
    pub scores: Vec<u16>,
    /// Round wins per team (Teams mode).
    pub team_scores: Vec<u16>,
    pub stats: Vec<PlayerStats>,
    /// Joins queued for next round.
    pub pending_joins: Vec<(PlayerId, PlayerSetup)>,
    pub rng: Rng,
    pub next_entity: EntityId,
    /// Number of sides (players in FFA, teams in Teams mode) alive when the current
    /// round started. With fewer than 2 the round is practice: it ends when nobody is
    /// left alive or someone is waiting to join.
    pub round_sides: u8,
}

// ---------------------------------------------------------------------------
// Events (for audio/visual effects and stats). Emitted by `World::step`.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    CountdownStarted {
        round: u16,
        until: u32,
    },
    RoundStarted {
        round: u16,
    },
    BombPlaced {
        bomb: EntityId,
        owner: PlayerId,
        x: u8,
        y: u8,
    },
    BombKicked {
        bomb: EntityId,
        by: PlayerId,
        dir: Dir,
    },
    BombStopped {
        bomb: EntityId,
    },
    BombPickedUp {
        bomb: EntityId,
        by: PlayerId,
    },
    BombThrown {
        bomb: EntityId,
        by: PlayerId,
        dir: Dir,
    },
    BombPunched {
        bomb: EntityId,
        by: PlayerId,
        dir: Dir,
    },
    BombBounced {
        bomb: EntityId,
        x: u8,
        y: u8,
    },
    BombLanded {
        bomb: EntityId,
        x: u8,
        y: u8,
    },
    /// `tiles` = every tile covered by this explosion's flames.
    BombExploded {
        bomb: EntityId,
        owner: PlayerId,
        x: u8,
        y: u8,
        tiles: Vec<(u8, u8)>,
    },
    SoftBlockDestroyed {
        x: u8,
        y: u8,
    },
    PowerupRevealed {
        kind: PowerupKind,
        x: u8,
        y: u8,
    },
    PowerupCollected {
        kind: PowerupKind,
        by: PlayerId,
    },
    PowerupBurned {
        kind: PowerupKind,
        x: u8,
        y: u8,
    },
    CurseApplied {
        player: PlayerId,
        curse: Curse,
    },
    CurseTransferred {
        from: PlayerId,
        to: PlayerId,
        curse: Curse,
    },
    CurseEnded {
        player: PlayerId,
    },
    PlayerStunned {
        player: PlayerId,
    },
    PlayerDied {
        player: PlayerId,
        killer: Option<PlayerId>,
    },
    GhostSpawned {
        player: PlayerId,
    },
    GhostRevived {
        player: PlayerId,
    },
    PlayersSwapped {
        a: PlayerId,
        b: PlayerId,
    },
    PlayerJoined {
        player: PlayerId,
    },
    PlayerLeft {
        player: PlayerId,
    },
    SuddenDeathStarted,
    BlockFell {
        x: u8,
        y: u8,
    },
    RoundEnded {
        round: u16,
        outcome: RoundOutcome,
    },
    MatchEnded {
        outcome: RoundOutcome,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("slot_count {0} out of range")]
    SlotCount(u8),
    #[error("invalid player setup for slot {0}: {1}")]
    Player(PlayerId, String),
    #[error("invalid map: {0}")]
    Map(String),
    #[error("invalid mode: {0}")]
    Mode(String),
    #[error("invalid rules: {0}")]
    Rules(String),
}

impl World {
    /// Validate a config without building a world.
    pub fn validate(config: &MatchConfig) -> Result<(), ConfigError> {
        world::validate(config)
    }

    /// Build the initial world (round 1 countdown). Deterministic in `config`.
    pub fn new(config: MatchConfig) -> Result<World, ConfigError> {
        world::new_world(config)
    }

    /// Advance exactly one tick. `input.inputs.len()` must equal `slot_count()`;
    /// missing entries are treated as `Input::NONE`. Pushes events into `events`
    /// (does not clear it).
    pub fn step(&mut self, input: &TickInput, events: &mut Vec<Event>) {
        world::step(self, input, events)
    }

    pub fn slot_count(&self) -> usize {
        self.config.slot_count as usize
    }

    pub fn player(&self, id: PlayerId) -> Option<&Player> {
        self.players.get(id as usize).and_then(|p| p.as_ref())
    }

    pub fn is_match_over(&self) -> bool {
        matches!(self.phase, Phase::MatchOver { .. })
    }

    /// Bomb lying on tile (x, y) (still or sliding), if any.
    pub fn bomb_at(&self, x: u8, y: u8) -> Option<&Bomb> {
        self.bombs
            .iter()
            .find(|b| b.on_ground() && b.tile() == (x as i32, y as i32))
    }

    /// Length of the ghost border ring in sub-units (see `LifeState::Ghost`).
    pub fn border_length(&self) -> i32 {
        world::border_length(&self.grid)
    }

    /// Sub-unit position on the outer ring for a ghost's `border_pos`.
    pub fn ghost_position(&self, border_pos: i32) -> (i32, i32) {
        world::ghost_position(&self.grid, border_pos)
    }

    /// Blocks predicted to fall in sudden death at ticks `<= until`, as `(x, y, tick)`
    /// in falling order. During `Playing` this includes the drops after the scheduled
    /// sudden-death start. Honors `Rules::sudden_death_keep_tiles` (the spiral stops).
    pub fn upcoming_block_drops(&self, until: u32) -> Vec<(u8, u8, u32)> {
        world::upcoming_drops(self, until)
    }

    /// True if ghost `id` would throw a bomb if it pressed BOMB this tick (cooldown
    /// over, no own ghost bomb on the field, `Rules::max_ghost_bombs` not reached).
    pub fn ghost_can_throw(&self, id: PlayerId) -> bool {
        world::ghost_can_throw(self, id)
    }

    /// Text dump of the grid for tests/debugging. Legend: `#` hard, `+` soft, `.` floor,
    /// `*` flame, `o` bomb, `0-9A-V` players (by id), powerups: `b` bomb+, `f` fire+,
    /// `s` speed, `k` kick, `p` punch, `g` glove, `r` remote, `l` line, `i` pierce,
    /// `F` full fire, `x` skull. A header line shows tick and phase.
    pub fn debug_ascii(&self) -> String {
        world::debug_ascii(self)
    }

    /// FNV-1a 64 over the postcard encoding of the whole world.
    pub fn checksum(&self) -> u64 {
        let bytes = postcard::to_stdvec(self).expect("world serializes");
        fnv1a64(&bytes)
    }
}

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Tile containing a sub-unit coordinate.
pub fn to_tile(v: i32) -> i32 {
    v.div_euclid(SUB)
}

/// Sub-unit center of a tile coordinate.
pub fn tile_center(t: i32) -> i32 {
    t * SUB + SUB / 2
}
