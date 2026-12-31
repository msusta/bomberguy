//! Procedurally generated placeholder art and sounds, laid out exactly as the manifest
//! describes, so a missing file never breaks the game and artists see the expected layout.

use crate::manifest::{FLAME_ANIMS, MUSIC_SLOTS, Manifest, POWERUP_ANIMS, SFX_SLOTS, SheetDef};
use crate::pixmap::{Pixmap, Rgba, rgba, shade};
use std::path::Path;

/// Magenta key color for tintable player pixels.
pub const KEY: Rgba = [255, 0, 255, 255];
const OUTLINE: Rgba = [20, 20, 28, 255];

/// Cell-local painter: maps a 32-wide design grid to the real cell size.
struct Cell<'a> {
    p: &'a mut Pixmap,
    ox: f32,
    oy: f32,
    s: f32,
}

impl Cell<'_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
        let s = self.s;
        let x0 = (self.ox + x * s).round() as i32;
        let y0 = (self.oy + y * s).round() as i32;
        let x1 = (self.ox + (x + w) * s).round() as i32;
        let y1 = (self.oy + (y + h) * s).round() as i32;
        self.p.fill_rect(x0, y0, x1 - x0, y1 - y0, c);
    }
    fn circle(&mut self, x: f32, y: f32, r: f32, c: Rgba) {
        self.p
            .fill_circle(self.ox + x * self.s, self.oy + y * self.s, r * self.s, c);
    }
    fn ellipse(&mut self, x: f32, y: f32, rx: f32, ry: f32, c: Rgba) {
        self.p.fill_ellipse(
            self.ox + x * self.s,
            self.oy + y * self.s,
            rx * self.s,
            ry * self.s,
            c,
        );
    }
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba) {
        let (ox, oy, s) = (self.ox, self.oy, self.s);
        self.p
            .line(ox + x0 * s, oy + y0 * s, ox + x1 * s, oy + y1 * s, c);
    }
    fn text(&mut self, x: f32, y: f32, px: f32, t: &str, c: Rgba) {
        let scale = (px * self.s).round().max(1.0) as i32;
        self.p.text(
            (self.ox + x * self.s).round() as i32,
            (self.oy + y * self.s).round() as i32,
            scale,
            t,
            c,
        );
    }
}

fn sheet_canvas(def: &SheetDef) -> Pixmap {
    let (w, h) = def.image_size();
    Pixmap::new(w, h)
}

fn cell_for<'a>(p: &'a mut Pixmap, def: &SheetDef, anim: &str, frame: u32, dir: u32) -> Cell<'a> {
    let (x, y, w, _) = def.cell_rect(anim, frame, dir);
    Cell {
        p,
        ox: x as f32,
        oy: y as f32,
        s: w as f32 / 32.0,
    }
}

// --- tiles -----------------------------------------------------------------------------

fn draw_block(c: &mut Cell, top: Rgba, front: Rgba) {
    c.rect(0.0, 0.0, 32.0, 32.0, top);
    c.rect(0.0, 0.0, 32.0, 2.0, shade(top, 1.25));
    c.rect(0.0, 0.0, 2.0, 32.0, shade(top, 1.15));
    c.rect(30.0, 0.0, 2.0, 32.0, shade(top, 0.8));
    c.rect(0.0, 32.0, 32.0, 8.0, front);
    c.rect(0.0, 39.0, 32.0, 1.0, shade(front, 0.6));
}

fn draw_soft(c: &mut Cell, crack: u32) {
    let top = rgba(176, 112, 64);
    draw_block(c, top, rgba(120, 70, 36));
    let mortar = rgba(130, 80, 44);
    for row in 0..4 {
        let y = 7.0 + row as f32 * 8.0;
        c.rect(0.0, y, 32.0, 1.0, mortar);
        let off = if row % 2 == 0 { 8.0 } else { 16.0 };
        c.rect(off, y - 7.0, 1.0, 7.0, mortar);
        c.rect(off + 16.0, y - 7.0, 1.0, 7.0, mortar);
    }
    if crack > 0 {
        let dark = rgba(40, 20, 10);
        c.line(16.0, 2.0, 10.0, 16.0, dark);
        c.line(10.0, 16.0, 18.0, 30.0, dark);
        if crack > 1 {
            c.line(16.0, 16.0, 28.0, 10.0, dark);
            c.line(4.0, 24.0, 12.0, 20.0, dark);
        }
    }
}

