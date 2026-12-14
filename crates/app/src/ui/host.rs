//! Slint host: a `MinimalSoftwareWindow` of 512x1024 that renders straight into a BGRA buffer
//! (the layout of the shared-memory frame), only the parts that changed. Slint draws; all state
//! and logic stay in Rust (`controller.rs`).

use super::art;
use super::covers::CoverImage;
use super::model::Art;
use super::text::clean;
use super::view::{HintV, KeyV, RowV, View};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{
    Color, ComponentHandle, Image, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer,
    SharedString, VecModel,
};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vphone_proto::layout::{FRAME_BYTES, FRAME_HEIGHT, FRAME_WIDTH};

mod generated {
    slint::include_modules!();
}
use generated::{Hint, Key, PhoneWindow, Row, S};

pub const WIDTH: usize = FRAME_WIDTH as usize;
pub const HEIGHT: usize = FRAME_HEIGHT as usize;

/// One pixel of the shared frame: bytes B, G, R, A. Slint blends into it directly, so no
/// conversion pass is needed before the frame is published.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Bgra8 {
    pub b: u8,
    pub g: u8,
    pub r: u8,
    pub a: u8,
}

const _: () = assert!(std::mem::size_of::<Bgra8>() == 4);

impl TargetPixel for Bgra8 {
    fn blend(&mut self, c: PremultipliedRgbaColor) {
        let ia = 255 - c.alpha as u16;
        self.r = ((self.r as u16 * ia / 255) as u8).saturating_add(c.red);
        self.g = ((self.g as u16 * ia / 255) as u8).saturating_add(c.green);
        self.b = ((self.b as u16 * ia / 255) as u8).saturating_add(c.blue);
        self.a = 255;
    }
    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Bgra8 { b, g, r, a: 255 }
    }
}

thread_local! {
    static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    static START: Instant = Instant::now();
}

struct HostPlatform;

impl Platform for HostPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        WINDOW.with(|c| *c.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        START.with(|s| s.elapsed())
    }
}

/// Things the Slint side reports; the loop hands them to the controller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiEvent {
    Hover(i32),
    Activate(i32),
    SeekCommit(f32),
}

/// What one render pass did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderInfo {
    /// Bounding box of the redrawn region, in pixels.
    pub dirty_px: usize,
    pub bbox: (usize, usize, usize, usize),
}

pub struct Host {
    window: Rc<MinimalSoftwareWindow>,
    ui: PhoneWindow,
    buf: Vec<Bgra8>,
    events: Rc<RefCell<Vec<UiEvent>>>,
    last: Option<View>,
    shown_art: Option<(Art, Option<CoverImage>)>,
    first_frame: bool,
}

