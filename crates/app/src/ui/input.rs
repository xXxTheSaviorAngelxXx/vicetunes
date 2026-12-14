//! Only navigation controls reach the phone. Movement, camera, mouse and Menu
//! stay with the game. Search uses the phone's on-screen keyboard.

use super::nav::Dir;
use vphone_proto::pad::PadButton;
use vphone_proto::InputEvent;

/// Hold LB or RB at least this long and it is previous/next track instead of a tab switch.
pub const SHOULDER_HOLD_MS: u64 = 500;
/// Held direction: first repeat after this, then every [`REPEAT_MS`].
pub const REPEAT_DELAY_MS: u64 = 400;
pub const REPEAT_MS: u64 = 110;
const TRIGGER_REPEAT_DELAY_MS: u64 = 500;
const TRIGGER_REPEAT_MS: u64 = 250;
const TRIGGER_ON: f32 = 0.6;
const TRIGGER_OFF: f32 = 0.3;

/// What the hint bar shows glyphs for: the last kind of input used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum InputMode {
    /// Gamepad glyphs (A, B, X, Y, LB RB, View).
    Pad,
    /// Keyboard keys.
    #[default]
    Keys,
}

/// A semantic command for the controller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Move(Dir),
    Select,
    Back,
    /// Gamepad X: play/pause, remove, delete a letter or play, depending on the screen.
    PadX,
    /// Keyboard Delete.
    Delete,
    /// Keyboard Backspace: back, or delete a letter while typing.
    Backspace,
    /// Gamepad Y.
    Search,
    TabPrev,
    TabNext,
    PrevTrack,
    NextTrack,
    /// LT: seek back (on Search: jump to the keyboard).
    TriggerL,
    /// RT: seek forward.
    TriggerR,
    /// View button.
    OpenQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Key(u32),
    Pad(u32),
}

#[derive(Clone, Copy, Debug)]
struct ActiveDir {
    dir: Dir,
    next_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct Shoulder {
    since_ms: u64,
    fired: bool,
}

#[derive(Clone, Copy, Debug)]
struct TriggerState {
    down: bool,
    next_ms: u64,
}

#[derive(Debug, Default)]
pub struct Input {
    mode: InputMode,
    keys_down: Vec<u32>,
    pad_down: u32,
    dir_stack: Vec<(Source, Dir)>,
    active: Option<ActiveDir>,
    lb: Option<Shoulder>,
    rb: Option<Shoulder>,
    lt: Option<TriggerState>,
    rt: Option<TriggerState>,
}

impl Input {
    pub fn new() -> Input {
        Input::default()
    }

    pub fn mode(&self) -> InputMode {
        self.mode
    }

    /// True while anything is held that [`tick`](Self::tick) has to watch.
    pub fn needs_ticks(&self) -> bool {
        self.active.is_some()
            || self.lb.is_some()
            || self.rb.is_some()
            || self.lt.is_some_and(|t| t.down)
            || self.rt.is_some_and(|t| t.down)
    }

    fn shift(&self) -> bool {
        self.keys_down.iter().any(|&k| k == 0xE1 || k == 0xE5)
    }

    /// Release everything (kind 10, or the host flags dropping): nothing stays held, nothing fires.
    pub fn release_all(&mut self, _out: &mut Vec<Cmd>) {
        self.keys_down.clear();
        self.pad_down = 0;
        self.dir_stack.clear();
        self.active = None;
        self.lb = None;
        self.rb = None;
        self.lt = None;
        self.rt = None;
    }

    fn press_dir(&mut self, src: Source, dir: Dir, now: u64, out: &mut Vec<Cmd>) {
        self.dir_stack.retain(|&(s, _)| s != src);
        self.dir_stack.push((src, dir));
        self.active = Some(ActiveDir {
            dir,
            next_ms: now + REPEAT_DELAY_MS,
        });
        out.push(Cmd::Move(dir));
    }

    fn release_dir(&mut self, src: Source, now: u64) {
        self.dir_stack.retain(|&(s, _)| s != src);
        self.active = self.dir_stack.last().map(|&(_, dir)| ActiveDir {
            dir,
            next_ms: now + REPEAT_DELAY_MS,
        });
    }

