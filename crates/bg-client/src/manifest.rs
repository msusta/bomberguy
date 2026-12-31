//! `assets/manifest.toml`: logical names -> files and sheet layouts. Every entry is
//! optional; anything missing falls back to the built-in default layout below (which is
//! also what `--generate-placeholders` writes). Schema: docs/ASSETS.md "Manifest".

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One animation inside a sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimDef {
    /// First cell. Linear index (row-major) for normal sheets; column for directional sheets.
    pub start: u32,
    #[serde(default = "one")]
    pub frames: u32,
    /// Playback speed for time-driven animations (frames per second). 0 = game-driven.
    #[serde(default)]
    pub fps: u32,
}

fn one() -> u32 {
    1
}

impl AnimDef {
    pub const fn new(start: u32, frames: u32, fps: u32) -> AnimDef {
        AnimDef { start, frames, fps }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetDef {
    /// Path relative to the assets dir. For the player sheet: a directory holding `<skin>.png`.
    pub file: String,
    /// Cell size in pixels `[w, h]`.
    pub cell: [u32; 2],
    /// Cells per row.
    pub columns: u32,
    /// Directional sheets have one row per direction (`rows` order) and anims index columns.
    pub directional: bool,
    pub anims: BTreeMap<String, AnimDef>,
}

impl SheetDef {
    pub fn anim(&self, name: &str) -> AnimDef {
        self.anims
            .get(name)
            .copied()
            .unwrap_or(AnimDef::new(0, 1, 0))
    }

    /// Number of rows the layout needs (for placeholder generation).
    pub fn rows(&self) -> u32 {
        if self.directional {
            return 4;
        }
        let max = self
            .anims
            .values()
            .map(|a| a.start + a.frames.max(1))
            .max()
            .unwrap_or(1);
        max.div_ceil(self.columns.max(1))
    }

    /// Pixel rect `(x, y, w, h)` of a frame. `frame` wraps within the anim.
    /// `dir_row` is used only for directional sheets (0 down, 1 up, 2 left, 3 right).
    pub fn cell_rect(&self, anim: &str, frame: u32, dir_row: u32) -> (u32, u32, u32, u32) {
        let a = self.anim(anim);
        let f = frame % a.frames.max(1);
        let cols = self.columns.max(1);
        let (cx, cy) = if self.directional {
            (a.start + f, dir_row.min(3))
        } else {
            let i = a.start + f;
            (i % cols, i / cols)
        };
        let [w, h] = self.cell;
        (cx * w, cy * h, w, h)
    }

    pub fn image_size(&self) -> (u32, u32) {
        (self.columns * self.cell[0], self.rows() * self.cell[1])
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub tiles: SheetDef,
    pub bomb: SheetDef,
    pub flames: SheetDef,
    pub powerups: SheetDef,
    pub ghost: SheetDef,
    /// `file` is a directory; each skin is `<file>/<skin>.png`.
    pub players: SheetDef,
    /// Skin index (`PlayerSetup::skin`) -> file stem.
    pub skins: Vec<String>,
    /// Sound slot -> file. A missing `.ogg` also tries the same name with `.wav`.
    pub sounds: BTreeMap<String, String>,
    /// Music slot -> one or more files (battle music picks one per round).
    pub music: BTreeMap<String, Vec<String>>,
    pub font: String,
}

pub const SFX_SLOTS: [&str; 17] = [
    "bomb_place",
    "bomb_explode",
    "bomb_kick",
    "bomb_throw",
    "bomb_bounce",
    "powerup",
    "skull",
    "death",
    "ghost",
    "block_fall",
    "round_start",
    "round_win",
    "match_win",
    "countdown",
    "ui_move",
    "ui_select",
    "chat",
];

pub const MUSIC_SLOTS: [&str; 4] = ["menu", "battle", "sudden_death", "victory"];

/// Tile sheet anims.
pub const TILE_ANIMS: [(&str, AnimDef); 6] = [
    ("floor", AnimDef::new(0, 1, 0)),
    ("floor_alt", AnimDef::new(1, 1, 0)),
    ("hard", AnimDef::new(2, 1, 0)),
    ("soft", AnimDef::new(3, 1, 0)),
    ("soft_breaking", AnimDef::new(4, 4, 0)),
    ("sudden_death", AnimDef::new(8, 1, 0)),
];

/// Flame anim names in `FlameShape` order (without `None`).
pub const FLAME_ANIMS: [&str; 7] = [
    "center",
    "horizontal",
    "vertical",
    "end_up",
    "end_down",
    "end_left",
    "end_right",
];

/// Powerup anim names in `PowerupKind` enum order.
pub const POWERUP_ANIMS: [&str; 11] = [
    "bomb_up",
    "fire_up",
    "speed_up",
    "kick",
    "punch",
    "glove",
    "remote",
    "line_bomb",
    "pierce",
    "full_fire",
    "skull",
];

pub const PLAYER_ANIMS: [(&str, AnimDef); 7] = [
    ("idle", AnimDef::new(0, 1, 0)),
    ("walk", AnimDef::new(1, 4, 10)),
    ("place_bomb", AnimDef::new(5, 1, 0)),
    ("carry", AnimDef::new(6, 1, 0)),
    ("stunned", AnimDef::new(7, 1, 0)),
    ("die", AnimDef::new(8, 4, 8)),
    ("victory", AnimDef::new(12, 2, 4)),
];

fn map<const N: usize>(items: [(&str, AnimDef); N]) -> BTreeMap<String, AnimDef> {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

impl Default for Manifest {
    fn default() -> Self {
        let sheet = |file: &str, cell, columns, directional, anims| SheetDef {
            file: file.into(),
            cell,
            columns,
            directional,
            anims,
        };
        Manifest {
            tiles: sheet("gfx/tiles.png", [32, 40], 9, false, map(TILE_ANIMS)),
            bomb: sheet(
                "gfx/bomb.png",
                [32, 32],
                4,
                false,
                map([
                    ("normal", AnimDef::new(0, 4, 0)),
                    ("remote", AnimDef::new(4, 4, 0)),
                    ("pierce", AnimDef::new(8, 4, 0)),
                ]),
            ),
            flames: sheet(
                "gfx/flames.png",
                [32, 32],
                4,
                false,
                FLAME_ANIMS
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.to_string(), AnimDef::new(i as u32 * 4, 4, 0)))
                    .collect(),
            ),
            powerups: sheet(
                "gfx/powerups.png",
                [32, 32],
                2,
                false,
                POWERUP_ANIMS
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.to_string(), AnimDef::new(i as u32 * 2, 2, 4)))
                    .collect(),
            ),
            ghost: sheet(
                "gfx/ghost.png",
                [32, 32],
                2,
                true,
                map([("ride", AnimDef::new(0, 2, 4))]),
            ),
            players: sheet("gfx/players", [32, 48], 14, true, map(PLAYER_ANIMS)),
            skins: ["classic", "robot", "ninja", "chef"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            sounds: SFX_SLOTS
                .iter()
                .map(|s| (s.to_string(), format!("sfx/{s}.ogg")))
                .collect(),
            music: [
                ("menu", vec!["music/menu.ogg"]),
                ("battle", vec!["music/battle1.ogg", "music/battle2.ogg"]),
                ("sudden_death", vec!["music/sudden_death.ogg"]),
                ("victory", vec!["music/victory.ogg"]),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.into_iter().map(String::from).collect()))
            .collect(),
            font: "fonts/main.ttf".into(),
        }
    }
}

