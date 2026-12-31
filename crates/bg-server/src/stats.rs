//! Persistent scoreboard keyed by player name (`stats.json`).

use bg_proto::ScoreEntry;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Stats {
    path: Option<PathBuf>,
    /// Keyed by lowercase name so "Bob" and "bob" share a record.
    entries: BTreeMap<String, ScoreEntry>,
}

/// One human player's result in a finished match.
pub struct MatchLine {
    pub name: String,
    pub won_match: bool,
    pub round_wins: u32,
    pub kills: u32,
    pub deaths: u32,
    pub suicides: u32,
}

impl Stats {
    /// Load from `path` if it exists. A corrupt file is logged and replaced on next save.
    pub fn load(path: Option<PathBuf>) -> Stats {
        let mut entries = BTreeMap::new();
        if let Some(p) = &path {
            match std::fs::read(p) {
                Ok(bytes) => match serde_json::from_slice::<Vec<ScoreEntry>>(&bytes) {
                    Ok(list) => {
                        for e in list {
                            entries.insert(e.name.to_lowercase(), e);
                        }
                    }
                    Err(e) => log::warn!("ignoring unreadable stats file {}: {e}", p.display()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("cannot read stats file {}: {e}", p.display()),
            }
        }
        Stats { path, entries }
    }

    pub fn record_match(&mut self, lines: &[MatchLine]) {
        for l in lines {
            let e = self
                .entries
                .entry(l.name.to_lowercase())
                .or_insert_with(|| ScoreEntry {
                    name: l.name.clone(),
                    ..Default::default()
                });
            e.name = l.name.clone();
            e.matches += 1;
            e.match_wins += l.won_match as u32;
            e.round_wins += l.round_wins;
            e.kills += l.kills;
            e.deaths += l.deaths;
            e.suicides += l.suicides;
        }
        if let Some(p) = &self.path
            && let Err(e) = write_atomic(p, &self.sorted())
        {
            log::error!("failed to write stats {}: {e}", p.display());
        }
    }

    /// Best first: match wins, then round wins, then kills, then name.
    pub fn sorted(&self) -> Vec<ScoreEntry> {
        let mut v: Vec<ScoreEntry> = self.entries.values().cloned().collect();
        v.sort_by(|a, b| {
            (b.match_wins, b.round_wins, b.kills)
                .cmp(&(a.match_wins, a.round_wins, a.kills))
                .then_with(|| a.name.cmp(&b.name))
        });
        v
    }
}

/// Write JSON to `path.tmp`, fsync, then rename over `path`.
fn write_atomic(path: &Path, list: &[ScoreEntry]) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(list).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_file() {
        let dir = std::env::temp_dir().join(format!("bgstats{}", crate::util::random_u64()));
        let path = dir.join("stats.json");
        let mut s = Stats::load(Some(path.clone()));
        let line = |name: &str, won| MatchLine {
            name: name.into(),
            won_match: won,
            round_wins: 2,
            kills: 3,
            deaths: 1,
            suicides: 0,
        };
        s.record_match(&[line("Bob", true), line("eve", false)]);
        s.record_match(&[line("bob", false)]);
        let s2 = Stats::load(Some(path.clone()));
        let v = s2.sorted();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "bob");
        assert_eq!(v[0].matches, 2);
        assert_eq!(v[0].match_wins, 1);
        assert_eq!(v[0].kills, 6);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
