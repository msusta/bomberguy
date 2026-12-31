//! Screen layout and camera fit. Logical map pixels: 32 per tile (ASSETS.md).

/// Logical pixels per tile.
pub const TILE_PX: f32 = 32.0;
/// Extra logical pixels above row 0 (heads of 48 px tall characters).
pub const MAP_TOP_PAD: f32 = 16.0;
/// Extra logical pixels below the last row (8 px front face of blocks).
pub const MAP_BOTTOM_PAD: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    #[cfg(test)]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    #[cfg(test)]
    pub fn inside(&self, outer: &Rect) -> bool {
        const E: f32 = 0.01;
        self.x >= outer.x - E
            && self.y >= outer.y - E
            && self.x + self.w <= outer.x + outer.w + E
            && self.y + self.h <= outer.y + outer.h + E
    }
}

/// Logical size of a map in pixels, including head/front-face padding.
pub fn map_logical_size(tiles_w: u8, tiles_h: u8) -> (f32, f32) {
    (
        tiles_w as f32 * TILE_PX,
        tiles_h as f32 * TILE_PX + MAP_TOP_PAD + MAP_BOTTOM_PAD,
    )
}

/// Where and how large the map is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapView {
    pub scale: f32,
    /// Screen position of logical map point (0, 0) = top-left corner of tile (0, 0).
    pub origin_x: f32,
    pub origin_y: f32,
    /// Full drawn rectangle (including padding).
    pub rect: Rect,
}

impl MapView {
    /// Logical map pixel -> screen pixel.
    #[cfg(test)]
    pub fn project(self, lx: f32, ly: f32) -> (f32, f32) {
        (
            self.origin_x + lx * self.scale,
            self.origin_y + ly * self.scale,
        )
    }
}

/// Fit the map into `area`, centered. With `integer`, the largest whole scale that fits
/// is used if it is at least 1; smaller windows fall back to a fractional scale.
pub fn fit_map(area: Rect, tiles_w: u8, tiles_h: u8, integer: bool) -> MapView {
    let (lw, lh) = map_logical_size(tiles_w, tiles_h);
    let mut scale = (area.w / lw).min(area.h / lh).max(0.01);
    if integer && scale >= 1.0 {
        scale = scale.floor();
    }
    let w = lw * scale;
    let h = lh * scale;
    let x = (area.x + (area.w - w) / 2.0).floor();
    let y = (area.y + (area.h - h) / 2.0).floor();
    MapView {
        scale,
        origin_x: x,
        origin_y: y + MAP_TOP_PAD * scale,
        rect: Rect::new(x, y, w, h),
    }
}

/// Screen regions for the in-game screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameLayout {
    pub hud_top: Rect,
    pub map_area: Rect,
    /// Projector mode only: scoreboard sidebar.
    pub sidebar: Option<Rect>,
}

/// Height of the top HUD bar for a given screen height.
pub fn hud_height(screen_h: f32) -> f32 {
    (screen_h * 0.085).clamp(48.0, 96.0).round()
}

pub fn game_layout(screen_w: f32, screen_h: f32, projector: bool) -> GameLayout {
    let hud = hud_height(screen_h);
    let margin = 8.0;
    if projector {
        let side_w = (screen_w * 0.22).clamp(220.0, 480.0).round();
        let hud_top = Rect::new(0.0, 0.0, screen_w - side_w, hud);
        let map_area = Rect::new(
            margin,
            hud + margin,
            screen_w - side_w - 2.0 * margin,
            screen_h - hud - 2.0 * margin,
        );
        GameLayout {
            hud_top,
            map_area,
            sidebar: Some(Rect::new(screen_w - side_w, 0.0, side_w, screen_h)),
        }
    } else {
        GameLayout {
            hud_top: Rect::new(0.0, 0.0, screen_w, hud),
            map_area: Rect::new(
                margin,
                hud + margin,
                screen_w - 2.0 * margin,
                screen_h - hud - 2.0 * margin,
            ),
            sidebar: None,
        }
    }
}

/// Positions of `n` player icons in the HUD bar: flows in up to two rows.
pub fn hud_icon_slots(bar: Rect, n: usize, reserved_left: f32, reserved_right: f32) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let avail = (bar.w - reserved_left - reserved_right).max(10.0);
    let max_icon = bar.h * 0.9;
    let per_row_one = n;
    let w1 = (avail / per_row_one as f32).min(max_icon * 1.4);
    let (rows, per_row, w) = if w1 >= bar.h * 0.75 || n <= 2 {
        (1, n, w1)
    } else {
        let per = n.div_ceil(2);
        (2, per, (avail / per as f32).min(max_icon * 1.4))
    };
    let h = bar.h / rows as f32;
    let total = per_row as f32 * w;
    let x0 = bar.x + reserved_left + (avail - total) / 2.0;
    (0..n)
        .map(|i| {
            let r = i / per_row;
            let c = i % per_row;
            Rect::new(x0 + c as f32 * w, bar.y + r as f32 * h, w, h)
        })
        .collect()
}

