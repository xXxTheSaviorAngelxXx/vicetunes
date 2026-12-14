//! Runner-side input policy of protocol v1 (section 4): when raw mode is active and which inputs
//! reach the ring and the game. This is the reference for `phone-viewer`, which plays the runner
//! role, and for tests. A real runner implements the same table.

use crate::event::{kind, InputEvent};
use crate::layout::{app_flags, host_flags};
use crate::pad::PadButton;

/// USB HID usage of Escape.
pub const HID_ESCAPE: u32 = 0x29;
/// USB HID usage of Backspace.
pub const HID_BACKSPACE: u32 = 0x2A;

/// Raw mode as the runner reports it: `host_flags` bit 2.
pub fn raw_mode_active(host_flags: u32) -> bool {
    host_flags & host_flags::RAW_MODE_ACTIVE != 0
}

/// Raw mode rule (4.1): active when the app wants raw input (`app_flags` bit 0), the runner is
/// showing the app's frame (`host_flags` bit 1) and the writer process is alive. `host_flags`
/// bit 2 is exactly this value; the runner re-evaluates it on every tick (the liveness check about
/// once per second).
pub fn raw_mode_wanted(app_flags: u32, host_flags: u32, writer_alive: bool) -> bool {
    app_flags & app_flags::RAW_INPUT != 0
        && host_flags & host_flags::APP_VISIBLE != 0
        && writer_alive
}

/// True if the app declared itself at its top level (`app_flags` bit 2).
pub fn at_top_level(app_flags: u32) -> bool {
    app_flags & app_flags::AT_TOP_LEVEL != 0
}

/// Everything the routing decision depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub raw: bool,
    pub at_top: bool,
}

impl Mode {
    pub fn new(raw: bool, app_flags: u32) -> Mode {
        Mode {
            raw,
            at_top: at_top_level(app_flags),
        }
    }
}

/// What a physical input is, for routing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Left button over the glass (kinds 0 and 1).
    Touch,
    /// Mouse movement over the glass without a button (kind 4).
    Hover,
    /// Mouse wheel over the glass (kind 5).
    Wheel,
    /// Keyboard key, HID usage (kinds 2 and 3).
    Key(u32),
    /// Pad button, XInput bit index (kinds 6 and 7).
    PadButton(u32),
    /// Pad stick or trigger (kind 8).
    PadAxis,
    /// Typed character (kind 9).
    Text,
    /// Right mouse button. Never a ring event.
    RightMouse,
}

impl Source {
    /// Source of a ring event, `None` for kinds that are not physical inputs (kind 10, unknown).
    pub fn of(ev: &InputEvent) -> Option<Source> {
        Some(match *ev {
            InputEvent::Touch { .. } | InputEvent::TouchUp { .. } => Source::Touch,
            InputEvent::Hover { .. } => Source::Hover,
            InputEvent::Wheel { .. } => Source::Wheel,
            InputEvent::KeyDown { hid } | InputEvent::KeyUp { hid } => Source::Key(hid),
            InputEvent::PadButtonDown { bit } | InputEvent::PadButtonUp { bit } => {
                Source::PadButton(bit)
            }
            InputEvent::PadAxis { .. } => Source::PadAxis,
            InputEvent::Text { .. } => Source::Text,
            InputEvent::FocusLost | InputEvent::Unknown(_) => return None,
        })
    }

    /// Back inputs (4.2): pad B, Escape, Backspace and the right mouse button.
    pub fn is_back(self) -> bool {
        match self {
            Source::Key(h) => h == HID_ESCAPE || h == HID_BACKSPACE,
            Source::PadButton(b) => b == PadButton::B.bit(),
            Source::RightMouse => true,
            _ => false,
        }
    }

    /// Short label for logs.
    pub fn label(self) -> String {
        match self {
            Source::Touch => "touch".into(),
            Source::Hover => "hover".into(),
            Source::Wheel => "wheel".into(),
            Source::Key(h) => format!("key {}", crate::hid::key_name(h)),
            Source::PadButton(b) => {
                format!(
                    "pad {}",
                    PadButton::from_bit(b).map_or("?", PadButton::name)
                )
            }
            Source::PadAxis => "pad axis".into(),
            Source::Text => "text".into(),
            Source::RightMouse => "right mouse".into(),
        }
    }
}

/// Where one input goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    /// The runner writes an event to the ring.
    pub ring: bool,
    /// The input also reaches the game. `false` means the runner blocks it from the game.
    pub game: bool,
}

/// The routing table (4.2).
///
/// * Outside raw mode: touch goes to the ring, everything else is left to the game; nothing is
///   blocked.
/// * In raw mode: every input except the right mouse button goes to the ring and is blocked from
///   the game, but back inputs are also passed to the game while the app is at its top level.
///   The right mouse button never reaches the ring.
pub fn route(mode: Mode, src: Source) -> Route {
    if !mode.raw {
        return Route {
            ring: src == Source::Touch,
            game: true,
        };
    }
    Route {
        ring: src != Source::RightMouse,
        game: src.is_back() && mode.at_top,
    }
}

