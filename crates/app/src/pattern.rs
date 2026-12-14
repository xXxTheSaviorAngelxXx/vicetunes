//! The animated M0 test pattern: everything is drawn with `vphone_proto::draw`, no assets.

use std::collections::VecDeque;
use vphone_proto::draw::{Canvas, BORDER, MARKERS};
use vphone_proto::event::{axis_name, pad_button_name};
use vphone_proto::layout::{app_flags, host_flags, FRAME_BYTES, FRAME_HEIGHT, FRAME_WIDTH};
use vphone_proto::pad::{PadAxis, PadButton};
use vphone_proto::runner::{HID_BACKSPACE, HID_ESCAPE};
use vphone_proto::{hid, InputEvent};

const W: i32 = FRAME_WIDTH as i32;
const H: i32 = FRAME_HEIGHT as i32;

const BG: [u8; 3] = [0x0B, 0x0B, 0x12];
const GRID_MINOR: [u8; 3] = [0x1E, 0x1A, 0x33];
const GRID_MAJOR: [u8; 3] = [0x3A, 0x34, 0x66];
const TEXT: [u8; 3] = [0xF5, 0xF3, 0xFF];
const DIM: [u8; 3] = [0xB9, 0xB5, 0xD6];
const PINK: [u8; 3] = [0xFF, 0x4F, 0xA3];
const CYAN: [u8; 3] = [0x2E, 0xE6, 0xF2];
/// Crosshair colour per finger slot.
pub const SLOT_COLOURS: [[u8; 3]; 4] = [[255, 0, 255], [0, 255, 255], [255, 128, 0], [160, 255, 0]];

const BARS_Y: i32 = 56;
const BARS_H: i32 = 128;
const TRACK_Y: i32 = 192;
const TRACK_H: i32 = 32;
const BAR_W: i32 = 24;
const PANEL_Y: i32 = 236;
const PANEL_H: i32 = 420;
const EVENT_LINES: usize = 8;

/// HID usage of Enter, which opens the demo sub-screen.
const HID_ENTER: u32 = 0x28;

/// Which demo screen the pattern is on. `Top` sets `APP_AT_TOP_LEVEL`, `Sub` clears it: a back
/// input on `Sub` returns to `Top` and the runner keeps it from the game; on `Top` the runner
/// also passes it to the game, which closes the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Top,
    Sub,
}

/// Where the animated bar is for a tick count.
pub fn bar_x(tick: u32) -> i32 {
    ((tick as i32) * 8) % (W - BAR_W)
}

/// Last touch for the crosshair.
#[derive(Clone, Copy, Debug)]
pub struct Touch {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub down: bool,
}

/// Everything the pattern shows besides the static base image.
pub struct PatternState {
    base: Vec<u8>,
    frame: Vec<u8>,
    pub tick: u32,
    pub touch: Option<Touch>,
    pub hover: Option<(f32, f32)>,
    pub host_flags: u32,
    pub app_flags: u32,
    pub pid: u32,
    pub screen: Screen,
    /// Pad buttons currently held, as a mask of `1 << button id`.
    pub pad_buttons: u32,
    /// Latest pad axis values by axis id.
    pub pad_axes: [f32; 6],
    events: VecDeque<String>,
    event_count: u64,
}

impl PatternState {
    pub fn new(pid: u32, app_flags: u32) -> PatternState {
        let mut base = vec![0u8; FRAME_BYTES];
        draw_base(&mut base);
        PatternState {
            frame: base.clone(),
            base,
            tick: 0,
            touch: None,
            hover: None,
            host_flags: 0,
            app_flags,
            pid,
            screen: Screen::Top,
            pad_buttons: 0,
            pad_axes: [0.0; 6],
            events: VecDeque::new(),
            event_count: 0,
        }
    }