pub fn gen_tiles(def: &SheetDef) -> Pixmap {
    let mut p = sheet_canvas(def);
    {
        let mut c = cell_for(&mut p, def, "floor", 0, 0);
        c.rect(0.0, 0.0, 32.0, 32.0, rgba(70, 130, 70));
        c.rect(0.0, 0.0, 32.0, 1.0, rgba(60, 115, 60));
        c.rect(0.0, 0.0, 1.0, 32.0, rgba(60, 115, 60));
    }
    {
        let mut c = cell_for(&mut p, def, "floor_alt", 0, 0);
        c.rect(0.0, 0.0, 32.0, 32.0, rgba(78, 140, 76));
        c.rect(0.0, 0.0, 32.0, 1.0, rgba(64, 120, 62));
        c.rect(0.0, 0.0, 1.0, 32.0, rgba(64, 120, 62));
    }
    {
        let mut c = cell_for(&mut p, def, "hard", 0, 0);
        draw_block(&mut c, rgba(150, 150, 160), rgba(90, 90, 100));
        c.rect(10.0, 10.0, 12.0, 12.0, rgba(130, 130, 140));
    }
    draw_soft(&mut cell_for(&mut p, def, "soft", 0, 0), 0);
    let frames = def.anim("soft_breaking").frames;
    for f in 0..frames {
        let mut tmp = Pixmap::new(def.cell[0], def.cell[1]);
        {
            let mut c = Cell {
                p: &mut tmp,
                ox: 0.0,
                oy: 0.0,
                s: def.cell[0] as f32 / 32.0,
            };
            draw_soft(&mut c, (f + 1).min(2));
        }
        // Fade out over the frames.
        let keep = 1.0 - f as f32 / frames.max(1) as f32 * 0.85;
        for px in tmp.data.as_chunks_mut::<4>().0 {
            px[3] = (px[3] as f32 * keep) as u8;
        }
        let (x, y, _, _) = def.cell_rect("soft_breaking", f, 0);
        p.blit(&tmp, x as i32, y as i32);
    }
    {
        let mut c = cell_for(&mut p, def, "sudden_death", 0, 0);
        draw_block(&mut c, rgba(120, 60, 60), rgba(70, 30, 30));
        c.line(4.0, 4.0, 28.0, 28.0, rgba(240, 200, 0));
        c.line(28.0, 4.0, 4.0, 28.0, rgba(240, 200, 0));
    }
    p
}

// --- bombs -----------------------------------------------------------------------------

pub fn gen_bomb(def: &SheetDef) -> Pixmap {
    let mut p = sheet_canvas(def);
    let kinds = [
        ("normal", rgba(30, 30, 40)),
        ("remote", rgba(30, 50, 110)),
        ("pierce", rgba(110, 30, 30)),
    ];
    for (name, body) in kinds {
        for f in 0..def.anim(name).frames {
            let mut c = cell_for(&mut p, def, name, f, 0);
            let pulse = [0.0, 0.7, 1.2, 0.7][f as usize % 4];
            let r = 10.5 + pulse;
            c.ellipse(16.0, 29.0, 10.0, 2.5, [0, 0, 0, 90]);
            c.circle(16.0, 18.0, r + 1.0, OUTLINE);
            c.circle(16.0, 18.0, r, body);
            c.circle(12.5, 14.5, 3.0, shade(body, 2.2));
            if name == "pierce" {
                for (dx, dy) in [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)] {
                    c.line(
                        16.0 + dx * r,
                        18.0 + dy * r,
                        16.0 + dx * (r + 3.0),
                        18.0 + dy * (r + 3.0),
                        rgba(230, 230, 230),
                    );
                }
            }
            c.line(19.0, 8.0, 23.0, 3.0, rgba(140, 110, 70));
            let spark = if f % 2 == 0 {
                rgba(255, 230, 60)
            } else {
                rgba(255, 120, 0)
            };
            c.circle(23.5, 2.5, 2.0, spark);
            if name == "remote" {
                c.text(13.0, 15.0, 1.0, "R", rgba(240, 240, 255));
            }
        }
    }
    p
}

// --- flames ----------------------------------------------------------------------------

