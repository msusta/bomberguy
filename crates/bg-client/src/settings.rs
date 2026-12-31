//! Persistent client settings (TOML in the platform config dir).

use crate::input::KeyLayout;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_NAME_LEN: usize = bg_proto::MAX_NAME_LEN;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub skin: u16,
    pub color: u8,
}

impl Profile {
    fn numbered(n: usize) -> Profile {
        Profile {
            name: if n == 0 {
                "Player".into()
            } else {
                format!("Player {}", n + 1)
            },
            skin: 0,
            color: n as u8,
        }
    }
}

impl Default for Profile {
    fn default() -> Self {
        Profile::numbered(0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Local player profiles; index 0 is the primary player. Always 4 entries after load.
    pub profiles: Vec<Profile>,
    pub keys_a: KeyLayout,
    pub keys_b: KeyLayout,
    /// 0..=100
    pub master_volume: u8,
    pub sfx_volume: u8,
    pub music_volume: u8,
    pub fullscreen: bool,
    pub integer_scaling: bool,
    pub show_net_stats: bool,
    pub name_tags: bool,
    pub screen_shake: bool,
    /// Last manually entered server address.
    pub last_server: String,
    /// Bots added when starting Practice.
    pub practice_bots: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            profiles: (0..4).map(Profile::numbered).collect(),
            keys_a: KeyLayout::default_a(),
            keys_b: KeyLayout::default_b(),
            master_volume: 80,
            sfx_volume: 80,
            music_volume: 50,
            fullscreen: false,
            integer_scaling: true,
            show_net_stats: false,
            name_tags: true,
            screen_shake: true,
            last_server: String::new(),
            practice_bots: 3,
        }
    }
}

impl Settings {
    /// Clamp/repair values after loading untrusted text.
    pub fn sanitize(&mut self) {
        self.profiles.truncate(4);
        while self.profiles.len() < 4 {
            self.profiles.push(Profile::numbered(self.profiles.len()));
        }
        for p in &mut self.profiles {
            p.name = sanitize_name(&p.name);
            if p.name.is_empty() {
                p.name = "Player".into();
            }
        }
        self.master_volume = self.master_volume.min(100);
        self.sfx_volume = self.sfx_volume.min(100);
        self.music_volume = self.music_volume.min(100);
        self.practice_bots = self.practice_bots.min(19);
    }

    pub fn from_toml(text: &str) -> Result<Settings, toml::de::Error> {
        let mut s: Settings = toml::from_str(text)?;
        s.sanitize();
        Ok(s)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("settings serialize")
    }

    /// Load from `path`; missing or broken files give defaults (logged).
    pub fn load(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(text) => match Settings::from_toml(&text) {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("settings {}: {e}; using defaults", path.display());
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml())?;
        std::fs::rename(&tmp, path)
    }

    /// Effective 0..1 volumes.
    pub fn sfx_gain(&self) -> f32 {
        self.master_volume as f32 / 100.0 * self.sfx_volume as f32 / 100.0
    }
    pub fn music_gain(&self) -> f32 {
        self.master_volume as f32 / 100.0 * self.music_volume as f32 / 100.0
    }
}

/// Trim, drop control characters and cap at `MAX_NAME_LEN` characters.
pub fn sanitize_name(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_LEN)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Platform config directory for Bomberguy, without extra dependencies:
/// Linux `$XDG_CONFIG_HOME/bomberguy` or `~/.config/bomberguy`,
/// macOS `~/Library/Application Support/Bomberguy`, Windows `%APPDATA%\Bomberguy`.
pub fn config_dir() -> PathBuf {
    config_dir_from(|k| std::env::var_os(k).map(PathBuf::from))
}

fn config_dir_from(env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    if cfg!(target_os = "windows") {
        if let Some(p) = env("APPDATA") {
            return p.join("Bomberguy");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(h) = env("HOME") {
            return h.join("Library/Application Support/Bomberguy");
        }
    } else {
        if let Some(x) = env("XDG_CONFIG_HOME").filter(|p| p.is_absolute()) {
            return x.join("bomberguy");
        }
        if let Some(h) = env("HOME") {
            return h.join(".config/bomberguy");
        }
    }
    PathBuf::from(".bomberguy")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use macroquad::input::KeyCode;

    #[test]
    fn roundtrip() {
        let mut s = Settings::default();
        s.profiles[0].name = "Zoë".into();
        s.profiles[2].color = 17;
        s.keys_b.bomb = KeyCode::Kp0;
        s.music_volume = 3;
        s.fullscreen = true;
        let text = s.to_toml();
        assert_eq!(Settings::from_toml(&text).unwrap(), s);
    }

    #[test]
    fn file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("bg-settings-{}", std::process::id()));
        let path = dir.join("sub/settings.toml");
        let s = Settings {
            integer_scaling: false,
            ..Default::default()
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn partial_and_broken_files() {
        let s =
            Settings::from_toml("music_volume = 250\n[[profiles]]\nname = \"  Bob\\u0007  \"\n")
                .unwrap();
        assert_eq!(s.music_volume, 100);
        assert_eq!(s.profiles.len(), 4);
        assert_eq!(s.profiles[0].name, "Bob");
        assert_eq!(s.keys_a, KeyLayout::default_a());
        assert!(Settings::from_toml("keys_a = { up = \"NoSuchKey\" }").is_err());
        let missing = Settings::load(Path::new("/nonexistent/bg/settings.toml"));
        assert_eq!(missing, Settings::default());
    }

    #[test]
    fn name_cap() {
        let long: String = "x".repeat(100);
        assert_eq!(sanitize_name(&long).chars().count(), MAX_NAME_LEN);
    }

    #[test]
    fn config_dir_logic() {
        let d = config_dir_from(|k| match k {
            "HOME" => Some(PathBuf::from("/home/u")),
            "APPDATA" => Some(PathBuf::from("C:/Users/u/AppData/Roaming")),
            _ => None,
        });
        if cfg!(target_os = "linux") {
            assert_eq!(d, PathBuf::from("/home/u/.config/bomberguy"));
            let d = config_dir_from(|k| (k == "XDG_CONFIG_HOME").then(|| PathBuf::from("/x")));
            assert_eq!(d, PathBuf::from("/x/bomberguy"));
        }
        assert_eq!(config_dir_from(|_| None), PathBuf::from(".bomberguy"));
    }
}