    /// Update the state for one input event and remember a short description for the screen.
    /// Returns the new screen if this event switched it (the caller then updates `app_flags`).
    pub fn apply(&mut self, ev: InputEvent) -> Option<Screen> {
        let mut switched = None;
        match ev {
            InputEvent::Touch { id, x, y } => {
                self.touch = Some(Touch {
                    id,
                    x,
                    y,
                    down: true,
                });
            }
            InputEvent::TouchUp { id, x, y } => {
                self.touch = Some(Touch {
                    id,
                    x,
                    y,
                    down: false,
                });
            }
            InputEvent::Hover { x, y } => self.hover = Some((x, y)),
            InputEvent::PadButtonDown { bit } => {
                if bit < 32 {
                    self.pad_buttons |= 1 << bit;
                }
            }
            InputEvent::PadButtonUp { bit } => {
                if bit < 32 {
                    self.pad_buttons &= !(1 << bit);
                }
            }
            InputEvent::PadAxis { axis, value } => {
                if let Some(a) = PadAxis::from_id(axis) {
                    self.pad_axes[a.id() as usize] = value;
                }
            }
            InputEvent::FocusLost => {
                if let Some(t) = &mut self.touch {
                    t.down = false;
                }
                self.pad_buttons = 0;
                self.pad_axes = [0.0; 6];
            }
            _ => {}
        }
        let open = matches!(ev, InputEvent::KeyDown { hid: HID_ENTER })
            || matches!(ev, InputEvent::PadButtonDown { bit } if bit == PadButton::A.bit());
        let back = matches!(
            ev,
            InputEvent::KeyDown {
                hid: HID_ESCAPE | HID_BACKSPACE
            }
        ) || matches!(ev, InputEvent::PadButtonDown { bit } if bit == PadButton::B.bit());
        match self.screen {
            Screen::Top if open => switched = Some(Screen::Sub),
            Screen::Sub if back => switched = Some(Screen::Top),
            _ => {}
        }
        if let Some(s) = switched {
            self.screen = s;
        }
        self.event_count += 1;
        self.events
            .push_back(format!("{} {}", self.event_count, short(ev)));
        while self.events.len() > EVENT_LINES {
            self.events.pop_front();
        }
        switched
    }

    /// Compose the frame that will carry `seq`. Returns the BGRA pixels.
    pub fn render(&mut self, seq: u32) -> &[u8] {
        self.frame.copy_from_slice(&self.base);
        let mut cv = Canvas::new(&mut self.frame, FRAME_WIDTH, FRAME_HEIGHT);

        // moving bar
        cv.fill_rect(bar_x(self.tick), TRACK_Y, BAR_W, TRACK_H, PINK);

        // info panel
        cv.fill_rect(8, PANEL_Y, W - 16, PANEL_H, BG);
        cv.stroke_rect(8, PANEL_Y, W - 16, PANEL_H, 1, GRID_MAJOR);
        cv.text(16, PANEL_Y + 8, 4, &format!("SEQ {seq}"), TEXT);
        cv.text(
            16,
            PANEL_Y + 44,
            2,
            &format!("PID {}  TICK {}", self.pid, self.tick),
            DIM,
        );
        cv.text(
            16,
            PANEL_Y + 64,
            2,
            &format!("HOST {}", host_text(self.host_flags)),
            CYAN,
        );
        cv.text(
            16,
            PANEL_Y + 84,
            2,
            &format!("APP  {}", app_text(self.app_flags)),
            CYAN,
        );
        let (screen, hint) = match self.screen {
            Screen::Top => ("TOP LEVEL", "A OPENS SUB, B CLOSES PHONE"),
            Screen::Sub => ("SUB SCREEN", "B OR ESC GOES BACK"),
        };
        cv.text(16, PANEL_Y + 104, 2, &format!("{screen}: {hint}"), PINK);
        let touch = match self.touch {
            Some(t) => format!(
                "TOUCH {} {} {:.3} {:.3}",
                t.id & 3,
                if t.down { "DOWN" } else { "UP" },
                t.x,
                t.y
            ),
            None => "TOUCH -".to_string(),
        };
        cv.text(16, PANEL_Y + 128, 2, &touch, TEXT);
        let hover = match self.hover {
            Some((x, y)) => format!("HOVER {x:.3} {y:.3}"),
            None => "HOVER -".to_string(),
        };
        cv.text(16, PANEL_Y + 148, 2, &hover, TEXT);
        for (i, line) in pad_lines(self.pad_buttons, &self.pad_axes)
            .iter()
            .enumerate()
        {
            cv.text(16, PANEL_Y + 172 + i as i32 * 20, 2, line, CYAN);
        }
        cv.text(16, PANEL_Y + 232, 2, "LAST EVENTS:", DIM);
        for (i, line) in self.events.iter().enumerate() {
            let c = if i + 1 == self.events.len() {
                PINK
            } else {
                TEXT
            };
            cv.text(16, PANEL_Y + 252 + i as i32 * 20, 2, line, c);
        }

        // hover marker and touch crosshair on top of everything except the border
        if let Some((hx, hy)) = self.hover {
            let (px, py) = to_px(hx, hy);
            cv.stroke_rect(px - 6, py - 6, 13, 13, 2, CYAN);
        }
        if let Some(t) = self.touch {
            let (px, py) = to_px(t.x, t.y);
            let c = SLOT_COLOURS[(t.id & 3) as usize];
            cv.fill_rect(0, py, W, 1, c);
            cv.fill_rect(px, 0, 1, H, c);
            cv.stroke_rect(px - 12, py - 12, 25, 25, 2, c);
            if t.down {
                cv.fill_rect(px - 3, py - 3, 7, 7, c);
            }
        }

        // border last so cropped or offset output is obvious
        cv.stroke_rect(0, 0, W, H, BORDER, [255, 255, 255]);
        &self.frame
    }
}