pub fn gen_flames(def: &SheetDef) -> Pixmap {
    let mut p = sheet_canvas(def);
    let outer = rgba(255, 110, 0);
    let mid = rgba(255, 200, 40);
    let core = rgba(255, 250, 220);
    for name in FLAME_ANIMS {
        for f in 0..def.anim(name).frames {
            let th = [8.0, 12.0, 13.0, 9.0][f as usize % 4];
            let mut c = cell_for(&mut p, def, name, f, 0);
            for (col, t) in [(outer, th), (mid, th * 0.65), (core, th * 0.3)] {
                let a = 16.0 - t;
                let w = 2.0 * t;
                match name {
                    "center" => {
                        c.circle(16.0, 16.0, t + 2.0, col);
                        c.rect(0.0, a, 32.0, w, col);
                        c.rect(a, 0.0, w, 32.0, col);
                    }
                    "horizontal" => c.rect(0.0, a, 32.0, w, col),
                    "vertical" => c.rect(a, 0.0, w, 32.0, col),
                    "end_up" => {
                        c.rect(a, 16.0, w, 16.0, col);
                        c.circle(16.0, 16.0, t, col);
                    }
                    "end_down" => {
                        c.rect(a, 0.0, w, 16.0, col);
                        c.circle(16.0, 16.0, t, col);
                    }
                    "end_left" => {
                        c.rect(16.0, a, 16.0, w, col);
                        c.circle(16.0, 16.0, t, col);
                    }
                    _ => {
                        c.rect(0.0, a, 16.0, w, col);
                        c.circle(16.0, 16.0, t, col);
                    }
                }
            }
        }
    }
    p
}

// --- powerups --------------------------------------------------------------------------

/// Letter and background color per powerup (enum order).
pub const POWERUP_LOOK: [(&str, [u8; 3]); 11] = [
    ("B", [40, 40, 60]),   // bomb up
    ("F", [220, 80, 20]),  // fire up
    ("S", [30, 160, 220]), // speed up
    ("K", [60, 160, 60]),  // kick
    ("P", [200, 120, 40]), // punch
    ("G", [150, 80, 200]), // glove
    ("R", [40, 80, 200]),  // remote
    ("L", [200, 180, 40]), // line bomb
    ("I", [180, 40, 40]),  // pierce
    ("M", [255, 60, 0]),   // full fire
    ("X", [90, 20, 110]),  // skull
];

pub fn gen_powerups(def: &SheetDef) -> Pixmap {
    let mut p = sheet_canvas(def);
    for (i, name) in POWERUP_ANIMS.iter().enumerate() {
        let (letter, bg) = POWERUP_LOOK[i];
        let bg = rgba(bg[0], bg[1], bg[2]);
        for f in 0..def.anim(name).frames {
            let mut c = cell_for(&mut p, def, name, f, 0);
            let border = if f % 2 == 0 {
                rgba(255, 255, 255)
            } else {
                rgba(255, 220, 0)
            };
            c.rect(3.0, 3.0, 26.0, 26.0, border);
            c.rect(5.0, 5.0, 22.0, 22.0, bg);
            c.rect(5.0, 5.0, 22.0, 4.0, shade(bg, 1.4));
            c.text(11.0, 9.0, 2.0, letter, rgba(255, 255, 255));
        }
    }
    p
}

// --- players ---------------------------------------------------------------------------

/// Pose parameters for one player frame.
#[derive(Clone, Copy, Default)]
struct Pose {
    leg_l: f32,
    leg_r: f32,
    arms_up: bool,
    bob: f32,
    squash: f32,
    fade: f32,
    stars: bool,
}

