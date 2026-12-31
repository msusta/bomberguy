//! Per-decision view of the world: tile grid helpers, walkability and enemy positions.

use bg_sim::{Dir, LifeState, Mode, Player, PlayerId, PowerupKind, SUB, Tile, World, to_tile};

pub(crate) const DIRS: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

pub(crate) fn delta(d: Dir) -> (i32, i32) {
    match d {
        Dir::Up => (0, -1),
        Dir::Down => (0, 1),
        Dir::Left => (-1, 0),
        Dir::Right => (1, 0),
    }
}

pub(crate) fn bit(d: Dir) -> u8 {
    use bg_sim::Input;
    match d {
        Dir::Up => Input::UP,
        Dir::Down => Input::DOWN,
        Dir::Left => Input::LEFT,
        Dir::Right => Input::RIGHT,
    }
}

pub(crate) fn opposite(d: Dir) -> Dir {
    match d {
        Dir::Up => Dir::Down,
        Dir::Down => Dir::Up,
        Dir::Left => Dir::Right,
        Dir::Right => Dir::Left,
    }
}

pub(crate) struct Enemy {
    pub can_bomb: bool,
    pub fire: i32,
    pub x: i32,
    pub y: i32,
    pub tile: usize,
    pub speed: i32,
}

pub(crate) struct Ctx<'a> {
    pub w: &'a World,
    pub me: PlayerId,
    pub width: i32,
    pub height: i32,
    pub tiles: &'a [Tile],
    /// Ground bomb (still or sliding) on tile.
    pub bomb_on: Vec<bool>,
    /// Walkable for me right now (floor/powerup, no bomb I can't pass).
    pub walk: Vec<bool>,
    /// `walk` minus skull powerups.
    pub walk_no_skull: Vec<bool>,
    /// A living player's center is on this tile.
    pub player_on: Vec<bool>,
    pub enemy_on: Vec<bool>,
    pub enemies: Vec<Enemy>,
    /// Tiles an enemy could hit by dropping a bomb where it stands right now.
    pub threat: Vec<bool>,
    /// Tiles a hostile ghost about to throw could land a bomb on (only ghosts that are
    /// allowed to throw: own bomb not out, `max_ghost_bombs` not reached).
    pub ghost_risk: Vec<bool>,
}

