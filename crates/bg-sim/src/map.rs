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

impl MapData {
    pub fn parse(text: &str) -> Result<MapData, MapParseError> {
        let _ = text;
        todo!("bg-sim agent: implement map parser per module docs")
    }
}