fn draw_player(c: &mut Cell, skin: usize, dir: u32, pose: Pose) {
    let body = KEY;
    let body_dark = [150, 0, 150, 255];
    let face = rgba(250, 220, 190);
    let y0 = pose.bob + pose.squash * 20.0;
    let h_scale = 1.0 - pose.squash;
    let alpha = |col: Rgba| -> Rgba { [col[0], col[1], col[2], (255.0 * (1.0 - pose.fade)) as u8] };
    // Shadow.
    c.ellipse(
        16.0,
        45.0,
        9.0,
        2.5,
        [0, 0, 0, (90.0 * (1.0 - pose.fade)) as u8],
    );
    // Legs.
    c.rect(
        10.0,
        38.0 + pose.leg_l + y0 * 0.2,
        5.0,
        7.0 * h_scale,
        alpha(body_dark),
    );
    c.rect(
        17.0,
        38.0 + pose.leg_r + y0 * 0.2,
        5.0,
        7.0 * h_scale,
        alpha(body_dark),
    );
    // Body.
    let by = 25.0 + y0;
    c.rect(8.0, by, 16.0, 14.0 * h_scale, alpha(OUTLINE));
    c.rect(9.0, by + 1.0, 14.0, 12.0 * h_scale, alpha(body));
    c.rect(9.0, by + 9.0 * h_scale, 14.0, 2.0, alpha(rgba(40, 40, 40)));
    // Arms.
    if pose.arms_up {
        c.rect(4.0, by - 8.0, 4.0, 10.0, alpha(body_dark));
        c.rect(24.0, by - 8.0, 4.0, 10.0, alpha(body_dark));
    } else {
        c.rect(5.0, by + 2.0, 4.0, 9.0 * h_scale, alpha(body_dark));
        c.rect(23.0, by + 2.0, 4.0, 9.0 * h_scale, alpha(body_dark));
    }
    // Head.
    let hy = 15.0 + y0;
    match skin % 4 {
        1 => {
            c.rect(6.0, hy - 9.0, 20.0, 19.0 * h_scale, alpha(OUTLINE));
            c.rect(
                7.0,
                hy - 8.0,
                18.0,
                17.0 * h_scale,
                alpha(rgba(170, 175, 190)),
            );
            c.line(16.0, hy - 9.0, 16.0, hy - 14.0, alpha(OUTLINE));
            c.circle(16.0, hy - 14.0, 2.0, alpha(body));
        }
        _ => {
            c.circle(16.0, hy, 10.0, alpha(OUTLINE));
            let helmet = if skin % 4 == 2 {
                rgba(40, 40, 50)
            } else {
                rgba(245, 245, 245)
            };
            c.circle(16.0, hy, 9.0, alpha(helmet));
            if skin % 4 == 0 {
                c.line(16.0, hy - 9.0, 16.0, hy - 13.0, alpha(OUTLINE));
                c.circle(16.0, hy - 14.0, 2.5, alpha(body));
            }
            if skin % 4 == 3 {
                c.rect(9.0, hy - 17.0, 14.0, 9.0, alpha(rgba(250, 250, 250)));
                c.circle(12.0, hy - 17.0, 3.0, alpha(rgba(250, 250, 250)));
                c.circle(20.0, hy - 17.0, 3.0, alpha(rgba(250, 250, 250)));
            }
        }
    }
    // Face and eyes by facing: 0 down, 1 up, 2 left, 3 right.
    let eye = alpha(OUTLINE);
    match dir {
        0 => {
            c.rect(9.0, hy - 2.0, 14.0, 8.0 * h_scale, alpha(face));
            c.rect(12.0, hy, 2.0, 3.0, eye);
            c.rect(18.0, hy, 2.0, 3.0, eye);
        }
        1 => {
            // Back of head: band in body color as a facing indicator.
            c.rect(9.0, hy + 2.0, 14.0, 3.0, alpha(body));
        }
        2 => {
            c.rect(6.0, hy - 2.0, 10.0, 8.0 * h_scale, alpha(face));
            c.rect(8.0, hy, 2.0, 3.0, eye);
        }
        _ => {
            c.rect(16.0, hy - 2.0, 10.0, 8.0 * h_scale, alpha(face));
            c.rect(22.0, hy, 2.0, 3.0, eye);
        }
    }
    if pose.stars {
        for (x, y) in [(6.0, 2.0), (16.0, 0.0), (26.0, 2.0)] {
            c.circle(x, y + 2.0, 1.8, rgba(255, 230, 0));
        }
    }
}

