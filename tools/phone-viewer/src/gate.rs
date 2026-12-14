//! The runner's input gate: raw mode, routing to the ring and the game, and `host_flags`.
//!
//! One implementation shared by the window (`viewer.rs`) and the headless `--selftest`. The rules
//! themselves live in `vphone_proto::runner` (protocol.md section 4); this type adds the state a
//! runner keeps: whether raw mode is on, which presses were blocked (so their releases get the same
//! decision), kind 10 on leaving raw mode, and counters for the title bar.

use std::collections::HashMap;
use vphone_proto::event::Describe;
use vphone_proto::layout::host_flags;
use vphone_proto::runner::{self, Mode, Route, Source};
use vphone_proto::{InputEvent, InputWriter, PushResult};

/// One routing decision, kept for the selftest.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub source: Source,
    pub mode: Mode,
    pub route: Route,
}

/// Key of a held press: 0 = key, 1 = pad button.
type HeldKey = (u8, u32);

fn held_key(ev: &InputEvent) -> Option<(HeldKey, bool)> {
    match *ev {
        InputEvent::KeyDown { hid } => Some(((0, hid), true)),
        InputEvent::KeyUp { hid } => Some(((0, hid), false)),
        InputEvent::PadButtonDown { bit } => Some(((1, bit), true)),
        InputEvent::PadButtonUp { bit } => Some(((1, bit), false)),
        _ => None,
    }
}

#[derive(Default)]
pub struct Gate {
    raw: bool,
    last_host: Option<u32>,
    held: HashMap<HeldKey, Route>,
    pub sent: u64,
    pub dropped: u64,
    /// Inputs kept from the game since start (raw mode only).
    pub blocked: u64,
    /// Inputs that were in raw mode but passed to the game too (back inputs at top level).
    pub passed: u64,
    trace: Option<Vec<Decision>>,
}

impl Gate {
    pub fn new() -> Gate {
        Gate::default()
    }

    /// Record every decision (for the selftest).
    pub fn with_trace() -> Gate {
        Gate {
            trace: Some(Vec::new()),
            ..Gate::default()
        }
    }

