//! Headless client: discovery, connection, clock sync, prediction, replay playback.
//! Used by the game client and by headless bots. See docs/ARCHITECTURE.md §5.
//! Owned by the client-core agent; the public API below is frozen.
#![forbid(unsafe_code)]

use bg_proto::netsim::NetConditions;
use bg_proto::{
    C2S, ClientId, LobbyState, LocalPlayerInfo, MatchResult, ReconnectToken, RejectReason,
    ScoreEntry, ServerInfo,
};
use bg_sim::{Event, Input, PlayerId, World};
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

/// Broadcast a discovery request and collect responses for `timeout`.
pub fn discover(timeout: Duration, discovery_port: u16) -> Vec<(SocketAddr, ServerInfo)> {
    let _ = (timeout, discovery_port);
    todo!("client-core agent")
}

#[derive(Clone, Debug)]
pub struct ConnectOptions {
    /// TCP/UDP game address of the server.
    pub addr: SocketAddr,
    pub players: Vec<LocalPlayerInfo>,
    pub admin_password: Option<String>,
    pub spectator: bool,
    pub reconnect: Option<ReconnectToken>,
    pub netsim: NetConditions,
    /// Reconnect automatically after a dropped connection (uses the reconnect token).
    pub auto_reconnect: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameEvent {
    pub tick: u32,
    pub event: Event,
    /// True = from prediction (only own BombPlaced etc.); may never be confirmed.
    pub predicted: bool,
}

#[derive(Clone, Debug)]
pub enum ClientEvent {
    Connected {
        client_id: ClientId,
        is_host: bool,
        info: ServerInfo,
    },
    Rejected {
        reason: RejectReason,
        message: String,
        server_build: String,
        download_url: Option<String>,
    },
    Lobby(LobbyState),
    Chat {
        from: String,
        text: String,
    },
    Notice(String),
    MatchStarted,
    SlotsChanged(Vec<(u8, PlayerId)>),
    Game(GameEvent),
    MatchEnded(MatchResult),
    Scoreboard(Vec<ScoreEntry>),
    /// Checksum mismatch detected at `tick`; a state sync was requested.
    Desync {
        tick: u32,
    },
    Reconnecting,
    Disconnected {
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NetStats {
    pub rtt_ms: f32,
    pub lead_ticks: f32,
    pub target_lead_ticks: f32,
    /// Local tick minus latest confirmed tick.
    pub prediction_ticks: u32,
    pub resyncs: u32,
    pub desyncs: u32,
    pub frames_received: u64,
    pub late_inputs: u32,
}

pub struct Client {
    _private: (),
}

impl Client {
    /// Start connecting (spawns I/O threads) and return immediately.
    /// Progress arrives as `ClientEvent`s from `poll`.
    pub fn connect(opts: ConnectOptions) -> anyhow::Result<Client> {
        let _ = opts;
        todo!("client-core agent")
    }

    /// Call once per render frame. Advances the local tick clock (60 Hz, adjusted by
    /// ±5% for lead), samples inputs for each new local tick, sends inputs,
    /// applies received frames, re-runs prediction and returns new events.
    pub fn poll(&mut self, now: Instant) -> Vec<ClientEvent> {
        let _ = now;
        todo!("client-core agent")
    }

    /// Current controller state for a local player. BOMB/ACTION presses are latched
    /// (OR-ed) until the next local tick consumes them, so short taps are never lost.
    pub fn set_input(&mut self, local_index: u8, input: Input) {
        let _ = (local_index, input);
        todo!("client-core agent")
    }

    /// Send a control message (lobby, chat, host actions).
    pub fn send(&mut self, msg: C2S) {
        let _ = msg;
        todo!("client-core agent")
    }

    pub fn confirmed(&self) -> Option<&World> {
        todo!("client-core agent")
    }
    /// World at local tick L.
    pub fn predicted(&self) -> Option<&World> {
        todo!("client-core agent")
    }
    /// World at local tick L-1, for render interpolation.
    pub fn predicted_prev(&self) -> Option<&World> {
        todo!("client-core agent")
    }
    /// Fraction 0..1 of the way from `predicted_prev` to `predicted` at `now`.
    pub fn interp_alpha(&self, now: Instant) -> f32 {
        let _ = now;
        todo!("client-core agent")
    }
    pub fn my_slots(&self) -> &[(u8, PlayerId)] {
        todo!("client-core agent")
    }
    pub fn lobby(&self) -> Option<&LobbyState> {
        todo!("client-core agent")
    }
    pub fn is_host(&self) -> bool {
        todo!("client-core agent")
    }
    pub fn stats(&self) -> NetStats {
        todo!("client-core agent")
    }
    /// Send `C2S::Leave` and close.
    pub fn disconnect(&mut self) {
        todo!("client-core agent")
    }
}

/// Replay playback with seeking (re-simulates from the start or a cached keyframe).
pub struct ReplayPlayer {
    _private: (),
}

impl ReplayPlayer {
    pub fn open(path: &Path) -> anyhow::Result<ReplayPlayer> {
        let _ = path;
        todo!("client-core agent")
    }
    pub fn header(&self) -> &bg_proto::replay::ReplayHeader {
        todo!("client-core agent")
    }
    pub fn last_tick(&self) -> u32 {
        todo!("client-core agent")
    }
    /// Jump to tick (keyframes every 10 s make this fast).
    pub fn seek(&mut self, tick: u32) {
        let _ = tick;
        todo!("client-core agent")
    }
    /// Advance one tick; returns its events. No-op at the end.
    pub fn step(&mut self) -> Vec<Event> {
        todo!("client-core agent")
    }
    pub fn world(&self) -> &World {
        todo!("client-core agent")
    }
}
