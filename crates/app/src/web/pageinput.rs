//! Raw phone input to page actions for the fallback page view: mouse, wheel, typing, a pad
//! cursor and back. Pure logic with the clock as a parameter (unit-tested).
//!
//! Typed characters pass straight through to the page and are never stored or logged here: the
//! only state kept is "is a printable key waiting for its Text event" (at most one character, for
//! 30 ms) and the modifier keys.

use vphone_proto::pad::PadButton;
use vphone_proto::InputEvent;

/// A mouse event for the page; positions are pixels of the 512x1024 frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PageMouse {
    Move(f32, f32),
    Down(f32, f32),
    Up(f32, f32),
    /// Wheel at a position; positive = up (the page scrolls up).
    Wheel(f32, f32, f32),
}

pub const FRAME_W: f32 = 512.0;
pub const FRAME_H: f32 = 1024.0;
/// Cursor speed at full stick deflection, in frame pixels per second.
const CURSOR_SPEED: f32 = 700.0;
const DPAD_STEP: f32 = 28.0;
const SCROLL_NOTCHES_PER_S: f32 = 10.0;
const DEAD: f32 = 0.2;
/// A printable key waits this long for the Text event the runner may send for it.
const TEXT_WAIT_MS: u64 = 30;

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Mouse(PageMouse),
    /// A key that is not text (HID usage).
    Key {
        hid: u32,
        down: bool,
    },
    Text(String),
    Back,
}

#[derive(Default)]
pub struct PageInput {
    cursor: (f32, f32),
    stick: (f32, f32),
    scroll: f32,
    touch_down: bool,
    a_down: bool,
    shift: bool,
    ctrl: bool,
    /// A printable key (character) waiting for a Text event; the time it went down.
    pending: Option<(char, u64)>,
    last_tick: u64,
}

fn printable(hid: u32, shift: bool) -> Option<char> {
    let (lo, hi) = match hid {
        0x04..=0x1D => (b'a' + (hid - 4) as u8, b'A' + (hid - 4) as u8),
        0x1E..=0x26 => (
            b'1' + (hid - 0x1E) as u8,
            b"!@#$%^&*("[(hid - 0x1E) as usize],
        ),
        0x27 => (b'0', b')'),
        0x2C => (b' ', b' '),
        0x2D => (b'-', b'_'),
        0x2E => (b'=', b'+'),
        0x2F => (b'[', b'{'),
        0x30 => (b']', b'}'),
        0x31 => (b'\\', b'|'),
        0x33 => (b';', b':'),
        0x34 => (b'\'', b'"'),
        0x35 => (b'`', b'~'),
        0x36 => (b',', b'<'),
        0x37 => (b'.', b'>'),
        0x38 => (b'/', b'?'),
        _ => return None,
    };
    Some(if shift { hi } else { lo } as char)
}

/// Keys the page gets as key events (they have no text).
fn is_nav_key(hid: u32) -> bool {
    matches!(hid, 0x28 | 0x2A | 0x2B | 0x4A..=0x52)
}

impl PageInput {
    pub fn new() -> PageInput {
        PageInput {
            cursor: (FRAME_W / 2.0, FRAME_H / 2.0),
            ..Default::default()
        }
    }

    pub fn cursor(&self) -> (f32, f32) {
        self.cursor
    }

    pub fn needs_ticks(&self) -> bool {
        self.stick.0.abs() > DEAD
            || self.stick.1.abs() > DEAD
            || self.scroll.abs() > DEAD
            || self.pending.is_some()
    }

    fn move_to(&mut self, x: f32, y: f32) {
        self.cursor = (x.clamp(0.0, FRAME_W - 1.0), y.clamp(0.0, FRAME_H - 1.0));
    }

    /// Release everything (focus lost): a pressed button is released where it went down.
    pub fn release_all(&mut self, out: &mut Vec<Act>) {
        self.stick = (0.0, 0.0);
        self.scroll = 0.0;
        self.pending = None;
        self.shift = false;
        self.ctrl = false;
        if self.touch_down || self.a_down {
            self.touch_down = false;
            self.a_down = false;
            out.push(Act::Mouse(PageMouse::Up(self.cursor.0, self.cursor.1)));
        }
    }

