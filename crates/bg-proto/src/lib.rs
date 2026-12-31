//! Wire protocol. See docs/ARCHITECTURE.md §5. Frozen contract: add variants/fields
//! only together with a `PROTOCOL_VERSION` bump.
#![forbid(unsafe_code)]

pub mod codec;
pub mod lan;
pub mod netsim;
pub mod replay;

use bg_sim::{Command, Input, MatchConfig, Mode, PlayerId, Rules};
use serde::{Deserialize, Serialize};

/// 2: `S2C::Ping` / `C2S::Pong` (server-measured lobby RTT); servers issue
/// `Command::SetConnected` in frames.
pub const PROTOCOL_VERSION: u32 = 2;
/// Exact build identity. Client and server must match (sim determinism).
pub const BUILD_ID: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("BG_GIT_HASH"));

pub const DISCOVERY_PORT: u16 = 47800;
pub const GAME_PORT: u16 = 47801; // TCP control + UDP game
pub const HTTP_PORT: u16 = 47802;

/// 2-byte magic at the start of every UDP datagram.
pub const UDP_MAGIC: [u8; 2] = *b"BG";
/// Senders pack as many frames/inputs as fit under this (no IP fragmentation on Ethernet).
pub const MAX_UDP_PAYLOAD: usize = 1400;
pub const MAX_TCP_FRAME: usize = 16 * 1024 * 1024;
pub const MAX_FRAMES_PER_PACKET: usize = 32;
pub const MAX_INPUT_REDUNDANCY: usize = 16;
pub const MAX_LOCAL_PLAYERS: usize = 4;
pub const MAX_NAME_LEN: usize = 24;
pub const MAX_CHAT_LEN: usize = 200;

pub type ClientId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReconnectToken(pub u64);

// ---------------------------------------------------------------------------
// Discovery (UDP broadcast to DISCOVERY_PORT)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscoveryMsg {
    /// Broadcast by clients. Servers answer every version so mismatches are visible.
    Request {
        protocol: u32,
    },
    Response(ServerInfo),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub protocol: u32,
    pub build: String,
    pub name: String,
    pub players: u8,
    pub max_players: u8,
    pub in_match: bool,
    pub game_port: u16,
    pub http_port: u16,
}

