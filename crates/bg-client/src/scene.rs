//! Builds the ordered draw list for a world (ASSETS.md layer order). Pure: no GL.
//! Coordinates are logical map pixels; the renderer applies the `MapView` transform.

use crate::anim::{self, PlayerSprite};
use crate::effects::Effects;
use crate::geom::{self, interp_pos, sub_to_px};
use crate::layout::TILE_PX;
use crate::manifest::{Manifest, SheetDef};
use bg_sim::{BombMotion, LifeState, Player, PlayerId, Tile, World, to_tile};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sheet {
    Tiles,
    Bomb,
    Flames,
    Powerups,
    Ghost,
    /// Player skin tinted with a palette color.
    Player {
        skin: u16,
        color: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    pub sheet: Sheet,
    /// Source rect in the sheet (pixels).
    pub src: (u32, u32, u32, u32),
    /// Destination top-left and size in logical pixels.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub alpha: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DrawCmd {
    Sprite(Sprite),
    /// Ground shadow (ellipse) for airborne bombs.
    Shadow {
        x: f32,
        y: f32,
        r: f32,
    },
    NameTag {
        x: f32,
        y: f32,
        text: String,
        color: u8,
        local: bool,
        /// Drawn greyed out (the player's client is disconnected).
        dimmed: bool,
    },
}

/// Sprite alpha of players whose client is disconnected (`Player::connected == false`).
pub const DISCONNECTED_ALPHA: f32 = 0.4;
/// Tag shown on disconnected players (also when name tags are off).
pub const DISCONNECTED_TAG: &str = "disconnected";

/// Draw layers within a row (ASSETS.md). Floors are drawn for the whole map first so
/// the 8 px front faces of blocks are not covered by the next row's floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Floor,
    Flame,
    Powerup,
    Bomb,
    Block,
    Player,
}

pub struct SceneInput<'a> {
    /// Predicted world at tick L.
    pub world: &'a World,
    /// Predicted world at tick L-1.
    pub prev: Option<&'a World>,
    /// Latest confirmed world (deaths are only shown once confirmed).
    pub confirmed: Option<&'a World>,
    pub alpha: f32,
    pub fx: &'a Effects,
    pub manifest: &'a Manifest,
    /// Visual correction offset per slot (logical px), from `CorrectionSmoother`.
    pub offsets: &'a [(f32, f32)],
    pub name_tags: bool,
    pub local_slots: &'a [PlayerId],
}

impl SceneInput<'_> {
    /// Fractional render time in ticks.
    pub fn render_tick(&self) -> f32 {
        if self.prev.is_some() {
            self.world.tick as f32 - 1.0 + self.alpha.clamp(0.0, 1.0)
        } else {
            self.world.tick as f32
        }
    }
}

fn sprite(
    def: &SheetDef,
    sheet: Sheet,
    anim: &str,
    frame: u32,
    row: u32,
    x: f32,
    y: f32,
) -> Sprite {
    let src = def.cell_rect(anim, frame, row);
    let k = TILE_PX / def.cell[0].max(1) as f32;
    Sprite {
        sheet,
        src,
        x,
        y,
        w: src.2 as f32 * k,
        h: src.3 as f32 * k,
        alpha: 1.0,
    }
}

/// Player sprite top-left for a center position: 32x48, feet 12 px below the center.
pub fn player_origin(cx: f32, cy: f32) -> (f32, f32) {
    (cx - 16.0, cy - 36.0)
}

struct Item {
    row: i32,
    layer: Layer,
    order: i64,
    cmd: DrawCmd,
}