    /// Take the recorded decisions.
    pub fn take_trace(&mut self) -> Vec<Decision> {
        self.trace.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// True while raw mode is active (`host_flags` bit 2).
    pub fn raw(&self) -> bool {
        self.raw
    }

    /// Re-evaluate raw mode (rule 4.1) and write `host_flags`. Call every tick with the app's
    /// current `app_flags`. `app_visible` is whether the runner shows the app's frame;
    /// `writer_alive` the result of the once-per-second liveness check. Leaving raw mode sends
    /// kind 10 (focus lost) and forgets held presses. Returns true if raw mode changed.
    pub fn update_mode(
        &mut self,
        input: &InputWriter,
        app_flags: u32,
        app_visible: bool,
        writer_alive: bool,
    ) -> bool {
        let mut host = host_flags::PHONE_UP;
        if app_visible {
            host |= host_flags::APP_VISIBLE;
        }
        let want_raw = runner::raw_mode_wanted(app_flags, host, writer_alive);
        let changed = want_raw != self.raw;
        if changed && !want_raw {
            // The runner stops blocking and tells the app to let go of everything (3.4).
            self.push(input, InputEvent::FocusLost);
            self.held.clear();
        }
        self.raw = want_raw;
        if want_raw {
            host |= host_flags::RAW_MODE_ACTIVE;
        }
        if self.last_host != Some(host) || input.host_flags() != host {
            input.set_host_flags(host);
            if self.last_host != Some(host) {
                log::info!(
                    "host_flags = 0x{host:02X} (raw mode {}{})",
                    if want_raw { "active" } else { "off" },
                    if app_flags & vphone_proto::app_flags::RAW_INPUT == 0 {
                        ": app did not ask for it"
                    } else if !writer_alive {
                        ": writer is dead"
                    } else if !app_visible {
                        ": app frame not shown"
                    } else {
                        ""
                    }
                );
            }
            self.last_host = Some(host);
        }
        changed
    }

    /// Clear `host_flags` (the runner is gone or the window closed).
    pub fn shutdown(&mut self, input: &InputWriter) {
        input.set_host_flags(0);
        self.last_host = Some(0);
        self.raw = false;
    }

    fn push(&mut self, input: &InputWriter, ev: InputEvent) {
        let raw = ev.to_raw();
        match input.push(ev) {
            PushResult::Pushed => {
                self.sent += 1;
                log::debug!("send {}", Describe(&raw));
            }
            PushResult::Dropped => {
                self.dropped += 1;
                log::warn!("ring full, dropped {}", Describe(&raw));
            }
            PushResult::NoMagic => {
                log::debug!("input mapping has no magic yet; dropped {}", Describe(&raw))
            }
        }
    }

    fn account(&mut self, src: Source, mode: Mode, route: Route, press: bool) {
        if mode.raw {
            if route.game {
                self.passed += 1;
            } else {
                self.blocked += 1;
            }
        }
        let verb = if route.game {
            "passed to game"
        } else {
            "BLOCKED from game"
        };
        let why = if !mode.raw {
            "no raw mode"
        } else if src.is_back() && mode.at_top {
            "raw mode, app at top level"
        } else if src.is_back() {
            "raw mode, app below top level"
        } else {
            "raw mode"
        };
        // Presses of back inputs are what matters when testing the top-level rule; everything else
        // is debug level so a mouse sweep does not flood the log.
        if mode.raw && press && src.is_back() {
            log::info!("GAME {}: {verb} ({why})", src.label());
        } else {
            log::debug!("GAME {}: {verb} ({why})", src.label());
        }
        if let Some(t) = &mut self.trace {
            t.push(Decision {
                source: src,
                mode,
                route,
            });
        }
    }

    /// Route one input event. `app_flags` is the app's flags right now (for the top-level rule).
    /// Pushes it to the ring if the rules say so. Returns the route.
    pub fn input(&mut self, input: &InputWriter, app_flags: u32, ev: InputEvent) -> Route {
        let Some(src) = Source::of(&ev) else {
            // kind 10 and unknown kinds are not physical inputs; send as is
            self.push(input, ev);
            if matches!(ev, InputEvent::FocusLost) {
                self.held.clear();
            }
            return Route {
                ring: true,
                game: false,
            };
        };
        let mode = Mode::new(self.raw, app_flags);
        let mut route = runner::route(mode, src);
        let mut press = true;
        if let Some((key, down)) = held_key(&ev) {
            if down {
                self.held.insert(key, route);
            } else {
                // A release gets the decision its press got, even if the app's flag changed in
                // between (a press that was blocked must not leak a release to the game).
                press = false;
                if let Some(r) = self.held.remove(&key) {
                    route = r;
                }
            }
        }
        self.account(src, mode, route, press);
        if route.ring {
            self.push(input, ev);
        }
        route
    }

    /// The right mouse button. Never a ring event; only its fate in the game is decided.
    pub fn right_mouse(&mut self, app_flags: u32) -> Route {
        let mode = Mode::new(self.raw, app_flags);
        let route = runner::route(mode, Source::RightMouse);
        self.account(Source::RightMouse, mode, route, true);
        route
    }

    /// Release everything: kind 10 to the ring and forget held presses.
    pub fn focus_lost(&mut self, input: &InputWriter) {
        self.push(input, InputEvent::FocusLost);
        self.held.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vphone_proto::layout::app_flags as af;
    use vphone_proto::{Names, PhoneApp};

    const RAW_ACTIVE_TOP: u32 = af::RAW_INPUT | af::ACTIVE | af::AT_TOP_LEVEL;
    const RAW_ACTIVE: u32 = af::RAW_INPUT | af::ACTIVE;

    fn setup(tag: &str) -> (PhoneApp, InputWriter) {
        let names = Names::with_suffix(&format!("gatetest_{tag}_{}", vphone_proto::current_pid()));
        let app = PhoneApp::create(&names, RAW_ACTIVE_TOP).unwrap();
        let iw = InputWriter::open(&names).unwrap();
        (app, iw)
    }

    fn drain(app: &mut PhoneApp) -> Vec<InputEvent> {
        let mut v = Vec::new();
        app.input.drain(&mut v);
        v
    }

    #[test]
    fn host_flags_follow_the_three_conditions() {
        let (_app, iw) = setup("flags");
        let mut g = Gate::new();
        // app frame shown + app wants raw + writer alive
        assert!(g.update_mode(&iw, RAW_ACTIVE_TOP, true, true));
        assert_eq!(iw.host_flags(), 0b111);
        // app frame not shown
        g.update_mode(&iw, RAW_ACTIVE_TOP, false, true);
        assert_eq!(iw.host_flags(), 0b001);
        // writer dead
        g.update_mode(&iw, RAW_ACTIVE_TOP, true, true);
        g.update_mode(&iw, RAW_ACTIVE_TOP, true, false);
        assert_eq!(iw.host_flags(), 0b011);
        // app bit 0 cleared
        g.update_mode(&iw, RAW_ACTIVE_TOP, true, true);
        assert!(g.update_mode(&iw, af::ACTIVE | af::AT_TOP_LEVEL, true, true));
        assert_eq!(iw.host_flags(), 0b011);
        g.shutdown(&iw);
        assert_eq!(iw.host_flags(), 0);
    }

    #[test]
    fn leaving_raw_mode_sends_kind_10_once_and_stops_forwarding() {
        let (mut app, iw) = setup("kind10");
        let mut g = Gate::new();
        g.update_mode(&iw, RAW_ACTIVE_TOP, true, true);
        g.input(&iw, RAW_ACTIVE_TOP, InputEvent::KeyDown { hid: 4 });
        assert_eq!(drain(&mut app), [InputEvent::KeyDown { hid: 4 }]);
        // app clears bit 0: raw mode ends
        assert!(g.update_mode(&iw, af::ACTIVE, true, true));
        assert_eq!(drain(&mut app), [InputEvent::FocusLost]);
        // no second kind 10 while nothing changes
        assert!(!g.update_mode(&iw, af::ACTIVE, true, true));
        assert!(drain(&mut app).is_empty());
        // keys are no longer forwarded and the game keeps them
        let r = g.input(&iw, af::ACTIVE, InputEvent::KeyUp { hid: 4 });
        assert_eq!(
            r,
            Route {
                ring: false,
                game: true
            }
        );
        assert!(drain(&mut app).is_empty());
        // touch still is
        g.input(
            &iw,
            af::ACTIVE,
            InputEvent::Touch {
                id: 0,
                x: 0.5,
                y: 0.5,
            },
        );
        assert_eq!(drain(&mut app).len(), 1);
    }

    #[test]
    fn release_keeps_the_decision_of_its_press() {
        let (mut app, iw) = setup("release");
        let mut g = Gate::with_trace();
        g.update_mode(&iw, RAW_ACTIVE, true, true); // below top level
        let down = g.input(&iw, RAW_ACTIVE, InputEvent::PadButtonDown { bit: 13 });
        assert_eq!(
            down,
            Route {
                ring: true,
                game: false
            }
        );
        // the app went back to top level in the meantime
        let up = g.input(&iw, RAW_ACTIVE_TOP, InputEvent::PadButtonUp { bit: 13 });
        assert_eq!(
            up,
            Route {
                ring: true,
                game: false
            },
            "blocked press, blocked release"
        );
        // and the other way round: a passed press has a passed release
        let down = g.input(&iw, RAW_ACTIVE_TOP, InputEvent::KeyDown { hid: 0x29 });
        assert!(down.game);
        let up = g.input(&iw, RAW_ACTIVE, InputEvent::KeyUp { hid: 0x29 });
        assert!(up.game && up.ring);
        assert_eq!(drain(&mut app).len(), 4);
        assert_eq!((g.blocked, g.passed), (2, 2));
        assert_eq!(g.take_trace().len(), 4);
    }

    #[test]
    fn right_mouse_is_never_a_ring_event() {
        let (mut app, iw) = setup("rmb");
        let mut g = Gate::new();
        g.update_mode(&iw, RAW_ACTIVE_TOP, true, true);
        assert_eq!(
            g.right_mouse(RAW_ACTIVE_TOP),
            Route {
                ring: false,
                game: true
            }
        );
        assert_eq!(
            g.right_mouse(RAW_ACTIVE),
            Route {
                ring: false,
                game: false
            }
        );
        g.update_mode(&iw, RAW_ACTIVE, false, true);
        assert_eq!(
            g.right_mouse(RAW_ACTIVE),
            Route {
                ring: false,
                game: true
            }
        );
        let _ = drain(&mut app); // only the kind 10 from leaving raw mode
    }

    #[test]
    fn press_before_raw_mode_does_not_leak_a_release_into_the_ring() {
        let (mut app, iw) = setup("early");
        let mut g = Gate::new();
        g.update_mode(&iw, RAW_ACTIVE_TOP, false, true); // not raw yet
        g.input(&iw, RAW_ACTIVE_TOP, InputEvent::KeyDown { hid: 4 });
        g.update_mode(&iw, RAW_ACTIVE_TOP, true, true); // raw mode starts while the key is held
        g.input(&iw, RAW_ACTIVE_TOP, InputEvent::KeyUp { hid: 4 });
        assert!(drain(&mut app).is_empty());
    }
}