// ---------------------------------------------------------------------------
// TCP control channel
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPlayerInfo {
    pub name: String,
    pub skin: u16,
    pub color: u8,
    /// Requested team in Teams mode. Server may override.
    pub team: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BotDifficulty {
    Easy,
    Medium,
    Hard,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MapChoice {
    Auto,
    Generated {
        width: u8,
        height: u8,
    },
    /// Name of a map in the server's map directory.
    Named(String),
    /// Random named map each match.
    RandomNamed,
}

/// Host-editable lobby settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LobbySettings {
    pub mode: Mode,
    pub map: MapChoice,
    pub rules: Rules,
    /// Fill to this many players with bots at match start (0 = off).
    pub fill_bots_to: u8,
    pub bot_difficulty: BotDifficulty,
    /// Start automatically when all non-spectators are ready (>= 2 players).
    pub auto_start: bool,
}

impl Default for LobbySettings {
    fn default() -> Self {
        LobbySettings {
            mode: Mode::FreeForAll,
            map: MapChoice::Auto,
            rules: Rules::default(),
            fill_bots_to: 0,
            bot_difficulty: BotDifficulty::Medium,
            auto_start: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LobbyPlayer {
    pub info: LocalPlayerInfo,
    /// Slot in the current match, if playing.
    pub slot: Option<PlayerId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LobbyClient {
    pub id: ClientId,
    pub is_host: bool,
    pub ready: bool,
    pub spectator: bool,
    /// Disconnected but within the reconnect grace period.
    pub reconnecting: bool,
    pub ping_ms: u16,
    pub players: Vec<LobbyPlayer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LobbyBot {
    pub name: String,
    pub difficulty: BotDifficulty,
    pub slot: Option<PlayerId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LobbyPhase {
    Lobby,
    InMatch { round: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LobbyState {
    pub server_name: String,
    pub settings: LobbySettings,
    pub clients: Vec<LobbyClient>,
    pub bots: Vec<LobbyBot>,
    pub phase: LobbyPhase,
    /// Names of maps available on the server.
    pub maps: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum C2S {
    Hello {
        protocol: u32,
        build: String,
        players: Vec<LocalPlayerInfo>,
        reconnect: Option<ReconnectToken>,
        admin_password: Option<String>,
        spectator: bool,
    },
    SetPlayers(Vec<LocalPlayerInfo>),
    SetReady(bool),
    SetSpectator(bool),
    Chat(String),
    /// Host only.
    UpdateSettings(LobbySettings),
    /// Host only.
    StartMatch,
    /// Host only. Sends `Command::EndMatch`.
    EndMatch,
    /// Host only.
    AbortRound,
    AddBot {
        difficulty: BotDifficulty,
    },
    RemoveBot {
        index: u8,
    },
    KickClient {
        id: ClientId,
    },
    /// Ask for a full world (after gap or checksum mismatch).
    RequestStateSync,
    Ping {
        client_time_us: u64,
    },
    Leave,
    /// Answer to `S2C::Ping`, echoing its timestamp unchanged.
    Pong {
        server_time_us: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectReason {
    VersionMismatch,
    ServerFull,
    Kicked,
    BadRequest,
    WrongPassword,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchResult {
    pub outcome: bg_sim::RoundOutcome,
    /// `(name, slot, round wins, kills, deaths, suicides)`.
    pub players: Vec<(String, PlayerId, u16, u16, u16, u16)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoreEntry {
    pub name: String,
    pub matches: u32,
    pub match_wins: u32,
    pub round_wins: u32,
    pub kills: u32,
    pub deaths: u32,
    pub suicides: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum S2C {
    Welcome {
        client_id: ClientId,
        /// Must be included in every UDP packet from this client.
        udp_token: u64,
        reconnect: ReconnectToken,
        is_host: bool,
        info: ServerInfo,
    },
    Reject {
        reason: RejectReason,
        message: String,
        server_protocol: u32,
        server_build: String,
        /// e.g. "http://192.168.1.10:47802/" when a client download exists.
        download_url: Option<String>,
    },
    Lobby(LobbyState),
    Chat {
        from: String,
        text: String,
    },
    /// Server broadcast notice (joins, kicks, errors for host actions).
    Notice(String),
    /// Match begins. Clients build `World::new(config)` and apply frames from tick 1.
    MatchStart {
        config: MatchConfig,
        /// `(local player index, slot)` pairs for this client.
        your_slots: Vec<(u8, PlayerId)>,
    },
    /// Full world at `tick` (frame `tick` already applied). lz4(postcard(World)).
    StateSync {
        tick: u32,
        world_lz4: Vec<u8>,
        your_slots: Vec<(u8, PlayerId)>,
    },
    /// Your slots changed mid-match (e.g. joined at next round).
    SlotsChanged {
        your_slots: Vec<(u8, PlayerId)>,
    },
    MatchEnd(MatchResult),
    Scoreboard(Vec<ScoreEntry>),
    Pong {
        client_time_us: u64,
    },
    /// Server-initiated round-trip probe (about once per second); answer with
    /// `C2S::Pong`. Gives `LobbyClient::ping_ms` outside matches.
    Ping {
        server_time_us: u64,
    },
}

// ---------------------------------------------------------------------------
// UDP game channel
// ---------------------------------------------------------------------------

/// Authoritative record of one tick. `inputs.len() == slot_count`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub tick: u32,
    pub inputs: Vec<Input>,
    pub commands: Vec<Command>,
    /// `World::checksum()` after this tick. Server may send 0 = "not computed".
    pub checksum: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UdpC2S {
    Input {
        token: u64,
        /// Highest contiguous frame tick this client has received.
        frame_ack: u32,
        /// Tick of `inputs[0]`. Inputs cover `first_tick..first_tick+inputs.len()`.
        first_tick: u32,
        /// Per tick, one `Input` per local player (in local player order).
        inputs: Vec<Vec<Input>>,
    },
    /// Sent before the match starts so the server learns our UDP address.
    Bind { token: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UdpS2C {
    Frames {
        /// Server's current tick when sending.
        server_tick: u32,
        /// Highest input tick received from this client (all local players).
        input_ack: u32,
        /// Newest input tick from this client minus the server tick it arrived at.
        /// Positive = early (good). Target is ~2.
        lead: i16,
        frames: Vec<Frame>,
    },
    BindAck,
}
