//! Embedded server configuration for "Host game" and "Practice".

use bg_client_core::ConnectOptions;
use bg_proto::LocalPlayerInfo;
use bg_proto::netsim::NetConditions;
use bg_server::{ServerConfig, ServerHandle};
use bg_sim::Rules;
use std::hash::{BuildHasher, Hasher};
use std::net::SocketAddr;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    /// LAN game: default ports, discovery and HTTP enabled.
    Lan,
    /// Offline practice: loopback only, free port, no discovery/HTTP, starts with bots.
    Practice { bots: u8 },
}

/// Random admin password from the OS-seeded std hasher (no extra dependency).
pub fn random_password() -> String {
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Build the embedded server config. `assets` is the assets dir (rules/maps), `data` the
/// per-user data dir (stats), `replays` where replays are written.
pub fn server_config(
    kind: HostKind,
    host_name: &str,
    admin_password: &str,
    assets: &Path,
    data: &Path,
    replays: &Path,
) -> ServerConfig {
    let rules_path = assets.join("rules/default.toml");
    let rules = std::fs::read_to_string(&rules_path)
        .ok()
        .and_then(|t| match Rules::from_toml(&t) {
            Ok(r) => Some(r),
            Err(e) => {
                log::warn!("{}: {e}; using built-in rules", rules_path.display());
                None
            }
        })
        .unwrap_or_default();
    let maps = assets.join("maps");
    let mut cfg = ServerConfig {
        name: format!("{host_name}'s game"),
        admin_password: Some(admin_password.to_string()),
        rules,
        maps_dir: maps.is_dir().then_some(maps),
        replays_dir: Some(replays.to_path_buf()),
        stats_path: Some(data.join("stats.json")),
        ..ServerConfig::default()
    };
    match kind {
        HostKind::Lan => {
            let dist = Path::new("dist");
            cfg.dist_dir = dist.is_dir().then(|| dist.to_path_buf());
        }
        HostKind::Practice { bots } => {
            cfg.name = format!("{host_name}'s practice");
            cfg.bind = IpAddr::V4(Ipv4Addr::LOCALHOST);
            cfg.game_port = 0;
            cfg.discovery_port = None;
            cfg.http_port = None;
            cfg.initial_bots = bots;
            cfg.stats_path = None;
        }
    }
    cfg
}

/// Fallback when the default ports are taken (e.g. a dedicated server runs on this
/// machine): free game port, no discovery, free HTTP port.
pub fn fallback_config(mut cfg: ServerConfig) -> ServerConfig {
    cfg.game_port = 0;
    cfg.discovery_port = None;
    cfg.http_port = cfg.http_port.map(|_| 0);
    cfg
}

/// Start the embedded server (LAN falls back to free ports if the defaults are taken)
/// and return it with the options to connect to it as host.
pub fn start_embedded(
    kind: HostKind,
    host_name: &str,
    players: Vec<LocalPlayerInfo>,
    assets: &Path,
    data: &Path,
    replays: &Path,
    netsim: NetConditions,
) -> anyhow::Result<(ServerHandle, ConnectOptions)> {
    let pw = random_password();
    let cfg = server_config(kind, host_name, &pw, assets, data, replays);
    let start = |cfg| {
        std::panic::catch_unwind(|| bg_server::start(cfg))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("embedded server panicked on start")))
    };
    let handle = match start(cfg.clone()) {
        Ok(h) => h,
        Err(e) if kind == HostKind::Lan => {
            log::warn!("default ports unavailable ({e:#}); retrying on free ports");
            start(fallback_config(cfg))?
        }
        Err(e) => return Err(e),
    };
    log::info!("embedded server on {}", handle.game_addr);
    let opts = ConnectOptions {
        addr: SocketAddr::new(Ipv4Addr::LOCALHOST.into(), handle.game_addr.port()),
        players,
        admin_password: Some(pw),
        spectator: false,
        reconnect: None,
        netsim,
        auto_reconnect: false,
    };
    Ok((handle, opts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_random_and_long() {
        let a = random_password();
        assert_eq!(a.len(), 32);
        assert_ne!(a, random_password());
    }

    #[test]
    fn lan_and_practice_configs() {
        let p = Path::new("/nonexistent");
        let lan = server_config(HostKind::Lan, "Ann", "pw", p, p, p);
        assert_eq!(lan.game_port, bg_proto::GAME_PORT);
        assert_eq!(lan.discovery_port, Some(bg_proto::DISCOVERY_PORT));
        assert_eq!(lan.http_port, Some(bg_proto::HTTP_PORT));
        assert_eq!(lan.admin_password.as_deref(), Some("pw"));
        assert_eq!(lan.rules, Rules::default());
        assert_eq!(lan.maps_dir, None);
        let pr = server_config(HostKind::Practice { bots: 3 }, "Ann", "pw", p, p, p);
        assert_eq!(pr.game_port, 0);
        assert_eq!(pr.discovery_port, None);
        assert_eq!(pr.http_port, None);
        assert_eq!(pr.initial_bots, 3);
        assert!(pr.bind.is_loopback());
        let fb = fallback_config(lan);
        assert_eq!(
            (fb.game_port, fb.discovery_port, fb.http_port),
            (0, None, Some(0))
        );
    }

    /// Headless end-to-end: Practice through the real embedded server and client-core,
    /// driving the app state machine until the match runs with bots.
    #[test]
    fn practice_end_to_end() {
        use crate::app::{App, Effect, Screen};
        use crate::input::{InputFrame, Nav};
        use bg_client_core::Client;
        use std::time::{Duration, Instant};

        let mut app = App::new(crate::settings::Settings::default());
        app.update(
            &Nav {
                confirm: true,
                ..Default::default()
            },
            &InputFrame::default(),
        );
        assert!(
            app.take_effects()
                .contains(&Effect::Host { practice: true })
        );
        let tmp = std::env::temp_dir().join(format!("bg-e2e-{}", std::process::id()));
        let assets = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"));
        let (mut server, opts) = start_embedded(
            HostKind::Practice { bots: 2 },
            "Test",
            app.local_infos(),
            assets,
            &tmp,
            &tmp.join("replays"),
            NetConditions::default(),
        )
        .expect("server starts");
        let mut client = Client::connect(opts).expect("connect");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut started = false;
        let mut sent_start = false;
        while Instant::now() < deadline {
            for ev in client.poll(Instant::now()) {
                app.on_client_event(ev);
            }
            for e in app.take_effects() {
                if let Effect::Send(m) = e {
                    client.send(m);
                }
            }
            if !sent_start && matches!(app.screen, Screen::Lobby(_)) && app.is_host() {
                let bots = app
                    .session
                    .as_ref()
                    .and_then(|s| s.lobby.as_ref())
                    .map(|l| l.bots.len());
                if bots == Some(2) {
                    client.send(bg_proto::C2S::StartMatch);
                    sent_start = true;
                }
            }
            if matches!(app.screen, Screen::InGame(_))
                && client.predicted().is_some_and(|w| w.tick > 30)
            {
                started = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(started, "match did not start; screen {:?}", app.screen);
        let w = client.predicted().unwrap();
        assert_eq!(w.players.iter().flatten().count(), 3, "host + 2 bots");
        assert!(!client.my_slots().is_empty());
        client.disconnect();
        server.shutdown();
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn reads_repo_rules() {
        let assets = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"));
        let p = Path::new("/nonexistent");
        let cfg = server_config(HostKind::Lan, "A", "pw", assets, p, p);
        assert_eq!(cfg.rules, Rules::default());
    }
}
