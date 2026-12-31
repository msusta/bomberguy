//! Thin macroquad rendering layer: textures (loaded or placeholder), scene drawing, text.

use crate::layout::MapView;
use crate::manifest::{Manifest, SheetDef};
use crate::palette::{color_rgb, tint_rgba};
use crate::pixmap::Pixmap;
use crate::placeholder::{SheetKind, gen_sheet};
use crate::scene::{DrawCmd, Sheet};
use macroquad::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Gfx {
    pub manifest: Manifest,
    root: PathBuf,
    textures: HashMap<Sheet, Texture2D>,
    player_base: HashMap<u16, Pixmap>,
    pub font: Option<Font>,
}

pub fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], 255)
}

fn texture(p: &Pixmap) -> Texture2D {
    let t = Texture2D::from_rgba8(p.width as u16, p.height as u16, &p.data);
    t.set_filter(FilterMode::Nearest);
    t
}

/// Load a sheet file, or generate the placeholder if missing/broken/too small.
fn load_sheet(root: &Path, rel: &str, def: &SheetDef, m: &Manifest, kind: SheetKind) -> Pixmap {
    let path = root.join(rel);
    match std::fs::read(&path) {
        Ok(bytes) => match Pixmap::decode(&bytes) {
            Ok(p) => {
                let (w, h) = def.image_size();
                if p.width >= w && p.height >= h {
                    return p;
                }
                log::warn!(
                    "{}: {}x{} is smaller than the manifest layout {w}x{h}; using placeholder",
                    path.display(),
                    p.width,
                    p.height
                );
            }
            Err(e) => log::warn!("{}: {e}; using placeholder", path.display()),
        },
        Err(_) => log::info!("{} missing; using placeholder", path.display()),
    }
    gen_sheet(m, kind)
}

impl Gfx {
    pub fn new(manifest: Manifest, root: &Path) -> Gfx {
        let font = std::fs::read(root.join(&manifest.font)).ok().and_then(|b| {
            match load_ttf_font_from_bytes(&b) {
                Ok(f) => Some(f),
                Err(e) => {
                    log::warn!("font: {e}; using default font");
                    None
                }
            }
        });
        let mut g = Gfx {
            manifest,
            root: root.to_path_buf(),
            textures: HashMap::new(),
            player_base: HashMap::new(),
            font,
        };
        let m = &g.manifest;
        let sheets = [
            (Sheet::Tiles, &m.tiles, SheetKind::Tiles),
            (Sheet::Bomb, &m.bomb, SheetKind::Bomb),
            (Sheet::Flames, &m.flames, SheetKind::Flames),
            (Sheet::Powerups, &m.powerups, SheetKind::Powerups),
            (Sheet::Ghost, &m.ghost, SheetKind::Ghost),
        ];
        let loaded: Vec<(Sheet, Texture2D)> = sheets
            .iter()
            .map(|(s, def, kind)| (*s, texture(&load_sheet(root, &def.file, def, m, *kind))))
            .collect();
        g.textures.extend(loaded);
        g
    }

    fn tex(&mut self, sheet: Sheet) -> &Texture2D {
        if !self.textures.contains_key(&sheet) {
            let t = match sheet {
                Sheet::Player { skin, color } => {
                    let skin = skin % self.manifest.skins.len().max(1) as u16;
                    let base = self.player_base.entry(skin).or_insert_with(|| {
                        let m = &self.manifest;
                        load_sheet(
                            &self.root,
                            &m.skin_file(skin),
                            &m.players,
                            m,
                            SheetKind::Player(skin),
                        )
                    });
                    let mut p = base.clone();
                    tint_rgba(&mut p.data, color_rgb(color));
                    texture(&p)
                }
                _ => texture(&Pixmap::new(1, 1)),
            };
            self.textures.insert(sheet, t);
        }
        &self.textures[&sheet]
    }

