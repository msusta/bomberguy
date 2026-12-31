//! CPU-side RGBA8 image used for placeholders and tinting (no GL needed).

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixmap {
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major, top row first.
    pub data: Vec<u8>,
}

pub type Rgba = [u8; 4];

pub const CLEAR: Rgba = [0, 0, 0, 0];

pub fn rgba(r: u8, g: u8, b: u8) -> Rgba {
    [r, g, b, 255]
}

/// Multiply RGB by `f` (shading).
pub fn shade(c: Rgba, f: f32) -> Rgba {
    let s = |v: u8| ((v as f32 * f).round().clamp(0.0, 255.0)) as u8;
    [s(c[0]), s(c[1]), s(c[2]), c[3]]
}

impl Pixmap {
    pub fn new(width: u32, height: u32) -> Pixmap {
        Pixmap {
            width,
            height,
            data: vec![0; (width * height * 4) as usize],
        }
    }

    pub fn get(&self, x: u32, y: u32) -> Rgba {
        let i = ((y * self.width + x) * 4) as usize;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }

    /// Alpha-blended pixel write; out-of-bounds is ignored.
    pub fn put(&mut self, x: i32, y: i32, c: Rgba) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let i = ((y as u32 * self.width + x as u32) * 4) as usize;
        let a = c[3] as u32;
        if a == 255 {
            self.data[i..i + 4].copy_from_slice(&c);
            return;
        }
        if a == 0 {
            return;
        }
        let da = self.data[i + 3] as u32;
        let out_a = a + da * (255 - a) / 255;
        for k in 0..3 {
            let s = c[k] as u32 * a;
            let d = self.data[i + k] as u32 * da * (255 - a) / 255;
            self.data[i + k] = ((s + d) / out_a.max(1)) as u8;
        }
        self.data[i + 3] = out_a as u8;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.put(xx, yy, c);
            }
        }
    }

    pub fn rect_outline(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
        self.fill_rect(x, y, w, 1, c);
        self.fill_rect(x, y + h - 1, w, 1, c);
        self.fill_rect(x, y, 1, h, c);
        self.fill_rect(x + w - 1, y, 1, h, c);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let x0 = (cx - r).floor() as i32;
        let x1 = (cx + r).ceil() as i32;
        let y0 = (cy - r).floor() as i32;
        let y1 = (cy + r).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= r * r {
                    self.put(x, y, c);
                }
            }
        }
    }

    pub fn fill_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, c: Rgba) {
        let x0 = (cx - rx).floor() as i32;
        let x1 = (cx + rx).ceil() as i32;
        let y0 = (cy - ry).floor() as i32;
        let y1 = (cy + ry).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = (x as f32 + 0.5 - cx) / rx.max(0.01);
                let dy = (y as f32 + 0.5 - cy) / ry.max(0.01);
                if dx * dx + dy * dy <= 1.0 {
                    self.put(x, y, c);
                }
            }
        }
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba) {
        let n = ((x1 - x0).abs().max((y1 - y0).abs()).ceil() as i32).max(1);
        for i in 0..=n {
            let t = i as f32 / n as f32;
            self.put(
                (x0 + (x1 - x0) * t).round() as i32,
                (y0 + (y1 - y0) * t).round() as i32,
                c,
            );
        }
    }

    /// Copy `src` into `self` at (x, y) (alpha blended).
    pub fn blit(&mut self, src: &Pixmap, x: i32, y: i32) {
        for sy in 0..src.height {
            for sx in 0..src.width {
                self.put(x + sx as i32, y + sy as i32, src.get(sx, sy));
            }
        }
    }

    /// Crop a sub-rectangle (clamped to bounds).
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Pixmap {
        let mut out = Pixmap::new(w, h);
        for yy in 0..h {
            for xx in 0..w {
                if x + xx < self.width && y + yy < self.height {
                    let c = self.get(x + xx, y + yy);
                    let i = ((yy * w + xx) * 4) as usize;
                    out.data[i..i + 4].copy_from_slice(&c);
                }
            }
        }
        out
    }

    /// Draw text with the built-in 5x7 font at pixel scale `s`.
    pub fn text(&mut self, x: i32, y: i32, s: i32, text: &str, c: Rgba) {
        let mut cx = x;
        for ch in text.chars() {
            if let Some(rows) = glyph(ch) {
                for (ry, bits) in rows.iter().enumerate() {
                    for rx in 0..5 {
                        if bits & (0x10 >> rx) != 0 {
                            self.fill_rect(cx + rx * s, y + ry as i32 * s, s, s, c);
                        }
                    }
                }
            }
            cx += 6 * s;
        }
    }

    pub fn encode_png(&self) -> Result<Vec<u8>, image::ImageError> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out).write_image(
            &self.data,
            self.width,
            self.height,
            image::ColorType::Rgba8,
        )?;
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Pixmap, image::ImageError> {
        let img = image::load_from_memory(bytes)?.to_rgba8();
        Ok(Pixmap {
            width: img.width(),
            height: img.height(),
            data: img.into_raw(),
        })
    }
}

use image::ImageEncoder;

/// 5x7 bitmap glyphs (bit 4 = leftmost column). Covers what placeholders need.
pub fn glyph(c: char) -> Option<[u8; 7]> {
    Some(match c.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_roundtrip() {
        let mut p = Pixmap::new(5, 3);
        p.fill_rect(1, 1, 2, 1, rgba(10, 20, 30));
        p.put(4, 2, [1, 2, 3, 128]);
        let bytes = p.encode_png().unwrap();
        assert_eq!(Pixmap::decode(&bytes).unwrap(), p);
        assert!(Pixmap::decode(b"not a png").is_err());
    }

    #[test]
    fn drawing_clips_and_blends() {
        let mut p = Pixmap::new(4, 4);
        p.fill_rect(-5, -5, 100, 100, rgba(255, 0, 0));
        p.put(0, 0, [0, 0, 255, 128]);
        let c = p.get(0, 0);
        assert_eq!(c[3], 255);
        assert!(c[0] > 100 && c[2] > 100);
        let cr = p.crop(2, 2, 4, 4);
        assert_eq!(cr.get(1, 1), rgba(255, 0, 0));
        assert_eq!(cr.get(3, 3), CLEAR);
    }

    #[test]
    fn text_draws_pixels() {
        let mut p = Pixmap::new(12, 7);
        p.text(0, 0, 1, "BX", rgba(255, 255, 255));
        assert_eq!(p.get(0, 0)[3], 255); // B top-left
        assert_eq!(p.get(4, 0)[3], 0);
        assert_eq!(p.get(6, 0)[3], 255); // X top-left
    }
}