    /// Feed one ring event.
    pub fn event(&mut self, ev: InputEvent, now: u64, out: &mut Vec<Cmd>) {
        match ev {
            InputEvent::KeyDown { hid } => {
                if !matches!(hid, 0x28..=0x2b | 0x4c | 0x4f..=0x52 | 0x58 | 0xe1 | 0xe5)
                    || self.keys_down.contains(&hid)
                {
                    return;
                }
                self.keys_down.push(hid);
                self.mode = InputMode::Keys;
                self.key_down(hid, now, out);
            }
            InputEvent::KeyUp { hid } => {
                self.keys_down.retain(|&k| k != hid);
                if arrow_dir(hid).is_some() {
                    self.release_dir(Source::Key(hid), now);
                }
            }
            InputEvent::PadButtonDown { bit } => {
                let Some(b) = PadButton::from_bit(bit) else {
                    return;
                };
                if self.pad_down & (1 << bit) != 0 {
                    return;
                }
                self.pad_down |= 1 << bit;
                self.mode = InputMode::Pad;
                self.pad_down_button(b, now, out);
            }
            InputEvent::PadButtonUp { bit } => {
                let Some(b) = PadButton::from_bit(bit) else {
                    return;
                };
                self.pad_down &= !(1 << bit);
                match b {
                    PadButton::DPadUp
                    | PadButton::DPadDown
                    | PadButton::DPadLeft
                    | PadButton::DPadRight => self.release_dir(Source::Pad(bit), now),
                    PadButton::LeftShoulder => {
                        if let Some(s) = self.lb.take() {
                            if !s.fired {
                                out.push(Cmd::TabPrev);
                            }
                        }
                    }
                    PadButton::RightShoulder => {
                        if let Some(s) = self.rb.take() {
                            if !s.fired {
                                out.push(Cmd::TabNext);
                            }
                        }
                    }
                    _ => {}
                }
            }
            InputEvent::PadAxis { axis, value } => self.axis(axis, value, now, out),
            InputEvent::FocusLost => self.release_all(out),
            _ => {}
        }
    }

    fn key_down(&mut self, code: u32, now: u64, out: &mut Vec<Cmd>) {
        if let Some(dir) = arrow_dir(code) {
            self.press_dir(Source::Key(code), dir, now, out);
            return;
        }
        match code {
            0x28 | 0x58 => out.push(Cmd::Select), // Enter, keypad Enter
            0x29 => out.push(Cmd::Back),          // Escape
            0x2A => out.push(Cmd::Backspace),
            0x2B => out.push(if self.shift() {
                Cmd::TabPrev
            } else {
                Cmd::TabNext
            }),
            0x4C => out.push(Cmd::Delete),
            _ => {}
        }
    }

    fn pad_down_button(&mut self, b: PadButton, now: u64, out: &mut Vec<Cmd>) {
        let bit = b.bit();
        match b {
            PadButton::DPadUp => self.press_dir(Source::Pad(bit), Dir::Up, now, out),
            PadButton::DPadDown => self.press_dir(Source::Pad(bit), Dir::Down, now, out),
            PadButton::DPadLeft => self.press_dir(Source::Pad(bit), Dir::Left, now, out),
            PadButton::DPadRight => self.press_dir(Source::Pad(bit), Dir::Right, now, out),
            PadButton::A => out.push(Cmd::Select),
            PadButton::B => out.push(Cmd::Back),
            PadButton::X => out.push(Cmd::PadX),
            PadButton::Y => out.push(Cmd::Search),
            PadButton::LeftShoulder => {
                self.lb = Some(Shoulder {
                    since_ms: now,
                    fired: false,
                })
            }
            PadButton::RightShoulder => {
                self.rb = Some(Shoulder {
                    since_ms: now,
                    fired: false,
                })
            }
            PadButton::Start => {}
            PadButton::Back => out.push(Cmd::OpenQueue), // the View button
            PadButton::LeftThumb | PadButton::RightThumb => {}
        }
    }

