//! Headless pictures: `--ui-shots DIR` renders every sample page at 100 % and 200 % scaling to PNG
//! files, and `--write-icon DIR` draws the program icon. No window is opened.

use crate::generated::{IconWindow, InstallerWindow, S};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// One pixel with premultiplied alpha.
#[derive(Clone, Copy, Default)]
struct Px {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl TargetPixel for Px {
    fn blend(&mut self, c: PremultipliedRgbaColor) {
        let ia = 255 - c.alpha as u16;
        self.r = ((self.r as u16 * ia / 255) as u8).saturating_add(c.red);
        self.g = ((self.g as u16 * ia / 255) as u8).saturating_add(c.green);
        self.b = ((self.b as u16 * ia / 255) as u8).saturating_add(c.blue);
        self.a = ((self.a as u16 * ia / 255) as u8).saturating_add(c.alpha);
    }
    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Px { r, g, b, a: 255 }
    }
}

thread_local! {
    static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    static START: Instant = Instant::now();
}

struct HeadlessPlatform;

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOW.with(|c| *c.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        START.with(|s| s.elapsed())
    }
}

fn start() -> Result<(), String> {
    slint::platform::set_platform(Box::new(HeadlessPlatform))
        .map_err(|e| format!("cannot start the renderer: {e}"))
}

fn window() -> Result<Rc<MinimalSoftwareWindow>, String> {
    WINDOW
        .with(|c| c.borrow().clone())
        .ok_or_else(|| "no window was created".to_string())
}

/// Draws the window once at `scale` and returns RGBA bytes (not premultiplied).
fn draw(
    win: &Rc<MinimalSoftwareWindow>,
    ui: &slint::Window,
    w: u32,
    h: u32,
    scale: f32,
) -> Result<Vec<u8>, String> {
    let (pw, ph) = ((w as f32 * scale) as u32, (h as f32 * scale) as u32);
    ui.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    win.set_size(PhysicalSize::new(pw, ph));
    let mut buf = vec![Px::default(); (pw * ph) as usize];
    slint::platform::update_timers_and_animations();
    let mut drew = false;
    win.draw_if_needed(|r| {
        r.render(&mut buf, pw as usize);
        drew = true;
    });
    if !drew {
        return Err("nothing was drawn".into());
    }
    let mut rgba = Vec::with_capacity(buf.len() * 4);
    for p in &buf {
        if p.a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let un = |c: u8| ((c as u32 * 255 + p.a as u32 / 2) / p.a as u32).min(255) as u8;
            rgba.extend_from_slice(&[un(p.r), un(p.g), un(p.b), p.a]);
        }
    }
    Ok(rgba)
}

fn png_bytes(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// `--ui-shots DIR`: every sample page, `<name>.png` at 1x and `<name>@2x.png` at 2x.
pub fn ui_shots(dir: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    start()?;
    let ui = InstallerWindow::new().map_err(|e| e.to_string())?;
    let win = window()?;
    ui.show().map_err(|e| e.to_string())?;
    let mut n = 0;
    for (name, view) in vicetunes_installer::samples::pages() {
        crate::gui::apply(&ui, &view, &mut crate::gui::ActionMap::default());
        ui.global::<S>().set_phase(0.3);
        for (scale, suffix) in [(1.0, ""), (2.0, "@2x")] {
            let (w, h) = (860u32, 560u32);
            let rgba = draw(&win, ui.window(), w, h, scale)?;
            let (pw, ph) = ((w as f32 * scale) as u32, (h as f32 * scale) as u32);
            let bytes = png_bytes(pw, ph, &rgba)?;
            let path = dir.join(format!("{name}{suffix}.png"));
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// `--write-icon DIR`: `ViceTunes.ico` (16 to 256 px, PNG frames) and `icon-64.png`, drawn from
/// the same `Logo` the window shows.
pub fn write_icon(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    start()?;
    let ui = IconWindow::new().map_err(|e| e.to_string())?;
    let win = window()?;
    ui.show().map_err(|e| e.to_string())?;
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let mut frames = Vec::new();
    for s in sizes {
        let rgba = draw(&win, ui.window(), s, s, 1.0)?;
        let png = png_bytes(s, s, &rgba)?;
        std::fs::write(dir.join(format!("icon-{s}.png")), &png).map_err(|e| e.to_string())?;
        frames.push((s, png));
    }
    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * frames.len() as u32;
    for (s, png) in &frames {
        let dim = if *s >= 256 { 0u8 } else { *s as u8 };
        ico.extend_from_slice(&[dim, dim, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in &frames {
        ico.extend_from_slice(png);
    }
    std::fs::write(dir.join("ViceTunes.ico"), ico).map_err(|e| e.to_string())
}