/// Normalised position to pixel position (clamped like the protocol says).
pub fn to_px(x: f32, y: f32) -> (i32, i32) {
    let px = (x.clamp(0.0, 1.0) * (W - 1) as f32).round() as i32;
    let py = (y.clamp(0.0, 1.0) * (H - 1) as f32).round() as i32;
    (px, py)
}

fn host_text(f: u32) -> String {
    let mut s = format!("0x{f:02X}");
    for (bit, name) in [
        (host_flags::PHONE_UP, "UP"),
        (host_flags::APP_VISIBLE, "APP"),
        (host_flags::RAW_MODE_ACTIVE, "RAWMODE"),
        (host_flags::LANDSCAPE, "LAND"),
    ] {
        if f & bit != 0 {
            s.push(' ');
            s.push_str(name);
        }
    }
    s
}

fn app_text(f: u32) -> String {
    let mut s = format!("0x{f:02X}");
    for (bit, name) in [
        (app_flags::RAW_INPUT, "RAW"),
        (app_flags::ACTIVE, "ACTIVE"),
        (app_flags::AT_TOP_LEVEL, "TOP"),
    ] {
        if f & bit != 0 {
            s.push(' ');
            s.push_str(name);
        }
    }
    s
}

/// The three pad lines of the panel: held buttons, sticks and triggers. Stick Y is shown as
/// received (up positive).
pub fn pad_lines(buttons: u32, axes: &[f32; 6]) -> [String; 3] {
    let held: Vec<&str> = PadButton::ALL
        .iter()
        .filter(|b| buttons & (1 << b.bit()) != 0)
        .map(|b| b.short())
        .collect();
    let btn = if held.is_empty() {
        "PAD -".to_string()
    } else {
        format!("PAD {}", held.join(" "))
    };
    [
        btn,
        format!(
            "L {:+.2} {:+.2}  R {:+.2} {:+.2}",
            axes[PadAxis::LeftX.id() as usize],
            axes[PadAxis::LeftY.id() as usize],
            axes[PadAxis::RightX.id() as usize],
            axes[PadAxis::RightY.id() as usize]
        ),
        format!(
            "LT {:.2}  RT {:.2}",
            axes[PadAxis::LeftTrigger.id() as usize],
            axes[PadAxis::RightTrigger.id() as usize]
        ),
    ]
}

/// Short on-screen description of an event (fits 40 characters at scale 2).
fn short(ev: InputEvent) -> String {
    match ev {
        InputEvent::Touch { id, x, y } => format!("TOUCH {} {x:.3} {y:.3}", id & 3),
        InputEvent::TouchUp { id, x, y } => format!("TOUCH UP {} {x:.3} {y:.3}", id & 3),
        InputEvent::KeyDown { hid: h } => format!("KEY DOWN {}", hid::key_name(h)),
        InputEvent::KeyUp { hid: h } => format!("KEY UP {}", hid::key_name(h)),
        InputEvent::Hover { x, y } => format!("HOVER {x:.3} {y:.3}"),
        InputEvent::Wheel { notches } => format!("WHEEL {notches:+.1}"),
        InputEvent::PadButtonDown { bit } => format!("PAD DOWN {}", pad_button_name(bit)),
        InputEvent::PadButtonUp { bit } => format!("PAD UP {}", pad_button_name(bit)),
        InputEvent::PadAxis { axis, value } => format!("AXIS {} {value:+.2}", axis_name(axis)),
        InputEvent::Text { unit } => match char::from_u32(unit) {
            Some(c) if !c.is_control() && c.is_ascii() => format!("TEXT '{c}'"),
            _ => format!("TEXT U+{unit:04X}"),
        },
        InputEvent::FocusLost => "FOCUS LOST".to_string(),
        InputEvent::Unknown(r) => format!("UNKNOWN KIND {}", r.kind),
    }
}

