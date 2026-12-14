//! The fallback: Spotify's real page as a simple view on the phone ("Open Spotify's page").
//!
//! The page is shown at the phone's own size (512x1024) and drawn by asking the browser for
//! screenshots a few times a second, only while this view is open. Mouse, wheel and typing are
//! sent to the page as ordinary input events, like a person using it. Back steps back through the
//! pages opened here and then leaves the view.

use super::backend::Shared;
use super::pageinput::{Act, PageInput, PageMouse, FRAME_H, FRAME_W};
use crate::ui::backend::PageView;
use base64::Engine as _;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vphone_proto::InputEvent;
use webhost::Cmd;

const FRAME_BYTES: usize = 512 * 1024 * 4;
const CAPTURE_GAP: Duration = Duration::from_millis(60);

#[derive(Default)]
pub struct Frame {
    pub bgra: Vec<u8>,
    pub fresh: bool,
}

pub struct PageViewImpl {
    sh: Arc<Shared>,
    pub(super) active: bool,
    input: PageInput,
    frame: Arc<Mutex<Frame>>,
    stop: Arc<AtomicBool>,
    /// History index when the view opened: Back never goes further back than this.
    base: Arc<AtomicI64>,
    pressed: bool,
    last_cursor: (f32, f32),
}

fn key_info(hid: u32) -> Option<(u32, &'static str, &'static str)> {
    Some(match hid {
        0x28 => (13, "Enter", "Enter"),
        0x2A => (8, "Backspace", "Backspace"),
        0x2B => (9, "Tab", "Tab"),
        0x4C => (46, "Delete", "Delete"),
        0x4A => (36, "Home", "Home"),
        0x4D => (35, "End", "End"),
        0x4B => (33, "PageUp", "PageUp"),
        0x4E => (34, "PageDown", "PageDown"),
        0x4F => (39, "ArrowRight", "ArrowRight"),
        0x50 => (37, "ArrowLeft", "ArrowLeft"),
        0x51 => (40, "ArrowDown", "ArrowDown"),
        0x52 => (38, "ArrowUp", "ArrowUp"),
        _ => return None,
    })
}

/// A small arrow drawn into the frame at the cursor.
fn draw_cursor(bgra: &mut [u8], cx: f32, cy: f32) {
    const SHAPE: [&str; 12] = [
        "X...........",
        "XX..........",
        "XWX.........",
        "XWWX........",
        "XWWWX.......",
        "XWWWWX......",
        "XWWWWWX.....",
        "XWWWWXXX....",
        "XWXWWX......",
        "XX.XWWX.....",
        "X...XWX.....",
        ".....XX.....",
    ];
    let (x0, y0) = (cx as i32, cy as i32);
    for (dy, row) in SHAPE.iter().enumerate() {
        for (dx, c) in row.bytes().enumerate() {
            let (x, y) = (x0 + dx as i32, y0 + dy as i32);
            if !(0..512).contains(&x) || !(0..1024).contains(&y) || c == b'.' {
                continue;
            }
            let v = if c == b'W' { 255 } else { 0 };
            let i = ((y * 512 + x) * 4) as usize;
            bgra[i..i + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
}

impl PageViewImpl {
    pub(super) fn new(sh: Arc<Shared>) -> PageViewImpl {
        PageViewImpl {
            sh,
            active: false,
            input: PageInput::new(),
            frame: Arc::new(Mutex::new(Frame::default())),
            stop: Arc::new(AtomicBool::new(true)),
            base: Arc::new(AtomicI64::new(0)),
            pressed: false,
            last_cursor: (0.0, 0.0),
        }
    }

    fn cdp(&self, method: &str, params: serde_json::Value) {
        self.sh.send(Cmd::Cdp {
            method: method.into(),
            params: params.to_string(),
            reply: None,
        });
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Mouse(PageMouse::Move(x, y)) => self.cdp(
                "Input.dispatchMouseEvent",
                json!({"type":"mouseMoved","x":x,"y":y,"buttons": if self.pressed {1} else {0}}),
            ),
            Act::Mouse(PageMouse::Down(x, y)) => {
                self.pressed = true;
                self.cdp(
                    "Input.dispatchMouseEvent",
                    json!({"type":"mousePressed","x":x,"y":y,"button":"left","buttons":1,"clickCount":1}),
                );
            }
            Act::Mouse(PageMouse::Up(x, y)) => {
                self.pressed = false;
                self.cdp(
                    "Input.dispatchMouseEvent",
                    json!({"type":"mouseReleased","x":x,"y":y,"button":"left","buttons":0,"clickCount":1}),
                );
            }
            Act::Mouse(PageMouse::Wheel(x, y, notches)) => self.cdp(
                "Input.dispatchMouseEvent",
                json!({"type":"mouseWheel","x":x,"y":y,"deltaX":0,"deltaY":-notches * 100.0}),
            ),
            Act::Key { hid, down } => {
                if let Some((vk, key, code)) = key_info(hid) {
                    let mut p = json!({
                        "type": if down {"rawKeyDown"} else {"keyUp"},
                        "windowsVirtualKeyCode": vk, "key": key, "code": code,
                    });
                    if down && hid == 0x28 {
                        p["type"] = json!("keyDown");
                        p["text"] = json!("\r");
                    }
                    self.cdp("Input.dispatchKeyEvent", p);
                }
            }
            Act::Text(t) => self.cdp("Input.insertText", json!({ "text": t })),
            Act::Back => self.back(),
        }
    }

    /// One page back, or out of the view when there is nowhere to go back to.
    fn back(&mut self) {
        let sh = self.sh.clone();
        let base = self.base.clone();
        let frame = self.frame.clone();
        std::thread::spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            sh.send(Cmd::Cdp {
                method: "Page.getNavigationHistory".into(),
                params: "{}".into(),
                reply: Some(tx),
            });
            let Ok(r) = rx.recv_timeout(Duration::from_secs(2)) else {
                return;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&r) else {
                return;
            };
            let cur = v["currentIndex"].as_i64().unwrap_or(0);
            if cur > base.load(Ordering::Relaxed) {
                if let Some(id) = v["entries"][(cur - 1) as usize]["id"].as_i64() {
                    sh.send(Cmd::Cdp {
                        method: "Page.navigateToHistoryEntry".into(),
                        params: json!({ "entryId": id }).to_string(),
                        reply: None,
                    });
                    return;
                }
            }
            // Nothing to go back to: tell the loop to leave (it polls `active`).
            frame.lock().unwrap_or_else(|e| e.into_inner()).fresh = false;
            sh.page_leave.store(true, Ordering::Relaxed);
        });
    }

    fn spawn_capture(&mut self) {
        self.stop = Arc::new(AtomicBool::new(false));
        let stop = self.stop.clone();
        let sh = self.sh.clone();
        let frame = self.frame.clone();
        std::thread::Builder::new()
            .name("vicetunes-pageview".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let (tx, rx) = std::sync::mpsc::channel();
                    sh.send(Cmd::Cdp {
                        method: "Page.captureScreenshot".into(),
                        params: json!({"format":"jpeg","quality":72,"optimizeForSpeed":true})
                            .to_string(),
                        reply: Some(tx),
                    });
                    if let Ok(r) = rx.recv_timeout(Duration::from_secs(3)) {
                        if let Some(px) = decode_shot(&r) {
                            let mut f = frame.lock().unwrap_or_else(|e| e.into_inner());
                            f.bgra = px;
                            f.fresh = true;
                        }
                    }
                    std::thread::sleep(CAPTURE_GAP);
                }
            })
            .ok();
    }
}

