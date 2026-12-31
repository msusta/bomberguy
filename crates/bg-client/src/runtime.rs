//! macroquad main loop: collects input, drives `App`, executes effects, owns the
//! network client, embedded server, replay player, audio and graphics.

use crate::app::{App, Effect, Screen};
use crate::audio::Audio;
use crate::cli::Cli;
use crate::effects::Effects;
use crate::gamepads::Pads;
use crate::geom::{CorrectionSmoother, sub_to_px};
use crate::gfx::Gfx;
use crate::host::{self, HostKind};
use crate::input::{InputFrame, KeyCodeOrd, KeyboardSnapshot};
use crate::layout::{fit_map, game_layout, ui_scale};
use crate::manifest::Manifest;
use crate::scene::{SceneInput, build_scene};
use crate::settings::{Settings, config_dir, settings_path};
use crate::sfx::{MusicCue, SfxFilter, music_for_phase};
use crate::ui;
use bg_client_core::{Client, ClientEvent, ConnectOptions, GameEvent, ReplayPlayer};
use bg_proto::ServerInfo;
use bg_proto::netsim::NetConditions;
use bg_server::ServerHandle;
use bg_sim::{Event, PlayerId, World};
use macroquad::prelude::*;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub struct ReplayState {
    pub player: ReplayPlayer,
    pub prev: Option<World>,
}

struct Discovery {
    stop: Arc<AtomicBool>,
    rx: Receiver<Vec<(SocketAddr, ServerInfo)>>,
}