    /// `editing`: a text field of the page has the focus, so Backspace deletes there.
    pub fn event(&mut self, ev: InputEvent, now: u64, editing: bool, out: &mut Vec<Act>) {
        match ev {
            InputEvent::Hover { x, y } => {
                self.move_to(x * (FRAME_W - 1.0), y * (FRAME_H - 1.0));
                out.push(Act::Mouse(PageMouse::Move(self.cursor.0, self.cursor.1)));
            }
            InputEvent::Touch { id, x, y } => {
                if id & 3 != 0 {
                    return;
                }
                self.move_to(x * (FRAME_W - 1.0), y * (FRAME_H - 1.0));
                let (cx, cy) = self.cursor;
                if self.touch_down {
                    out.push(Act::Mouse(PageMouse::Move(cx, cy)));
                } else {
                    self.touch_down = true;
                    out.push(Act::Mouse(PageMouse::Move(cx, cy)));
                    out.push(Act::Mouse(PageMouse::Down(cx, cy)));
                }
            }
            InputEvent::TouchUp { id, x, y } => {
                if id & 3 != 0 || !self.touch_down {
                    return;
                }
                self.move_to(x * (FRAME_W - 1.0), y * (FRAME_H - 1.0));
                self.touch_down = false;
                out.push(Act::Mouse(PageMouse::Up(self.cursor.0, self.cursor.1)));
            }
            InputEvent::Wheel { notches } => {
                if notches != 0.0 {
                    out.push(Act::Mouse(PageMouse::Wheel(
                        self.cursor.0,
                        self.cursor.1,
                        notches,
                    )));
                }
            }
            InputEvent::PadButtonDown { bit } => match PadButton::from_bit(bit) {
                Some(PadButton::A) if !self.a_down => {
                    self.a_down = true;
                    out.push(Act::Mouse(PageMouse::Down(self.cursor.0, self.cursor.1)));
                }
                Some(PadButton::B) => out.push(Act::Back),
                Some(
                    d @ (PadButton::DPadUp
                    | PadButton::DPadDown
                    | PadButton::DPadLeft
                    | PadButton::DPadRight),
                ) => {
                    let (dx, dy) = match d {
                        PadButton::DPadUp => (0.0, -DPAD_STEP),
                        PadButton::DPadDown => (0.0, DPAD_STEP),
                        PadButton::DPadLeft => (-DPAD_STEP, 0.0),
                        _ => (DPAD_STEP, 0.0),
                    };
                    self.move_to(self.cursor.0 + dx, self.cursor.1 + dy);
                    out.push(Act::Mouse(PageMouse::Move(self.cursor.0, self.cursor.1)));
                }
                _ => {}
            },
            InputEvent::PadButtonUp { bit } => {
                if PadButton::from_bit(bit) == Some(PadButton::A) && self.a_down {
                    self.a_down = false;
                    out.push(Act::Mouse(PageMouse::Up(self.cursor.0, self.cursor.1)));
                }
            }
            InputEvent::PadAxis { axis, value } => match axis {
                0 => self.stick.0 = value,
                1 => self.stick.1 = value,
                3 => self.scroll = value,
                _ => {}
            },
            InputEvent::KeyDown { hid } => self.key(hid, true, now, editing, out),
            InputEvent::KeyUp { hid } => self.key(hid, false, now, editing, out),
            InputEvent::Text { unit } => {
                // The runner sends text: it knows the real keyboard layout, so it wins.
                self.pending = None;
                if let Some(c) = char::from_u32(unit) {
                    if !c.is_control() {
                        out.push(Act::Text(c.to_string()));
                    }
                } else if let Some(c) = char::decode_utf16([unit as u16])
                    .next()
                    .and_then(Result::ok)
                {
                    out.push(Act::Text(c.to_string()));
                }
            }
            InputEvent::FocusLost => self.release_all(out),
            InputEvent::Unknown(_) => {}
        }
    }

    fn key(&mut self, hid: u32, down: bool, now: u64, editing: bool, out: &mut Vec<Act>) {
        match hid {
            0xE1 | 0xE5 => self.shift = down,
            0xE0 | 0xE4 => self.ctrl = down,
            0x29 => {
                if down {
                    out.push(Act::Back);
                }
            }
            0x2A if !editing => {
                if down {
                    out.push(Act::Back);
                }
            }
            h if is_nav_key(h) => out.push(Act::Key { hid: h, down }),
            0x4C => out.push(Act::Key { hid, down }),
            h => {
                if down && !self.ctrl {
                    if let Some(c) = printable(h, self.shift) {
                        // The runner's Text event for this key (if it sends any) follows at once.
                        self.pending = Some((c, now));
                    }
                }
            }
        }
    }