/// Static part: background, grid, colour bars, ramps, corner markers, titles.
fn draw_base(buf: &mut [u8]) {
    let mut cv = Canvas::new(buf, FRAME_WIDTH, FRAME_HEIGHT);
    cv.clear(BG);

    // 16 px grid, brighter every 64 px
    for x in (0..W).step_by(16) {
        cv.fill_rect(
            x,
            0,
            1,
            H,
            if x % 64 == 0 { GRID_MAJOR } else { GRID_MINOR },
        );
    }
    for y in (0..H).step_by(16) {
        cv.fill_rect(
            0,
            y,
            W,
            1,
            if y % 64 == 0 { GRID_MAJOR } else { GRID_MINOR },
        );
    }

    // titles
    cv.text(60, 6, 3, "VICETUNES M1", TEXT);
    cv.text(60, 32, 2, "512X1024 BGRA TEST", DIM);

    // colour bars: white yellow cyan green magenta red blue black
    let bars: [[u8; 3]; 8] = [
        [255, 255, 255],
        [255, 255, 0],
        [0, 255, 255],
        [0, 255, 0],
        [255, 0, 255],
        [255, 0, 0],
        [0, 0, 255],
        [0, 0, 0],
    ];
    for (i, c) in bars.iter().enumerate() {
        cv.fill_rect(i as i32 * 64, BARS_Y, 64, BARS_H, *c);
    }
    // grey strip under the bars shows horizontal banding / scaling
    for i in 0..32 {
        let g = (i * 255 / 31) as u8;
        cv.fill_rect(i * 16, BARS_Y + BARS_H, 16, 8, [g, g, g]);
    }

    // moving-bar track
    cv.fill_rect(0, TRACK_Y, W, TRACK_H, [0x1E, 0x1A, 0x33]);
    cv.text(8, TRACK_Y, 1, "10 HZ BAR", DIM);

    // 16-step grey ramp and a gamma check: 1 px black/white checker beside solid 188 (sRGB 50%)
    let ramp_y = 760;
    cv.text(16, ramp_y - 16, 2, "GREY RAMP / GAMMA", DIM);
    for i in 0..16 {
        let g = (i * 255 / 15) as u8;
        cv.fill_rect(16 + i * 24, ramp_y, 24, 64, [g, g, g]);
    }
    cv.stroke_rect(15, ramp_y - 1, 16 * 24 + 2, 66, 1, GRID_MAJOR);
    let gx = 16 + 16 * 24 + 24;
    for y in 0..64 {
        for x in 0..32 {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            cv.put(gx + x, ramp_y + y, [v, v, v]);
        }
    }
    cv.fill_rect(gx + 32, ramp_y, 32, 64, [188, 188, 188]);
    cv.text(gx, ramp_y + 68, 1, "CHECK=188", DIM);

    // pure channel ramps
    for (row, chan) in [0usize, 1, 2].into_iter().enumerate() {
        for i in 0..32 {
            let v = (i * 255 / 31) as u8;
            let mut c = [0u8; 3];
            c[chan] = v;
            cv.fill_rect(i * 16, ramp_y + 90 + row as i32 * 12, 16, 12, c);
        }
    }

    // scale reference: 100 px ruler along the bottom edge
    cv.text(60, H - 58, 2, "16 PX GRID  EDGE 2 PX WHITE", DIM);
    cv.text(60, H - 36, 2, "TL RED TR GREEN BL BLUE BR YEL", DIM);

    for m in MARKERS {
        m.draw(&mut cv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vphone_proto::draw::read_rgb;

    #[test]
    fn markers_have_expected_colours() {
        let mut p = PatternState::new(1, 3);
        let f = p.render(1).to_vec();
        for m in MARKERS {
            assert_eq!(
                read_rgb(&f, FRAME_WIDTH, m.sample.0, m.sample.1),
                Some(m.colour),
                "{}",
                m.label
            );
        }
        assert_eq!(read_rgb(&f, FRAME_WIDTH, 0, 0), Some([255, 255, 255]));
    }

    #[test]
    fn crosshair_and_bar_change_frame() {
        let mut p = PatternState::new(1, 3);
        let a = p.render(1).to_vec();
        p.tick = 5;
        let b = p.render(1).to_vec();
        assert_ne!(a, b);
        p.apply(InputEvent::Touch {
            id: 0,
            x: 0.5,
            y: 0.5,
        });
        let c = p.render(1).to_vec();
        let (px, py) = to_px(0.5, 0.5);
        assert_eq!(
            read_rgb(&c, FRAME_WIDTH, px as u32, py as u32),
            Some(SLOT_COLOURS[0])
        );
        assert_ne!(b, c);
    }

    #[test]
    fn seq_text_changes_frame() {
        let mut p = PatternState::new(1, 3);
        let a = p.render(1).to_vec();
        let b = p.render(2).to_vec();
        assert_ne!(a, b);
    }

    #[test]
    fn pad_state_is_tracked_and_drawn() {
        let mut p = PatternState::new(1, 3);
        let before = p.render(1).to_vec();
        p.apply(InputEvent::PadButtonDown { bit: 12 });
        p.apply(InputEvent::PadButtonDown { bit: 8 });
        p.apply(InputEvent::PadAxis {
            axis: 1,
            value: 0.5,
        });
        p.apply(InputEvent::PadAxis {
            axis: 5,
            value: 1.0,
        });
        assert_eq!(p.pad_buttons, (1 << 12) | (1 << 8));
        let lines = pad_lines(p.pad_buttons, &p.pad_axes);
        assert_eq!(lines[0], "PAD LB A");
        assert_eq!(lines[1], "L +0.00 +0.50  R +0.00 +0.00");
        assert_eq!(lines[2], "LT 0.00  RT 1.00");
        let after = p.render(1).to_vec();
        assert_ne!(before, after, "pad state changes the frame");
        p.apply(InputEvent::PadButtonUp { bit: 12 });
        assert_eq!(p.pad_buttons, 1 << 8);
        // an id this version does not define is ignored, not a crash
        p.apply(InputEvent::PadAxis {
            axis: 9,
            value: 1.0,
        });
        p.apply(InputEvent::PadButtonDown { bit: 40 });
        assert_eq!(p.pad_buttons, 1 << 8);
        p.apply(InputEvent::FocusLost);
        assert_eq!(p.pad_buttons, 0);
        assert_eq!(p.pad_axes, [0.0; 6]);
        assert_eq!(pad_lines(0, &[0.0; 6])[0], "PAD -");
    }

    #[test]
    fn pad_lines_fit_the_panel() {
        // 40 characters at scale 2 inside the 496 px panel
        let all = u32::MAX;
        for l in pad_lines(all, &[-1.0; 6]) {
            assert!(l.len() <= 60, "{l}");
        }
        let l = pad_lines(0, &[-1.0, -1.0, -1.0, -1.0, 1.0, 1.0]);
        assert!(l[1].len() <= 40 && l[2].len() <= 40, "{l:?}");
    }

    #[test]
    fn top_level_back_demo_switches_screens() {
        let mut p = PatternState::new(1, 7);
        assert_eq!(p.screen, Screen::Top);
        // back at top level does nothing in the app (the runner passes it to the game)
        assert_eq!(p.apply(InputEvent::KeyDown { hid: 0x29 }), None);
        assert_eq!(p.apply(InputEvent::PadButtonDown { bit: 13 }), None);
        // Enter and pad A open the sub-screen
        assert_eq!(
            p.apply(InputEvent::KeyDown { hid: 0x28 }),
            Some(Screen::Sub)
        );
        // opening again while in the sub-screen does nothing
        assert_eq!(p.apply(InputEvent::PadButtonDown { bit: 12 }), None);
        // each back input returns to the top level
        for back in [
            InputEvent::KeyDown { hid: 0x29 },
            InputEvent::KeyDown { hid: 0x2A },
            InputEvent::PadButtonDown { bit: 13 },
        ] {
            assert_eq!(p.apply(back), Some(Screen::Top), "{back:?}");
            assert_eq!(
                p.apply(InputEvent::PadButtonDown { bit: 12 }),
                Some(Screen::Sub)
            );
        }
        // releases never switch
        assert_eq!(p.apply(InputEvent::KeyUp { hid: 0x28 }), None);
    }
}