/// Event kinds that are releases of a press (key up, pad button up).
pub fn is_release(ev: &InputEvent) -> bool {
    matches!(
        ev.to_raw().kind,
        kind::KEY_UP | kind::PAD_BUTTON_UP | kind::TOUCH_UP
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: Mode = Mode {
        raw: true,
        at_top: false,
    };
    const RAW_TOP: Mode = Mode {
        raw: true,
        at_top: true,
    };
    const PLAIN: Mode = Mode {
        raw: false,
        at_top: true,
    };

    #[test]
    fn raw_mode_needs_all_three_conditions() {
        let on = app_flags::RAW_INPUT | app_flags::ACTIVE;
        let vis = host_flags::PHONE_UP | host_flags::APP_VISIBLE;
        assert!(raw_mode_wanted(on, vis, true));
        assert!(
            !raw_mode_wanted(on & !app_flags::RAW_INPUT, vis, true),
            "app bit 0"
        );
        assert!(
            !raw_mode_wanted(on, host_flags::PHONE_UP, true),
            "app frame not shown"
        );
        assert!(!raw_mode_wanted(on, vis, false), "writer dead");
        assert!(!raw_mode_wanted(0, 0, true));
        // the phone being up alone is not enough, and neither is host bit 2 itself
        assert!(!raw_mode_wanted(
            on,
            host_flags::PHONE_UP | host_flags::RAW_MODE_ACTIVE,
            true
        ));
    }

    #[test]
    fn raw_mode_active_reads_host_bit_2() {
        assert!(raw_mode_active(0b100));
        assert!(raw_mode_active(0b111));
        assert!(!raw_mode_active(0b011));
        assert!(!raw_mode_active(0));
        assert!(!raw_mode_active(host_flags::LANDSCAPE));
    }

    #[test]
    fn top_level_flag() {
        assert!(at_top_level(app_flags::AT_TOP_LEVEL));
        assert!(!at_top_level(app_flags::RAW_INPUT | app_flags::ACTIVE));
        assert_eq!(app_flags::AT_TOP_LEVEL, 4);
        assert_eq!(crate::APP_AT_TOP_LEVEL, 4);
        assert_eq!(Mode::new(true, app_flags::AT_TOP_LEVEL), RAW_TOP);
    }

    #[test]
    fn outside_raw_mode_only_touch_is_forwarded_and_nothing_is_blocked() {
        let all = [
            Source::Hover,
            Source::Wheel,
            Source::Key(0x04),
            Source::Key(HID_ESCAPE),
            Source::PadButton(PadButton::A.bit()),
            Source::PadButton(PadButton::B.bit()),
            Source::PadAxis,
            Source::Text,
            Source::RightMouse,
        ];
        for s in all {
            assert_eq!(
                route(PLAIN, s),
                Route {
                    ring: false,
                    game: true
                },
                "{s:?}"
            );
            let mut m = PLAIN;
            m.at_top = false;
            assert_eq!(
                route(m, s),
                Route {
                    ring: false,
                    game: true
                },
                "{s:?}"
            );
        }
        assert_eq!(
            route(PLAIN, Source::Touch),
            Route {
                ring: true,
                game: true
            }
        );
    }

    #[test]
    fn raw_mode_forwards_everything_and_blocks_it_from_the_game() {
        for m in [RAW, RAW_TOP] {
            for s in [
                Source::Touch,
                Source::Hover,
                Source::Wheel,
                Source::Key(0x04),
                Source::Key(0x52),
                Source::Key(0x2B),
                Source::PadButton(PadButton::A.bit()),
                Source::PadButton(PadButton::DPadUp.bit()),
                Source::PadAxis,
                Source::Text,
            ] {
                let r = route(m, s);
                assert!(r.ring, "{s:?} reaches the ring");
                assert!(!r.game, "{s:?} is blocked from the game");
            }
        }
    }

    #[test]
    fn back_inputs_follow_the_top_level_flag() {
        let backs = [
            Source::Key(HID_ESCAPE),
            Source::Key(HID_BACKSPACE),
            Source::PadButton(PadButton::B.bit()),
        ];
        for s in backs {
            assert!(s.is_back());
            assert_eq!(
                route(RAW, s),
                Route {
                    ring: true,
                    game: false
                },
                "{s:?} below top"
            );
            assert_eq!(
                route(RAW_TOP, s),
                Route {
                    ring: true,
                    game: true
                },
                "{s:?} at top"
            );
        }
        // right mouse: never in the ring, only the game sees it, and only at top level
        assert!(Source::RightMouse.is_back());
        assert_eq!(
            route(RAW, Source::RightMouse),
            Route {
                ring: false,
                game: false
            }
        );
        assert_eq!(
            route(RAW_TOP, Source::RightMouse),
            Route {
                ring: false,
                game: true
            }
        );
        // other keys and buttons are not back inputs
        assert!(!Source::Key(0x28).is_back());
        assert!(!Source::PadButton(PadButton::A.bit()).is_back());
        assert!(!Source::PadButton(PadButton::Back.bit()).is_back());
    }

    #[test]
    fn source_of_events() {
        assert_eq!(
            Source::of(&InputEvent::KeyUp { hid: 4 }),
            Some(Source::Key(4))
        );
        assert_eq!(
            Source::of(&InputEvent::PadButtonDown { bit: 13 }),
            Some(Source::PadButton(13))
        );
        assert_eq!(Source::of(&InputEvent::FocusLost), None);
        assert_eq!(
            Source::of(&InputEvent::Wheel { notches: 1.0 }),
            Some(Source::Wheel)
        );
        assert!(is_release(&InputEvent::KeyUp { hid: 4 }));
        assert!(!is_release(&InputEvent::KeyDown { hid: 4 }));
    }
}
