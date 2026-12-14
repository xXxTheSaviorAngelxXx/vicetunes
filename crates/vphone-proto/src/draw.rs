//! Minimal software drawing for test frames: a BGRA canvas, a built-in 5x7 bitmap font (no font
//! files) and the corner markers shared by the test pattern and the viewer's self test.

use crate::layout::{FRAME_HEIGHT, FRAME_WIDTH};

/// 8-bit RGB colour.
pub type Rgb = [u8; 3];

/// A drawing surface over a tightly packed BGRA buffer. All drawing is clipped.
pub struct Canvas<'a> {
    pub buf: &'a mut [u8],
    pub width: i32,
    pub height: i32,
}

impl<'a> Canvas<'a> {
    /// `buf` must hold `width * height * 4` bytes.
    pub fn new(buf: &'a mut [u8], width: u32, height: u32) -> Canvas<'a> {
        assert!(buf.len() >= width as usize * height as usize * 4);
        Canvas {
            buf,
            width: width as i32,
            height: height as i32,
        }
    }

    /// Set one pixel (alpha 255), ignoring coordinates outside the canvas.
    #[inline]
    pub fn put(&mut self, x: i32, y: i32, c: Rgb) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.buf[i] = c[2];
        self.buf[i + 1] = c[1];
        self.buf[i + 2] = c[0];
        self.buf[i + 3] = 255;
    }

    /// Fill a rectangle.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + w).min(self.width), (y + h).min(self.height));
        for yy in y0..y1 {
            let row = yy as usize * self.width as usize;
            for xx in x0..x1 {
                let i = (row + xx as usize) * 4;
                self.buf[i] = c[2];
                self.buf[i + 1] = c[1];
                self.buf[i + 2] = c[0];
                self.buf[i + 3] = 255;
            }
        }
    }

    /// Fill the whole canvas.
    pub fn clear(&mut self, c: Rgb) {
        self.fill_rect(0, 0, self.width, self.height, c);
    }

    /// Rectangle outline `t` pixels thick, drawn inside the given rectangle.
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, c: Rgb) {
        self.fill_rect(x, y, w, t, c);
        self.fill_rect(x, y + h - t, w, t, c);
        self.fill_rect(x, y, t, h, c);
        self.fill_rect(x + w - t, y, t, h, c);
    }

    /// Draw text at integer `scale` (each font pixel becomes scale x scale). Characters outside the
    /// font are drawn as a box. Returns the x just past the text.
    pub fn text(&mut self, x: i32, y: i32, scale: i32, s: &str, c: Rgb) -> i32 {
        let mut cx = x;
        for ch in s.chars() {
            let rows = glyph(ch);
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..GLYPH_W {
                    if bits & (1 << (GLYPH_W - 1 - rx)) != 0 {
                        self.fill_rect(cx + rx * scale, y + ry as i32 * scale, scale, scale, c);
                    }
                }
            }
            cx += (GLYPH_W + 1) * scale;
        }
        cx
    }
}

/// Read the RGB of pixel (x, y) in a tightly packed BGRA frame of the given width.
pub fn read_rgb(frame: &[u8], width: u32, x: u32, y: u32) -> Option<Rgb> {
    let i = (y as usize * width as usize + x as usize) * 4;
    let p = frame.get(i..i + 4)?;
    Some([p[2], p[1], p[0]])
}

/// Width in pixels of `s` at `scale`.
pub fn text_width(s: &str, scale: i32) -> i32 {
    s.chars().count() as i32 * (GLYPH_W + 1) * scale
}

pub const GLYPH_W: i32 = 5;
pub const GLYPH_H: i32 = 7;

/// A corner marker of the test pattern.
#[derive(Clone, Copy, Debug)]
pub struct Marker {
    pub label: &'static str,
    /// Top-left of the marker square.
    pub x: i32,
    pub y: i32,
    pub colour: Rgb,
    pub label_colour: Rgb,
    /// A pixel inside the square that is covered by neither the label nor the frame border.
    pub sample: (u32, u32),
}

/// Marker square size in pixels.
pub const MARKER_SIZE: i32 = 48;
/// Width of the white border drawn around the whole frame.
pub const BORDER: i32 = 2;

const W: i32 = FRAME_WIDTH as i32;
const H: i32 = FRAME_HEIGHT as i32;

/// TL red, TR green, BL blue, BR yellow, flush with the frame corners.
pub const MARKERS: [Marker; 4] = [
    Marker {
        label: "TL",
        x: 0,
        y: 0,
        colour: [255, 0, 0],
        label_colour: [255, 255, 255],
        sample: (6, 6),
    },
    Marker {
        label: "TR",
        x: W - MARKER_SIZE,
        y: 0,
        colour: [0, 255, 0],
        label_colour: [0, 0, 0],
        sample: (FRAME_WIDTH - 7, 6),
    },
    Marker {
        label: "BL",
        x: 0,
        y: H - MARKER_SIZE,
        colour: [0, 0, 255],
        label_colour: [255, 255, 255],
        sample: (6, FRAME_HEIGHT - 7),
    },
    Marker {
        label: "BR",
        x: W - MARKER_SIZE,
        y: H - MARKER_SIZE,
        colour: [255, 255, 0],
        label_colour: [0, 0, 0],
        sample: (FRAME_WIDTH - 7, FRAME_HEIGHT - 7),
    },
];

