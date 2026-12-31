//! Player palette and runtime skin tinting (ASSETS.md: magenta key, hue 300° ± 10°).

/// 24 distinct player colors (sRGB). Index = `PlayerSetup::color` modulo the length.
pub const PALETTE: [[u8; 3]; 24] = [
    [230, 41, 55],   // red
    [0, 121, 241],   // blue
    [0, 200, 70],    // green
    [253, 215, 0],   // yellow
    [255, 140, 0],   // orange
    [160, 60, 220],  // purple
    [0, 220, 220],   // cyan
    [255, 105, 180], // pink
    [245, 245, 245], // white
    [60, 60, 70],    // charcoal
    [139, 90, 43],   // brown
    [150, 230, 50],  // lime
    [0, 128, 128],   // teal
    [128, 0, 32],    // maroon
    [30, 40, 140],   // navy
    [255, 160, 122], // salmon
    [190, 190, 120], // khaki
    [200, 120, 255], // lavender
    [128, 128, 0],   // olive
    [255, 80, 255],  // magenta
    [120, 200, 255], // sky
    [255, 60, 120],  // rose
    [64, 160, 64],   // forest
    [255, 250, 150], // cream
];

pub const PALETTE_NAMES: [&str; 24] = [
    "Red", "Blue", "Green", "Yellow", "Orange", "Purple", "Cyan", "Pink", "White", "Charcoal",
    "Brown", "Lime", "Teal", "Maroon", "Navy", "Salmon", "Khaki", "Lavender", "Olive", "Magenta",
    "Sky", "Rose", "Forest", "Cream",
];

pub fn color_rgb(index: u8) -> [u8; 3] {
    PALETTE[index as usize % PALETTE.len()]
}

pub fn color_name(index: u8) -> &'static str {
    PALETTE_NAMES[index as usize % PALETTE_NAMES.len()]
}

/// Team colors (Teams mode markers): red, blue, green, yellow.
pub const TEAM_COLORS: [[u8; 3]; 4] = [[230, 41, 55], [0, 121, 241], [0, 200, 70], [253, 215, 0]];

/// RGB (0..255) to HSV (h in degrees 0..360, s and v in 0..1).
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let r = r as f32 / 255.0;
    let g = g as f32 / 255.0;
    let b = b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let f = |u: f32| ((u + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [f(r), f(g), f(b)]
}

/// True if the pixel belongs to the tintable magenta key range.
/// Needs some saturation so greys/whites are never treated as key.
pub fn is_key_pixel(r: u8, g: u8, b: u8) -> bool {
    let (h, s, v) = rgb_to_hsv(r, g, b);
    s >= 0.25 && v > 0.05 && (290.0..=310.0).contains(&h)
}

/// Recolor key pixels in an RGBA8 buffer to `target`, keeping each pixel's brightness.
/// The target color's saturation is used, and the value is scaled by the pixel's value
/// relative to full brightness so shading in the key range survives.
pub fn tint_rgba(bytes: &mut [u8], target: [u8; 3]) {
    let (th, ts, tv) = rgb_to_hsv(target[0], target[1], target[2]);
    for px in bytes.as_chunks_mut::<4>().0 {
        if px[3] == 0 || !is_key_pixel(px[0], px[1], px[2]) {
            continue;
        }
        let (_, _, v) = rgb_to_hsv(px[0], px[1], px[2]);
        // Very dark / desaturated target colors (white, charcoal) keep their value range.
        let out = hsv_to_rgb(th, ts, (v * tv.max(0.35)).min(1.0));
        px[0] = out[0];
        px[1] = out[1];
        px[2] = out[2];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_has_20_plus_distinct_colors() {
        assert!(PALETTE.len() >= 20);
        for (i, a) in PALETTE.iter().enumerate() {
            for b in &PALETTE[i + 1..] {
                let d: i32 = a
                    .iter()
                    .zip(b)
                    .map(|(x, y)| (*x as i32 - *y as i32).abs())
                    .sum();
                assert!(d > 60, "{a:?} vs {b:?} too similar");
            }
        }
    }

    #[test]
    fn hsv_roundtrip() {
        for c in PALETTE {
            let (h, s, v) = rgb_to_hsv(c[0], c[1], c[2]);
            let back = hsv_to_rgb(h, s, v);
            for k in 0..3 {
                assert!(
                    (back[k] as i32 - c[k] as i32).abs() <= 1,
                    "{c:?} -> {back:?}"
                );
            }
        }
    }

    #[test]
    fn key_detection() {
        assert!(is_key_pixel(255, 0, 255));
        assert!(is_key_pixel(128, 0, 128)); // dark magenta
        assert!(!is_key_pixel(255, 0, 0));
        assert!(!is_key_pixel(255, 255, 255));
        assert!(!is_key_pixel(200, 180, 200)); // pinkish grey, low saturation
    }

    #[test]
    fn tint_keeps_brightness_and_ignores_others() {
        let mut px = vec![
            255, 0, 255, 255, 128, 0, 128, 255, 10, 200, 10, 255, 255, 0, 255, 0,
        ];
        tint_rgba(&mut px, [0, 121, 241]);
        let (h1, _, v1) = rgb_to_hsv(px[0], px[1], px[2]);
        let (h2, _, v2) = rgb_to_hsv(px[4], px[5], px[6]);
        assert!((h1 - 210.0).abs() < 3.0, "{h1}");
        assert!((h2 - 210.0).abs() < 3.0);
        assert!(v2 < v1);
        assert_eq!(&px[8..12], &[10, 200, 10, 255]);
        assert_eq!(&px[12..16], &[255, 0, 255, 0], "transparent untouched");
    }
}
