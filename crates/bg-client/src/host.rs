//! Embedded server configuration for "Host game" and "Practice".

use bg_server::ServerConfig;
use bg_sim::Rules;
use std::hash::{BuildHasher, Hasher};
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

    #[test]
    fn reads_repo_rules() {
        let assets = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"));
        let p = Path::new("/nonexistent");
        let cfg = server_config(HostKind::Lan, "A", "pw", assets, p, p);
        assert_eq!(cfg.rules, Rules::default());
    }
}