impl<'a> Ctx<'a> {
    /// `keep_away`: tiles touching cursed enemies are not walkable (skull curses
    /// spread on contact and Swap teleports).
    pub(crate) fn new(w: &'a World, me: PlayerId, keep_away: bool) -> Ctx<'a> {
        let width = w.grid.width as i32;
        let height = w.grid.height as i32;
        let n = (width * height) as usize;
        let tiles = &w.grid.tiles[..n.min(w.grid.tiles.len())];
        let mut c = Ctx {
            w,
            me,
            width,
            height,
            tiles,
            bomb_on: vec![false; tiles.len()],
            walk: vec![false; tiles.len()],
            walk_no_skull: Vec::new(),
            player_on: vec![false; tiles.len()],
            enemy_on: vec![false; tiles.len()],
            enemies: Vec::new(),
            threat: vec![false; tiles.len()],
            ghost_risk: vec![false; tiles.len()],
        };
        let mut blocking = vec![false; tiles.len()];
        for b in w.bombs.iter().filter(|b| b.on_ground()) {
            let i = c.idx_of_pos(b.x, b.y);
            if i != usize::MAX {
                c.bomb_on[i] = true;
                if !b.passable_for.contains(&me) {
                    blocking[i] = true;
                }
            }
        }
        for (i, t) in tiles.iter().enumerate() {
            c.walk[i] = matches!(t, Tile::Floor | Tile::Powerup(_)) && !blocking[i];
        }
        let rules = &w.config.rules;
        for p in w.players.iter().flatten().filter(|p| p.is_alive()) {
            let i = c.idx_of_pos(p.x, p.y);
            if i == usize::MAX {
                continue;
            }
            c.player_on[i] = true;
            if p.id != me && !c.ally(p) {
                c.enemy_on[i] = true;
                let can_bomb = p.bombs_active < p.bomb_cap && p.carrying.is_none();
                if can_bomb {
                    c.mark_threat(i, p.fire as i32);
                }
                if keep_away && p.curse.is_some() {
                    c.walk[i] = false;
                    for d in DIRS {
                        if let Some(n) = c.neighbor(i, d) {
                            c.walk[n] = false;
                        }
                    }
                }
                c.enemies.push(Enemy {
                    can_bomb,
                    fire: p.fire as i32,
                    x: p.x,
                    y: p.y,
                    tile: i,
                    speed: p.effective_speed(rules).max(1),
                });
            }
        }
        let ghost_bombs: Vec<PlayerId> = w
            .bombs
            .iter()
            .filter(|b| b.from_ghost)
            .map(|b| b.owner)
            .collect();
        let ghost_slots = ghost_bombs.len() < rules.max_ghost_bombs as usize;
        for p in w.players.iter().flatten() {
            if let LifeState::Ghost { cooldown, .. } = p.life
                && p.id != me
                && !c.ally(p)
                && cooldown <= 45
                && ghost_slots
                && !ghost_bombs.contains(&p.id)
            {
                c.mark_ghost_risk(to_tile(p.x), to_tile(p.y));
            }
        }
        c.walk_no_skull = c.walk.clone();
        for (i, t) in tiles.iter().enumerate() {
            if *t == Tile::Powerup(PowerupKind::Skull) {
                c.walk_no_skull[i] = false;
            }
        }
        c
    }

    /// Same team as me (Teams mode).
    pub(crate) fn ally(&self, p: &Player) -> bool {
        if !matches!(self.w.config.mode, Mode::Teams { .. }) {
            return false;
        }
        let mine = self.w.player(self.me).and_then(|m| m.setup.team);
        mine.is_some() && mine == p.setup.team
    }

    pub(crate) fn in_bounds(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.width && y < self.height
    }
    pub(crate) fn idx(&self, x: i32, y: i32) -> usize {
        (y * self.width + x) as usize
    }
    pub(crate) fn xy(&self, i: usize) -> (i32, i32) {
        let i = i as i32;
        (i % self.width, i / self.width)
    }
    /// Tile index of a sub-unit position, `usize::MAX` if outside the grid.
    pub(crate) fn idx_of_pos(&self, x: i32, y: i32) -> usize {
        let (tx, ty) = (to_tile(x), to_tile(y));
        if self.in_bounds(tx, ty) && self.idx(tx, ty) < self.tiles.len() {
            self.idx(tx, ty)
        } else {
            usize::MAX
        }
    }
    pub(crate) fn neighbor(&self, i: usize, d: Dir) -> Option<usize> {
        let (x, y) = self.xy(i);
        let (dx, dy) = delta(d);
        let (nx, ny) = (x + dx, y + dy);
        self.in_bounds(nx, ny).then(|| self.idx(nx, ny))
    }
    pub(crate) fn is_skull(&self, i: usize) -> bool {
        self.tiles[i] == Tile::Powerup(PowerupKind::Skull)
    }
    /// Number of walkable neighbours (dead-end detection).
    pub(crate) fn exits(&self, i: usize) -> u32 {
        DIRS.iter()
            .filter(|&&d| self.neighbor(i, d).is_some_and(|n| self.walk[n]))
            .count() as u32
    }
    pub(crate) fn center(&self, i: usize) -> (i32, i32) {
        let (x, y) = self.xy(i);
        (x * SUB + SUB / 2, y * SUB + SUB / 2)
    }
    /// Ghost on the border at tile `(gx, gy)`: it throws 1..=3 tiles inward and can
    /// slide a few tiles along the border first.
    fn mark_ghost_risk(&mut self, gx: i32, gy: i32) {
        let (w, h) = (self.width, self.height);
        let mut mark = |x: i32, y: i32| {
            if x > 0 && y > 0 && x < w - 1 && y < h - 1 {
                let i = (y * w + x) as usize;
                if i < self.ghost_risk.len() {
                    self.ghost_risk[i] = true;
                }
            }
        };
        for along in -2..=2 {
            for depth in 1..=3 {
                if gy == 0 {
                    mark(gx + along, depth);
                }
                if gy == h - 1 {
                    mark(gx + along, h - 1 - depth);
                }
                if gx == 0 {
                    mark(depth, gy + along);
                }
                if gx == w - 1 {
                    mark(w - 1 - depth, gy + along);
                }
            }
        }
    }

    fn mark_threat(&mut self, center: usize, power: i32) {
        self.threat[center] = true;
        let (cx, cy) = self.xy(center);
        for d in DIRS {
            let (dx, dy) = delta(d);
            for k in 1..=power {
                let (x, y) = (cx + dx * k, cy + dy * k);
                if !self.in_bounds(x, y) {
                    break;
                }
                let i = self.idx(x, y);
                if !matches!(self.tiles[i], Tile::Floor | Tile::Powerup(_)) || self.bomb_on[i] {
                    break;
                }
                self.threat[i] = true;
            }
        }
    }
}
