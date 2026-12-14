//! Procedural placeholder album art, so the UI has covers without any Spotify asset: a synthwave
//! sunset scene (the design's "Neon Causeway" cover, re-coloured per [`Art`]) and the soft pink glow
//! behind it. Plain CPU rasterising into an RGBA buffer, anti-aliased by analytic coverage.

use super::model::Art;

type Rgb = [f32; 3];

fn rgb(c: u32) -> Rgb {
    [
        ((c >> 16) & 255) as f32,
        ((c >> 8) & 255) as f32,
        (c & 255) as f32,
    ]
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

struct Palette {
    sky: [Rgb; 3],
    sun: [Rgb; 2],
    bars: Rgb,
    ground: Rgb,
    grid: Rgb,
}

fn palette(art: Art) -> Palette {
    if art.c1 == 0x7A1E6A && art.c2 == 0xFF4FA3 {
        // the design's Neon Causeway cover, colour for colour
        return Palette {
            sky: [rgb(0x1B0B2E), rgb(0x7A1E6A), rgb(0xFF4FA3)],
            sun: [rgb(0xFFD36E), rgb(0xFF4F7B)],
            bars: rgb(0x7A1E6A),
            ground: rgb(0x140A24),
            grid: rgb(0x2EE6F2),
        };
    }
    let night = rgb(0x0B0B12);
    let c1 = rgb(art.c1);
    let c2 = rgb(art.c2);
    // seed picks a warm or a cool sun so neighbouring covers differ
    let sun = if art.seed.is_multiple_of(2) {
        [rgb(0xFFD36E), rgb(0xFF4F7B)]
    } else {
        [rgb(0xFFB547), rgb(0xFF4FA3)]
    };
    Palette {
        sky: [mix(c1, night, 0.82), c1, c2],
        sun,
        bars: c1,
        ground: mix(c1, night, 0.88),
        grid: rgb(0x2EE6F2),
    }
}

/// Premultiplied float canvas.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![[0.0; 4]; w * h],
        }
    }
    fn blend(&mut self, x: usize, y: usize, c: Rgb, a: f32) {
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[y * self.w + x];
        let k = 1.0 - a;
        p[0] = c[0] * a + p[0] * k;
        p[1] = c[1] * a + p[1] * k;
        p[2] = c[2] * a + p[2] * k;
        p[3] = a + p[3] * k;
    }
    /// Fill pixels by a coverage function of the pixel centre, over a bounding box.
    fn fill(
        &mut self,
        bbox: (f32, f32, f32, f32),
        mut f: impl FnMut(f32, f32) -> Option<(Rgb, f32)>,
    ) {
        let x0 = (bbox.0.floor().max(0.0)) as usize;
        let y0 = (bbox.1.floor().max(0.0)) as usize;
        let x1 = (bbox.2.ceil().min(self.w as f32)) as usize;
        let y1 = (bbox.3.ceil().min(self.h as f32)) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some((c, a)) = f(x as f32 + 0.5, y as f32 + 0.5) {
                    self.blend(x, y, c, a);
                }
            }
        }
    }
    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: impl Fn(f32) -> Rgb) {
        self.fill((x0, y0, x1, y1), |px, py| {
            // coverage of the unit pixel by the rectangle
            let cx = ((px + 0.5).min(x1) - (px - 0.5).max(x0)).clamp(0.0, 1.0);
            let cy = ((py + 0.5).min(y1) - (py - 0.5).max(y0)).clamp(0.0, 1.0);
            let a = cx * cy;
            (a > 0.0).then(|| (color((py - y0) / (y1 - y0).max(1e-3)), a))
        });
    }
    fn circle(&mut self, cx: f32, cy: f32, r: f32, color: impl Fn(f32) -> Rgb) {
        self.fill(
            (cx - r - 1.0, cy - r - 1.0, cx + r + 1.0, cy + r + 1.0),
            |px, py| {
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                let a = (r - d + 0.5).clamp(0.0, 1.0);
                (a > 0.0).then(|| (color((py - (cy - r)) / (2.0 * r)), a))
            },
        );
    }
    fn line(
        &mut self,
        a: (f32, f32),
        b: (f32, f32),
        width: f32,
        c: Rgb,
        opacity: f32,
        clip: (f32, f32, f32, f32),
    ) {
        let (minx, maxx) = (a.0.min(b.0) - width, a.0.max(b.0) + width);
        let (miny, maxy) = (a.1.min(b.1) - width, a.1.max(b.1) + width);
        let bbox = (
            minx.max(clip.0),
            miny.max(clip.1),
            maxx.min(clip.2),
            maxy.min(clip.3),
        );
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        self.fill(bbox, |px, py| {
            let t = (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0);
            let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
            let d = ((px - qx).powi(2) + (py - qy).powi(2)).sqrt();
            let cov = (width / 2.0 - d + 0.5).clamp(0.0, 1.0);
            (cov > 0.0).then_some((c, cov * opacity))
        });
    }
}