// --- partial (on-disk) form, merged over the defaults ------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawSheet {
    file: Option<String>,
    cell: Option<[u32; 2]>,
    columns: Option<u32>,
    directional: Option<bool>,
    anims: BTreeMap<String, AnimDef>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawManifest {
    tiles: Option<RawSheet>,
    bomb: Option<RawSheet>,
    flames: Option<RawSheet>,
    powerups: Option<RawSheet>,
    ghost: Option<RawSheet>,
    players: Option<RawSheet>,
    skins: Option<Vec<String>>,
    sounds: BTreeMap<String, String>,
    music: BTreeMap<String, Vec<String>>,
    font: Option<String>,
}

fn merge_sheet(base: &mut SheetDef, raw: Option<RawSheet>) {
    let Some(r) = raw else { return };
    if let Some(f) = r.file {
        base.file = f;
    }
    if let Some(c) = r
        .cell
        .filter(|c| c[0] > 0 && c[1] > 0 && c[0] <= 1024 && c[1] <= 1024)
    {
        base.cell = c;
    }
    if let Some(c) = r.columns.filter(|c| (1..=256).contains(c)) {
        base.columns = c;
    }
    if let Some(d) = r.directional {
        base.directional = d;
    }
    for (k, mut v) in r.anims {
        v.frames = v.frames.clamp(1, 256);
        base.anims.insert(k, v);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("manifest parse error: {0}")]
    Parse(#[from] toml::de::Error),
}

impl Manifest {
    /// Parse a (possibly partial) manifest, filling everything missing with defaults.
    pub fn from_toml(text: &str) -> Result<Manifest, ManifestError> {
        let raw: RawManifest = toml::from_str(text)?;
        let mut m = Manifest::default();
        merge_sheet(&mut m.tiles, raw.tiles);
        merge_sheet(&mut m.bomb, raw.bomb);
        merge_sheet(&mut m.flames, raw.flames);
        merge_sheet(&mut m.powerups, raw.powerups);
        merge_sheet(&mut m.ghost, raw.ghost);
        merge_sheet(&mut m.players, raw.players);
        if let Some(s) = raw.skins.filter(|s| !s.is_empty()) {
            m.skins = s;
        }
        m.sounds.extend(raw.sounds);
        m.music.extend(raw.music);
        if let Some(f) = raw.font {
            m.font = f;
        }
        Ok(m)
    }

    /// Load `<root>/manifest.toml`; missing or invalid -> defaults (logged).
    pub fn load(root: &Path) -> Manifest {
        let path = root.join("manifest.toml");
        match std::fs::read_to_string(&path) {
            Ok(t) => Manifest::from_toml(&t).unwrap_or_else(|e| {
                log::warn!("{}: {e}; using built-in layout", path.display());
                Manifest::default()
            }),
            Err(_) => {
                log::info!("no {}; using built-in layout", path.display());
                Manifest::default()
            }
        }
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("manifest serializes")
    }

    pub fn skin_file(&self, skin: u16) -> String {
        let name = &self.skins[skin as usize % self.skins.len().max(1)];
        format!("{}/{}.png", self.players.file, name)
    }
}

/// Find the assets directory: `$BOMBERGUY_ASSETS`, then `<exe dir>/assets`, then `./assets`.
pub fn find_assets_dir() -> PathBuf {
    let mut candidates = Vec::new();
    if let Some(p) = std::env::var_os("BOMBERGUY_ASSETS") {
        candidates.push(PathBuf::from(p));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        candidates.push(dir.join("assets"));
    }
    candidates.push(PathBuf::from("assets"));
    pick_assets_dir(&candidates)
}

fn pick_assets_dir(candidates: &[PathBuf]) -> PathBuf {
    candidates
        .iter()
        .find(|p| p.join("manifest.toml").is_file())
        .or_else(|| candidates.iter().find(|p| p.is_dir()))
        .cloned()
        .unwrap_or_else(|| PathBuf::from("assets"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_manifest_equals_default() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/manifest.toml");
        let text = std::fs::read_to_string(path).expect("assets/manifest.toml exists");
        assert_eq!(Manifest::from_toml(&text).unwrap(), Manifest::default());
    }

    #[test]
    fn default_roundtrips() {
        let m = Manifest::default();
        assert_eq!(Manifest::from_toml(&m.to_toml()).unwrap(), m);
    }

    #[test]
    fn empty_and_partial() {
        assert_eq!(Manifest::from_toml("").unwrap(), Manifest::default());
        let m = Manifest::from_toml(
            r#"
            skins = ["knight"]
            [players]
            cell = [48, 64]
            [players.anims]
            walk = { start = 1, frames = 6, fps = 12 }
            [sounds]
            death = "sfx/oof.wav"
            "#,
        )
        .unwrap();
        assert_eq!(m.players.cell, [48, 64]);
        assert_eq!(m.players.anim("walk"), AnimDef::new(1, 6, 12));
        assert_eq!(m.players.anim("die"), AnimDef::new(8, 4, 8), "kept default");
        assert_eq!(m.players.file, "gfx/players");
        assert_eq!(m.sounds["death"], "sfx/oof.wav");
        assert_eq!(m.sounds["bomb_place"], "sfx/bomb_place.ogg");
        assert_eq!(m.skin_file(3), "gfx/players/knight.png");
    }

    #[test]
    fn invalid_falls_back() {
        assert!(Manifest::from_toml("tiles = 3").is_err());
        assert!(Manifest::from_toml("[tiles]\nbogus = 1").is_err());
        let m = Manifest::from_toml("[tiles]\ncell = [0, 0]\ncolumns = 0").unwrap();
        assert_eq!(m.tiles, Manifest::default().tiles);
        let dir = std::env::temp_dir().join(format!("bg-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.toml"), "[[[").unwrap();
        assert_eq!(Manifest::load(&dir), Manifest::default());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            Manifest::load(Path::new("/nonexistent")),
            Manifest::default()
        );
    }

    #[test]
    fn cell_rects() {
        let m = Manifest::default();
        assert_eq!(
            m.tiles.cell_rect("soft_breaking", 2, 0),
            (6 * 32, 0, 32, 40)
        );
        assert_eq!(m.tiles.cell_rect("sudden_death", 0, 0), (8 * 32, 0, 32, 40));
        assert_eq!(m.flames.cell_rect("vertical", 1, 0), (32, 2 * 32, 32, 32));
        assert_eq!(m.powerups.cell_rect("skull", 1, 0), (32, 10 * 32, 32, 32));
        // Directional: row = direction, column = anim start + frame (wrapping).
        assert_eq!(m.players.cell_rect("walk", 5, 2), (2 * 32, 2 * 48, 32, 48));
        assert_eq!(m.players.cell_rect("nonexistent", 0, 1), (0, 48, 32, 48));
        assert_eq!(m.players.image_size(), (14 * 32, 4 * 48));
        assert_eq!(m.tiles.image_size(), (9 * 32, 40));
        assert_eq!(m.powerups.image_size(), (64, 11 * 32));
        assert_eq!(m.flames.image_size(), (128, 7 * 32));
    }

    #[test]
    fn assets_dir_pick() {
        let base = std::env::temp_dir().join(format!("bg-assets-{}", std::process::id()));
        let a = base.join("a");
        let b = base.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("manifest.toml"), "").unwrap();
        assert_eq!(pick_assets_dir(&[a.clone(), b.clone()]), b);
        std::fs::remove_file(b.join("manifest.toml")).unwrap();
        assert_eq!(pick_assets_dir(&[base.join("x"), a.clone(), b]), a);
        std::fs::remove_dir_all(&base).ok();
    }
}