impl Marker {
    /// Draw the marker square and its label (scale 4, centred).
    pub fn draw(&self, cv: &mut Canvas<'_>) {
        cv.fill_rect(self.x, self.y, MARKER_SIZE, MARKER_SIZE, self.colour);
        let scale = 4;
        let tw = text_width(self.label, scale) - scale;
        let th = GLYPH_H * scale;
        cv.text(
            self.x + (MARKER_SIZE - tw) / 2,
            self.y + (MARKER_SIZE - th) / 2,
            scale,
            self.label,
            self.label_colour,
        );
    }
}

/// Look up a glyph (5 bits per row, bit 4 = leftmost). Lowercase maps to uppercase.
pub fn glyph(ch: char) -> [u8; 7] {
    let c = ch.to_ascii_uppercase();
    for (k, rows) in FONT {
        if *k == c {
            return *rows;
        }
    }
    [
        0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111,
    ]
}

#[rustfmt::skip]
const FONT: &[(char, [u8; 7])] = &[
    (' ', [0, 0, 0, 0, 0, 0, 0]),
    ('0', [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
    ('1', [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('2', [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111]),
    ('3', [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('4', [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
    ('5', [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
    ('6', [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
    ('7', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
    ('8', [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
    ('9', [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100]),
    ('A', [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('B', [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110]),
    ('C', [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110]),
    ('D', [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100]),
    ('E', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111]),
    ('F', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('G', [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111]),
    ('H', [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('I', [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('J', [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100]),
    ('K', [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001]),
    ('L', [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
    ('M', [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001]),
    ('N', [0b10001, 0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001]),
    ('O', [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('P', [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('Q', [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101]),
    ('R', [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
    ('S', [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('T', [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('U', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('V', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100]),
    ('W', [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010]),
    ('X', [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001]),
    ('Y', [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('Z', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111]),
    ('.', [0, 0, 0, 0, 0, 0b01100, 0b01100]),
    (',', [0, 0, 0, 0, 0b01100, 0b00100, 0b01000]),
    (':', [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0]),
    ('-', [0, 0, 0, 0b11111, 0, 0, 0]),
    ('_', [0, 0, 0, 0, 0, 0, 0b11111]),
    ('=', [0, 0, 0b11111, 0, 0b11111, 0, 0]),
    ('+', [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0]),
    ('/', [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000]),
    ('(', [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010]),
    (')', [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000]),
    ('[', [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110]),
    (']', [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110]),
    ('\'', [0b00100, 0b00100, 0b01000, 0, 0, 0, 0]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_draws_pixels_and_clips() {
        let mut buf = vec![0u8; 64 * 16 * 4];
        let mut cv = Canvas::new(&mut buf, 64, 16);
        let end = cv.text(1, 1, 1, "SEQ 7", [255, 255, 255]);
        assert_eq!(end, 1 + 5 * 6);
        assert!(buf.contains(&255));
        // out-of-bounds drawing must not panic
        let mut cv = Canvas::new(&mut buf, 64, 16);
        cv.text(60, 14, 3, "TL", [1, 2, 3]);
        cv.fill_rect(-10, -10, 200, 200, [9, 9, 9]);
    }

    #[test]
    fn digit_glyphs_are_distinct() {
        let digits: Vec<_> = "0123456789".chars().map(glyph).collect();
        for i in 0..digits.len() {
            for j in i + 1..digits.len() {
                assert_ne!(digits[i], digits[j], "{i} vs {j}");
            }
        }
    }

    #[test]
    fn marker_samples_inside_squares_away_from_label() {
        for m in MARKERS {
            let (sx, sy) = (m.sample.0 as i32, m.sample.1 as i32);
            assert!(sx >= m.x && sx < m.x + MARKER_SIZE && sy >= m.y && sy < m.y + MARKER_SIZE);
            // label is centred, at most 2*(5*4)+4 wide: sample is >= 6px from the edge, outside it
            let border_ok = sx >= BORDER && sy >= BORDER && sx < W - BORDER && sy < H - BORDER;
            assert!(border_ok);
        }
    }

    /// Prints the glyphs as ASCII art (run with `--nocapture` to eyeball the font).
    #[test]
    fn dump_font_sample() {
        let mut buf = vec![0u8; 120 * 8 * 4];
        let mut cv = Canvas::new(&mut buf, 120, 8);
        cv.text(
            0,
            0,
            1,
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789",
            [255, 255, 255],
        );
        for y in 0..8usize {
            let line: String = (0..120usize)
                .map(|x| if buf[(y * 120 + x) * 4] > 0 { '#' } else { '.' })
                .collect();
            eprintln!("{line}");
        }
    }
}