/// Build the full draw list in paint order.
pub fn build_scene(s: &SceneInput) -> Vec<DrawCmd> {
    let w = s.world;
    let m = s.manifest;
    let g = &w.grid;
    let tick = w.tick;
    let rt = s.render_tick();
    let rows = g.height as i32;
    let mut items: Vec<Item> = Vec::with_capacity(g.tiles.len() * 2 + 64);
    let mut overlay: Vec<DrawCmd> = Vec::new();
    let mut tags: Vec<DrawCmd> = Vec::new();
    let push = |items: &mut Vec<Item>, row: i32, layer: Layer, order: i64, cmd: DrawCmd| {
        items.push(Item {
            row: row.clamp(0, rows.max(1) - 1),
            layer,
            order,
            cmd,
        })
    };

    // Floors, flames, powerups, blocks.
    for y in 0..g.height {
        for x in 0..g.width {
            let i = g.idx(x, y);
            let (px, py) = (x as f32 * TILE_PX, y as f32 * TILE_PX);
            let ord = x as i64;
            let floor = if (x + y) % 2 == 0 {
                "floor"
            } else {
                "floor_alt"
            };
            let cmd = DrawCmd::Sprite(sprite(&m.tiles, Sheet::Tiles, floor, 0, 0, px, py));
            push(&mut items, y as i32, Layer::Floor, ord, cmd);
            let flame = g.flames.get(i).copied().unwrap_or(0);
            if flame > 0 {
                let shape = g.flame_shape.get(i).copied().unwrap_or_default();
                let name = anim::flame_anim(shape);
                let f = anim::flame_frame(m.flames.anim(name), flame, w.config.rules.flame_ticks);
                let cmd = DrawCmd::Sprite(sprite(&m.flames, Sheet::Flames, name, f, 0, px, py));
                push(&mut items, y as i32, Layer::Flame, ord, cmd);
            }
            match g.tiles.get(i).copied().unwrap_or_default() {
                Tile::Powerup(k) => {
                    let name = anim::powerup_anim(k);
                    let f = anim::powerup_frame(m.powerups.anim(name), tick);
                    let cmd =
                        DrawCmd::Sprite(sprite(&m.powerups, Sheet::Powerups, name, f, 0, px, py));
                    push(&mut items, y as i32, Layer::Powerup, ord, cmd);
                }
                Tile::Hard => {
                    let falling = s.fx.falling.iter().any(|b| (b.0, b.1) == (x, y));
                    if !falling {
                        let name = if s.fx.fallen.contains(&(x, y)) {
                            "sudden_death"
                        } else {
                            "hard"
                        };
                        let cmd =
                            DrawCmd::Sprite(sprite(&m.tiles, Sheet::Tiles, name, 0, 0, px, py));
                        push(&mut items, y as i32, Layer::Block, ord, cmd);
                    }
                }
                Tile::Soft => {
                    let cmd = DrawCmd::Sprite(sprite(&m.tiles, Sheet::Tiles, "soft", 0, 0, px, py));
                    push(&mut items, y as i32, Layer::Block, ord, cmd);
                }
                Tile::Floor => {}
            }
        }
    }

    // Breaking soft blocks (tile is already floor/powerup in the world).
    let brk = m.tiles.anim("soft_breaking");
    for &(x, y, t0) in &s.fx.breaking {
        if let Some(f) = anim::breaking_frame(brk, tick.saturating_sub(t0)) {
            let (px, py) = (x as f32 * TILE_PX, y as f32 * TILE_PX);
            let cmd = DrawCmd::Sprite(sprite(
                &m.tiles,
                Sheet::Tiles,
                "soft_breaking",
                f,
                0,
                px,
                py,
            ));
            push(&mut items, y as i32, Layer::Block, x as i64, cmd);
        }
    }

    // Falling sudden-death blocks.
    for &(x, y, t0) in &s.fx.falling {
        if let Some(h) = anim::fall_height(tick.saturating_sub(t0)) {
            let (px, py) = (x as f32 * TILE_PX, y as f32 * TILE_PX);
            overlay.push(DrawCmd::Shadow {
                x: px + 16.0,
                y: py + 16.0,
                r: 14.0 * (1.0 - h / 220.0),
            });
            let spr = sprite(&m.tiles, Sheet::Tiles, "sudden_death", 0, 0, px, py - h);
            overlay.push(DrawCmd::Sprite(spr));
        }
    }

    // Bombs.
    for b in &w.bombs {
        let prev = s.prev.and_then(|p| p.bombs.iter().find(|pb| pb.id == b.id));
        let name = anim::bomb_anim(b.kind);
        let f = anim::bomb_frame(m.bomb.anim(name), tick, b.explode_at);
        match b.motion {
            BombMotion::Carried { by } => {
                // Drawn above the carrier's head, in the carrier's row.
                if let Some(p) = w.player(by) {
                    let (cx, cy) = player_center(s, p);
                    let spr = sprite(&m.bomb, Sheet::Bomb, name, f, 0, cx - 16.0, cy - 56.0);
                    push(
                        &mut items,
                        to_tile(p.y),
                        Layer::Player,
                        by as i64 * 2 + 1 + 1000,
                        DrawCmd::Sprite(spr),
                    );
                }
            }
            BombMotion::Flying { .. } => {
                let ((bx, by), h) = geom::bomb_render_pos(b, prev, rt, s.alpha);
                // Thrown bombs may wrap around the map edges.
                let bx = bx.rem_euclid(g.width as f32 * TILE_PX);
                let by = by.rem_euclid(g.height as f32 * TILE_PX);
                overlay.push(DrawCmd::Shadow {
                    x: bx,
                    y: by + 10.0,
                    r: 9.0,
                });
                let spr = sprite(&m.bomb, Sheet::Bomb, name, f, 0, bx - 16.0, by - 16.0 - h);
                overlay.push(DrawCmd::Sprite(spr));
            }
            BombMotion::Still | BombMotion::Sliding { .. } => {
                let ((bx, by), _) = geom::bomb_render_pos(b, prev, rt, s.alpha);
                let spr = sprite(&m.bomb, Sheet::Bomb, name, f, 0, bx - 16.0, by - 16.0);
                push(
                    &mut items,
                    to_tile(b.y),
                    Layer::Bomb,
                    (bx * 4.0) as i64,
                    DrawCmd::Sprite(spr),
                );
            }
        }
    }

    // Players.
    let phase = &w.phase;
    for slot in 0..w.players.len() {
        let id = slot as PlayerId;
        let Some(pred) = w.player(id) else { continue };
        let conf = s.confirmed.and_then(|c| c.player(id));
        let fx = s.fx.fx(id);
        // Predicted death not yet confirmed: keep showing the confirmed (alive) player.
        let unconfirmed_death = !matches!(pred.life, LifeState::Alive)
            && conf.is_some_and(|c| matches!(c.life, LifeState::Alive));
        let (p, pos) = if unconfirmed_death {
            let c = conf.expect("checked");
            (c, (sub_to_px(c.x), sub_to_px(c.y)))
        } else {
            (pred, player_center(s, pred))
        };
        if let LifeState::Ghost { border_pos, .. } = p.life {
            // The sim keeps ghost x/y on the border ring; facing points inward.
            let (_, _, dir) = geom::border_pos_to_sub(g.width, g.height, border_pos);
            let prev_pos = s
                .prev
                .and_then(|pw| pw.player(id))
                .filter(|pp| matches!(pp.life, LifeState::Ghost { .. }))
                .map(|pp| (pp.x, pp.y));
            let (cx, cy) = interp_pos(prev_pos, (p.x, p.y), s.alpha);
            let a = m.ghost.anim("ride");
            let f = anim::loop_frame(a, tick, 4);
            let mut spr = sprite(
                &m.ghost,
                Sheet::Ghost,
                "ride",
                f,
                anim::dir_row(dir),
                cx - 16.0,
                cy - 24.0,
            );
            spr.alpha = if p.connected {
                0.85
            } else {
                DISCONNECTED_ALPHA
            };
            overlay.push(DrawCmd::Sprite(spr));
            if let Some(t) = name_tag(p, cx, cy - 26.0, s.local_slots, s.name_tags) {
                tags.push(t);
            }
            continue;
        }
        let anims = |n: &str| m.players.anim(n);
        let Some(PlayerSprite { anim, frame, row }) =
            anim::player_sprite(p, phase, tick, fx, &anims)
        else {
            continue;
        };
        let (cx, cy) = if anim == "die" {
            s.fx.death_pos
                .get(slot)
                .copied()
                .flatten()
                .map(|(x, y)| (sub_to_px(x), sub_to_px(y)))
                .unwrap_or(pos)
        } else {
            pos
        };
        let (ox, oy) = player_origin(cx, cy);
        let sheet = Sheet::Player {
            skin: p.setup.skin,
            color: p.setup.color,
        };
        let mut spr = sprite(&m.players, sheet, anim, frame, row, ox, oy);
        if matches!(p.life, LifeState::Alive) {
            spr.alpha = anim::curse_alpha(p, tick);
        }
        if !p.connected {
            spr.alpha = spr.alpha.min(DISCONNECTED_ALPHA);
        }
        let prow = (cy / TILE_PX).floor() as i32;
        push(
            &mut items,
            prow,
            Layer::Player,
            (cx * 4.0) as i64,
            DrawCmd::Sprite(spr),
        );
        if anim != "die"
            && let Some(t) = name_tag(p, cx, oy - 2.0, s.local_slots, s.name_tags)
        {
            tags.push(t);
        }
    }

    items.sort_by(|a, b| {
        let fa = a.layer == Layer::Floor;
        let fb = b.layer == Layer::Floor;
        // All floors first, then row by row.
        fb.cmp(&fa)
            .then(a.row.cmp(&b.row))
            .then(a.layer.cmp(&b.layer))
            .then(a.order.cmp(&b.order))
    });
    let mut out: Vec<DrawCmd> = items.into_iter().map(|i| i.cmd).collect();
    out.extend(overlay);
    out.extend(tags);
    out
}

