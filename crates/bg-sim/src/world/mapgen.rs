//! Map generation and spawn placement.

use crate::map::MapTile;
use crate::*;

pub(super) fn empty_grid(width: u8, height: u8) -> Grid {
    let n = width as usize * height as usize;
    Grid {
        width,
        height,
        tiles: vec![Tile::Floor; n],
        flames: vec![0; n],
        flame_shape: vec![FlameShape::None; n],
        flame_owner: vec![None; n],
    }
}

/// Map size for `MapSpec::Auto`: first table row whose max_players >= `players`.
pub(super) fn auto_size(rules: &Rules, players: usize) -> (u8, u8) {
    rules
        .map_size_table
        .iter()
        .find(|r| r.0 as usize >= players)
        .or(rules.map_size_table.last())
        .map(|r| (r.1, r.2))
        .unwrap_or((15, 13))
}

/// Build the grid for a new round and return one spawn tile per player
/// (`n` entries, already shuffled for assignment in ascending player order).
pub(super) fn generate(rng: &mut Rng, config: &MatchConfig, n: usize) -> (Grid, Vec<(u8, u8)>) {
    let rules = &config.rules;
    let (w, h, mut base, mut seq) = match &config.map {
        MapSpec::Auto => {
            let (w, h) = auto_size(rules, n);
            classic_layout(w, h, n)
        }
        MapSpec::Generated { width, height } => classic_layout(*width, *height, n),
        MapSpec::Fixed(m) => {
            let mut seq = m.spawns.clone();
            let cands: Vec<(u8, u8)> = (0..m.height)
                .flat_map(|y| (0..m.width).map(move |x| (x, y)))
                .filter(|&(x, y)| m.tile(x, y) == MapTile::Floor)
                .collect();
            farthest_points(&mut seq, &cands, n);
            (m.width, m.height, m.tiles.clone(), seq)
        }
    };
    if seq.is_empty() {
        seq.push((1, 1));
    }
    let len = seq.len();
    let mut used: Vec<(u8, u8)> = (0..n).map(|i| seq[i % len]).collect();

    // Keep spawns and their neighbours free of random soft blocks.
    let idx = |x: u8, y: u8| y as usize * w as usize + x as usize;
    let fixed = matches!(config.map, MapSpec::Fixed(_));
    let (cx, cy) = (w / 2, h / 2);
    for &(x, y) in &used {
        base[idx(x, y)] = MapTile::Floor;
        let toward_x = if x <= cx { x + 1 } else { x - 1 };
        let toward_y = if y <= cy { y + 1 } else { y - 1 };
        let mut near = vec![(toward_x, y), (x, toward_y)];
        if fixed {
            near = vec![(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)];
        }
        for (nx, ny) in near {
            if base[idx(nx, ny)] == MapTile::MaybeSoft {
                base[idx(nx, ny)] = MapTile::Floor;
            }
        }
    }

    let mut grid = empty_grid(w, h);
    for (i, t) in base.iter().enumerate() {
        grid.tiles[i] = match t {
            MapTile::Floor => Tile::Floor,
            MapTile::Hard => Tile::Hard,
            MapTile::Soft => Tile::Soft,
            MapTile::MaybeSoft => {
                if rng.chance(rules.soft_block_density) {
                    Tile::Soft
                } else {
                    Tile::Floor
                }
            }
        };
    }
    for &(x, y) in &used {
        grid.tiles[idx(x, y)] = Tile::Floor;
    }

    // Rotate spawn assignment between rounds.
    for i in (1..used.len()).rev() {
        let j = rng.below(i as u32 + 1) as usize;
        used.swap(i, j);
    }
    (grid, used)
}

/// Classic layout: hard ring, hard pillars on even/even tiles, everything else
/// maybe-soft. Spawns: opposite corners first, then farthest-point spread over
/// odd/odd junction tiles.
fn classic_layout(w: u8, h: u8, n: usize) -> (u8, u8, Vec<MapTile>, Vec<(u8, u8)>) {
    let mut tiles = Vec::with_capacity(w as usize * h as usize);
    for y in 0..h {
        for x in 0..w {
            let ring = x == 0 || y == 0 || x == w - 1 || y == h - 1;
            tiles.push(if ring || (x % 2 == 0 && y % 2 == 0) {
                MapTile::Hard
            } else {
                MapTile::MaybeSoft
            });
        }
    }
    let (r, b) = (w - 2, h - 2);
    let mut seq = Vec::new();
    for c in [(1, 1), (r, b), (r, 1), (1, b)] {
        if !seq.contains(&c) && seq.len() < n.max(2) {
            seq.push(c);
        }
    }
    let cands: Vec<(u8, u8)> = (0..h)
        .filter(|y| y % 2 == 1)
        .flat_map(|y| (0..w).filter(|x| x % 2 == 1).map(move |x| (x, y)))
        .collect();
    farthest_points(&mut seq, &cands, n);
    (w, h, tiles, seq)
}

/// Extend `seq` up to `n` points by repeatedly choosing the candidate with the largest
/// Manhattan distance to the nearest chosen point (ties: first in row-major order).
fn farthest_points(seq: &mut Vec<(u8, u8)>, cands: &[(u8, u8)], n: usize) {
    let dist = |a: (u8, u8), b: (u8, u8)| a.0.abs_diff(b.0) as u32 + a.1.abs_diff(b.1) as u32;
    let mut best: Vec<u32> = cands
        .iter()
        .map(|&c| seq.iter().map(|&s| dist(c, s)).min().unwrap_or(u32::MAX))
        .collect();
    while seq.len() < n {
        let mut pick: Option<usize> = None;
        for (i, &d) in best.iter().enumerate() {
            if d > 0 && pick.is_none_or(|p| d > best[p]) {
                pick = Some(i);
            }
        }
        let Some(i) = pick else { break };
        let c = cands[i];
        seq.push(c);
        for (j, &cj) in cands.iter().enumerate() {
            best[j] = best[j].min(dist(cj, c));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn farthest_points_spread_and_unique() {
        let (_, _, _, seq) = classic_layout(35, 27, 32);
        assert_eq!(seq.len(), 32);
        for (i, a) in seq.iter().enumerate() {
            assert!(a.0 % 2 == 1 && a.1 % 2 == 1);
            assert!(!seq[..i].contains(a), "duplicate spawn");
        }
        assert_eq!(&seq[..4], &[(1, 1), (33, 25), (33, 1), (1, 25)]);
    }

    #[test]
    fn auto_size_table() {
        let r = Rules::default();
        assert_eq!(auto_size(&r, 2), (15, 13));
        assert_eq!(auto_size(&r, 4), (15, 13));
        assert_eq!(auto_size(&r, 5), (19, 15));
        assert_eq!(auto_size(&r, 20), (31, 23));
        assert_eq!(auto_size(&r, 32), (35, 27));
        assert_eq!(auto_size(&r, 99), (35, 27));
    }
}