/// The CDP answer `{"data":"<base64 jpeg>"}` as a 512x1024 BGRA frame.
fn decode_shot(reply: &str) -> Option<Vec<u8>> {
    let v: serde_json::Value = serde_json::from_str(reply).ok()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(v["data"].as_str()?)
        .ok()?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
    let img = if img.width() == 512 && img.height() == 1024 {
        img.to_rgb8()
    } else {
        image::imageops::resize(
            &img.to_rgb8(),
            512,
            1024,
            image::imageops::FilterType::Triangle,
        )
    };
    let mut out = Vec::with_capacity(FRAME_BYTES);
    for p in img.pixels() {
        out.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    Some(out)
}

impl PageView for PageViewImpl {
    fn active(&self) -> bool {
        self.active
    }

    fn open(&mut self) {
        if self.active {
            return;
        }
        self.active = true;
        self.sh.page_leave.store(false, Ordering::Relaxed);
        self.input = PageInput::new();
        self.pressed = false;
        {
            let mut d = self.sh.lock();
            d.page_open = true;
            self.sh.want_render(&mut d);
        }
        self.cdp(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 512, "height": 1024, "deviceScaleFactor": 1, "mobile": false}),
        );
        self.cdp(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
        );
        // Remember where the history stands, so Back stops there.
        let sh = self.sh.clone();
        let base = self.base.clone();
        std::thread::spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            sh.send(Cmd::Cdp {
                method: "Page.getNavigationHistory".into(),
                params: "{}".into(),
                reply: Some(tx),
            });
            if let Ok(r) = rx.recv_timeout(Duration::from_secs(2)) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&r) {
                    base.store(v["currentIndex"].as_i64().unwrap_or(0), Ordering::Relaxed);
                }
            }
        });
        self.spawn_capture();
        self.sh.bump();
    }

    fn close(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.stop.store(true, Ordering::Relaxed);
        let mut out = Vec::new();
        self.input.release_all(&mut out);
        for a in out {
            self.act(a);
        }
        self.cdp("Emulation.clearDeviceMetricsOverride", json!({}));
        self.cdp(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": false}),
        );
        {
            let mut f = self.frame.lock().unwrap_or_else(|e| e.into_inner());
            f.bgra = Vec::new();
            f.fresh = false;
        }
        let mut d = self.sh.lock();
        d.page_open = false;
        d.render_until = std::time::Instant::now();
        drop(d);
        self.sh.bump();
    }

    fn input(&mut self, ev: InputEvent, now_ms: u64) {
        if self.sh.page_leave.swap(false, Ordering::Relaxed) {
            self.close();
            return;
        }
        let editing = self.sh.lock().page_editing;
        let mut out = Vec::new();
        self.input.event(ev, now_ms, editing, &mut out);
        for a in out {
            self.act(a);
        }
    }

    fn tick(&mut self, now_ms: u64) {
        if self.sh.page_leave.swap(false, Ordering::Relaxed) {
            self.close();
            return;
        }
        let mut out = Vec::new();
        self.input.tick(now_ms, &mut out);
        for a in out {
            self.act(a);
        }
    }

    fn needs_ticks(&self) -> bool {
        self.input.needs_ticks()
    }

    fn take_frame(&mut self, out: &mut [u8]) -> bool {
        let cur = self.input.cursor();
        let moved = cur != self.last_cursor;
        let mut f = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        if (!f.fresh && !moved) || f.bgra.len() != FRAME_BYTES || out.len() != FRAME_BYTES {
            return false;
        }
        f.fresh = false;
        out.copy_from_slice(&f.bgra);
        drop(f);
        self.last_cursor = cur;
        draw_cursor(out, cur.0.min(FRAME_W), cur.1.min(FRAME_H));
        true
    }
}
