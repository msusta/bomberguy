//! Map data and the text map format used by `assets/maps/*.txt`.
//!
//! Format:
//! ```text
//! name: Classic Big
//! author: someone
//! ---
//! #######
//! #S.?.S#
//! #.#?#.#
//! #??+??#
//! #.#?#.#
//! #S.?.S#
//! #######
//! ```
//! Header lines `key: value` until a line `---`, then the grid. Legend:
//! `#` hard block, `+` soft block (always), `?` soft block with probability
//! `Rules::soft_block_density`, `.` floor (never soft), `S` spawn point (floor).
//! All rows must have equal length. Width and height must be odd and >= 7 and <= 63.
//! The outer ring must be hard blocks. At least 2 spawns are required; when there are
//! more players than spawns, extra players are placed on the free floor tiles farthest
//! from the others (deterministically).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MapTile {
    Floor,
    Hard,
    Soft,
    MaybeSoft,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapData {
    pub name: String,
    pub author: String,
    pub width: u8,
    pub height: u8,
    /// Row-major `y * width + x`.
    pub tiles: Vec<MapTile>,
    pub spawns: Vec<(u8, u8)>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MapParseError {
    #[error("missing '---' separator")]
    NoSeparator,
    #[error("line {line}: {msg}")]
    Bad { line: usize, msg: String },
    #[error("{0}")]
    Invalid(String),
}

/// Maximum map width/height.
pub const MAX_MAP_SIZE: u8 = 63;
/// Minimum map width/height.
pub const MIN_MAP_SIZE: u8 = 7;

impl MapData {
    pub fn parse(text: &str) -> Result<MapData, MapParseError> {
        let mut lines = text.lines().enumerate();
        let mut name = String::new();
        let mut author = String::new();
        let mut found_sep = false;
        for (i, raw) in lines.by_ref() {
            let line = raw.trim();
            if line == "---" {
                found_sep = true;
                break;
            }
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let Some((k, v)) = line.split_once(':') else {
                return Err(MapParseError::Bad {
                    line: i + 1,
                    msg: "expected 'key: value' or '---'".into(),
                });
            };
            match k.trim() {
                "name" => name = v.trim().to_string(),
                "author" => author = v.trim().to_string(),
                _ => {} // unknown header keys are ignored for forward compatibility
            }
        }
        if !found_sep {
            return Err(MapParseError::NoSeparator);
        }
        let mut rows: Vec<(usize, &str)> = Vec::new();
        for (i, raw) in lines {
            let line = raw.trim_end();
            if line.is_empty() {
                // blank lines are allowed only after the grid
                rows.push((i + 1, ""));
                continue;
            }
            rows.push((i + 1, line));
        }
        while rows.last().is_some_and(|r| r.1.is_empty()) {
            rows.pop();
        }
        if let Some(&(line, _)) = rows.iter().find(|r| r.1.is_empty()) {
            return Err(MapParseError::Bad {
                line,
                msg: "blank line inside grid".into(),
            });
        }
        if rows.is_empty() {
            return Err(MapParseError::Invalid("empty grid".into()));
        }
        let width = rows[0].1.chars().count();
        let mut tiles = Vec::new();
        let mut spawns = Vec::new();
        for (y, &(line, row)) in rows.iter().enumerate() {
            if row.chars().count() != width {
                return Err(MapParseError::Bad {
                    line,
                    msg: format!("row length {} != {}", row.chars().count(), width),
                });
            }
            for (x, c) in row.chars().enumerate() {
                let t = match c {
                    '#' => MapTile::Hard,
                    '+' => MapTile::Soft,
                    '?' => MapTile::MaybeSoft,
                    '.' => MapTile::Floor,
                    'S' => {
                        if x <= MAX_MAP_SIZE as usize && y <= MAX_MAP_SIZE as usize {
                            spawns.push((x as u8, y as u8));
                        }
                        MapTile::Floor
                    }
                    _ => {
                        return Err(MapParseError::Bad {
                            line,
                            msg: format!("unknown tile character {c:?}"),
                        });
                    }
                };
                tiles.push(t);
            }
        }
        let height = rows.len();
        if width > MAX_MAP_SIZE as usize || height > MAX_MAP_SIZE as usize {
            return Err(MapParseError::Invalid(format!(
                "map {width}x{height} larger than {MAX_MAP_SIZE}"
            )));
        }
        let map = MapData {
            name,
            author,
            width: width as u8,
            height: height as u8,
            tiles,
            spawns,
        };
        map.validate().map_err(MapParseError::Invalid)?;
        Ok(map)
    }

    /// Structural checks (also applied to maps received inside a `MatchConfig`).
    pub fn validate(&self) -> Result<(), String> {
        let (w, h) = (self.width, self.height);
        if !(MIN_MAP_SIZE..=MAX_MAP_SIZE).contains(&w)
            || !(MIN_MAP_SIZE..=MAX_MAP_SIZE).contains(&h)
        {
            return Err(format!("size {w}x{h} must be between 7 and 63"));
        }
        if w % 2 == 0 || h % 2 == 0 {
            return Err(format!("size {w}x{h} must be odd"));
        }
        if self.tiles.len() != w as usize * h as usize {
            return Err("tile count does not match size".into());
        }
        for y in 0..h {
            for x in 0..w {
                let ring = x == 0 || y == 0 || x == w - 1 || y == h - 1;
                if ring && self.tile(x, y) != MapTile::Hard {
                    return Err(format!("outer ring must be hard blocks (at {x},{y})"));
                }
            }
        }
        if self.spawns.len() < 2 {
            return Err("at least 2 spawns required".into());
        }
        for (i, &(x, y)) in self.spawns.iter().enumerate() {
            if x >= w || y >= h || self.tile(x, y) != MapTile::Floor {
                return Err(format!("spawn {i} at {x},{y} is not a floor tile"));
            }
            if self.spawns[..i].contains(&(x, y)) {
                return Err(format!("duplicate spawn at {x},{y}"));
            }
        }
        Ok(())
    }

    pub fn tile(&self, x: u8, y: u8) -> MapTile {
        self.tiles[y as usize * self.width as usize + x as usize]
    }

    /// Serialize back to the text format (spawns as `S`).
    pub fn to_text(&self) -> String {
        let mut s = format!("name: {}\nauthor: {}\n---\n", self.name, self.author);
        for y in 0..self.height {
            for x in 0..self.width {
                let c = if self.spawns.contains(&(x, y)) {
                    'S'
                } else {
                    match self.tile(x, y) {
                        MapTile::Floor => '.',
                        MapTile::Hard => '#',
                        MapTile::Soft => '+',
                        MapTile::MaybeSoft => '?',
                    }
                };
                s.push(c);
            }
            s.push('\n');
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: &str = "name: Tiny\nauthor: me\n---\n#######\n#S.?.S#\n#.#?#.#\n#??+??#\n#.#?#.#\n#S.?.S#\n#######\n";

    #[test]
    fn parses_doc_example() {
        let m = MapData::parse(SMALL).unwrap();
        assert_eq!(m.name, "Tiny");
        assert_eq!(m.author, "me");
        assert_eq!((m.width, m.height), (7, 7));
        assert_eq!(m.spawns, vec![(1, 1), (5, 1), (1, 5), (5, 5)]);
        assert_eq!(m.tile(3, 3), MapTile::Soft);
        assert_eq!(m.tile(3, 1), MapTile::MaybeSoft);
        assert_eq!(m.tile(2, 2), MapTile::Hard);
        assert_eq!(MapData::parse(&m.to_text()).unwrap(), m);
    }

    #[test]
    fn crlf_and_trailing_blank_lines() {
        let t = SMALL.replace('\n', "\r\n") + "\r\n\r\n";
        assert!(MapData::parse(&t).is_ok());
    }

    #[test]
    fn errors() {
        assert_eq!(MapData::parse("name: x\n"), Err(MapParseError::NoSeparator));
        assert!(matches!(
            MapData::parse("name: x\n#####"),
            Err(MapParseError::Bad { line: 2, .. })
        ));
        let bad_char = SMALL.replace("#S.?.S#\n#.#", "#S.X.S#\n#.#");
        assert!(matches!(
            MapData::parse(&bad_char),
            Err(MapParseError::Bad { line: 5, .. })
        ));
        let ragged = SMALL.replace("#.#?#.#\n#??", "#.#?#.##\n#??");
        assert!(matches!(
            MapData::parse(&ragged),
            Err(MapParseError::Bad { .. })
        ));
        let open_ring = SMALL.replacen("#S.?.S#", ".S.?.S#", 1);
        assert!(matches!(
            MapData::parse(&open_ring),
            Err(MapParseError::Invalid(_))
        ));
        let one_spawn = SMALL.replace('S', ".").replacen("#.", "#S", 1);
        assert!(matches!(
            MapData::parse(&one_spawn),
            Err(MapParseError::Invalid(_))
        ));
        let even = "---\n########\n#S....S#\n#......#\n#......#\n#......#\n#......#\n########\n";
        assert!(matches!(
            MapData::parse(even),
            Err(MapParseError::Invalid(_))
        ));
        assert!(matches!(
            MapData::parse("garbage\n---\n"),
            Err(MapParseError::Bad { line: 1, .. })
        ));
        assert!(MapData::parse("---\n").is_err());
        assert!(MapData::parse("").is_err());
    }

    #[test]
    fn shipped_maps_parse() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/maps");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|e| e == "txt") {
                let text = std::fs::read_to_string(&p).unwrap();
                MapData::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                n += 1;
            }
        }
        assert!(n >= 3);
    }
}