    /// Draw a scene draw list through the map view, offset by `shake` screen pixels.
    pub fn draw_scene(&mut self, cmds: &[DrawCmd], view: &MapView, shake: (f32, f32), ui: f32) {
        let s = view.scale;
        let tx = |x: f32| (view.origin_x + x * s + shake.0).round();
        let ty = |y: f32| (view.origin_y + y * s + shake.1).round();
        for c in cmds {
            match c {
                DrawCmd::Sprite(sp) => {
                    let x = tx(sp.x);
                    let y = ty(sp.y);
                    let w = tx(sp.x + sp.w) - x;
                    let h = ty(sp.y + sp.h) - y;
                    let (sx, sy, sw, sh) = sp.src;
                    let tex = self.tex(sp.sheet);
                    draw_texture_ex(
                        tex,
                        x,
                        y,
                        Color::new(1.0, 1.0, 1.0, sp.alpha),
                        DrawTextureParams {
                            dest_size: Some(vec2(w, h)),
                            source: Some(Rect::new(sx as f32, sy as f32, sw as f32, sh as f32)),
                            ..Default::default()
                        },
                    );
                }
                DrawCmd::Shadow { x, y, r } => {
                    let r = r.max(1.0) * s;
                    draw_ellipse(
                        tx(*x),
                        ty(*y),
                        r,
                        r * 0.4,
                        0.0,
                        Color::new(0.0, 0.0, 0.0, 0.35),
                    );
                }
                DrawCmd::NameTag {
                    x,
                    y,
                    text,
                    color,
                    local,
                    dimmed,
                } => {
                    let size = (11.0 * ui).max(9.0);
                    let d = self.measure(text, size);
                    let px = tx(*x) - d.0 / 2.0;
                    let py = ty(*y) - 2.0;
                    draw_rectangle(
                        px - 3.0,
                        py - d.1 - 2.0,
                        d.0 + 6.0,
                        d.1 + 5.0,
                        Color::new(0.0, 0.0, 0.0, 0.55),
                    );
                    if *local {
                        draw_rectangle_lines(
                            px - 3.0,
                            py - d.1 - 2.0,
                            d.0 + 6.0,
                            d.1 + 5.0,
                            1.0,
                            rgb(color_rgb(*color)),
                        );
                    }
                    let fg = if *dimmed {
                        Color::new(0.65, 0.65, 0.65, 0.9)
                    } else {
                        WHITE
                    };
                    self.text(text, px, py, size, fg);
                }
            }
        }
    }

    pub fn text(&self, s: &str, x: f32, y: f32, size: f32, color: Color) {
        let size = size.max(6.0);
        draw_text_ex(
            s,
            x,
            y,
            TextParams {
                font: self.font.as_ref(),
                font_size: size.round() as u16,
                color,
                ..Default::default()
            },
        );
    }

    /// (width, height) of a text line.
    pub fn measure(&self, s: &str, size: f32) -> (f32, f32) {
        let d = measure_text(s, self.font.as_ref(), size.max(6.0).round() as u16, 1.0);
        (d.width, d.offset_y)
    }

    pub fn text_centered(&self, s: &str, cx: f32, y: f32, size: f32, color: Color) {
        let (w, _) = self.measure(s, size);
        self.text(s, (cx - w / 2.0).round(), y, size, color);
    }

    /// Small player icon (head in player color) for HUD/lobby lists.
    pub fn player_icon(&mut self, skin: u16, color: u8, x: f32, y: f32, size: f32, alpha: f32) {
        let def = self.manifest.players.clone();
        let (sx, sy, sw, _) = def.cell_rect("idle", 0, 0);
        // Upper 2/3 of the idle-down cell (head and body).
        let sh = (def.cell[1] as f32 * 0.62) as u32;
        let tex = self.tex(Sheet::Player { skin, color });
        draw_texture_ex(
            tex,
            x,
            y,
            Color::new(1.0, 1.0, 1.0, alpha),
            DrawTextureParams {
                dest_size: Some(vec2(size, size * sh as f32 / sw as f32)),
                source: Some(Rect::new(sx as f32, sy as f32, sw as f32, sh as f32)),
                ..Default::default()
            },
        );
    }

    pub fn ghost_icon(&mut self, x: f32, y: f32, size: f32) {
        let (sx, sy, sw, sh) = self.manifest.ghost.cell_rect("ride", 0, 0);
        let tex = self.tex(Sheet::Ghost);
        draw_texture_ex(
            tex,
            x,
            y,
            WHITE,
            DrawTextureParams {
                dest_size: Some(vec2(size, size)),
                source: Some(Rect::new(sx as f32, sy as f32, sw as f32, sh as f32)),
                ..Default::default()
            },
        );
    }
}