fn gradient(stops: &[Rgb], t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    match stops.len() {
        2 => mix(stops[0], stops[1], t),
        _ => {
            // three stops at 0, 0.6, 1 like the design's sky
            if t < 0.6 {
                mix(stops[0], stops[1], t / 0.6)
            } else {
                mix(stops[1], stops[2], (t - 0.6) / 0.4)
            }
        }
    }
}

/// Alpha of a rounded rectangle at a pixel centre.
pub(super) fn rounded_alpha(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let qx = (px - w / 2.0).abs() - (w / 2.0 - r);
    let qy = (py - h / 2.0).abs() - (h / 2.0 - r);
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

fn to_rgba8(c: &Canvas) -> Vec<u8> {
    let mut out = Vec::with_capacity(c.px.len() * 4);
    for p in &c.px {
        let a = p[3];
        let un = |v: f32| {
            if a > 0.0 {
                (v / a).clamp(0.0, 255.0)
            } else {
                0.0
            }
        };
        out.extend_from_slice(&[
            un(p[0]) as u8,
            un(p[1]) as u8,
            un(p[2]) as u8,
            (a * 255.0 + 0.5) as u8,
        ]);
    }
    out
}

/// The cover scene as straight RGBA, `size` x `size`, with rounded corners (20 px at 340).
pub fn scene(art: Art, size: usize) -> Vec<u8> {
    let p = palette(art);
    let s = size as f32 / 400.0;
    let mut c = Canvas::new(size, size);
    let full = size as f32;
    c.rect(0.0, 0.0, full, full, |t| gradient(&p.sky, t));
    c.circle(200.0 * s, 230.0 * s, 110.0 * s, |t| {
        mix(p.sun[0], p.sun[1], t)
    });
    for (y, h) in [(222.0, 8.0), (248.0, 11.0), (278.0, 14.0)] {
        c.rect(80.0 * s, y * s, 320.0 * s, (y + h) * s, |_| p.bars);
    }
    c.rect(0.0, 300.0 * s, full, full, |_| p.ground);
    let clip = (0.0, 300.0 * s, full, full);
    let lines: [((f32, f32), (f32, f32)); 6] = [
        ((0.0, 340.0), (400.0, 340.0)),
        ((0.0, 370.0), (400.0, 370.0)),
        ((200.0, 300.0), (40.0, 400.0)),
        ((200.0, 300.0), (360.0, 400.0)),
        ((200.0, 300.0), (120.0, 400.0)),
        ((200.0, 300.0), (280.0, 400.0)),
    ];
    for (a, b) in lines {
        c.line(
            (a.0 * s, a.1 * s),
            (b.0 * s, b.1 * s),
            2.0 * s,
            p.grid,
            0.7,
            clip,
        );
    }
    let r = 20.0 * size as f32 / 340.0;
    for y in 0..size {
        for x in 0..size {
            let k = rounded_alpha(x as f32 + 0.5, y as f32 + 0.5, full, full, r);
            let px = &mut c.px[y * size + x];
            for v in px.iter_mut() {
                *v *= k;
            }
        }
    }
    to_rgba8(&c)
}

/// The glow under the cover: a rounded rectangle of `inner` px blurred by `blur` px and tinted
/// like `box-shadow: 0 24px 60px rgba(255,79,163,.25)`. The canvas is `inner + 2 * blur` square;
/// the caller offsets it down by 24 px.
pub fn glow(inner: usize, radius: f32, blur: usize, rgb_c: u32, alpha: f32) -> (usize, Vec<u8>) {
    let size = inner + 2 * blur;
    let mut a: Vec<f32> = vec![0.0; size * size];
    for y in 0..size {
        for x in 0..size {
            let (lx, ly) = (x as f32 + 0.5 - blur as f32, y as f32 + 0.5 - blur as f32);
            a[y * size + x] = rounded_alpha(lx, ly, inner as f32, inner as f32, radius);
        }
    }
    // three box blurs approximate a gaussian; sigma = blur / 2 like CSS
    let sigma = blur as f32 / 2.0;
    let boxw = ((12.0 * sigma * sigma / 3.0 + 1.0).sqrt()) as usize | 1;
    let rad = boxw / 2;
    let mut tmp = vec![0.0f32; size * size];
    for _ in 0..3 {
        box_blur(&a, &mut tmp, size, rad, true);
        box_blur(&tmp, &mut a, size, rad, false);
    }
    let c = rgb(rgb_c);
    let mut out = Vec::with_capacity(size * size * 4);
    for v in a {
        out.extend_from_slice(&[
            c[0] as u8,
            c[1] as u8,
            c[2] as u8,
            (v * alpha * 255.0 + 0.5) as u8,
        ]);
    }
    (size, out)
}

fn box_blur(src: &[f32], dst: &mut [f32], n: usize, rad: usize, horizontal: bool) {
    let norm = 1.0 / (2 * rad + 1) as f32;
    for line in 0..n {
        let get = |i: isize| -> f32 {
            if i < 0 || i >= n as isize {
                0.0
            } else if horizontal {
                src[line * n + i as usize]
            } else {
                src[i as usize * n + line]
            }
        };
        let mut sum: f32 = (-(rad as isize)..=rad as isize).map(get).sum();
        for i in 0..n {
            let v = sum * norm;
            if horizontal {
                dst[line * n + i] = v;
            } else {
                dst[i * n + line] = v;
            }
            sum += get(i as isize + rad as isize + 1) - get(i as isize - rad as isize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEON: Art = Art::new(0x7A1E6A, 0xFF4FA3, 1);

    fn px(buf: &[u8], size: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * size + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn scene_has_design_colours_and_rounded_corners() {
        let size = 340;
        let b = scene(NEON, size);
        assert_eq!(b.len(), size * size * 4);
        // the corner is transparent, the middle is opaque
        assert_eq!(px(&b, size, 0, 0)[3], 0);
        assert_eq!(px(&b, size, 170, 20)[3], 255);
        // sky near the top is dark violet, the ground is #140A24
        let top = px(&b, size, 10, 30);
        assert!(top[0] < 60 && top[2] < 80, "{top:?}");
        let ground = px(&b, size, 10, 335);
        assert!(ground[0] < 40 && ground[2] < 70, "{ground:?}");
        // the sun is warm
        let sun = px(&b, size, 170, 160);
        assert!(sun[0] > 200 && sun[1] > 100, "{sun:?}");
    }

    #[test]
    fn other_covers_differ() {
        let a = scene(Art::new(0x0E5E73, 0x2EE6F2, 2), 64);
        let b = scene(NEON, 64);
        assert_ne!(a, b);
    }

    #[test]
    fn glow_is_a_soft_halo() {
        let (size, g) = glow(340, 20.0, 60, 0xFF4FA3, 0.25);
        assert_eq!(size, 460);
        let centre = px(&g, size, 230, 230)[3];
        let edge = px(&g, size, 60, 230)[3];
        let outside = px(&g, size, 5, 230)[3];
        assert!(centre > 55 && centre <= 64, "{centre}");
        assert!(edge < centre && edge > outside, "{centre} {edge} {outside}");
        assert!(outside < 5);
    }
}