pub fn gen_player(def: &SheetDef, skin: usize) -> Pixmap {
    let mut p = sheet_canvas(def);
    for dir in 0..4u32 {
        let frame = |anim: &str, f: u32, pose: Pose, p: &mut Pixmap| {
            let mut c = cell_for(p, def, anim, f, dir);
            draw_player(&mut c, skin, dir, pose);
        };
        frame("idle", 0, Pose::default(), &mut p);
        for f in 0..def.anim("walk").frames {
            let ph = [(-2.0, 1.0), (0.0, 0.0), (1.0, -2.0), (0.0, 0.0)][f as usize % 4];
            let pose = Pose {
                leg_l: ph.0,
                leg_r: ph.1,
                bob: if f % 2 == 1 { -1.0 } else { 0.0 },
                ..Default::default()
            };
            frame("walk", f, pose, &mut p);
        }
        let arms = Pose {
            arms_up: true,
            ..Default::default()
        };
        frame("place_bomb", 0, Pose { bob: 1.0, ..arms }, &mut p);
        frame("carry", 0, arms, &mut p);
        let stun = Pose {
            stars: true,
            ..Default::default()
        };
        frame("stunned", 0, stun, &mut p);
        let n = def.anim("die").frames.max(1);
        for f in 0..n {
            let t = (f + 1) as f32 / n as f32;
            let pose = Pose {
                squash: t * 0.5,
                fade: t * 0.7,
                ..Default::default()
            };
            frame("die", f, pose, &mut p);
        }
        for f in 0..def.anim("victory").frames {
            let pose = Pose {
                bob: if f % 2 == 0 { -3.0 } else { 0.0 },
                ..arms
            };
            frame("victory", f, pose, &mut p);
        }
    }
    p
}

pub fn gen_ghost(def: &SheetDef) -> Pixmap {
    let mut p = sheet_canvas(def);
    for dir in 0..4u32 {
        for f in 0..def.anim("ride").frames {
            let mut c = cell_for(&mut p, def, "ride", f, dir);
            let bob = if f % 2 == 0 { 0.0 } else { -1.5 };
            // Cart.
            c.rect(4.0, 22.0, 24.0, 7.0, rgba(110, 80, 50));
            c.circle(9.0, 29.0, 2.5, OUTLINE);
            c.circle(23.0, 29.0, 2.5, OUTLINE);
            // Ghost.
            let w = [235, 235, 255, 210];
            c.circle(16.0, 12.0 + bob, 8.0, w);
            c.rect(8.0, 12.0 + bob, 16.0, 10.0, w);
            let (ex, ey) = match dir {
                0 => (0.0, 1.5),
                1 => (0.0, -2.0),
                2 => (-2.5, 0.0),
                _ => (2.5, 0.0),
            };
            if dir != 1 {
                c.rect(12.0 + ex, 10.0 + ey + bob, 2.0, 3.0, OUTLINE);
                c.rect(18.0 + ex, 10.0 + ey + bob, 2.0, 3.0, OUTLINE);
            }
        }
    }
    p
}

// --- sounds ----------------------------------------------------------------------------

pub const SAMPLE_RATE: u32 = 44_100;

#[derive(Clone, Copy)]
enum Wave {
    Square,
    Sine,
    Noise,
    Tri,
}

/// Synthesize a mono 16-bit tone: frequency sweep `f0 -> f1` over `secs` with
/// exponential decay. Deterministic (noise uses a fixed LCG).
fn synth(wave: Wave, f0: f32, f1: f32, secs: f32, decay: f32, vol: f32) -> Vec<i16> {
    let n = (secs * SAMPLE_RATE as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    let mut seed: u32 = 0x1234_5678;
    for i in 0..n {
        let t = i as f32 / n.max(1) as f32;
        let f = f0 + (f1 - f0) * t;
        phase = (phase + f / SAMPLE_RATE as f32).fract();
        let v = match wave {
            Wave::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            Wave::Sine => (phase * std::f32::consts::TAU).sin(),
            Wave::Tri => 4.0 * (phase - 0.5).abs() - 1.0,
            Wave::Noise => {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) as f32 / 32768.0 - 1.0
            }
        };
        let env = (-decay * t).exp() * (1.0 - t).min(1.0) * (i as f32 / 60.0).min(1.0);
        out.push((v * env * vol * 32767.0) as i16);
    }
    out
}

fn concat(parts: &[Vec<i16>]) -> Vec<i16> {
    parts.iter().flatten().copied().collect()
}