impl Discovery {
    /// Broadcast every 2 s; servers not heard from for 6 s drop out of the list.
    fn start() -> Discovery {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let flag = stop.clone();
        std::thread::Builder::new()
            .name("discovery".into())
            .spawn(move || {
                let mut seen: Vec<(SocketAddr, ServerInfo, Instant)> = Vec::new();
                while !flag.load(Ordering::Relaxed) {
                    let started = Instant::now();
                    let found = std::panic::catch_unwind(|| {
                        bg_client_core::discover(
                            Duration::from_millis(700),
                            bg_proto::DISCOVERY_PORT,
                        )
                    })
                    .unwrap_or_default();
                    let now = Instant::now();
                    for (a, i) in found {
                        seen.retain(|s| s.0 != a);
                        seen.push((a, i, now));
                    }
                    seen.retain(|s| now.duration_since(s.2) < Duration::from_secs(6));
                    let list = seen.iter().map(|s| (s.0, s.1.clone())).collect();
                    if tx.send(list).is_err() {
                        break;
                    }
                    let wait = Duration::from_secs(2).saturating_sub(started.elapsed());
                    let until = Instant::now() + wait;
                    while Instant::now() < until && !flag.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            })
            .expect("spawn discovery thread");
        Discovery { stop, rx }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct Runtime {
    pub app: App,
    pub gfx: Gfx,
    audio: Audio,
    pub client: Option<Client>,
    server: Option<ServerHandle>,
    pub replay: Option<ReplayState>,
    discovery: Option<Discovery>,
    pads: Pads,
    pub fx: Effects,
    smoother: CorrectionSmoother,
    sfx_filter: SfxFilter,
    netsim: NetConditions,
    assets: PathBuf,
    settings_file: PathBuf,
    pub time: f32,
    quit: bool,
}

pub async fn run(cli: Cli, mut settings: Settings, assets: PathBuf) {
    if let Some(n) = &cli.name {
        settings.profiles[0].name = crate::settings::sanitize_name(n);
    }
    let manifest = Manifest::load(&assets);
    let audio = Audio::load(&manifest, &assets).await;
    let gfx = Gfx::new(manifest, &assets);
    let mut rt = Runtime {
        app: App::new(settings),
        gfx,
        audio,
        client: None,
        server: None,
        replay: None,
        discovery: None,
        pads: Pads::new(),
        fx: Effects::default(),
        smoother: CorrectionSmoother::default(),
        sfx_filter: SfxFilter::default(),
        netsim: cli.netsim.unwrap_or_default(),
        assets,
        settings_file: settings_path(),
        time: 0.0,
        quit: false,
    };
    if cli.practice {
        rt.app.start_host(true);
    } else if cli.host {
        rt.app.start_host(false);
    } else if let Some(addr) = cli.connect {
        rt.app.start_connect(addr, cli.spectate);
    }
    prevent_quit();
    loop {
        rt.frame();
        if rt.quit || is_quit_requested() {
            break;
        }
        next_frame().await;
    }
    rt.shutdown();
}

fn keyboard_snapshot() -> KeyboardSnapshot {
    let mut chars = Vec::new();
    while let Some(c) = get_char_pressed() {
        chars.push(c);
    }
    KeyboardSnapshot {
        down: get_keys_down().into_iter().map(KeyCodeOrd).collect(),
        pressed: get_keys_pressed().into_iter().map(KeyCodeOrd).collect(),
        chars,
    }
}

impl Runtime {
    fn frame(&mut self) {
        let dt = get_frame_time();
        self.time += dt;
        let now = Instant::now();
        let frame = InputFrame {
            keyboard: keyboard_snapshot(),
            pads: self.pads.poll(),
        };
        let nav = frame.nav(self.app.wants_text());
        let was_view = matches!(self.app.screen, Screen::ReplayView(_));
        self.app.update(&nav, &frame);

        // Network client.
        if let Some(c) = self.client.as_mut() {
            for (i, inp) in self.app.game_inputs(&frame) {
                c.set_input(i, inp);
            }
            let events = c.poll(now);
            for ev in events {
                self.on_client_event(ev);
            }
        }
        if let Some(c) = &self.client
            && let Some(s) = self.app.session.as_mut()
        {
            s.my_slots = c.my_slots().to_vec();
        }

        // Replay viewer.
        if was_view
            && let Screen::ReplayView(v) = &mut self.app.screen
            && let Some(r) = self.replay.as_mut()
        {
            {
                let cur = r.player.world().tick;
                if let Some(t) = App::replay_seek_target(&nav, cur, r.player.last_tick()) {
                    r.player.seek(t);
                    r.prev = None;
                    self.fx.clear();
                }
                let n = v.advance(dt as f64);
                for _ in 0..n {
                    if r.player.world().tick >= r.player.last_tick() {
                        v.playing = false;
                        break;
                    }
                    r.prev = Some(r.player.world().clone());
                    let evs = r.player.step();
                    let tick = r.player.world().tick;
                    for e in evs {
                        let w = r.player.world();
                        let pos = |id: PlayerId| w.player(id).map(|p| (p.x, p.y));
                        self.fx.on_event(tick, &e, false, &pos);
                        if let Some(s) = self.sfx_filter.filter(tick, &e, false) {
                            self.audio.play(s);
                        }
                    }
                }
            }
        }

        for e in self.app.take_effects() {
            self.run_effect(e);
        }
        if let Some(d) = &self.discovery {
            let mut latest = None;
            while let Ok(list) = d.rx.try_recv() {
                latest = Some(list);
            }
            if let Some(list) = latest {
                self.app.on_discovery(list);
            }
        }

        // Effects/audio housekeeping.
        let tick = self.render_world().map(|w| w.tick).unwrap_or(0);
        self.fx.prune(tick);
        self.fx.shake.update(dt);
        let st = &self.app.settings;
        self.audio.set_gains(st.sfx_gain(), st.music_gain());
        let cue = self.music_cue();
        self.audio.set_music(cue);

        ui::draw(self, now);
    }

    fn music_cue(&self) -> MusicCue {
        match &self.app.screen {
            Screen::InGame(g) => {
                if g.result.is_some() {
                    MusicCue::Victory
                } else {
                    self.render_world()
                        .map(|w| music_for_phase(&w.phase))
                        .unwrap_or(MusicCue::Battle)
                }
            }
            Screen::ReplayView(_) => self
                .replay
                .as_ref()
                .map(|r| music_for_phase(&r.player.world().phase))
                .unwrap_or(MusicCue::Menu),
            _ => MusicCue::Menu,
        }
    }

    /// World to render for the current screen.
    pub fn render_world(&self) -> Option<&World> {
        match &self.app.screen {
            Screen::ReplayView(_) => self.replay.as_ref().map(|r| r.player.world()),
            _ => self
                .client
                .as_ref()
                .and_then(|c| c.predicted().or_else(|| c.confirmed())),
        }
    }

    fn on_client_event(&mut self, ev: ClientEvent) {
        match &ev {
            ClientEvent::Game(ge) => {
                self.on_game_event(ge);
                return;
            }
            ClientEvent::MatchStarted => {
                self.fx.clear();
                self.smoother.reset();
                self.sfx_filter.clear();
            }
            _ => {}
        }
        self.app.on_client_event(ev);
    }

    fn on_game_event(&mut self, ge: &GameEvent) {
        let Some(c) = &self.client else { return };
        if !ge.predicted && c.was_shown_predicted(ge) {
            return;
        }
        let conf = c.confirmed();
        let pos = |id: PlayerId| conf.and_then(|w| w.player(id)).map(|p| (p.x, p.y));
        self.fx.on_event(ge.tick, &ge.event, ge.predicted, &pos);
        if let Some(s) = self.sfx_filter.filter(ge.tick, &ge.event, ge.predicted) {
            self.audio.play(s);
        }
        if matches!(ge.event, Event::CountdownStarted { .. }) {
            self.smoother.reset();
        }
    }

    fn run_effect(&mut self, e: Effect) {
        match e {
            Effect::Host { practice } => {
                if let Err(err) = self.host(practice) {
                    log::error!("host failed: {err:#}");
                    self.app.on_error(format!("{err:#}"));
                }
            }
            Effect::Connect { addr, spectator } => {
                let opts = ConnectOptions {
                    addr,
                    players: self.app.local_infos(),
                    admin_password: None,
                    spectator,
                    reconnect: None,
                    netsim: self.netsim,
                    auto_reconnect: true,
                };
                match Client::connect(opts) {
                    Ok(c) => self.client = Some(c),
                    Err(err) => self
                        .app
                        .on_error(format!("Could not connect to {addr}: {err:#}")),
                }
            }
            Effect::Send(msg) => {
                if let Some(c) = self.client.as_mut() {
                    c.send(msg);
                }
            }
            Effect::Disconnect => {
                if let Some(mut c) = self.client.take() {
                    c.disconnect();
                }
                if let Some(mut s) = self.server.take() {
                    s.shutdown();
                }
                self.fx.clear();
            }
            Effect::StartDiscovery => self.discovery = Some(Discovery::start()),
            Effect::StopDiscovery => self.discovery = None,
            Effect::ScanReplays => {
                let files = scan_replays(&PathBuf::from("replays"));
                self.app.on_replays(files);
            }
            Effect::OpenReplay(path) => match ReplayPlayer::open(&path) {
                Ok(player) => {
                    self.fx.clear();
                    self.sfx_filter.clear();
                    self.replay = Some(ReplayState { player, prev: None });
                }
                Err(err) => self
                    .app
                    .on_replay_error(format!("{}: {err:#}", path.display())),
            },
            Effect::CloseReplay => self.replay = None,
            Effect::SaveSettings => {
                if let Err(err) = self.app.settings.save(&self.settings_file) {
                    log::warn!("saving {}: {err}", self.settings_file.display());
                }
            }
            Effect::SetFullscreen(f) => set_fullscreen(f),
            Effect::PlaySfx(s) => self.audio.play(s),
            Effect::Quit => self.quit = true,
        }
    }

    /// Start the embedded server and connect to it as host.
    fn host(&mut self, practice: bool) -> anyhow::Result<()> {
        let pw = host::random_password();
        let name = self.app.settings.profiles[0].name.clone();
        let kind = if practice {
            HostKind::Practice {
                bots: self.app.settings.practice_bots,
            }
        } else {
            HostKind::Lan
        };
        let data = config_dir();
        let cfg = host::server_config(
            kind,
            &name,
            &pw,
            &self.assets,
            &data,
            &PathBuf::from("replays"),
        );
        let start = |cfg| {
            std::panic::catch_unwind(|| bg_server::start(cfg))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("embedded server panicked on start")))
        };
        let handle = match start(cfg.clone()) {
            Ok(h) => h,
            Err(e) if !practice => {
                log::warn!("default ports unavailable ({e:#}); retrying on free ports");
                start(host::fallback_config(cfg))?
            }
            Err(e) => return Err(e),
        };
        let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), handle.game_addr.port());
        log::info!("embedded server on {}", handle.game_addr);
        self.server = Some(handle);
        let opts = ConnectOptions {
            addr,
            players: self.app.local_infos(),
            admin_password: Some(pw),
            spectator: false,
            reconnect: None,
            netsim: self.netsim,
            auto_reconnect: false,
        };
        self.client = Some(Client::connect(opts)?);
        Ok(())
    }

    fn shutdown(&mut self) {
        self.discovery = None;
        self.run_effect(Effect::Disconnect);
        self.run_effect(Effect::SaveSettings);
    }

    /// Visual correction offsets for remote players (local ones are exact).
    pub fn smoothing_offsets(&mut self, world: &World, prev: Option<&World>) -> Vec<(f32, f32)> {
        let mine: Vec<PlayerId> = self
            .app
            .session
            .as_ref()
            .map(|s| s.my_slots.iter().map(|x| x.1).collect())
            .unwrap_or_default();
        let Some(prev) = prev else {
            return Vec::new();
        };
        (0..world.players.len())
            .map(|i| {
                let id = i as PlayerId;
                match (world.player(id), prev.player(id)) {
                    (Some(c), Some(p)) if !mine.contains(&id) => self.smoother.update(
                        i,
                        prev.tick,
                        (sub_to_px(p.x), sub_to_px(p.y)),
                        world.tick,
                        (sub_to_px(c.x), sub_to_px(c.y)),
                    ),
                    _ => (0.0, 0.0),
                }
            })
            .collect()
    }

    /// Build and draw a world with HUD layout. Shared by in-game and replay viewer.
    pub fn draw_world(
        &mut self,
        world: &World,
        prev: Option<&World>,
        confirmed: Option<&World>,
        alpha: f32,
        projector: bool,
    ) -> crate::layout::GameLayout {
        let (sw, sh) = (screen_width(), screen_height());
        let gl = game_layout(sw, sh, projector);
        let view = fit_map(
            gl.map_area,
            world.grid.width,
            world.grid.height,
            self.app.settings.integer_scaling,
        );
        let offsets = self.smoothing_offsets(world, prev);
        let local: Vec<PlayerId> = self
            .app
            .session
            .as_ref()
            .map(|s| s.my_slots.iter().map(|x| x.1).collect())
            .unwrap_or_default();
        let input = SceneInput {
            world,
            prev,
            confirmed,
            alpha,
            fx: &self.fx,
            manifest: &self.gfx.manifest,
            offsets: &offsets,
            name_tags: self.app.settings.name_tags,
            local_slots: &local,
        };
        let cmds = build_scene(&input);
        let ui = ui_scale(sh);
        let shake = self
            .fx
            .shake
            .offset(self.time, self.app.settings.screen_shake, ui);
        self.gfx.draw_scene(&cmds, &view, shake, ui);
        gl
    }
}

pub fn scan_replays(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "bgr"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v.reverse();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_newest_first() {
        let dir = std::env::temp_dir().join(format!("bg-replays-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["2026-01-01.bgr", "2026-02-01.bgr", "notes.txt"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let v = scan_replays(&dir);
        assert_eq!(v.len(), 2);
        assert!(v[0].ends_with("2026-02-01.bgr"));
        assert!(scan_replays(std::path::Path::new("/nonexistent")).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