/// Vertical list of `n` menu items of height `item_h` centered in `area`.
pub fn menu_items(area: Rect, n: usize, item_w: f32, item_h: f32, gap: f32) -> Vec<Rect> {
    let total = n as f32 * item_h + n.saturating_sub(1) as f32 * gap;
    let y0 = area.y + ((area.h - total) / 2.0).max(0.0);
    let x = area.x + (area.w - item_w) / 2.0;
    (0..n)
        .map(|i| Rect::new(x, y0 + i as f32 * (item_h + gap), item_w, item_h))
        .collect()
}

/// UI scale factor so text stays readable from 720p to 4K.
pub fn ui_scale(screen_h: f32) -> f32 {
    (screen_h / 720.0).clamp(0.75, 3.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u8, u8); 6] = [(15, 13), (19, 15), (23, 19), (27, 21), (31, 23), (35, 27)];
    const SCREENS: [(f32, f32); 2] = [(1280.0, 720.0), (1920.0, 1080.0)];

    #[test]
    fn every_map_fits_and_is_centered() {
        for (sw, sh) in SCREENS {
            for projector in [false, true] {
                let gl = game_layout(sw, sh, projector);
                let screen = Rect::new(0.0, 0.0, sw, sh);
                assert!(gl.map_area.inside(&screen));
                assert!(!gl.map_area.contains(gl.hud_top.x + 1.0, gl.hud_top.y + 1.0));
                for (w, h) in SIZES {
                    for integer in [false, true] {
                        let v = fit_map(gl.map_area, w, h, integer);
                        assert!(v.rect.inside(&gl.map_area), "{w}x{h} on {sw}x{sh}: {v:?}");
                        let cx = v.rect.x + v.rect.w / 2.0;
                        let acx = gl.map_area.x + gl.map_area.w / 2.0;
                        assert!((cx - acx).abs() <= 1.0);
                        let (lw, lh) = map_logical_size(w, h);
                        // Uses the space: one dimension is (nearly) full unless integer snapped.
                        if !integer {
                            let fill = (v.rect.w / gl.map_area.w).max(v.rect.h / gl.map_area.h);
                            assert!(fill > 0.99, "{fill}");
                        }
                        assert!((v.rect.w - lw * v.scale).abs() < 0.01);
                        assert!((v.rect.h - lh * v.scale).abs() < 0.01);
                    }
                }
            }
        }
    }

    #[test]
    fn integer_scale_when_possible() {
        // 15x13 on 1080p: logical 480x440, area ~1904x966 -> 2x.
        let gl = game_layout(1920.0, 1080.0, false);
        let v = fit_map(gl.map_area, 15, 13, true);
        assert_eq!(v.scale, 2.0);
        // 35x27 on 720p: logical 1120x888 doesn't fit at 1x -> fractional.
        let gl = game_layout(1280.0, 720.0, false);
        let v = fit_map(gl.map_area, 35, 27, true);
        assert!(v.scale < 1.0 && v.scale > 0.6, "{}", v.scale);
        // 19x15 on 720p: 608x504 fits at 1x only.
        let v = fit_map(gl.map_area, 19, 15, true);
        assert_eq!(v.scale, 1.0);
        let v = fit_map(gl.map_area, 19, 15, false);
        assert!(v.scale > 1.0);
    }

    #[test]
    fn to_screen_maps_tiles() {
        let v = fit_map(Rect::new(0.0, 0.0, 480.0, 440.0), 15, 13, true);
        assert_eq!(v.scale, 1.0);
        assert_eq!(v.project(0.0, 0.0), (0.0, MAP_TOP_PAD));
        assert_eq!(v.project(32.0, 32.0), (32.0, 32.0 + MAP_TOP_PAD));
    }

    #[test]
    fn hud_icons_fit_20_players() {
        for (sw, sh) in SCREENS {
            let gl = game_layout(sw, sh, false);
            for n in [1, 2, 4, 8, 20, 32] {
                let slots = hud_icon_slots(gl.hud_top, n, 160.0, 160.0);
                assert_eq!(slots.len(), n);
                for r in &slots {
                    assert!(r.inside(&gl.hud_top), "{n} icons on {sw}: {r:?}");
                    assert!(r.w >= 20.0);
                }
            }
        }
    }

    #[test]
    fn menu_items_centered() {
        let items = menu_items(Rect::new(0.0, 0.0, 1280.0, 720.0), 5, 400.0, 50.0, 10.0);
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].x, 440.0);
        assert_eq!(items[0].y, (720.0 - 290.0) / 2.0);
    }
}