/// Placeholder sample data for a sound slot.
pub fn sfx_samples(slot: &str) -> Vec<i16> {
    use Wave::*;
    match slot {
        "bomb_place" => synth(Sine, 220.0, 140.0, 0.08, 4.0, 0.5),
        "bomb_explode" => synth(Noise, 0.0, 0.0, 0.45, 6.0, 0.7),
        "bomb_kick" => synth(Square, 300.0, 600.0, 0.07, 3.0, 0.25),
        "bomb_throw" => synth(Tri, 300.0, 900.0, 0.15, 2.0, 0.35),
        "bomb_bounce" => synth(Sine, 180.0, 120.0, 0.06, 5.0, 0.5),
        "powerup" => concat(&[
            synth(Square, 660.0, 660.0, 0.06, 1.0, 0.2),
            synth(Square, 880.0, 880.0, 0.06, 1.0, 0.2),
            synth(Square, 1320.0, 1320.0, 0.09, 2.0, 0.2),
        ]),
        "skull" => synth(Square, 300.0, 80.0, 0.35, 2.0, 0.25),
        "death" => synth(Tri, 600.0, 60.0, 0.5, 2.5, 0.45),
        "ghost" => synth(Sine, 400.0, 700.0, 0.4, 1.0, 0.3),
        "block_fall" => concat(&[
            synth(Noise, 0.0, 0.0, 0.05, 1.0, 0.2),
            synth(Sine, 90.0, 50.0, 0.18, 5.0, 0.7),
        ]),
        "round_start" => concat(&[
            synth(Square, 523.0, 523.0, 0.1, 1.0, 0.2),
            synth(Square, 784.0, 784.0, 0.2, 2.0, 0.2),
        ]),
        "round_win" => concat(&[
            synth(Square, 523.0, 523.0, 0.1, 1.0, 0.2),
            synth(Square, 659.0, 659.0, 0.1, 1.0, 0.2),
            synth(Square, 784.0, 784.0, 0.25, 2.0, 0.2),
        ]),
        "match_win" => concat(&[
            synth(Square, 523.0, 523.0, 0.12, 1.0, 0.2),
            synth(Square, 659.0, 659.0, 0.12, 1.0, 0.2),
            synth(Square, 784.0, 784.0, 0.12, 1.0, 0.2),
            synth(Square, 1046.0, 1046.0, 0.4, 2.0, 0.2),
        ]),
        "countdown" => synth(Square, 440.0, 440.0, 0.09, 2.0, 0.2),
        "ui_move" => synth(Square, 880.0, 880.0, 0.03, 3.0, 0.12),
        "ui_select" => synth(Square, 660.0, 990.0, 0.07, 2.0, 0.15),
        "chat" => synth(Sine, 1200.0, 1500.0, 0.08, 3.0, 0.25),
        _ => synth(Sine, 440.0, 440.0, 0.05, 3.0, 0.2),
    }
}

/// Short looping placeholder melody for a music slot (mono, quiet).
pub fn music_samples(slot: &str) -> Vec<i16> {
    let notes: &[f32] = match slot {
        "menu" => &[262.0, 330.0, 392.0, 330.0, 294.0, 349.0, 440.0, 349.0],
        "battle" => &[220.0, 220.0, 262.0, 220.0, 294.0, 262.0, 196.0, 247.0],
        "sudden_death" => &[247.0, 262.0, 247.0, 262.0, 277.0, 294.0, 277.0, 294.0],
        _ => &[392.0, 494.0, 587.0, 784.0, 587.0, 784.0, 0.0, 0.0],
    };
    let parts: Vec<Vec<i16>> = notes
        .iter()
        .map(|&f| {
            if f == 0.0 {
                vec![0; (0.25 * SAMPLE_RATE as f32) as usize]
            } else {
                synth(Wave::Tri, f, f, 0.25, 1.5, 0.15)
            }
        })
        .collect();
    concat(&parts)
}

/// Encode 16-bit mono PCM as a WAV file.
pub fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    v.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Which sheet a placeholder is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SheetKind {
    Tiles,
    Bomb,
    Flames,
    Powerups,
    Ghost,
    Player(u16),
}

pub fn gen_sheet(m: &Manifest, kind: SheetKind) -> Pixmap {
    match kind {
        SheetKind::Tiles => gen_tiles(&m.tiles),
        SheetKind::Bomb => gen_bomb(&m.bomb),
        SheetKind::Flames => gen_flames(&m.flames),
        SheetKind::Powerups => gen_powerups(&m.powerups),
        SheetKind::Ghost => gen_ghost(&m.ghost),
        SheetKind::Player(s) => gen_player(&m.players, s as usize),
    }
}