/// Name tag of a player: its name if `name_tags` is on, plus a "disconnected" marker
/// (shown even with name tags off) while its client is disconnected.
fn name_tag(p: &Player, x: f32, y: f32, local: &[PlayerId], name_tags: bool) -> Option<DrawCmd> {
    let text = match (name_tags, p.connected) {
        (true, true) => p.setup.name.clone(),
        (true, false) => format!("{} ({DISCONNECTED_TAG})", p.setup.name),
        (false, false) => DISCONNECTED_TAG.to_string(),
        (false, true) => return None,
    };
    Some(DrawCmd::NameTag {
        x,
        y,
        text,
        color: p.setup.color,
        local: local.contains(&p.id),
        dimmed: !p.connected,
    })
}

/// Interpolated + smoothed player center (logical px).
fn player_center(s: &SceneInput, p: &Player) -> (f32, f32) {
    let prev = s
        .prev
        .and_then(|w| w.player(p.id))
        .filter(|pp| matches!(pp.life, LifeState::Alive) == matches!(p.life, LifeState::Alive))
        .map(|pp| (pp.x, pp.y));
    let (x, y) = interp_pos(prev, (p.x, p.y), s.alpha);
    let (dx, dy) = s.offsets.get(p.id as usize).copied().unwrap_or((0.0, 0.0));
    (x + dx, y + dy)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bg_sim::*;

    /// A real sim world (two players at tiles (1,1) and (3,3)) with a fixed
    /// pillar layout so tests do not depend on map generation.
    pub fn test_world(w: u8, h: u8) -> World {
        let setup = |id: u8| PlayerSetup {
            name: format!("P{id}"),
            skin: 0,
            color: id,
            team: None,
        };
        let config = MatchConfig {
            rules: Rules::default(),
            mode: Mode::FreeForAll,
            map: MapSpec::Generated {
                width: w,
                height: h,
            },
            seed: 1,
            slot_count: 4,
            players: vec![(0, setup(0)), (1, setup(1))],
        };
        let mut world = World::new(config).expect("valid config");
        for y in 0..h {
            for x in 0..w {
                let i = world.grid.idx(x, y);
                let hard =
                    x == 0 || y == 0 || x == w - 1 || y == h - 1 || (x % 2 == 0 && y % 2 == 0);
                world.grid.tiles[i] = if hard { Tile::Hard } else { Tile::Floor };
            }
        }
        world.tick = 100;
        world.phase = Phase::Playing;
        world.bombs.clear();
        for (id, (tx, ty)) in [(0usize, (1, 1)), (1, (3, 3))] {
            let p = world.players[id].as_mut().expect("player");
            p.x = tile_center(tx);
            p.y = tile_center(ty);
            p.life = LifeState::Alive;
            p.facing = Dir::Down;
            p.moving = false;
        }
        world
    }

    pub fn test_player(id: PlayerId, tx: i32, ty: i32) -> Player {
        let w = test_world(15, 13);
        let mut p = w.players[1].clone().expect("player");
        p.id = id;
        p.x = tile_center(tx);
        p.y = tile_center(ty);
        p
    }

    fn input<'a>(w: &'a World, fx: &'a Effects, m: &'a Manifest) -> SceneInput<'a> {
        SceneInput {
            world: w,
            prev: None,
            confirmed: None,
            alpha: 1.0,
            fx,
            manifest: m,
            offsets: &[],
            name_tags: true,
            local_slots: &[0],
        }
    }

    fn sprites(cmds: &[DrawCmd]) -> Vec<Sprite> {
        cmds.iter()
            .filter_map(|c| match c {
                DrawCmd::Sprite(s) => Some(*s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn floors_first_then_rows_top_to_bottom() {
        let mut w = test_world(15, 13);
        let m = Manifest::default();
        let fx = Effects::default();
        let i = w.grid.idx(3, 5);
        w.grid.tiles[i] = Tile::Soft;
        let i = w.grid.idx(5, 3);
        w.grid.flames[i] = 10;
        let cmds = build_scene(&input(&w, &fx, &m));
        let sp = sprites(&cmds);
        let n_tiles = 15 * 13;
        let floor_rects = [
            m.tiles.cell_rect("floor", 0, 0),
            m.tiles.cell_rect("floor_alt", 0, 0),
        ];
        assert!(sp[..n_tiles].iter().all(|s| floor_rects.contains(&s.src)));
        // After floors, y never decreases among in-map items (row order).
        let rest: Vec<&Sprite> = sp[n_tiles..]
            .iter()
            .filter(|s| !matches!(s.sheet, Sheet::Player { .. }))
            .collect();
        for pair in rest.windows(2) {
            assert!(
                pair[1].y >= pair[0].y - 0.01,
                "{:?} then {:?}",
                pair[0],
                pair[1]
            );
        }
        // Players come after blocks of their row.
        let p1 = sp
            .iter()
            .position(|s| matches!(s.sheet, Sheet::Player { color: 1, .. }))
            .unwrap();
        let block_row3 = sp
            .iter()
            .rposition(|s| {
                s.sheet == Sheet::Tiles
                    && s.y == 3.0 * 32.0
                    && s.src != floor_rects[0]
                    && s.src != floor_rects[1]
            })
            .unwrap();
        assert!(p1 > block_row3);
        let soft = sp
            .iter()
            .position(|s| s.src == m.tiles.cell_rect("soft", 0, 0))
            .unwrap();
        assert!(soft > p1, "row 5 block after row 3 player");
        // Name tags last.
        assert!(matches!(cmds.last(), Some(DrawCmd::NameTag { .. })));
        let tag_local = cmds
            .iter()
            .any(|c| matches!(c, DrawCmd::NameTag { local: true, text, .. } if text == "P0"));
        assert!(tag_local);
    }

    #[test]
    fn disconnected_players_are_dimmed_and_tagged() {
        let m = Manifest::default();
        let fx = Effects::default();
        let mut w = test_world(15, 13);
        w.players[1].as_mut().unwrap().connected = false;
        let cmds = build_scene(&input(&w, &fx, &m));
        let sp = sprites(&cmds);
        let p1 = sp
            .iter()
            .find(|s| matches!(s.sheet, Sheet::Player { color: 1, .. }))
            .unwrap();
        assert!(p1.alpha <= DISCONNECTED_ALPHA);
        let p0 = sp
            .iter()
            .find(|s| matches!(s.sheet, Sheet::Player { color: 0, .. }))
            .unwrap();
        assert!(p0.alpha > DISCONNECTED_ALPHA);
        let tag = |cmds: &[DrawCmd], name: &str| {
            cmds.iter().find_map(|c| match c {
                DrawCmd::NameTag { text, dimmed, .. } if text.starts_with(name) => {
                    Some((text.clone(), *dimmed))
                }
                DrawCmd::NameTag { text, dimmed, .. } if name.is_empty() => {
                    Some((text.clone(), *dimmed))
                }
                _ => None,
            })
        };
        assert_eq!(tag(&cmds, "P1"), Some(("P1 (disconnected)".into(), true)));
        assert_eq!(tag(&cmds, "P0"), Some(("P0".into(), false)));
        // Name tags off: only the disconnected marker remains.
        let mut si = input(&w, &fx, &m);
        si.name_tags = false;
        let cmds = build_scene(&si);
        let tags: Vec<_> = cmds
            .iter()
            .filter_map(|c| match c {
                DrawCmd::NameTag { text, dimmed, .. } => Some((text.clone(), *dimmed)),
                _ => None,
            })
            .collect();
        assert_eq!(tags, vec![(DISCONNECTED_TAG.to_string(), true)]);
        // Ghosts are dimmed too.
        let mut w2 = w.clone();
        let p = w2.players[1].as_mut().unwrap();
        p.life = LifeState::Ghost {
            border_pos: 0,
            cooldown: 0,
        };
        let sp = sprites(&build_scene(&input(&w2, &fx, &m)));
        let g = sp.iter().find(|s| s.sheet == Sheet::Ghost).unwrap();
        assert!(g.alpha <= DISCONNECTED_ALPHA);
    }

    #[test]
    fn interpolates_players_and_snaps_teleports() {
        let m = Manifest::default();
        let fx = Effects::default();
        let mut prev = test_world(15, 13);
        let mut cur = prev.clone();
        cur.tick = 101;
        cur.players[1].as_mut().unwrap().x += 64;
        let mut si = input(&cur, &fx, &m);
        si.prev = Some(&prev);
        si.alpha = 0.5;
        let sp = sprites(&build_scene(&si));
        let p = sp
            .iter()
            .find(|s| matches!(s.sheet, Sheet::Player { color: 1, .. }))
            .unwrap();
        let (ex, _) = player_origin(sub_to_px(tile_center(3) + 32), 0.0);
        assert!((p.x - ex).abs() < 0.01, "{} vs {ex}", p.x);
        prev.players[1].as_mut().unwrap().x = tile_center(9);
        let mut si = input(&cur, &fx, &m);
        si.prev = Some(&prev);
        si.alpha = 0.5;
        let sp = sprites(&build_scene(&si));
        let p = sp
            .iter()
            .find(|s| matches!(s.sheet, Sheet::Player { color: 1, .. }))
            .unwrap();
        let (ex, _) = player_origin(sub_to_px(tile_center(3) + 64), 0.0);
        assert!((p.x - ex).abs() < 0.01, "snapped");
    }

    #[test]
    fn unconfirmed_death_shows_confirmed_player() {
        let m = Manifest::default();
        let fx = Effects::default();
        let conf = test_world(15, 13);
        let mut pred = conf.clone();
        pred.players[1].as_mut().unwrap().life = LifeState::Dead;
        let mut si = input(&pred, &fx, &m);
        si.confirmed = Some(&conf);
        let sp = sprites(&build_scene(&si));
        assert!(
            sp.iter()
                .any(|s| matches!(s.sheet, Sheet::Player { color: 1, .. }))
        );
        si.confirmed = Some(&pred);
        let sp = sprites(&build_scene(&si));
        assert!(
            !sp.iter()
                .any(|s| matches!(s.sheet, Sheet::Player { color: 1, .. }))
        );
    }

    #[test]
    fn ghosts_and_flying_bombs_overlay() {
        let m = Manifest::default();
        let fx = Effects::default();
        let mut w = test_world(15, 13);
        {
            let p = w.players[1].as_mut().unwrap();
            p.life = LifeState::Ghost {
                border_pos: 0,
                cooldown: 0,
            };
            p.x = SUB / 2;
            p.y = SUB / 2;
        }
        w.bombs.push(Bomb {
            id: 5,
            owner: 0,
            kind: BombKind::Normal,
            power: 2,
            x: tile_center(2),
            y: tile_center(1),
            explode_at: 500,
            motion: BombMotion::Flying {
                dir: Dir::Right,
                from_x: tile_center(1),
                from_y: tile_center(1),
                to_x: tile_center(4),
                to_y: tile_center(1),
                start_tick: 90,
                land_tick: 110,
            },
            passable_for: vec![],
            from_ghost: false,
            kicked_by: None,
        });
        let cmds = build_scene(&input(&w, &fx, &m));
        let sp = sprites(&cmds);
        let n = sp.len();
        let ghost = sp.iter().position(|s| s.sheet == Sheet::Ghost).unwrap();
        let bomb = sp.iter().position(|s| s.sheet == Sheet::Bomb).unwrap();
        assert!(ghost > n - 4 && bomb > n - 4, "overlays drawn last");
        let b = sp[bomb];
        // Halfway through the flight: x at tile 2.5 center, raised by the arc peak.
        assert!((b.x + 16.0 - (16.0 + 1.5 * 32.0 + 32.0)).abs() < 0.01);
        assert!(b.y < 32.0 - geom::ARC_HEIGHT_PX + 1.0);
        assert!(cmds.iter().any(|c| matches!(c, DrawCmd::Shadow { .. })));
        let g = sp[ghost];
        assert_eq!((g.x, g.y), (0.0, -8.0));
    }

    #[test]
    fn falling_block_hides_landed_tile() {
        let m = Manifest::default();
        let mut fx = Effects::default();
        let mut w = test_world(15, 13);
        let i = w.grid.idx(3, 3);
        w.grid.tiles[i] = Tile::Hard;
        fx.on_event(95, &Event::BlockFell { x: 3, y: 3 }, false, &|_| None);
        let sp = sprites(&build_scene(&input(&w, &fx, &m)));
        let sd = m.tiles.cell_rect("sudden_death", 0, 0);
        let drawn: Vec<_> = sp.iter().filter(|s| s.src == sd).collect();
        assert_eq!(drawn.len(), 1);
        assert!(drawn[0].y < 3.0 * 32.0, "still in the air");
        fx.prune(200);
        w.tick = 200;
        let sp = sprites(&build_scene(&input(&w, &fx, &m)));
        let drawn: Vec<_> = sp.iter().filter(|s| s.src == sd).collect();
        assert_eq!(drawn.len(), 1);
        assert_eq!(
            drawn[0].y,
            3.0 * 32.0,
            "landed, drawn as sudden-death block"
        );
    }
}
