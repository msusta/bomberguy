//! Application state machine. Pure: it consumes navigation intents, client events and
//! discovery results, and emits `Effect`s that the runtime (macroquad layer) executes.

use crate::input::{Bind, Device, InputFrame, Nav, is_reserved_key};
use crate::lobby_ui::{self, LobbyItem};
use crate::settings::{Settings, sanitize_name};
use bg_client_core::ClientEvent;
use bg_proto::{
    C2S, ClientId, LobbyPhase, LobbyState, LocalPlayerInfo, MAX_CHAT_LEN, MAX_LOCAL_PLAYERS,
    MatchResult, RejectReason, ScoreEntry, ServerInfo,
};
use bg_sim::{Input, Mode, PlayerId};
use std::net::SocketAddr;
use std::path::PathBuf;

/// Side effects requested by the state machine.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Start the embedded server, then connect to it as host.
    Host {
        practice: bool,
    },
    Connect {
        addr: SocketAddr,
        spectator: bool,
    },
    Send(C2S),
    /// Leave the server (if connected) and shut down the embedded server (if hosting).
    Disconnect,
    StartDiscovery,
    StopDiscovery,
    ScanReplays,
    OpenReplay(PathBuf),
    CloseReplay,
    SaveSettings,
    SetFullscreen(bool),
    PlaySfx(&'static str),
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainItem {
    Practice,
    Browse,
    Host,
    Replays,
    Settings,
    Quit,
}

pub const MAIN_ITEMS: [MainItem; 6] = [
    MainItem::Practice,
    MainItem::Browse,
    MainItem::Host,
    MainItem::Replays,
    MainItem::Settings,
    MainItem::Quit,
];

impl MainItem {
    pub fn label(self) -> &'static str {
        match self {
            MainItem::Practice => "Practice (offline, bots)",
            MainItem::Browse => "Join LAN game",
            MainItem::Host => "Host LAN game",
            MainItem::Replays => "Replays",
            MainItem::Settings => "Settings",
            MainItem::Quit => "Quit",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Browser {
    pub servers: Vec<(SocketAddr, ServerInfo)>,
    pub sel: usize,
    pub manual: String,
    pub editing: bool,
    pub spectate: bool,
    pub error: Option<String>,
}

/// Browser rows: servers, then fixed rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserRow {
    Server(usize),
    Manual,
    Spectate,
    Back,
}

impl Browser {
    pub fn rows(&self) -> Vec<BrowserRow> {
        let mut v: Vec<BrowserRow> = (0..self.servers.len()).map(BrowserRow::Server).collect();
        v.extend([BrowserRow::Manual, BrowserRow::Spectate, BrowserRow::Back]);
        v
    }
}

/// True if a server's protocol/build match ours.
pub fn compatible(info: &ServerInfo) -> bool {
    info.protocol == bg_proto::PROTOCOL_VERSION && info.build == bg_proto::BUILD_ID
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsItem {
    Profile,
    Name,
    Skin,
    Color,
    Master,
    Sfx,
    Music,
    Fullscreen,
    IntegerScaling,
    NetStats,
    NameTags,
    ScreenShake,
    PracticeBots,
    Controls,
    Back,
}

pub const SETTINGS_ITEMS: [SettingsItem; 15] = [
    SettingsItem::Profile,
    SettingsItem::Name,
    SettingsItem::Skin,
    SettingsItem::Color,
    SettingsItem::Master,
    SettingsItem::Sfx,
    SettingsItem::Music,
    SettingsItem::Fullscreen,
    SettingsItem::IntegerScaling,
    SettingsItem::NetStats,
    SettingsItem::NameTags,
    SettingsItem::ScreenShake,
    SettingsItem::PracticeBots,
    SettingsItem::Controls,
    SettingsItem::Back,
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsUi {
    pub sel: usize,
    pub profile: usize,
    pub editing_name: bool,
}

/// Rebind rows: 6 actions for layout A, 6 for layout B, reset, back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RebindUi {
    pub sel: usize,
    pub waiting: bool,
}

pub const REBIND_ROWS: usize = 14;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplayList {
    pub files: Vec<PathBuf>,
    pub sel: usize,
}

pub const REPLAY_SPEEDS: [f32; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];

#[derive(Clone, Debug, PartialEq)]
pub struct ReplayViewUi {
    pub playing: bool,
    pub speed_idx: usize,
    /// Fractional ticks carried between frames.
    pub acc: f64,
}

impl Default for ReplayViewUi {
    fn default() -> Self {
        ReplayViewUi {
            playing: true,
            speed_idx: 2,
            acc: 0.0,
        }
    }
}

impl ReplayViewUi {
    pub fn speed(&self) -> f32 {
        REPLAY_SPEEDS[self.speed_idx.min(REPLAY_SPEEDS.len() - 1)]
    }
    /// Whole ticks to step for `dt` seconds of wall time (capped to avoid spirals).
    pub fn advance(&mut self, dt: f64) -> u32 {
        if !self.playing {
            return 0;
        }
        self.acc += dt.clamp(0.0, 0.25) * bg_sim::TICK_HZ as f64 * self.speed() as f64;
        let n = self.acc.floor();
        self.acc -= n;
        n as u32
    }
    /// Fraction toward the next tick, for interpolation.
    pub fn alpha(&self) -> f32 {
        self.acc as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LobbyFocus {
    Menu,
    Chat,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LobbyUi {
    pub sel: usize,
    pub focus: LobbyFocus,
    pub chat_input: String,
}

impl Default for LobbyUi {
    fn default() -> Self {
        LobbyUi {
            sel: 0,
            focus: LobbyFocus::Menu,
            chat_input: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameMenuItem {
    Resume,
    ToggleProjector,
    AbortRound,
    EndMatch,
    Leave,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameUi {
    pub projector: bool,
    pub chat_open: bool,
    pub chat_input: String,
    pub menu_open: bool,
    pub menu_sel: usize,
    pub result: Option<MatchResult>,
    /// Lobby returned to `Lobby` phase while results are displayed.
    pub back_to_lobby: bool,
}

impl GameUi {
    pub fn menu_items(is_host: bool) -> Vec<GameMenuItem> {
        let mut v = vec![GameMenuItem::Resume, GameMenuItem::ToggleProjector];
        if is_host {
            v.extend([GameMenuItem::AbortRound, GameMenuItem::EndMatch]);
        }
        v.push(GameMenuItem::Leave);
        v
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Screen {
    MainMenu {
        sel: usize,
    },
    Browser(Browser),
    Settings(SettingsUi),
    Rebind(RebindUi),
    Replays(ReplayList),
    ReplayView(ReplayViewUi),
    Connecting {
        label: String,
    },
    Lobby(LobbyUi),
    InGame(GameUi),
    VersionMismatch {
        message: String,
        server_build: String,
        download_url: Option<String>,
    },
    Message {
        title: String,
        text: String,
    },
}

/// State of the current server session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub hosting: bool,
    pub practice: bool,
    pub spectator: bool,
    pub connected: bool,
    pub client_id: Option<ClientId>,
    pub is_host: bool,
    pub info: Option<ServerInfo>,
    pub lobby: Option<LobbyState>,
    /// (from, text); notices have an empty `from`.
    pub chat: Vec<(String, String)>,
    /// Device per local player (index = local player index).
    pub locals: Vec<Device>,
    /// Team request per local player.
    pub teams: Vec<Option<u8>>,
    pub my_slots: Vec<(u8, PlayerId)>,
    pub reconnecting: bool,
    pub scoreboard: Vec<ScoreEntry>,
    pub ready: bool,
    /// When hosting: addresses other machines can connect to (`ServerHandle::lan_addrs`).
    pub lan_addrs: Vec<std::net::SocketAddr>,
}

pub const CHAT_HISTORY: usize = 60;

/// Line shown in the Host lobby telling others where to connect. The port is omitted
/// when it is the default game port. `None` when not hosting a LAN game.
pub fn host_address_line(s: &Session) -> Option<String> {
    if !s.hosting || s.practice {
        return None;
    }
    if s.lan_addrs.is_empty() {
        return Some("No LAN address found: only this computer can join".into());
    }
    const SHOWN: usize = 3;
    let list: Vec<String> = s
        .lan_addrs
        .iter()
        .take(SHOWN)
        .map(|a| {
            if a.port() == bg_proto::GAME_PORT {
                a.ip().to_string()
            } else {
                a.to_string()
            }
        })
        .collect();
    let more = s.lan_addrs.len().saturating_sub(SHOWN);
    let mut line = format!("Others join at: {}", list.join("  or  "));
    if more > 0 {
        line.push_str(&format!("  (+{more} more)"));
    }
    Some(line)
}

impl Session {
    fn push_chat(&mut self, from: String, text: String) {
        self.chat.push((from, text));
        if self.chat.len() > CHAT_HISTORY {
            let extra = self.chat.len() - CHAT_HISTORY;
            self.chat.drain(..extra);
        }
    }
}

pub struct App {
    pub screen: Screen,
    pub settings: Settings,
    pub session: Option<Session>,
    pub show_stats: bool,
    /// Skins offered in settings: the manifest's `skins` list length (at least 1).
    pub skin_count: usize,
    effects: Vec<Effect>,
}

impl App {
    pub fn new(settings: Settings) -> App {
        let show_stats = settings.show_net_stats;
        App {
            screen: Screen::MainMenu { sel: 0 },
            settings,
            session: None,
            show_stats,
            skin_count: DEFAULT_SKIN_COUNT,
            effects: Vec::new(),
        }
    }

    /// Set the number of skins from the asset manifest's `skins` list.
    pub fn set_skin_count(&mut self, n: usize) {
        self.skin_count = n.max(1);
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    fn fx(&mut self, e: Effect) {
        self.effects.push(e);
    }

    /// Text input wanted this frame (letters type instead of navigating).
    pub fn wants_text(&self) -> bool {
        match &self.screen {
            Screen::Browser(b) => b.editing,
            Screen::Settings(s) => s.editing_name,
            Screen::Lobby(l) => l.focus == LobbyFocus::Chat,
            Screen::InGame(g) => g.chat_open,
            Screen::Rebind(r) => r.waiting,
            _ => false,
        }
    }

    pub fn is_host(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_host)
    }

    pub fn local_infos(&self) -> Vec<LocalPlayerInfo> {
        let Some(s) = &self.session else {
            return Vec::new();
        };
        local_infos(&self.settings, s)
    }

    // ------------------------------------------------------------------ session start

    fn new_session(&mut self, hosting: bool, practice: bool, spectator: bool) {
        self.session = Some(Session {
            hosting,
            practice,
            spectator,
            locals: vec![Device::KeyboardA],
            teams: vec![None],
            ..Default::default()
        });
    }

    pub fn start_host(&mut self, practice: bool) {
        self.new_session(true, practice, false);
        self.screen = Screen::Connecting {
            label: if practice {
                "Starting practice...".into()
            } else {
                "Starting server...".into()
            },
        };
        self.fx(Effect::Host { practice });
    }

    pub fn start_connect(&mut self, addr: SocketAddr, spectator: bool) {
        self.new_session(false, false, spectator);
        self.screen = Screen::Connecting {
            label: format!("Connecting to {addr}..."),
        };
        self.fx(Effect::Connect { addr, spectator });
    }

    fn leave_session(&mut self, title: &str, text: String) {
        self.fx(Effect::Disconnect);
        self.session = None;
        self.screen = if text.is_empty() {
            Screen::MainMenu { sel: 0 }
        } else {
            Screen::Message {
                title: title.into(),
                text,
            }
        };
    }

    /// The runtime failed to start the server or the connection.
    pub fn on_error(&mut self, text: String) {
        self.leave_session("Error", text);
    }

    pub fn on_discovery(&mut self, servers: Vec<(SocketAddr, ServerInfo)>) {
        if let Screen::Browser(b) = &mut self.screen {
            b.servers = servers;
            b.servers
                .sort_by(|a, b| a.1.name.cmp(&b.1.name).then(a.0.cmp(&b.0)));
            let n = b.rows().len();
            b.sel = b.sel.min(n - 1);
        }
    }

    pub fn on_replays(&mut self, files: Vec<PathBuf>) {
        if let Screen::Replays(r) = &mut self.screen {
            r.files = files;
            r.sel = r.sel.min(r.files.len());
        }
    }

    // ------------------------------------------------------------------ client events

    pub fn on_client_event(&mut self, ev: ClientEvent) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        match ev {
            ClientEvent::Connected {
                client_id,
                is_host,
                info,
            } => {
                s.connected = true;
                s.reconnecting = false;
                s.client_id = Some(client_id);
                s.is_host = is_host;
                s.info = Some(info);
                if matches!(self.screen, Screen::Connecting { .. }) {
                    self.screen = Screen::Lobby(LobbyUi::default());
                }
            }
            ClientEvent::Rejected {
                reason,
                message,
                server_build,
                download_url,
            } => {
                self.fx(Effect::Disconnect);
                self.session = None;
                self.screen = if reason == RejectReason::VersionMismatch {
                    Screen::VersionMismatch {
                        message,
                        server_build,
                        download_url,
                    }
                } else {
                    Screen::Message {
                        title: format!("Rejected: {reason:?}"),
                        text: message,
                    }
                };
            }
            ClientEvent::Lobby(state) => {
                let in_lobby = matches!(state.phase, LobbyPhase::Lobby);
                if let Some(me) = s
                    .client_id
                    .and_then(|id| state.clients.iter().find(|c| c.id == id))
                {
                    s.is_host = me.is_host;
                    s.ready = me.ready;
                    s.spectator = me.spectator;
                }
                s.lobby = Some(state);
                match &mut self.screen {
                    Screen::InGame(g) if in_lobby => {
                        if g.result.is_some() {
                            g.back_to_lobby = true;
                        } else {
                            self.screen = Screen::Lobby(LobbyUi::default());
                        }
                    }
                    Screen::Connecting { .. } | Screen::Lobby(_) if !in_lobby => {
                        // Joined (or rejoined) while a match runs: the server sends a
                        // StateSync instead of MatchStart, so watch until our next round.
                        let projector = s.spectator;
                        self.screen = Screen::InGame(GameUi {
                            projector,
                            ..Default::default()
                        });
                    }
                    Screen::Connecting { .. } => self.screen = Screen::Lobby(LobbyUi::default()),
                    _ => {}
                }
            }
            ClientEvent::Chat { from, text } => {
                s.push_chat(from, text);
                self.fx(Effect::PlaySfx("chat"));
            }
            ClientEvent::Notice(text) => s.push_chat(String::new(), text),
            ClientEvent::MatchStarted => {
                let projector = s.spectator;
                self.screen = Screen::InGame(GameUi {
                    projector,
                    ..Default::default()
                });
            }
            ClientEvent::SlotsChanged(slots) => s.my_slots = slots,
            ClientEvent::Game(_) => {} // handled by the renderer/audio layer
            ClientEvent::MatchEnded(result) => {
                if let Screen::InGame(g) = &mut self.screen {
                    g.result = Some(result);
                    g.menu_open = false;
                }
            }
            ClientEvent::Scoreboard(entries) => s.scoreboard = entries,
            ClientEvent::Desync { .. } => {}
            ClientEvent::Reconnecting => s.reconnecting = true,
            ClientEvent::Disconnected { reason } => self.leave_session("Disconnected", reason),
        }
    }

    // ------------------------------------------------------------------ per-frame update

    /// Handle one frame of input. `frame` is used for device-specific actions
    /// (press-bomb-to-join, rebinding).
    pub fn update(&mut self, nav: &Nav, frame: &InputFrame) {
        if nav.toggle_stats {
            self.show_stats = !self.show_stats;
        }
        if nav.toggle_fullscreen {
            self.settings.fullscreen = !self.settings.fullscreen;
            self.fx(Effect::SetFullscreen(self.settings.fullscreen));
            self.fx(Effect::SaveSettings);
        }
        let screen = std::mem::replace(&mut self.screen, Screen::MainMenu { sel: 0 });
        self.screen = match screen {
            Screen::MainMenu { sel } => self.main_menu(sel, nav),
            Screen::Browser(b) => self.browser(b, nav),
            Screen::Settings(s) => self.settings_screen(s, nav),
            Screen::Rebind(r) => self.rebind(r, nav, frame),
            Screen::Replays(r) => self.replays(r, nav),
            Screen::ReplayView(v) => self.replay_view(v, nav),
            Screen::Connecting { label } => {
                if nav.back {
                    self.leave_session("", String::new());
                    Screen::MainMenu { sel: 0 }
                } else {
                    Screen::Connecting { label }
                }
            }
            Screen::Lobby(l) => self.lobby(l, nav, frame),
            Screen::InGame(g) => self.in_game(g, nav),
            s @ (Screen::VersionMismatch { .. } | Screen::Message { .. }) => {
                if nav.confirm || nav.back {
                    Screen::MainMenu { sel: 0 }
                } else {
                    s
                }
            }
        };
    }

    fn nav_sfx(&mut self, nav: &Nav) {
        if nav.up || nav.down || nav.left || nav.right {
            self.fx(Effect::PlaySfx("ui_move"));
        }
        if nav.confirm {
            self.fx(Effect::PlaySfx("ui_select"));
        }
    }

    fn main_menu(&mut self, sel: usize, nav: &Nav) -> Screen {
        self.nav_sfx(nav);
        let sel = step(sel, MAIN_ITEMS.len(), nav);
        if nav.back {
            return Screen::MainMenu {
                sel: MAIN_ITEMS.len() - 1,
            };
        }
        if !nav.confirm {
            return Screen::MainMenu { sel };
        }
        match MAIN_ITEMS[sel] {
            MainItem::Practice => {
                self.start_host(true);
                std::mem::replace(&mut self.screen, Screen::MainMenu { sel: 0 })
            }
            MainItem::Host => {
                self.start_host(false);
                std::mem::replace(&mut self.screen, Screen::MainMenu { sel: 0 })
            }
            MainItem::Browse => {
                self.fx(Effect::StartDiscovery);
                Screen::Browser(Browser {
                    manual: self.settings.last_server.clone(),
                    ..Default::default()
                })
            }
            MainItem::Replays => {
                self.fx(Effect::ScanReplays);
                Screen::Replays(ReplayList::default())
            }
            MainItem::Settings => Screen::Settings(SettingsUi::default()),
            MainItem::Quit => {
                self.fx(Effect::Quit);
                Screen::MainMenu { sel }
            }
        }
    }

    fn browser(&mut self, mut b: Browser, nav: &Nav) -> Screen {
        if b.editing {
            edit_text(&mut b.manual, nav, 64);
            if nav.confirm || nav.back {
                b.editing = false;
            }
            if !nav.confirm {
                return Screen::Browser(b);
            }
        } else {
            self.nav_sfx(nav);
            let rows = b.rows();
            b.sel = step(b.sel, rows.len(), nav);
            if nav.back {
                self.fx(Effect::StopDiscovery);
                return Screen::MainMenu { sel: 1 };
            }
            let row = rows[b.sel];
            if row == BrowserRow::Spectate && (nav.left || nav.right || nav.confirm) {
                b.spectate = !b.spectate;
                return Screen::Browser(b);
            }
            if !nav.confirm {
                return Screen::Browser(b);
            }
            match row {
                BrowserRow::Server(i) => {
                    let (addr, info) = b.servers[i].clone();
                    if !compatible(&info) {
                        return Screen::VersionMismatch {
                            message: format!(
                                "Server \"{}\" runs protocol {} build {}; you have protocol {} build {}.",
                                info.name,
                                info.protocol,
                                info.build,
                                bg_proto::PROTOCOL_VERSION,
                                bg_proto::BUILD_ID
                            ),
                            server_build: info.build.clone(),
                            download_url: (info.http_port != 0)
                                .then(|| format!("http://{}:{}/", addr.ip(), info.http_port)),
                        };
                    }
                    let game = SocketAddr::new(addr.ip(), info.game_port);
                    self.fx(Effect::StopDiscovery);
                    self.start_connect(game, b.spectate);
                    return std::mem::replace(&mut self.screen, Screen::MainMenu { sel: 0 });
                }
                BrowserRow::Manual => {
                    if b.manual.trim().is_empty() {
                        b.editing = true;
                        return Screen::Browser(b);
                    }
                }
                BrowserRow::Back => {
                    self.fx(Effect::StopDiscovery);
                    return Screen::MainMenu { sel: 1 };
                }
                BrowserRow::Spectate => unreachable!(),
            }
        }
        // Confirmed manual address (either from editing or the Manual row).
        match crate::cli::parse_addr(&b.manual) {
            Ok(addr) => {
                self.settings.last_server = b.manual.trim().to_string();
                self.fx(Effect::SaveSettings);
                self.fx(Effect::StopDiscovery);
                self.start_connect(addr, b.spectate);
                std::mem::replace(&mut self.screen, Screen::MainMenu { sel: 0 })
            }
            Err(e) => {
                b.error = Some(e);
                b.editing = true;
                Screen::Browser(b)
            }
        }
    }

    fn settings_screen(&mut self, mut s: SettingsUi, nav: &Nav) -> Screen {
        let st = &mut self.settings;
        let prof = s.profile.min(st.profiles.len() - 1);
        if s.editing_name {
            let p = &mut st.profiles[prof];
            edit_text(&mut p.name, nav, crate::settings::MAX_NAME_LEN);
            if nav.confirm || nav.back {
                s.editing_name = false;
                p.name = sanitize_name(&p.name);
                if p.name.is_empty() {
                    p.name = "Player".into();
                }
            }
            return Screen::Settings(s);
        }
        let mut sfx = Vec::new();
        if nav.up || nav.down || nav.left || nav.right {
            sfx.push("ui_move");
        }
        s.sel = step(s.sel, SETTINGS_ITEMS.len(), nav);
        let item = SETTINGS_ITEMS[s.sel];
        let d = (nav.right as i32) - (nav.left as i32);
        let toggle = nav.confirm || d != 0;
        let vol = |v: &mut u8| *v = (*v as i32 + d * 10).clamp(0, 100) as u8;
        let mut fullscreen_changed = false;
        match item {
            SettingsItem::Profile => s.profile = (s.profile as i32 + d).rem_euclid(4) as usize,
            SettingsItem::Name if nav.confirm => s.editing_name = true,
            SettingsItem::Skin => {
                let p = &mut st.profiles[prof];
                let n = self.skin_count.max(1) as i32;
                p.skin = (p.skin as i32 % n + d).rem_euclid(n) as u16;
            }
            SettingsItem::Color => {
                let n = crate::palette::PALETTE.len() as i32;
                let p = &mut st.profiles[prof];
                p.color = (p.color as i32 + d).rem_euclid(n) as u8;
            }
            SettingsItem::Master => vol(&mut st.master_volume),
            SettingsItem::Sfx => vol(&mut st.sfx_volume),
            SettingsItem::Music => vol(&mut st.music_volume),
            SettingsItem::Fullscreen if toggle => {
                st.fullscreen = !st.fullscreen;
                fullscreen_changed = true;
            }
            SettingsItem::IntegerScaling if toggle => st.integer_scaling = !st.integer_scaling,
            SettingsItem::NetStats if toggle => {
                st.show_net_stats = !st.show_net_stats;
                self.show_stats = st.show_net_stats;
            }
            SettingsItem::NameTags if toggle => st.name_tags = !st.name_tags,
            SettingsItem::ScreenShake if toggle => st.screen_shake = !st.screen_shake,
            SettingsItem::PracticeBots => {
                st.practice_bots = (st.practice_bots as i32 + d).clamp(0, 19) as u8;
            }
            SettingsItem::Controls if nav.confirm => return Screen::Rebind(RebindUi::default()),
            SettingsItem::Back if nav.confirm => {
                self.fx(Effect::SaveSettings);
                return Screen::MainMenu { sel: 4 };
            }
            _ => {}
        }
        if fullscreen_changed {
            let f = self.settings.fullscreen;
            self.fx(Effect::SetFullscreen(f));
        }
        for x in sfx {
            self.fx(Effect::PlaySfx(x));
        }
        if nav.back {
            self.fx(Effect::SaveSettings);
            return Screen::MainMenu { sel: 4 };
        }
        Screen::Settings(s)
    }

    fn rebind(&mut self, mut r: RebindUi, nav: &Nav, frame: &InputFrame) -> Screen {
        if r.waiting {
            if frame
                .keyboard
                .was_pressed(macroquad::input::KeyCode::Escape)
            {
                r.waiting = false;
                return Screen::Rebind(r);
            }
            let key = frame
                .keyboard
                .pressed
                .iter()
                .map(|k| k.0)
                .find(|k| !is_reserved_key(*k));
            if let Some(k) = key {
                let action = Bind::ALL[r.sel % 6];
                let layout = if r.sel < 6 {
                    &mut self.settings.keys_a
                } else {
                    &mut self.settings.keys_b
                };
                layout.set(action, k);
                r.waiting = false;
                self.fx(Effect::SaveSettings);
            }
            return Screen::Rebind(r);
        }
        self.nav_sfx(nav);
        r.sel = step(r.sel, REBIND_ROWS, nav);
        if nav.back {
            return Screen::Settings(SettingsUi {
                sel: SETTINGS_ITEMS.len() - 2,
                ..Default::default()
            });
        }
        if nav.confirm {
            match r.sel {
                0..=11 => r.waiting = true,
                12 => {
                    self.settings.keys_a = crate::input::KeyLayout::default_a();
                    self.settings.keys_b = crate::input::KeyLayout::default_b();
                    self.fx(Effect::SaveSettings);
                }
                _ => {
                    return Screen::Settings(SettingsUi {
                        sel: SETTINGS_ITEMS.len() - 2,
                        ..Default::default()
                    });
                }
            }
        }
        Screen::Rebind(r)
    }

    fn replays(&mut self, mut r: ReplayList, nav: &Nav) -> Screen {
        self.nav_sfx(nav);
        let n = r.files.len() + 1; // + Back
        r.sel = step(r.sel, n, nav);
        if nav.back || (nav.confirm && r.sel == r.files.len()) {
            return Screen::MainMenu { sel: 3 };
        }
        if nav.confirm {
            self.fx(Effect::OpenReplay(r.files[r.sel].clone()));
            return Screen::ReplayView(ReplayViewUi::default());
        }
        Screen::Replays(r)
    }

    /// The runtime could not open the replay.
    pub fn on_replay_error(&mut self, text: String) {
        self.screen = Screen::Message {
            title: "Replay error".into(),
            text,
        };
    }

    fn replay_view(&mut self, mut v: ReplayViewUi, nav: &Nav) -> Screen {
        if nav.back {
            self.fx(Effect::CloseReplay);
            self.fx(Effect::ScanReplays);
            return Screen::Replays(ReplayList::default());
        }
        if nav.confirm {
            v.playing = !v.playing;
        }
        if nav.up {
            v.speed_idx = (v.speed_idx + 1).min(REPLAY_SPEEDS.len() - 1);
        }
        if nav.down {
            v.speed_idx = v.speed_idx.saturating_sub(1);
        }
        Screen::ReplayView(v)
    }

    /// Seek request relative to `cur` (called by runtime with the player's tick).
    pub fn replay_seek_target(nav: &Nav, cur: u32, last: u32) -> Option<u32> {
        let step =
            |secs: i64| (cur as i64 + secs * bg_sim::TICK_HZ as i64).clamp(0, last as i64) as u32;
        if nav.left {
            Some(step(-5))
        } else if nav.right {
            Some(step(5))
        } else if nav.page_down {
            Some(step(-30))
        } else if nav.page_up {
            Some(step(30))
        } else {
            None
        }
    }

    fn lobby(&mut self, mut l: LobbyUi, nav: &Nav, frame: &InputFrame) -> Screen {
        let Some(s) = self.session.as_mut() else {
            return Screen::MainMenu { sel: 0 };
        };
        if l.focus == LobbyFocus::Chat {
            edit_text(&mut l.chat_input, nav, MAX_CHAT_LEN);
            if nav.confirm {
                let text = l.chat_input.trim().to_string();
                if !text.is_empty() {
                    self.effects.push(Effect::Send(C2S::Chat(text)));
                }
                l.chat_input.clear();
                l.focus = LobbyFocus::Menu;
            } else if nav.back || nav.tab {
                l.focus = LobbyFocus::Menu;
            }
            return Screen::Lobby(l);
        }
        // Press bomb to join / action to leave (extra local players).
        let (ka, kb) = (&self.settings.keys_a, &self.settings.keys_b);
        let mut players_changed = false;
        if !s.spectator {
            for dev in frame.bomb_pressed_devices(ka, kb) {
                if !s.locals.contains(&dev) && s.locals.len() < MAX_LOCAL_PLAYERS {
                    s.locals.push(dev);
                    s.teams.push(None);
                    players_changed = true;
                }
            }
            let mut i = 1;
            while i < s.locals.len() {
                if frame.action_pressed(s.locals[i], ka, kb) {
                    s.locals.remove(i);
                    s.teams.remove(i);
                    players_changed = true;
                } else {
                    i += 1;
                }
            }
        }
        if players_changed {
            let infos = local_infos(&self.settings, s);
            self.effects.push(Effect::Send(C2S::SetPlayers(infos)));
        }
        if nav.tab {
            l.focus = LobbyFocus::Chat;
            return Screen::Lobby(l);
        }
        let Some(lobby) = s.lobby.clone() else {
            if nav.back {
                self.leave_session("", String::new());
                return Screen::MainMenu { sel: 0 };
            }
            return Screen::Lobby(l);
        };
        let items = lobby_ui::items(s.is_host, s.locals.len(), &lobby.settings);
        if nav.up || nav.down || nav.left || nav.right {
            self.effects.push(Effect::PlaySfx("ui_move"));
        }
        l.sel = step(l.sel, items.len(), nav);
        if nav.back {
            self.leave_session("", String::new());
            return Screen::MainMenu { sel: 0 };
        }
        let item = items[l.sel];
        let d = (nav.right as i32) - (nav.left as i32);
        let delta = if d != 0 {
            d
        } else if nav.confirm {
            1
        } else {
            return Screen::Lobby(l);
        };
        let s = self.session.as_mut().expect("session");
        match item {
            LobbyItem::Ready => {
                s.ready = !s.ready;
                self.effects.push(Effect::Send(C2S::SetReady(s.ready)));
            }
            LobbyItem::Spectator => {
                s.spectator = !s.spectator;
                self.effects
                    .push(Effect::Send(C2S::SetSpectator(s.spectator)));
            }
            LobbyItem::Team(i) => {
                let teams = match lobby.settings.mode {
                    Mode::Teams { teams } => teams,
                    Mode::FreeForAll => 0,
                };
                if let Some(t) = s.teams.get_mut(i as usize) {
                    *t = lobby_ui::cycle_team(*t, teams, delta);
                    let infos = local_infos(&self.settings, s);
                    self.effects.push(Effect::Send(C2S::SetPlayers(infos)));
                }
            }
            LobbyItem::AddBot if nav.confirm => {
                let difficulty = lobby.settings.bot_difficulty;
                self.effects.push(Effect::Send(C2S::AddBot { difficulty }));
            }
            LobbyItem::RemoveBot if nav.confirm => {
                if let Some(i) = lobby.bots.len().checked_sub(1) {
                    let index = i.min(u8::MAX as usize) as u8;
                    self.effects.push(Effect::Send(C2S::RemoveBot { index }));
                }
            }
            LobbyItem::Start if nav.confirm => self.effects.push(Effect::Send(C2S::StartMatch)),
            LobbyItem::Leave if nav.confirm => {
                self.leave_session("", String::new());
                return Screen::MainMenu { sel: 0 };
            }
            other => {
                if let Some(n) = lobby_ui::adjust(&lobby.settings, other, delta, &lobby.maps) {
                    self.effects.push(Effect::Send(C2S::UpdateSettings(n)));
                }
            }
        }
        Screen::Lobby(l)
    }

    fn in_game(&mut self, mut g: GameUi, nav: &Nav) -> Screen {
        let is_host = self.is_host();
        if g.result.is_some() {
            if g.back_to_lobby && (nav.confirm || nav.back) {
                return Screen::Lobby(LobbyUi::default());
            }
            return Screen::InGame(g);
        }
        if g.chat_open {
            edit_text(&mut g.chat_input, nav, MAX_CHAT_LEN);
            if nav.confirm {
                let text = g.chat_input.trim().to_string();
                if !text.is_empty() {
                    self.fx(Effect::Send(C2S::Chat(text)));
                }
                g.chat_input.clear();
                g.chat_open = false;
            } else if nav.back {
                g.chat_open = false;
                g.chat_input.clear();
            }
            return Screen::InGame(g);
        }
        if g.menu_open {
            let items = GameUi::menu_items(is_host);
            g.menu_sel = step(g.menu_sel, items.len(), nav);
            if nav.back || nav.menu {
                g.menu_open = false;
                return Screen::InGame(g);
            }
            if nav.confirm {
                g.menu_open = false;
                match items[g.menu_sel] {
                    GameMenuItem::Resume => {}
                    GameMenuItem::ToggleProjector => g.projector = !g.projector,
                    GameMenuItem::AbortRound => self.fx(Effect::Send(C2S::AbortRound)),
                    GameMenuItem::EndMatch => self.fx(Effect::Send(C2S::EndMatch)),
                    GameMenuItem::Leave => {
                        self.leave_session("", String::new());
                        return Screen::MainMenu { sel: 0 };
                    }
                }
            }
            return Screen::InGame(g);
        }
        if nav.menu {
            g.menu_open = true;
            g.menu_sel = 0;
        } else if nav.chat {
            g.chat_open = true;
        } else if nav.projector {
            g.projector = !g.projector;
        }
        Screen::InGame(g)
    }

    /// Inputs to hand to `Client::set_input` this frame: `(local index, input)`.
    /// Neutral while chat or the pause menu is open (the match keeps running).
    pub fn game_inputs(&self, frame: &InputFrame) -> Vec<(u8, Input)> {
        let Some(s) = &self.session else {
            return Vec::new();
        };
        let blocked = match &self.screen {
            Screen::InGame(g) => g.chat_open || g.menu_open,
            _ => true,
        };
        s.locals
            .iter()
            .enumerate()
            .map(|(i, dev)| {
                let inp = if blocked || s.spectator {
                    Input::NONE
                } else {
                    frame.device_input(*dev, &self.settings.keys_a, &self.settings.keys_b)
                };
                (i as u8, inp)
            })
            .collect()
    }
}

/// Skins offered before the manifest is known (the built-in manifest has 4).
pub const DEFAULT_SKIN_COUNT: usize = 4;

pub fn local_infos(settings: &Settings, s: &Session) -> Vec<LocalPlayerInfo> {
    s.locals
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let p = &settings.profiles[i.min(settings.profiles.len() - 1)];
            LocalPlayerInfo {
                name: sanitize_name(&p.name),
                skin: p.skin,
                color: p.color,
                team: s.teams.get(i).copied().flatten(),
            }
        })
        .collect()
}

/// Move a selection with up/down, wrapping.
pub fn step(sel: usize, n: usize, nav: &Nav) -> usize {
    if n == 0 {
        return 0;
    }
    let sel = sel.min(n - 1);
    if nav.up {
        (sel + n - 1) % n
    } else if nav.down {
        (sel + 1) % n
    } else {
        sel
    }
}

/// Apply typed characters/backspace to a text field, capped at `max` characters.
pub fn edit_text(s: &mut String, nav: &Nav, max: usize) {
    if nav.backspace {
        s.pop();
    }
    for c in &nav.chars {
        if s.chars().count() < max {
            s.push(*c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{KeyboardSnapshot, PadButtons, PadSnapshot};
    use bg_proto::{LobbyClient, LobbySettings};
    use macroquad::input::KeyCode;

    fn nav() -> Nav {
        Nav::default()
    }
    fn confirm() -> Nav {
        Nav {
            confirm: true,
            ..nav()
        }
    }
    fn down() -> Nav {
        Nav {
            down: true,
            ..nav()
        }
    }
    fn frame() -> InputFrame {
        InputFrame::default()
    }
    fn info() -> ServerInfo {
        ServerInfo {
            protocol: bg_proto::PROTOCOL_VERSION,
            build: bg_proto::BUILD_ID.into(),
            name: "S".into(),
            players: 0,
            max_players: 20,
            in_match: false,
            game_port: 47801,
            http_port: 47802,
        }
    }
    fn lobby_state(host: bool) -> LobbyState {
        LobbyState {
            server_name: "S".into(),
            settings: LobbySettings::default(),
            clients: vec![LobbyClient {
                id: 7,
                is_host: host,
                ready: false,
                spectator: false,
                reconnecting: false,
                ping_ms: 1,
                players: vec![],
            }],
            bots: vec![],
            phase: LobbyPhase::Lobby,
            maps: vec![],
        }
    }

    fn connected_app(host: bool) -> App {
        let mut app = App::new(Settings::default());
        app.start_connect("127.0.0.1:47801".parse().unwrap(), false);
        app.on_client_event(ClientEvent::Connected {
            client_id: 7,
            is_host: host,
            info: info(),
        });
        app.on_client_event(ClientEvent::Lobby(lobby_state(host)));
        app.take_effects();
        app
    }

    #[test]
    fn practice_goes_through_host_path() {
        let mut app = App::new(Settings::default());
        app.update(&confirm(), &frame());
        assert!(matches!(app.screen, Screen::Connecting { .. }));
        assert_eq!(
            app.take_effects(),
            vec![
                Effect::PlaySfx("ui_select"),
                Effect::Host { practice: true }
            ]
        );
        assert!(app.session.as_ref().unwrap().hosting);
        app.on_client_event(ClientEvent::Connected {
            client_id: 1,
            is_host: true,
            info: info(),
        });
        assert!(matches!(app.screen, Screen::Lobby(_)));
        assert!(app.is_host());
    }

    #[test]
    fn host_failure_shows_message_and_cleans_up() {
        let mut app = App::new(Settings::default());
        app.start_host(false);
        app.take_effects();
        app.on_error("port in use".into());
        assert!(matches!(app.screen, Screen::Message { .. }));
        assert_eq!(app.take_effects(), vec![Effect::Disconnect]);
        assert!(app.session.is_none());
    }

    #[test]
    fn browser_discovery_and_connect() {
        let mut app = App::new(Settings::default());
        app.update(&down(), &frame());
        app.update(&confirm(), &frame());
        assert!(matches!(app.screen, Screen::Browser(_)));
        assert!(app.take_effects().contains(&Effect::StartDiscovery));
        let addr: SocketAddr = "192.168.1.5:47800".parse().unwrap();
        app.on_discovery(vec![(addr, info())]);
        app.update(&confirm(), &frame());
        let fx = app.take_effects();
        assert!(fx.contains(&Effect::StopDiscovery));
        assert!(fx.contains(&Effect::Connect {
            addr: "192.168.1.5:47801".parse().unwrap(),
            spectator: false
        }));
        assert!(matches!(app.screen, Screen::Connecting { .. }));
    }

    #[test]
    fn browser_version_mismatch_shows_download_url() {
        let mut app = App::new(Settings::default());
        app.screen = Screen::Browser(Browser::default());
        let mut i = info();
        i.build = "0.0.0+other".into();
        app.on_discovery(vec![("10.0.0.9:47800".parse().unwrap(), i)]);
        app.update(&confirm(), &frame());
        match &app.screen {
            Screen::VersionMismatch { download_url, .. } => {
                assert_eq!(download_url.as_deref(), Some("http://10.0.0.9:47802/"))
            }
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn manual_entry_and_spectate() {
        let mut app = App::new(Settings::default());
        app.screen = Screen::Browser(Browser::default());
        // Rows: Manual, Spectate, Back.
        app.update(&down(), &frame());
        app.update(&confirm(), &frame()); // spectate on
        app.update(&Nav { up: true, ..nav() }, &frame());
        app.update(&confirm(), &frame()); // empty -> edit
        assert!(app.wants_text());
        let typed = Nav {
            chars: "10.1.2.3:4000".chars().collect(),
            ..nav()
        };
        app.update(&typed, &frame());
        app.take_effects();
        app.update(&confirm(), &frame());
        let fx = app.take_effects();
        assert!(fx.contains(&Effect::Connect {
            addr: "10.1.2.3:4000".parse().unwrap(),
            spectator: true
        }));
        assert_eq!(app.settings.last_server, "10.1.2.3:4000");
        // Bad address keeps editing with an error.
        let mut app = App::new(Settings::default());
        app.screen = Screen::Browser(Browser {
            manual: "nonsense:abc".into(),
            ..Default::default()
        });
        app.update(&confirm(), &frame());
        match &app.screen {
            Screen::Browser(b) => assert!(b.error.is_some() && b.editing),
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn version_mismatch_reject() {
        let mut app = App::new(Settings::default());
        app.start_connect("1.2.3.4:5".parse().unwrap(), false);
        app.take_effects();
        app.on_client_event(ClientEvent::Rejected {
            reason: RejectReason::VersionMismatch,
            message: "old".into(),
            server_build: "x".into(),
            download_url: Some("http://1.2.3.4:47802/".into()),
        });
        assert!(matches!(app.screen, Screen::VersionMismatch { .. }));
        assert_eq!(app.take_effects(), vec![Effect::Disconnect]);
        app.update(&confirm(), &frame());
        assert!(matches!(app.screen, Screen::MainMenu { .. }));
    }

    #[test]
    fn lobby_host_changes_settings_and_starts() {
        let mut app = connected_app(true);
        let items = lobby_ui::items(true, 1, &LobbySettings::default());
        let mode_idx = items.iter().position(|i| *i == LobbyItem::Mode).unwrap();
        if let Screen::Lobby(l) = &mut app.screen {
            l.sel = mode_idx;
        }
        app.update(
            &Nav {
                right: true,
                ..nav()
            },
            &frame(),
        );
        let fx = app.take_effects();
        assert!(fx.iter().any(|e| matches!(e, Effect::Send(C2S::UpdateSettings(s)) if s.mode == Mode::Teams { teams: 2 })));
        let start = items.iter().position(|i| *i == LobbyItem::Start).unwrap();
        if let Screen::Lobby(l) = &mut app.screen {
            l.sel = start;
        }
        app.update(&confirm(), &frame());
        assert!(app.take_effects().contains(&Effect::Send(C2S::StartMatch)));
    }

    #[test]
    fn lobby_guest_ready_and_chat() {
        let mut app = connected_app(false);
        app.update(&confirm(), &frame());
        assert!(
            app.take_effects()
                .contains(&Effect::Send(C2S::SetReady(true)))
        );
        app.update(&Nav { tab: true, ..nav() }, &frame());
        assert!(app.wants_text());
        app.update(
            &Nav {
                chars: vec!['h', 'i'],
                ..nav()
            },
            &frame(),
        );
        app.update(&confirm(), &frame());
        assert!(
            app.take_effects()
                .contains(&Effect::Send(C2S::Chat("hi".into())))
        );
        assert!(!app.wants_text());
    }

    #[test]
    fn press_bomb_to_join_and_action_to_leave() {
        let mut app = connected_app(false);
        let pad_south = InputFrame {
            keyboard: KeyboardSnapshot::default().with_pressed(&[KeyCode::RightControl]),
            pads: vec![PadSnapshot {
                id: 2,
                pressed: PadButtons {
                    south: true,
                    ..Default::default()
                },
                ..Default::default()
            }],
        };
        app.update(&nav(), &pad_south);
        let s = app.session.as_ref().unwrap();
        assert_eq!(
            s.locals,
            vec![Device::KeyboardA, Device::KeyboardB, Device::Gamepad(2)]
        );
        let fx = app.take_effects();
        match fx.as_slice() {
            [Effect::Send(C2S::SetPlayers(p))] => {
                assert_eq!(p.len(), 3);
                assert_eq!(p[1].name, "Player 2");
                assert_eq!(p[2].color, 2);
            }
            f => panic!("{f:?}"),
        }
        // Pressing again does not duplicate.
        app.update(&nav(), &pad_south);
        assert!(app.take_effects().is_empty());
        // Keyboard B presses action: leaves.
        let leave = InputFrame {
            keyboard: KeyboardSnapshot::default().with_pressed(&[KeyCode::RightShift]),
            pads: vec![],
        };
        app.update(&nav(), &leave);
        assert_eq!(
            app.session.as_ref().unwrap().locals,
            vec![Device::KeyboardA, Device::Gamepad(2)]
        );
        // Primary player cannot be removed by action.
        let a = InputFrame {
            keyboard: KeyboardSnapshot::default().with_pressed(&[KeyCode::LeftShift]),
            pads: vec![],
        };
        app.take_effects();
        app.update(&nav(), &a);
        assert_eq!(app.session.as_ref().unwrap().locals.len(), 2);
    }

    #[test]
    fn match_flow_with_results() {
        let mut app = connected_app(false);
        app.on_client_event(ClientEvent::MatchStarted);
        assert!(matches!(app.screen, Screen::InGame(_)));
        app.on_client_event(ClientEvent::MatchEnded(MatchResult {
            outcome: bg_sim::RoundOutcome::Draw,
            players: vec![],
        }));
        app.on_client_event(ClientEvent::Lobby(lobby_state(false)));
        assert!(matches!(&app.screen, Screen::InGame(g) if g.back_to_lobby));
        app.update(&confirm(), &frame());
        assert!(matches!(app.screen, Screen::Lobby(_)));
        // Joining mid-match (Lobby says InMatch, no MatchStarted) goes in-game.
        let mut st = lobby_state(false);
        st.phase = LobbyPhase::InMatch { round: 2 };
        app.on_client_event(ClientEvent::Lobby(st));
        assert!(matches!(app.screen, Screen::InGame(_)));
        // Aborted match (no result) goes straight back.
        app.on_client_event(ClientEvent::MatchStarted);
        app.on_client_event(ClientEvent::Lobby(lobby_state(false)));
        assert!(matches!(app.screen, Screen::Lobby(_)));
    }

    #[test]
    fn game_inputs_blocked_by_chat_and_menu() {
        let mut app = connected_app(false);
        app.on_client_event(ClientEvent::MatchStarted);
        let f = InputFrame {
            keyboard: KeyboardSnapshot::default().with_down(&[KeyCode::W]),
            pads: vec![],
        };
        assert_eq!(app.game_inputs(&f), vec![(0, Input(Input::UP))]);
        app.update(
            &Nav {
                menu: true,
                ..nav()
            },
            &f,
        );
        assert_eq!(app.game_inputs(&f), vec![(0, Input::NONE)]);
        app.update(
            &Nav {
                menu: true,
                ..nav()
            },
            &f,
        );
        app.update(
            &Nav {
                chat: true,
                ..nav()
            },
            &f,
        );
        assert!(app.wants_text());
        assert_eq!(app.game_inputs(&f), vec![(0, Input::NONE)]);
    }

    #[test]
    fn host_game_menu_end_match_and_leave() {
        let mut app = connected_app(true);
        app.on_client_event(ClientEvent::MatchStarted);
        app.update(
            &Nav {
                menu: true,
                ..nav()
            },
            &frame(),
        );
        let items = GameUi::menu_items(true);
        let end = items
            .iter()
            .position(|i| *i == GameMenuItem::EndMatch)
            .unwrap();
        for _ in 0..end {
            app.update(&down(), &frame());
        }
        app.update(&confirm(), &frame());
        assert!(app.take_effects().contains(&Effect::Send(C2S::EndMatch)));
        app.update(
            &Nav {
                menu: true,
                ..nav()
            },
            &frame(),
        );
        app.update(&Nav { up: true, ..nav() }, &frame());
        app.update(&confirm(), &frame());
        assert_eq!(app.take_effects(), vec![Effect::Disconnect]);
        assert!(app.session.is_none());
    }

    #[test]
    fn disconnect_event() {
        let mut app = connected_app(false);
        app.on_client_event(ClientEvent::Disconnected {
            reason: "timeout".into(),
        });
        assert!(matches!(&app.screen, Screen::Message { text, .. } if text == "timeout"));
        assert_eq!(app.take_effects(), vec![Effect::Disconnect]);
    }

    #[test]
    fn settings_edit_and_save() {
        let mut app = App::new(Settings::default());
        app.screen = Screen::Settings(SettingsUi::default());
        app.update(&down(), &frame()); // Name
        app.update(&confirm(), &frame());
        assert!(app.wants_text());
        app.update(
            &Nav {
                backspace: true,
                chars: vec!['!'],
                ..nav()
            },
            &frame(),
        );
        app.update(&confirm(), &frame());
        assert_eq!(app.settings.profiles[0].name, "Playe!");
        app.update(&down(), &frame()); // Skin
        app.update(&down(), &frame()); // Color
        app.update(
            &Nav {
                right: true,
                ..nav()
            },
            &frame(),
        );
        assert_eq!(app.settings.profiles[0].color, 1);
        app.update(&down(), &frame()); // Master
        app.update(
            &Nav {
                left: true,
                ..nav()
            },
            &frame(),
        );
        assert_eq!(app.settings.master_volume, 70);
        app.take_effects();
        app.update(
            &Nav {
                back: true,
                ..nav()
            },
            &frame(),
        );
        assert!(app.take_effects().contains(&Effect::SaveSettings));
    }

    #[test]
    fn host_address_line_lists_lan_addresses() {
        let mut s = Session {
            hosting: true,
            ..Default::default()
        };
        assert_eq!(
            host_address_line(&s).unwrap(),
            "No LAN address found: only this computer can join"
        );
        s.lan_addrs = vec![
            "192.168.1.10:47801".parse().unwrap(),
            "10.0.0.5:5000".parse().unwrap(),
        ];
        assert_eq!(
            host_address_line(&s).unwrap(),
            "Others join at: 192.168.1.10  or  10.0.0.5:5000"
        );
        s.lan_addrs = (1..=5)
            .map(|i| format!("10.0.0.{i}:47801").parse().unwrap())
            .collect();
        assert!(host_address_line(&s).unwrap().ends_with("(+2 more)"));
        s.practice = true;
        assert_eq!(host_address_line(&s), None);
        s.practice = false;
        s.hosting = false;
        assert_eq!(host_address_line(&s), None);
    }

    #[test]
    fn skin_selection_wraps_at_manifest_skin_count() {
        let mut app = App::new(Settings::default());
        app.set_skin_count(6);
        app.screen = Screen::Settings(SettingsUi::default());
        app.update(&down(), &frame()); // Name
        app.update(&down(), &frame()); // Skin
        let right = Nav {
            right: true,
            ..nav()
        };
        for _ in 0..5 {
            app.update(&right, &frame());
        }
        assert_eq!(app.settings.profiles[0].skin, 5);
        app.update(&right, &frame());
        assert_eq!(app.settings.profiles[0].skin, 0);
        app.update(
            &Nav {
                left: true,
                ..nav()
            },
            &frame(),
        );
        assert_eq!(app.settings.profiles[0].skin, 5);
        // A manifest with fewer skins clamps a stored out-of-range skin.
        app.set_skin_count(2);
        app.update(&right, &frame());
        assert_eq!(app.settings.profiles[0].skin, 0);
        app.set_skin_count(0);
        assert_eq!(app.skin_count, 1);
    }

    #[test]
    fn rebinding() {
        let mut app = App::new(Settings::default());
        app.screen = Screen::Rebind(RebindUi::default());
        for _ in 0..10 {
            app.update(&down(), &frame()); // row 10 = layout B Bomb
        }
        app.update(&confirm(), &frame());
        assert!(app.wants_text());
        let esc_and_enter = InputFrame {
            keyboard: KeyboardSnapshot::default().with_pressed(&[KeyCode::Enter]),
            pads: vec![],
        };
        app.update(&nav(), &esc_and_enter);
        assert!(app.wants_text(), "reserved key ignored");
        let k = InputFrame {
            keyboard: KeyboardSnapshot::default().with_pressed(&[KeyCode::Kp0]),
            pads: vec![],
        };
        app.update(&nav(), &k);
        assert_eq!(app.settings.keys_b.bomb, KeyCode::Kp0);
        assert!(!app.wants_text());
    }

    #[test]
    fn replay_viewer_timing() {
        let mut v = ReplayViewUi::default();
        assert_eq!(v.advance(0.5), 15, "capped at 0.25 s");
        assert_eq!(v.advance(1.0 / 60.0), 1);
        v.speed_idx = 0;
        let mut n = 0;
        for _ in 0..8 {
            n += v.advance(1.0 / 60.0);
        }
        assert_eq!(n, 2);
        v.playing = false;
        assert_eq!(v.advance(1.0), 0);
        let left = Nav {
            left: true,
            ..nav()
        };
        assert_eq!(App::replay_seek_target(&left, 100, 1000), Some(0));
        let pu = Nav {
            page_up: true,
            ..nav()
        };
        assert_eq!(App::replay_seek_target(&pu, 100, 1000), Some(1000));
        assert_eq!(App::replay_seek_target(&nav(), 100, 1000), None);
    }

    #[test]
    fn chat_history_capped() {
        let mut app = connected_app(false);
        for i in 0..100 {
            app.on_client_event(ClientEvent::Notice(format!("n{i}")));
        }
        let chat = &app.session.as_ref().unwrap().chat;
        assert_eq!(chat.len(), CHAT_HISTORY);
        assert_eq!(chat.last().unwrap().1, "n99");
    }
}