/// Write every placeholder (PNG sheets, WAV sounds, manifest) into `dir`.
/// Sound files are written as `.wav`, and the written manifest points at them.
pub fn write_placeholders(dir: &Path) -> anyhow::Result<Vec<std::path::PathBuf>> {
    let mut m = Manifest::default();
    let mut written = Vec::new();
    let mut write = |rel: &str, bytes: &[u8]| -> anyhow::Result<()> {
        let path = dir.join(rel);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&path, bytes)?;
        written.push(path);
        Ok(())
    };
    let sheets = [
        (m.tiles.file.clone(), SheetKind::Tiles),
        (m.bomb.file.clone(), SheetKind::Bomb),
        (m.flames.file.clone(), SheetKind::Flames),
        (m.powerups.file.clone(), SheetKind::Powerups),
        (m.ghost.file.clone(), SheetKind::Ghost),
    ];
    for (file, kind) in sheets {
        write(&file, &gen_sheet(&m, kind).encode_png()?)?;
    }
    for i in 0..m.skins.len() {
        let file = m.skin_file(i as u16);
        write(
            &file,
            &gen_sheet(&m, SheetKind::Player(i as u16)).encode_png()?,
        )?;
    }
    for slot in SFX_SLOTS {
        let rel = format!("sfx/{slot}.wav");
        write(&rel, &wav_bytes(&sfx_samples(slot)))?;
        m.sounds.insert(slot.to_string(), rel);
    }
    for slot in MUSIC_SLOTS {
        let rel = format!("music/{slot}.wav");
        write(&rel, &wav_bytes(&music_samples(slot)))?;
        m.music.insert(slot.to_string(), vec![rel]);
    }
    let header = "# Generated by `bomberguy --generate-placeholders`. See docs/ASSETS.md.\n";
    write(
        "manifest.toml",
        format!("{header}{}", m.to_toml()).as_bytes(),
    )?;
    Ok(written)
}

/// True if the pixmap has any visible pixel in the given rect.
#[cfg(test)]
pub fn has_content(p: &Pixmap, x: u32, y: u32, w: u32, h: u32) -> bool {
    (y..(y + h).min(p.height)).any(|yy| (x..(x + w).min(p.width)).any(|xx| p.get(xx, yy)[3] != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_anim_cell_has_content() {
        let m = Manifest::default();
        let checks = [
            (&m.tiles, SheetKind::Tiles),
            (&m.bomb, SheetKind::Bomb),
            (&m.flames, SheetKind::Flames),
            (&m.powerups, SheetKind::Powerups),
            (&m.ghost, SheetKind::Ghost),
            (&m.players, SheetKind::Player(0)),
            (&m.players, SheetKind::Player(1)),
        ];
        for (def, kind) in checks {
            let p = gen_sheet(&m, kind);
            assert_eq!((p.width, p.height), def.image_size());
            let rows = if def.directional { 4 } else { 1 };
            for (name, a) in &def.anims {
                for f in 0..a.frames {
                    for r in 0..rows {
                        let (x, y, w, h) = def.cell_rect(name, f, r);
                        assert!(has_content(&p, x, y, w, h), "{kind:?} {name} {f} {r}");
                    }
                }
            }
        }
    }

    #[test]
    fn player_placeholder_is_tintable() {
        let m = Manifest::default();
        let p = gen_sheet(&m, SheetKind::Player(0));
        let keyed = p
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|c| c[3] > 0 && crate::palette::is_key_pixel(c[0], c[1], c[2]))
            .count();
        assert!(keyed > 100, "{keyed}");
    }

    #[test]
    fn wav_header() {
        let s = sfx_samples("bomb_explode");
        assert!(!s.is_empty() && s.iter().any(|v| *v != 0));
        let w = wav_bytes(&s);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(w.len(), 44 + s.len() * 2);
        assert_eq!(
            u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize,
            s.len() * 2
        );
        for slot in SFX_SLOTS {
            let n = sfx_samples(slot).len();
            assert!(n > 0 && n < SAMPLE_RATE as usize * 2, "{slot}");
        }
    }

    #[test]
    fn writes_placeholder_dir_with_valid_manifest() {
        let dir = std::env::temp_dir().join(format!("bg-ph-{}", std::process::id()));
        let files = write_placeholders(&dir).unwrap();
        assert!(files.len() > 25);
        let m = Manifest::load(&dir);
        assert_eq!(m.sounds["death"], "sfx/death.wav");
        assert!(dir.join("gfx/players/robot.png").is_file());
        let png = std::fs::read(dir.join("gfx/tiles.png")).unwrap();
        let p = Pixmap::decode(&png).unwrap();
        assert_eq!((p.width, p.height), m.tiles.image_size());
        std::fs::remove_dir_all(&dir).ok();
    }
}