    /// Time passes: stick movement, held scroll, and printable keys whose Text never came.
    pub fn tick(&mut self, now: u64, out: &mut Vec<Act>) {
        let dt = (now.saturating_sub(self.last_tick)).min(100) as f32 / 1000.0;
        self.last_tick = now;
        if let Some((c, at)) = self.pending {
            if now.saturating_sub(at) >= TEXT_WAIT_MS {
                self.pending = None;
                out.push(Act::Text(c.to_string()));
            }
        }
        let curve = |v: f32| {
            if v.abs() < DEAD {
                0.0
            } else {
                v.signum() * ((v.abs() - DEAD) / (1.0 - DEAD)).powi(2)
            }
        };
        let (sx, sy) = (curve(self.stick.0), curve(self.stick.1));
        if sx != 0.0 || sy != 0.0 {
            self.move_to(
                self.cursor.0 + sx * CURSOR_SPEED * dt,
                self.cursor.1 - sy * CURSOR_SPEED * dt,
            );
            // Holding A while moving drags: the page sees `buttons` set (see PageView).
            out.push(Act::Mouse(PageMouse::Move(self.cursor.0, self.cursor.1)));
        }
        let sc = curve(self.scroll);
        if sc != 0.0 {
            out.push(Act::Mouse(PageMouse::Wheel(
                self.cursor.0,
                self.cursor.1,
                sc * SCROLL_NOTCHES_PER_S * dt,
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut PageInput, evs: &[(InputEvent, u64)], editing: bool) -> Vec<Act> {
        let mut out = Vec::new();
        for (e, t) in evs {
            p.event(*e, *t, editing, &mut out);
        }
        out
    }

    #[test]
    fn back_keys_and_the_editing_exception() {
        let mut p = PageInput::new();
        let esc = [(InputEvent::KeyDown { hid: 0x29 }, 0)];
        assert_eq!(run(&mut p, &esc, false), [Act::Back]);
        assert_eq!(run(&mut p, &esc, true), [Act::Back], "Esc always goes back");
        let bs = [(InputEvent::KeyDown { hid: 0x2A }, 0)];
        assert_eq!(run(&mut p, &bs, false), [Act::Back]);
        assert_eq!(
            run(&mut p, &bs, true),
            [Act::Key {
                hid: 0x2A,
                down: true
            }],
            "Backspace deletes in a text field"
        );
        let b = [(InputEvent::PadButtonDown { bit: 13 }, 0)];
        assert_eq!(run(&mut p, &b, false), [Act::Back]);
    }

    #[test]
    fn touch_becomes_move_down_up() {
        let mut p = PageInput::new();
        let out = run(
            &mut p,
            &[
                (
                    InputEvent::Touch {
                        id: 0,
                        x: 0.5,
                        y: 0.5,
                    },
                    0,
                ),
                (
                    InputEvent::Touch {
                        id: 0,
                        x: 0.5,
                        y: 0.6,
                    },
                    10,
                ),
                (
                    InputEvent::TouchUp {
                        id: 0,
                        x: 0.5,
                        y: 0.6,
                    },
                    20,
                ),
                (
                    InputEvent::Touch {
                        id: 1,
                        x: 0.1,
                        y: 0.1,
                    },
                    30,
                ),
            ],
            false,
        );
        assert!(matches!(out[0], Act::Mouse(PageMouse::Move(..))));
        assert!(matches!(out[1], Act::Mouse(PageMouse::Down(..))));
        assert!(matches!(out[2], Act::Mouse(PageMouse::Move(..))));
        assert!(matches!(out[3], Act::Mouse(PageMouse::Up(..))));
        assert_eq!(out.len(), 4, "other fingers are ignored");
    }

    #[test]
    fn typing_prefers_text_events_and_falls_back_to_keys() {
        let mut p = PageInput::new();
        // The runner sends the key and then its text: only the text is typed.
        let mut out = run(
            &mut p,
            &[
                (InputEvent::KeyDown { hid: 0x04 }, 0),
                (InputEvent::Text { unit: 0x61 }, 1),
            ],
            false,
        );
        p.tick(100, &mut out);
        assert_eq!(out, [Act::Text("a".into())]);
        // A layout the runner does not send text for: the key's own character after a moment.
        let mut out = run(
            &mut p,
            &[
                (InputEvent::KeyDown { hid: 0xE1 }, 200),
                (InputEvent::KeyDown { hid: 0x05 }, 201),
            ],
            false,
        );
        assert!(out.is_empty());
        p.tick(210, &mut out);
        assert!(out.is_empty(), "still waiting for a possible Text event");
        p.tick(240, &mut out);
        assert_eq!(out, [Act::Text("B".into())]);
        // Ctrl+key is a shortcut, not text.
        let mut out = run(
            &mut p,
            &[
                (InputEvent::KeyDown { hid: 0xE0 }, 300),
                (InputEvent::KeyDown { hid: 0x04 }, 301),
            ],
            false,
        );
        p.tick(400, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn enter_and_arrows_are_key_events() {
        let mut p = PageInput::new();
        let out = run(
            &mut p,
            &[
                (InputEvent::KeyDown { hid: 0x28 }, 0),
                (InputEvent::KeyUp { hid: 0x28 }, 5),
                (InputEvent::KeyDown { hid: 0x51 }, 9),
            ],
            false,
        );
        assert_eq!(
            out,
            [
                Act::Key {
                    hid: 0x28,
                    down: true
                },
                Act::Key {
                    hid: 0x28,
                    down: false
                },
                Act::Key {
                    hid: 0x51,
                    down: true
                }
            ]
        );
    }

    #[test]
    fn pad_cursor_moves_clamps_clicks_and_scrolls() {
        let mut p = PageInput::new();
        let mut out = Vec::new();
        p.tick(0, &mut out);
        p.event(
            InputEvent::PadAxis {
                axis: 0,
                value: 1.0,
            },
            0,
            false,
            &mut out,
        );
        for t in 1..=100 {
            p.tick(t * 20, &mut out);
        }
        assert_eq!(p.cursor().0, FRAME_W - 1.0, "stops at the right edge");
        assert!((p.cursor().1 - FRAME_H / 2.0).abs() < 0.01);
        out.clear();
        p.event(
            InputEvent::PadAxis {
                axis: 0,
                value: 0.1,
            },
            3000,
            false,
            &mut out,
        );
        p.tick(3020, &mut out);
        assert!(out.is_empty(), "inside the dead zone nothing moves");
        // A clicks where the cursor is
        p.event(InputEvent::PadButtonDown { bit: 12 }, 3100, false, &mut out);
        p.event(InputEvent::PadButtonUp { bit: 12 }, 3150, false, &mut out);
        assert!(matches!(out[0], Act::Mouse(PageMouse::Down(x, _)) if x == FRAME_W - 1.0));
        assert!(matches!(out[1], Act::Mouse(PageMouse::Up(..))));
        // right stick up scrolls up
        out.clear();
        p.event(
            InputEvent::PadAxis {
                axis: 3,
                value: 1.0,
            },
            3200,
            false,
            &mut out,
        );
        p.tick(3300, &mut out);
        assert!(matches!(out.last(), Some(Act::Mouse(PageMouse::Wheel(_, _, n))) if *n > 0.0));
    }

    #[test]
    fn focus_lost_releases_a_held_button() {
        let mut p = PageInput::new();
        let mut out = Vec::new();
        p.event(InputEvent::PadButtonDown { bit: 12 }, 0, false, &mut out);
        out.clear();
        p.event(InputEvent::FocusLost, 5, false, &mut out);
        assert!(matches!(out[..], [Act::Mouse(PageMouse::Up(..))]));
        out.clear();
        p.event(InputEvent::FocusLost, 6, false, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn no_input_logging_in_web_mode() {
        // Keystrokes must never reach a log in this mode (M7 rule): the web module has no input log
        // and nothing here logs events.
        for (name, src) in [
            ("pageinput", include_str!("pageinput.rs")),
            ("backend", include_str!("backend.rs")),
            ("pageview", include_str!("pageview.rs")),
            ("run", include_str!("run.rs")),
        ] {
            let code: String = src.split("#[cfg(test)]").next().unwrap().to_string();
            assert!(!code.contains("InputLog"), "{name}");
            assert!(!code.contains("inputlog"), "{name}");
            assert!(
                !code.lines().any(|l| l.contains("log::")
                    && (l.contains("hid") || l.contains("text") || l.contains("Text"))),
                "{name}: a log line mentions keys or text"
            );
        }
    }
}