fn color(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn rows_model(rows: &[RowV]) -> ModelRc<Row> {
    ModelRc::new(VecModel::from(
        rows.iter()
            .map(|r| Row {
                id: r.id,
                y: r.y,
                h: r.h,
                kind: r.kind,
                num: txt(&r.num),
                title: txt(&r.title),
                sub: txt(&r.sub),
                extra: txt(&r.extra),
                c1: color(r.c1),
                c2: color(r.c2),
                circle: r.circle,
                icon: r.icon,
                active: r.active,
                cover: r.cover.as_ref().map(cover_image).unwrap_or_default(),
                has_cover: r.cover.is_some(),
            })
            .collect::<Vec<_>>(),
    ))
}

fn hints_model(h: &[HintV]) -> ModelRc<Hint> {
    ModelRc::new(VecModel::from(
        h.iter()
            .map(|h| Hint {
                glyph: txt(&h.glyph),
                round: h.round,
                text: txt(&h.text),
            })
            .collect::<Vec<_>>(),
    ))
}

fn keys_model(k: &[KeyV]) -> ModelRc<Key> {
    ModelRc::new(VecModel::from(
        k.iter()
            .map(|k| Key {
                id: k.id,
                x: k.x,
                y: k.y,
                w: k.w,
                label: txt(&k.label),
                kind: k.kind,
            })
            .collect::<Vec<_>>(),
    ))
}

/// Text for Slint: characters the embedded fonts lack become `?` instead of invisible gaps.
fn txt(s: &str) -> SharedString {
    SharedString::from(clean(s).as_ref())
}

/// The decoded cover as a Slint image: shares the pixels, copies nothing.
fn cover_image(c: &CoverImage) -> Image {
    Image::from_rgba8(c.buf.clone())
}

fn image_from_rgba(w: usize, h: usize, rgba: &[u8]) -> Image {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    buf.make_mut_bytes().copy_from_slice(rgba);
    Image::from_rgba8(buf)
}

impl Host {
    pub fn new() -> Result<Host, Box<dyn std::error::Error>> {
        // Slint keeps its platform per thread; set it once.
        let _ = slint::platform::set_platform(Box::new(HostPlatform));
        let ui = PhoneWindow::new()?;
        let window = WINDOW
            .with(|c| c.borrow().clone())
            .ok_or("slint did not create a window")?;
        window.set_size(PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
        ui.show()?;
        let events: Rc<RefCell<Vec<UiEvent>>> = Rc::default();
        let s = ui.global::<S>();
        {
            let ev = events.clone();
            s.on_hover(move |c| ev.borrow_mut().push(UiEvent::Hover(c)));
            let ev = events.clone();
            s.on_activate(move |c| ev.borrow_mut().push(UiEvent::Activate(c)));
            let ev = events.clone();
            s.on_seek_commit(move |f| ev.borrow_mut().push(UiEvent::SeekCommit(f)));
        }
        s.set_about_version(env!("CARGO_PKG_VERSION").into());
        Ok(Host {
            window,
            ui,
            buf: vec![Bgra8::default(); WIDTH * HEIGHT],
            events,
            last: None,
            shown_art: None,
            first_frame: true,
        })
    }

    /// Events from clicks, taps and hover since the last call.
    pub fn take_events(&self) -> Vec<UiEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }

    /// Copy what changed in `v` into the Slint properties. Unchanged values are not set, so Slint
    /// has nothing to repaint for them.
    pub fn apply(&mut self, v: &View) {
        let s = self.ui.global::<S>();
        let l = self.last.as_ref();
        macro_rules! set {
            ($f:ident, $set:ident) => {
                if l.is_none_or(|l| l.$f != v.$f) {
                    s.$set(v.$f.clone().into());
                }
            };
        }
        macro_rules! set_text {
            ($f:ident, $set:ident) => {
                if l.is_none_or(|l| l.$f != v.$f) {
                    s.$set(txt(&v.$f));
                }
            };
        }
        set!(screen, set_screen);
        set!(tab, set_tab);
        set!(tab_count, set_tab_count);
        set!(devices_simple, set_devices_simple);
        set!(focus, set_focus);
        set!(hint_gap, set_hint_gap);
        set_text!(title, set_title);
        set_text!(artist, set_artist);
        set!(progress, set_progress);
        set_text!(pos_text, set_pos_text);
        set_text!(dur_text, set_dur_text);
        set!(playing, set_playing);
        set!(shuffle, set_shuffle);
        set!(volume, set_volume);
        set!(repeat, set_repeat);
        set_text!(device_name, set_device_name);
        set!(has_next, set_has_next);
        set_text!(next_title, set_next_title);
        set_text!(next_sub, set_next_sub);
        set_text!(head_title, set_head_title);
        set_text!(head_sub, set_head_sub);
        set_text!(head_sub_b, set_head_sub_b);
        set_text!(empty_text, set_empty_text);
        set!(list_y, set_list_y);
        set!(list_h, set_list_h);
        set!(scroll, set_scroll);
        set!(content_h, set_content_h);
        set_text!(query, set_query);
        set!(results_mode, set_results_mode);
        set!(osk_y, set_osk_y);
        set_text!(dev_name, set_dev_name);
        set_text!(dev_sub, set_dev_sub);
        set!(dev_icon, set_dev_icon);
        set!(dev_remote, set_dev_remote);
        if l.is_none_or(|l| l.hints != v.hints) {
            s.set_hints(hints_model(&v.hints));
        }
        if l.is_none_or(|l| l.rows != v.rows) {
            s.set_rows(rows_model(&v.rows));
        }
        if l.is_none_or(|l| l.recents != v.recents) {
            s.set_recents(rows_model(&v.recents));
        }
        if l.is_none_or(|l| l.chips != v.chips) {
            s.set_chips(rows_model(&v.chips));
        }
        if l.is_none_or(|l| l.keys != v.keys) {
            s.set_keys(keys_model(&v.keys));
        }
        if l.is_none_or(|l| l.next_art != v.next_art || l.next_cover != v.next_cover) {
            s.set_next_c1(color(v.next_art.c1));
            s.set_next_c2(color(v.next_art.c2));
            s.set_next_cover(v.next_cover.as_ref().map(cover_image).unwrap_or_default());
            s.set_next_has_cover(v.next_cover.is_some());
        }
        if l.is_none_or(|l| l.mini != v.mini) {
            match &v.mini {
                Some(m) => {
                    s.set_mini_title(txt(&m.title));
                    s.set_mini_device(txt(&m.device));
                    s.set_mini_c1(color(m.c1));
                    s.set_mini_c2(color(m.c2));
                    s.set_mini_cover(m.cover.as_ref().map(cover_image).unwrap_or_default());
                    s.set_mini_has_cover(m.cover.is_some());
                    s.set_mini_visible(true);
                }
                None => s.set_mini_visible(false),
            }
        }
        if l.is_none_or(|l| l.banner != v.banner) {
            match &v.banner {
                Some(b) => {
                    s.set_banner_title(txt(&b.title));
                    s.set_banner_detail(txt(&b.detail));
                    s.set_banner_problem(b.problem);
                    s.set_banner_visible(true);
                }
                None => s.set_banner_visible(false),
            }
        }
        if l.is_none_or(|l| l.toast != v.toast) {
            match &v.toast {
                Some(t) => {
                    s.set_toast_text(txt(&t.text));
                    s.set_toast_value(t.value.unwrap_or(-1.0));
                    s.set_toast_visible(true);
                }
                None => s.set_toast_visible(false),
            }
        }
        // The Now Playing cover is set only when the track (or its downloaded cover) changes, and only
        // while it is on screen. Until the real image is in memory, and when it cannot be loaded,
        // the placeholder scene shows.
        let want_art = (v.art, v.art_cover.clone());
        if v.screen == 0 && self.shown_art.as_ref() != Some(&want_art) {
            match &v.art_cover {
                Some(c) => s.set_art(cover_image(c)),
                None => {
                    let px = art::scene(v.art, 340);
                    s.set_art(image_from_rgba(340, 340, &px));
                }
            }
            self.shown_art = Some(want_art);
        }
        if self.first_frame {
            let (n, px) = art::glow(340, 20.0, 60, 0xFF4FA3, 0.25);
            s.set_art_glow(image_from_rgba(n, n, &px));
            self.first_frame = false;
        }
        self.last = Some(v.clone());
    }

    /// Render if anything changed. Returns what was redrawn.
    pub fn render(&mut self) -> Option<RenderInfo> {
        slint::platform::update_timers_and_animations();
        let mut info = None;
        let buf = &mut self.buf;
        self.window.draw_if_needed(|renderer| {
            let region = renderer.render(buf, WIDTH);
            let size = region.bounding_box_size();
            let o = region.bounding_box_origin();
            info = Some(RenderInfo {
                dirty_px: (size.width * size.height) as usize,
                bbox: (
                    o.x as usize,
                    o.y as usize,
                    size.width as usize,
                    size.height as usize,
                ),
            });
        });
        info
    }

    /// The whole frame as BGRA bytes, ready for `FrameWriter::publish`.
    pub fn frame_bytes(&self) -> &[u8] {
        // SAFETY: `Bgra8` is `repr(C)` with four `u8` fields (size 4, align 1, no padding), so the
        // buffer is `WIDTH * HEIGHT * 4` initialised bytes.
        let bytes = unsafe {
            std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), self.buf.len() * 4)
        };
        debug_assert_eq!(bytes.len(), FRAME_BYTES);
        bytes
    }

    pub fn pixel(&self, x: usize, y: usize) -> Bgra8 {
        self.buf[y * WIDTH + x]
    }

    /// Write the current frame as a PNG (for `--ui-shots`).
    pub fn save_png(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header()?;
        let mut rgba = Vec::with_capacity(self.buf.len() * 4);
        for p in &self.buf {
            rgba.extend_from_slice(&[p.r, p.g, p.b, 255]);
        }
        w.write_image_data(&rgba)?;
        Ok(())
    }
}