    fn axis(&mut self, axis: u32, value: f32, now: u64, out: &mut Vec<Cmd>) {
        match axis {
            4 | 5 => {
                let slot = if axis == 4 {
                    &mut self.lt
                } else {
                    &mut self.rt
                };
                let was_down = slot.is_some_and(|t| t.down);
                let down = if was_down {
                    value > TRIGGER_OFF
                } else {
                    value > TRIGGER_ON
                };
                if down && !was_down {
                    *slot = Some(TriggerState {
                        down: true,
                        next_ms: now + TRIGGER_REPEAT_DELAY_MS,
                    });
                    self.mode = InputMode::Pad;
                    out.push(if axis == 4 {
                        Cmd::TriggerL
                    } else {
                        Cmd::TriggerR
                    });
                } else if !down && was_down {
                    *slot = None;
                }
            }
            _ => {}
        }
    }

    /// Timed behaviour: direction and trigger repeat, shoulder holds.
    pub fn tick(&mut self, now: u64, out: &mut Vec<Cmd>) {
        if let Some(a) = &mut self.active {
            if now >= a.next_ms {
                out.push(Cmd::Move(a.dir));
                a.next_ms = if now > a.next_ms + 4 * REPEAT_MS {
                    now + REPEAT_MS
                } else {
                    a.next_ms + REPEAT_MS
                };
            }
        }
        for (slot, prev) in [
            (&mut self.lb, Cmd::PrevTrack),
            (&mut self.rb, Cmd::NextTrack),
        ] {
            if let Some(s) = slot {
                if !s.fired && now >= s.since_ms + SHOULDER_HOLD_MS {
                    s.fired = true;
                    out.push(prev);
                }
            }
        }
        for (slot, cmd) in [(&mut self.lt, Cmd::TriggerL), (&mut self.rt, Cmd::TriggerR)] {
            if let Some(t) = slot {
                if t.down && now >= t.next_ms {
                    out.push(cmd);
                    t.next_ms = now + TRIGGER_REPEAT_MS;
                }
            }
        }
    }
}

pub fn arrow_dir(code: u32) -> Option<Dir> {
    match code {
        0x4F => Some(Dir::Right),
        0x50 => Some(Dir::Left),
        0x51 => Some(Dir::Down),
        0x52 => Some(Dir::Up),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(i: &mut Input, ev: InputEvent, now: u64) -> Vec<Cmd> {
        let mut out = Vec::new();
        i.event(ev, now, &mut out);
        out
    }
    fn tick(i: &mut Input, now: u64) -> Vec<Cmd> {
        let mut out = Vec::new();
        i.tick(now, &mut out);
        out
    }
    fn kd(i: &mut Input, hid: u32, now: u64) -> Vec<Cmd> {
        feed(i, InputEvent::KeyDown { hid }, now)
    }
    fn ku(i: &mut Input, hid: u32, now: u64) -> Vec<Cmd> {
        feed(i, InputEvent::KeyUp { hid }, now)
    }
    fn pd(i: &mut Input, b: PadButton, now: u64) -> Vec<Cmd> {
        feed(i, InputEvent::PadButtonDown { bit: b.bit() }, now)
    }
    fn pu(i: &mut Input, b: PadButton, now: u64) -> Vec<Cmd> {
        feed(i, InputEvent::PadButtonUp { bit: b.bit() }, now)
    }
    fn ax(i: &mut Input, axis: u32, v: f32, now: u64) -> Vec<Cmd> {
        feed(i, InputEvent::PadAxis { axis, value: v }, now)
    }

    #[test]
    fn keyboard_table() {
        let mut i = Input::new();
        assert_eq!(kd(&mut i, 0x28, 0), [Cmd::Select]);
        ku(&mut i, 0x28, 1);
        assert_eq!(kd(&mut i, 0x29, 2), [Cmd::Back]);
        ku(&mut i, 0x29, 3);
        assert_eq!(kd(&mut i, 0x2A, 4), [Cmd::Backspace]);
        ku(&mut i, 0x2A, 5);
        assert_eq!(kd(&mut i, 0x2B, 8), [Cmd::TabNext]);
        ku(&mut i, 0x2B, 9);
        kd(&mut i, 0xE1, 10); // shift
        assert_eq!(kd(&mut i, 0x2B, 11), [Cmd::TabPrev]);
        ku(&mut i, 0x2B, 12);
        ku(&mut i, 0xE1, 13);
        assert_eq!(kd(&mut i, 0x4C, 14), [Cmd::Delete]);
        ku(&mut i, 0x4C, 15);
        for key in 4..=0x27 {
            assert!(kd(&mut i, key, 17).is_empty());
        }
        for key in [0x2c, 0x2d, 0x2e, 0x38] {
            assert!(kd(&mut i, key, 18).is_empty());
        }
    }

    #[test]
    fn arrow_repeats_while_held_and_stops_on_release() {
        let mut i = Input::new();
        assert_eq!(kd(&mut i, 0x51, 1000), [Cmd::Move(Dir::Down)]);
        assert!(tick(&mut i, 1200).is_empty(), "before the repeat delay");
        assert_eq!(tick(&mut i, 1400), [Cmd::Move(Dir::Down)]);
        assert!(tick(&mut i, 1450).is_empty());
        assert_eq!(tick(&mut i, 1510), [Cmd::Move(Dir::Down)]);
        ku(&mut i, 0x51, 1520);
        assert!(tick(&mut i, 2000).is_empty());
        assert!(!i.needs_ticks());
    }

    #[test]
    fn dpad_moves_and_latest_direction_wins() {
        let mut i = Input::new();
        assert_eq!(pd(&mut i, PadButton::DPadDown, 0), [Cmd::Move(Dir::Down)]);
        assert_eq!(
            pd(&mut i, PadButton::DPadRight, 100),
            [Cmd::Move(Dir::Right)]
        );
        assert_eq!(tick(&mut i, 500), [Cmd::Move(Dir::Right)]);
        pu(&mut i, PadButton::DPadRight, 520);
        // the earlier direction takes over again, after a fresh repeat delay
        assert!(tick(&mut i, 600).is_empty());
        assert_eq!(tick(&mut i, 930), [Cmd::Move(Dir::Down)]);
        pu(&mut i, PadButton::DPadDown, 940);
        assert!(!i.needs_ticks());
        assert_eq!(i.mode(), InputMode::Pad);
    }

    #[test]
    fn movement_and_camera_never_navigate_or_change_volume() {
        let mut i = Input::new();
        for axis in 0..4 {
            assert!(ax(&mut i, axis, 1., 0).is_empty());
        }
        assert!(tick(&mut i, 500).is_empty());
        assert!(!i.needs_ticks());
    }

    #[test]
    fn shoulder_tap_is_tab_and_hold_is_track() {
        let mut i = Input::new();
        assert!(pd(&mut i, PadButton::LeftShoulder, 0).is_empty());
        assert_eq!(pu(&mut i, PadButton::LeftShoulder, 200), [Cmd::TabPrev]);
        assert!(pd(&mut i, PadButton::RightShoulder, 1000).is_empty());
        assert!(tick(&mut i, 1400).is_empty());
        assert_eq!(tick(&mut i, 1500), [Cmd::NextTrack]);
        assert!(tick(&mut i, 1700).is_empty(), "fires once");
        assert!(
            pu(&mut i, PadButton::RightShoulder, 1800).is_empty(),
            "no tab switch after a hold"
        );
        assert!(pd(&mut i, PadButton::LeftShoulder, 2000).is_empty());
        assert_eq!(tick(&mut i, 2500), [Cmd::PrevTrack]);
        assert!(pu(&mut i, PadButton::LeftShoulder, 2600).is_empty());
    }

    #[test]
    fn face_buttons() {
        let mut i = Input::new();
        assert_eq!(pd(&mut i, PadButton::A, 0), [Cmd::Select]);
        assert_eq!(pd(&mut i, PadButton::B, 1), [Cmd::Back]);
        assert_eq!(pd(&mut i, PadButton::X, 2), [Cmd::PadX]);
        assert_eq!(pd(&mut i, PadButton::Y, 3), [Cmd::Search]);
        assert_eq!(pd(&mut i, PadButton::Back, 4), [Cmd::OpenQueue]);
        assert!(pd(&mut i, PadButton::Start, 5).is_empty());
        assert!(pd(&mut i, PadButton::LeftThumb, 6).is_empty());
        // a second down without an up (a dropped release) is not a second press
        assert!(pd(&mut i, PadButton::A, 7).is_empty());
        pu(&mut i, PadButton::A, 8);
        assert_eq!(pd(&mut i, PadButton::A, 9), [Cmd::Select]);
    }

    #[test]
    fn triggers_seek_and_repeat() {
        let mut i = Input::new();
        assert_eq!(ax(&mut i, 5, 0.9, 0), [Cmd::TriggerR]);
        assert!(ax(&mut i, 5, 0.95, 10).is_empty());
        assert!(tick(&mut i, 400).is_empty());
        assert_eq!(tick(&mut i, 500), [Cmd::TriggerR]);
        assert_eq!(tick(&mut i, 750), [Cmd::TriggerR]);
        ax(&mut i, 5, 0.0, 760);
        assert!(tick(&mut i, 2000).is_empty());
        assert_eq!(ax(&mut i, 4, 0.8, 3000), [Cmd::TriggerL]);
    }

    #[test]
    fn focus_lost_releases_everything() {
        let mut i = Input::new();
        kd(&mut i, 0x51, 0);
        pd(&mut i, PadButton::LeftShoulder, 0);
        ax(&mut i, 3, 1.0, 0);
        ax(&mut i, 5, 1.0, 0);
        feed(
            &mut i,
            InputEvent::Touch {
                id: 0,
                x: 0.5,
                y: 0.5,
            },
            0,
        );
        let out = feed(&mut i, InputEvent::FocusLost, 10);
        assert!(out.is_empty());
        assert!(!i.needs_ticks());
        assert!(
            tick(&mut i, 5000).is_empty(),
            "nothing fires after a release"
        );
        // the lost shoulder release must not produce a tab switch
        assert!(pu(&mut i, PadButton::LeftShoulder, 5100).is_empty());
        // and a held key is no longer held
        assert_eq!(kd(&mut i, 0x51, 6000), [Cmd::Move(Dir::Down)]);
    }

    #[test]
    fn pointer_events_stay_with_game() {
        let mut i = Input::new();
        for ev in [
            InputEvent::Hover { x: 0.5, y: 0.5 },
            InputEvent::Wheel { notches: 1. },
            InputEvent::Touch {
                id: 0,
                x: 0.5,
                y: 0.5,
            },
            InputEvent::TouchUp {
                id: 0,
                x: 0.5,
                y: 0.5,
            },
        ] {
            assert!(feed(&mut i, ev, 0).is_empty());
        }
    }
    #[test]
    fn mode_follows_last_input() {
        let mut i = Input::new();
        pd(&mut i, PadButton::A, 0);
        assert_eq!(i.mode(), InputMode::Pad);
        kd(&mut i, 0x28, 1);
        assert_eq!(i.mode(), InputMode::Keys);
        pu(&mut i, PadButton::A, 2);
        ax(&mut i, 0, 0.05, 3);
        assert_eq!(
            i.mode(),
            InputMode::Keys,
            "stick noise does not switch the glyphs"
        );
        ax(&mut i, 0, 0.9, 4);
        assert_eq!(i.mode(), InputMode::Keys);
    }

    #[test]
    fn unknown_events_are_ignored() {
        let mut i = Input::new();
        assert!(feed(&mut i, InputEvent::Text { unit: 65 }, 0).is_empty());
        assert!(feed(&mut i, InputEvent::PadButtonDown { bit: 10 }, 0).is_empty());
        assert!(feed(
            &mut i,
            InputEvent::PadAxis {
                axis: 9,
                value: 1.0
            },
            0
        )
        .is_empty());
    }
}
