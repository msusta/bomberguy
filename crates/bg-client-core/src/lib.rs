//! Headless client: discovery, connection, clock sync, prediction, replay playback.
//! Used by the game client and by headless bots. See docs/ARCHITECTURE.md §5.
//! Owned by the client-core agent; the public API below is frozen.
//!
//! # Usage
//! Call [`Client::connect`] (returns immediately), then [`Client::poll`] once per render
//! frame and handle the returned [`ClientEvent`]s. Feed controller state with
//! [`Client::set_input`] at any time; BOMB/ACTION taps are latched until the next tick.
//!
//! # Rendering and interpolation
//! Draw [`Client::predicted`] (world at local tick L) interpolated from
//! [`Client::predicted_prev`] (L-1) with `alpha = interp_alpha(now)`. Both are the
//! confirmed world when nothing is predicted (lobby, spectators lagging, match over).
//! Prediction is capped at [`engine::MAX_PREDICTION_TICKS`] ahead of `confirmed`.
//! Remote players are predicted with their last confirmed input (movement only), so
//! they can jump when a correction arrives; smoothing that is up to the renderer.
//!
//! # Events
//! Confirmed sim events arrive exactly once as `ClientEvent::Game { predicted: false }`.
//! The only predicted events are `BombPlaced` for our own slots
//! (`predicted: true`), emitted once per placement as soon as it is predicted.
//! When that placement is confirmed, the confirmed event is still delivered; call
//! [`Client::was_shown_predicted`] on it (in the same `poll` batch or soon after) and
//! skip the sound/effect if it returns true. A predicted placement that the server
//! rejected simply never gets a confirmed twin; the bomb disappears from `predicted`.
//! Deaths, round and match results are only ever confirmed events.
//!
//! # Spectators
//! Clients without slots send no inputs. Their clock tracks the estimated current
//! server tick and `predicted` extrapolates the confirmed world with every player's
//! last confirmed input (movement only), at most a few ticks.
//!
//! # Timing semantics
//! See [`engine`] for the exact meaning of `lead`, `input_ack` and `frame_ack`.
#![forbid(unsafe_code)]

mod clock;
mod discover;
pub mod engine;
mod input;
mod net;
mod replay;
mod sim;

pub use engine::{GenericClient, GenericReplayPlayer, SimState};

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
///
/// Sends to 255.255.255.255, 127.0.0.1 and the broadcast address of every IPv4
/// interface, repeated every 250 ms. Results are deduplicated by `(source IP, game_port)`.
pub fn discover(timeout: Duration, discovery_port: u16) -> Vec<(SocketAddr, ServerInfo)> {
    discover::discover(timeout, discovery_port)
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

// Frozen shape; boxing the large lobby variant would change the public API.
#[allow(clippy::large_enum_variant)]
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
    /// Frames received in Frames packets (including duplicates).
    pub frames_received: u64,
    /// Confirmed frames whose input for one of our slots differed from what we sent
    /// (the server applied a repeat because our input arrived too late).
    pub late_inputs: u32,
    /// Undecodable or foreign UDP datagrams ignored.
    pub garbage_packets: u32,
    /// Undecodable TCP messages, bad StateSyncs and malformed frames ignored.
    pub bad_messages: u32,
    /// Current local clock rate (1.0 = 60 Hz).
    pub clock_rate: f32,
    /// Newest server tick reported minus the latest confirmed tick.
    pub confirmed_behind_ticks: u32,
    /// Received UDP datagrams dropped because `poll` did not drain them in time.
    pub dropped_packets: u32,
}

pub struct Client {
    inner: GenericClient<World>,
}

impl Client {
    /// Start connecting (spawns I/O threads) and return immediately.
    /// Progress arrives as `ClientEvent`s from `poll`.
    pub fn connect(opts: ConnectOptions) -> anyhow::Result<Client> {
        Ok(Client {
            inner: GenericClient::connect(opts)?,
        })
    }

    /// Call once per render frame. Advances the local tick clock (60 Hz, adjusted by
    /// ±5% for lead), samples inputs for each new local tick, sends inputs,
    /// applies received frames, re-runs prediction and returns new events.
    pub fn poll(&mut self, now: Instant) -> Vec<ClientEvent> {
        self.inner.poll(now)
    }

    /// Current controller state for a local player. BOMB/ACTION presses are latched
    /// (OR-ed) until the next local tick consumes them, so short taps are never lost.
    pub fn set_input(&mut self, local_index: u8, input: Input) {
        self.inner.set_input(local_index, input)
    }

    /// Send a control message (lobby, chat, host actions).
    pub fn send(&mut self, msg: C2S) {
        self.inner.send(msg)
    }

    pub fn confirmed(&self) -> Option<&World> {
        self.inner.confirmed()
    }
    /// World at local tick L.
    pub fn predicted(&self) -> Option<&World> {
        self.inner.predicted()
    }
    /// World at local tick L-1, for render interpolation.
    pub fn predicted_prev(&self) -> Option<&World> {
        self.inner.predicted_prev()
    }
    /// Fraction 0..1 of the way from `predicted_prev` to `predicted` at `now`.
    pub fn interp_alpha(&self, now: Instant) -> f32 {
        self.inner.interp_alpha(now)
    }
    pub fn my_slots(&self) -> &[(u8, PlayerId)] {
        self.inner.my_slots()
    }
    pub fn lobby(&self) -> Option<&LobbyState> {
        self.inner.lobby()
    }
    pub fn is_host(&self) -> bool {
        self.inner.is_host()
    }
    pub fn stats(&self) -> NetStats {
        self.inner.stats()
    }
    /// Send `C2S::Leave` and close. No `Disconnected` event follows.
    pub fn disconnect(&mut self) {
        self.inner.disconnect()
    }

    /// True if this confirmed event was already delivered as a predicted event
    /// (own `BombPlaced`). Use it to avoid playing the same sound twice.
    pub fn was_shown_predicted(&self, ev: &GameEvent) -> bool {
        self.inner.was_shown_predicted(ev)
    }
    /// Our client id once `Connected`.
    pub fn client_id(&self) -> Option<ClientId> {
        self.inner.client_id()
    }
    /// Token for resuming the slot later (also used by `auto_reconnect`).
    pub fn reconnect_token(&self) -> Option<ReconnectToken> {
        self.inner.reconnect_token()
    }
    pub fn in_match(&self) -> bool {
        self.inner.in_match()
    }
    /// Current local tick L (0 outside a match).
    pub fn local_tick(&self) -> u32 {
        self.inner.local_tick()
    }
    /// True after `Disconnected`, `Rejected` or `disconnect()`.
    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }
}

/// Replay playback with seeking (re-simulates from the start or a cached keyframe).
pub struct ReplayPlayer {
    inner: GenericReplayPlayer<World>,
}

impl ReplayPlayer {
    pub fn open(path: &Path) -> anyhow::Result<ReplayPlayer> {
        Ok(ReplayPlayer {
            inner: GenericReplayPlayer::open(path)?,
        })
    }
    pub fn header(&self) -> &bg_proto::replay::ReplayHeader {
        self.inner.header()
    }
    pub fn last_tick(&self) -> u32 {
        self.inner.last_tick()
    }
    /// Jump to tick (keyframes every 10 s make this fast).
    pub fn seek(&mut self, tick: u32) {
        self.inner.seek(tick)
    }
    /// Advance one tick; returns its events. No-op at the end.
    pub fn step(&mut self) -> Vec<Event> {
        self.inner.step()
    }
    pub fn world(&self) -> &World {
        self.inner.world()
    }
}
