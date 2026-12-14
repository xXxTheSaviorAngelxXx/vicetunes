//! `phone-viewer --selftest`: a headless runner that checks a running `vicetunes --test-pattern`.
//!
//! It opens both mappings, validates the header and a frame (size, corner marker colours, alpha),
//! confirms frames keep coming, then plays the runner through the same gate as the viewer window
//! (raw mode, routing, `host_flags`): it injects events and checks that the app's input log shows
//! exactly the ones the rules forward, that nothing is forwarded outside raw mode but touch, that
//! kind 10 follows the end of raw mode, and that back inputs are passed to the game only while the
//! app is at its top level.

use crate::gate::Gate;
use crate::link::Link;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vphone_proto::draw::{read_rgb, MARKERS};
use vphone_proto::event::Describe;
use vphone_proto::layout::*;
use vphone_proto::runner::Route;
use vphone_proto::{
    process_alive, FrameReader, InputEvent, InputWriter, Names, PollResult, PushResult,
};

pub struct Options {
    pub names: Names,
    pub timeout: Duration,
    pub app_log: Option<PathBuf>,
}

struct Report {
    failures: u32,
}

impl Report {
    fn check(&mut self, ok: bool, what: impl AsRef<str>) -> bool {
        if ok {
            println!("  PASS  {}", what.as_ref());
        } else {
            println!("  FAIL  {}", what.as_ref());
            self.failures += 1;
        }
        ok
    }
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + timeout;
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Where the test pattern draws the crosshair for a normalised position (same maths as the app).
fn crosshair_px(x: f32, y: f32) -> (u32, u32) {
    (
        (x.clamp(0.0, 1.0) * (FRAME_WIDTH - 1) as f32).round() as u32,
        (y.clamp(0.0, 1.0) * (FRAME_HEIGHT - 1) as f32).round() as u32,
    )
}

fn read_log_since(path: &Option<PathBuf>, offset: u64) -> String {
    let Some(p) = path else { return String::new() };
    match std::fs::read(p) {
        Ok(bytes) => {
            String::from_utf8_lossy(bytes.get(offset as usize..).unwrap_or(&[])).into_owned()
        }
        Err(_) => String::new(),
    }
}

/// Returns the process exit code: 0 all checks passed, 1 otherwise.
pub fn run(opts: Options) -> i32 {
    let mut r = Report { failures: 0 };
    let log_start = opts
        .app_log
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map_or(0, |m| m.len());

    println!(
        "selftest: waiting up to {:?} for the app's mappings",
        opts.timeout
    );
    let mut link = Link::new(opts.names.clone());
    let opened = wait_until(opts.timeout, || {
        link.try_open();
        link.frames.is_some() && link.input.is_some()
    });
    if !r.check(opened, "both mappings open (input first, then frame)") {
        return 1;
    }
    let (Some(frames), Some(input)) = (link.frames.as_mut(), link.input.as_ref()) else {
        return 1;
    };

    // header
    let mut buf = Vec::new();
    let got_frame = wait_until(opts.timeout, || {
        matches!(frames.poll(&mut buf), PollResult::New(_))
    });
    if !r.check(got_frame, "first frame received") {
        return 1;
    }
    let h = frames.header();
    println!("  header: {h:?}");
    r.check(h.magic == FB_MAGIC, "frame magic FHPV");
    r.check(h.proto_version == PROTO_VERSION, "proto_version == 1");
    r.check(
        (h.width, h.height) == (FRAME_WIDTH, FRAME_HEIGHT),
        "frame is 512x1024",
    );
    r.check(
        h.stride_bytes == 0 && h.pixel_format == 0,
        "stride 0, pixel_format 0 (BGRA)",
    );
    r.check(
        h.seq == h.seq_begin || h.seq + 1 == h.seq_begin,
        "seq / seq_begin consistent",
    );
    r.check(
        h.app_flags & app_flags::ACTIVE != 0,
        "app_flags bit1 (active) set",
    );
    r.check(
        h.app_flags & app_flags::RAW_INPUT != 0,
        "app_flags bit0 (raw input) set",
    );
    r.check(
        h.writer_pid != 0 && process_alive(h.writer_pid),
        format!("writer_pid {} is alive", h.writer_pid),
    );
    r.check(h.frame_qpc != 0, "frame_qpc set");
    r.check(buf.len() == FRAME_BYTES, "pixel buffer is 2097152 bytes");

    // pixels
    for m in MARKERS {
        let px = read_rgb(&buf, FRAME_WIDTH, m.sample.0, m.sample.1);
        r.check(
            px == Some(m.colour),
            format!(
                "{} marker at {:?} is {:?} (got {:?})",
                m.label, m.sample, m.colour, px
            ),
        );
    }
    r.check(
        read_rgb(&buf, FRAME_WIDTH, 0, 0) == Some([255, 255, 255]),
        "top-left pixel is the white border",
    );
    r.check(
        read_rgb(&buf, FRAME_WIDTH, FRAME_WIDTH - 1, FRAME_HEIGHT - 1) == Some([255, 255, 255]),
        "bottom-right pixel is the white border (no cropping)",
    );
    r.check(
        buf.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
        "every pixel has alpha 255",
    );

    // frames keep coming (moving bar at 10 Hz)
    let seq0 = frames.header().seq;
    let moved = wait_until(
        Duration::from_secs(3),
        || matches!(frames.poll(&mut buf), PollResult::New(i) if i.seq != seq0),
    );
    r.check(moved, "seq advances while idle (moving bar)");

    // The gate plays the runner: it decides what reaches the ring and the game, and writes
    // host_flags (protocol.md section 4). Everything below goes through it.
    let mut gate = Gate::with_trace();
    gate.update_mode(input, frames.header().app_flags, true, true);
    r.check(
        gate.raw() && input.host_flags() == 0x07,
        "raw mode active, host_flags = 0x07 (phone up, app shown, raw)",
    );
    let log = LogView {
        path: opts.app_log.clone(),
        start: log_start,
    };

    // stage A: touch -> crosshair in the next frame
    let (tx, ty) = (0.25f32, 0.75f32);
    let before = frames.header().seq;
    let route = send(
        &mut gate,
        input,
        frames,
        InputEvent::Touch {
            id: 0,
            x: tx,
            y: ty,
        },
    );
    r.check(route.ring, "touch event routed to the ring");
    let (cx, cy) = crosshair_px(tx, ty);
    let cross = wait_until(Duration::from_secs(3), || {
        matches!(frames.poll(&mut buf), PollResult::New(i) if i.seq != before)
            && read_rgb(&buf, FRAME_WIDTH, cx, cy) == Some([255, 0, 255])
    });
    r.check(
        cross,
        format!("crosshair for slot 0 drawn at ({cx},{cy}) in a later frame"),
    );
    let drained = wait_until(Duration::from_secs(2), || input.pending() == 0);
    r.check(drained, "app drained the ring");

    // stage B: every kind, in raw mode. (Pad A and Enter are left out: the test pattern treats
    // them as "open the sub-screen", which stage D covers.)
    let script = [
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
        InputEvent::Hover { x: 0.125, y: 0.875 },
        InputEvent::Wheel { notches: -2.0 },
        InputEvent::KeyDown { hid: 0x04 },
        InputEvent::KeyUp { hid: 0x04 },
        InputEvent::KeyDown { hid: 0x51 },
        InputEvent::KeyUp { hid: 0x51 },
        InputEvent::KeyDown { hid: 0x2B },
        InputEvent::KeyUp { hid: 0x2B },
        InputEvent::PadButtonDown { bit: 14 },
        InputEvent::PadButtonUp { bit: 14 },
        InputEvent::PadAxis {
            axis: 0,
            value: 0.5,
        },
        InputEvent::PadAxis {
            axis: 1,
            value: -0.25,
        },
        InputEvent::PadAxis {
            axis: 5,
            value: 1.0,
        },
        InputEvent::Text { unit: 0x78 },
        InputEvent::FocusLost,
        InputEvent::Unknown(RawEvent {
            kind: 99,
            id: 7,
            x: 1.0,
            y: 2.0,
        }),
    ];
    let mut expected = Vec::new();
    for ev in script {
        let raw = ev.to_raw();
        let route = send(&mut gate, input, frames, ev);
        r.check(
            route.ring,
            format!("routed to the ring: {}", Describe(&raw)),
        );
        expected.push(format!("EVT {}", Describe(&raw)));
        std::thread::sleep(Duration::from_millis(5));
    }
    expected.push("EVT kind=0 TOUCH_MOVE id=0 x=0.250 y=0.750".to_string());
    expected.push(" -> 0x07".to_string()); // HOST_FLAGS line: previous value depends on history
    expected.push("PAD_BUTTON_DOWN id=14 [X]".to_string());
    expected.push("PAD_AXIS id=1 [LeftY] x=-0.250".to_string());

    if log.path.is_some() {
        let all_seen = wait_until(Duration::from_secs(5), || {
            let text = log.since(0);
            expected.iter().all(|e| text.contains(e.as_str()))
        });
        let text = log.since(0);
        for e in &expected {
            r.check(
                text.contains(e.as_str()),
                format!("app log shows: {}", e.trim()),
            );
        }
        r.check(all_seen, "all injected events appear in the app log");
        // order check: events appear in the order they were sent
        let mut pos = 0usize;
        let mut in_order = true;
        for e in expected.iter().take(script.len()) {
            match text[pos..].find(e.as_str()) {
                Some(i) => pos += i + e.len(),
                None => {
                    in_order = false;
                    break;
                }
            }
        }
        r.check(in_order, "events logged in the order sent");
    } else {
        println!("  SKIP  app log checks (no --app-log and no LOCALAPPDATA)");
    }
    let drained = wait_until(Duration::from_secs(2), || input.pending() == 0);
    r.check(drained, "ring empty at the end");

    // ring-full behaviour from the runner side: 70 quick pushes accept at most 63
    let mut pushed = 0;
    let mut dropped = 0;
    for i in 0..70 {
        match input.push(InputEvent::KeyUp {
            hid: 0x1E + (i % 10),
        }) {
            PushResult::Pushed => pushed += 1,
            PushResult::Dropped => dropped += 1,
            PushResult::NoMagic => {}
        }
    }
    println!("  burst of 70: pushed {pushed}, dropped {dropped} (the app may drain concurrently)");
    r.check((63..=70).contains(&pushed), "burst: at least 63 accepted");
    wait_until(Duration::from_secs(2), || input.pending() == 0);

    gating_stage(&mut r, &mut gate, input, frames, &log);
    top_level_stage(&mut r, &mut gate, input, frames, &log);

    gate.shutdown(input);
    r.check(input.host_flags() == 0, "host_flags cleared at the end");
    if r.failures == 0 {
        println!("selftest: PASS");
        0
    } else {
        println!("selftest: FAIL ({} checks failed)", r.failures);
        1
    }
}

/// The app's log file, read from a start offset.
struct LogView {
    path: Option<PathBuf>,
    start: u64,
}

impl LogView {
    /// Current end of the log, as an offset for [`LogView::since`].
    fn mark(&self) -> u64 {
        self.path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .map_or(0, |m| m.len())
            .saturating_sub(self.start)
    }

    /// Log text after `offset` (relative to this view's start).
    fn since(&self, offset: u64) -> String {
        read_log_since(&self.path, self.start + offset)
    }

    /// Wait until the text after `offset` contains every needle.
    fn wait_for(&self, offset: u64, needles: &[&str]) -> bool {
        wait_until(Duration::from_secs(5), || {
            let t = self.since(offset);
            needles.iter().all(|n| t.contains(n))
        })
    }
}

/// Send one event through the gate with the app's current flags.
fn send(gate: &mut Gate, input: &InputWriter, frames: &FrameReader, ev: InputEvent) -> Route {
    gate.input(input, frames.header().app_flags, ev)
}

fn app_flags_now(frames: &FrameReader) -> u32 {
    frames.header().app_flags
}

fn wait_flag(frames: &FrameReader, want_top: bool) -> bool {
    wait_until(Duration::from_secs(3), || {
        (app_flags_now(frames) & app_flags::AT_TOP_LEVEL != 0) == want_top
    })
}

fn settle(input: &InputWriter) {
    wait_until(Duration::from_secs(2), || input.pending() == 0);
    std::thread::sleep(Duration::from_millis(20));
}

/// Raw mode gating: D1 (when raw mode is active), D2 (what is forwarded), D4 (outside raw mode
/// only touch goes to the ring and nothing is blocked), and the kind 10 when raw mode ends.
fn gating_stage(
    r: &mut Report,
    gate: &mut Gate,
    input: &InputWriter,
    frames: &FrameReader,
    log: &LogView,
) {
    println!("selftest: raw mode gating (D1, D2, D4)");
    // One of every input the runner could forward, each with a marker the app log will show.
    let probes = [
        (
            InputEvent::KeyDown { hid: 0x0B },
            "KEY_DOWN id=11 [H]",
            "key H",
        ),
        (
            InputEvent::KeyUp { hid: 0x0B },
            "KEY_UP id=11 [H]",
            "key H up",
        ),
        (
            InputEvent::Hover { x: 0.111, y: 0.222 },
            "MOUSE_MOVE id=0 x=0.111 y=0.222",
            "hover",
        ),
        (
            InputEvent::Wheel { notches: 7.0 },
            "WHEEL id=0 x=0.000 y=7.000",
            "wheel",
        ),
        (
            InputEvent::PadButtonDown { bit: 8 },
            "PAD_BUTTON_DOWN id=8 [LeftShoulder]",
            "pad LB",
        ),
        (
            InputEvent::PadAxis {
                axis: 2,
                value: 0.75,
            },
            "PAD_AXIS id=2 [RightX] x=0.750",
            "pad axis",
        ),
        (InputEvent::Text { unit: 0x71 }, "TEXT id=113 ['q']", "text"),
    ];
    let touch = (
        InputEvent::Touch {
            id: 1,
            x: 0.4,
            y: 0.6,
        },
        "TOUCH_MOVE id=1 x=0.400 y=0.600",
    );
    let touch_up = (
        InputEvent::TouchUp {
            id: 1,
            x: 0.4,
            y: 0.6,
        },
        "TOUCH_UP id=1 x=0.400 y=0.600",
    );

    // D1: the app frame is not shown, so raw mode is off.
    settle(input);
    let mark = log.mark();
    let changed = gate.update_mode(input, app_flags_now(frames), false, true);
    r.check(
        changed && !gate.raw() && input.host_flags() == host_flags::PHONE_UP,
        "app frame not shown: raw mode off, host_flags = 0x01",
    );
    gate.take_trace();
    for (ev, _, what) in &probes {
        let route = send(gate, input, frames, *ev);
        r.check(
            !route.ring && route.game,
            format!("outside raw mode {what} stays with the game, not sent to the ring"),
        );
    }
    let esc = send(gate, input, frames, InputEvent::KeyDown { hid: 0x29 });
    r.check(
        !esc.ring && esc.game,
        "outside raw mode Escape is not blocked and not sent",
    );
    send(gate, input, frames, InputEvent::KeyUp { hid: 0x29 });
    let rm = gate.right_mouse(app_flags_now(frames));
    r.check(
        rm.game && !rm.ring,
        "outside raw mode right mouse is not blocked",
    );
    let t = send(gate, input, frames, touch.0);
    r.check(
        t.ring && t.game,
        "outside raw mode touch is sent and not blocked",
    );
    send(gate, input, frames, touch_up.0);
    let decisions = gate.take_trace();
    r.check(
        decisions.iter().all(|d| !d.mode.raw && d.route.game),
        "no decision outside raw mode blocks anything from the game",
    );
    if log.path.is_some() {
        let ok = log.wait_for(mark, &[touch.1, touch_up.1, "FOCUS_LOST"]);
        r.check(
            ok,
            "app log: touch arrived, and kind 10 when raw mode ended",
        );
        let text = log.since(mark);
        for (_, marker, what) in &probes {
            r.check(
                !text.contains(marker),
                format!("app log: {what} was NOT forwarded outside raw mode"),
            );
        }
        r.check(
            !text.contains("KEY_DOWN id=41") && !text.contains("KEY_UP id=41"),
            "app log: Escape was NOT forwarded outside raw mode",
        );
        r.check(
            text.contains("HOST_FLAGS 0x07 -> 0x01"),
            "app log: HOST_FLAGS 0x07 -> 0x01",
        );
    }

    // D1: raw mode on again, everything is forwarded and kept from the game (D2).
    settle(input);
    let mark = log.mark();
    gate.update_mode(input, app_flags_now(frames), true, true);
    r.check(
        gate.raw() && input.host_flags() == 0x07,
        "app frame shown again: raw mode active, host_flags = 0x07",
    );
    gate.take_trace();
    for (ev, _, what) in &probes {
        let route = send(gate, input, frames, *ev);
        r.check(
            route.ring && !route.game,
            format!("raw mode: {what} goes to the ring and is blocked from the game"),
        );
    }
    send(gate, input, frames, touch.0);
    send(gate, input, frames, touch_up.0);
    if log.path.is_some() {
        let mut needles: Vec<&str> = probes.iter().map(|p| p.1).collect();
        needles.push("HOST_FLAGS 0x01 -> 0x07");
        let ok = log.wait_for(mark, &needles);
        let text = log.since(mark);
        for n in &needles {
            r.check(text.contains(n), format!("app log (raw mode): {n}"));
        }
        r.check(ok, "app log shows every forwarded input in raw mode");
    }

    // D1: a dead writer ends raw mode: stop blocking, send kind 10.
    settle(input);
    let mark = log.mark();
    let changed = gate.update_mode(input, app_flags_now(frames), true, false);
    r.check(
        changed && !gate.raw() && input.host_flags() == 0x03,
        "writer dead: raw mode off, host_flags = 0x03",
    );
    let route = send(gate, input, frames, InputEvent::KeyDown { hid: 0x0B });
    r.check(
        !route.ring && route.game,
        "writer dead: keys are left to the game",
    );
    if log.path.is_some() {
        let ok = log.wait_for(mark, &["FOCUS_LOST", "HOST_FLAGS 0x07 -> 0x03"]);
        r.check(
            ok,
            "app log: kind 10 and HOST_FLAGS 0x07 -> 0x03 when the writer died",
        );
        r.check(
            !log.since(mark).contains("KEY_DOWN id=11"),
            "app log: no key forwarded after the writer died",
        );
    }
    send(gate, input, frames, InputEvent::KeyUp { hid: 0x0B });
    gate.update_mode(input, app_flags_now(frames), true, true);
    r.check(gate.raw(), "writer alive again: raw mode active");
    settle(input);
}

/// D3: back inputs also reach the game only while the app says `APP_AT_TOP_LEVEL`. The test pattern
/// clears the bit when Enter or pad A opens its sub-screen and sets it when a back input returns.
fn top_level_stage(
    r: &mut Report,
    gate: &mut Gate,
    input: &InputWriter,
    frames: &FrameReader,
    log: &LogView,
) {
    println!("selftest: top-level back rule (D3)");
    settle(input);
    let mark = log.mark();
    r.check(
        app_flags_now(frames) & app_flags::AT_TOP_LEVEL != 0,
        "app starts at top level (app_flags bit 2 set)",
    );
    let back_down = [
        (InputEvent::KeyDown { hid: 0x29 }, "Escape"),
        (InputEvent::KeyDown { hid: 0x2A }, "Backspace"),
        (InputEvent::PadButtonDown { bit: 13 }, "pad B"),
    ];

    // At top level the back inputs go to the ring and to the game.
    gate.take_trace();
    for (ev, name) in &back_down {
        let route = send(gate, input, frames, *ev);
        r.check(
            route.ring && route.game,
            format!("at top level {name} goes to the ring and is passed to the game"),
        );
        let up = match ev {
            InputEvent::KeyDown { hid } => InputEvent::KeyUp { hid: *hid },
            InputEvent::PadButtonDown { bit } => InputEvent::PadButtonUp { bit: *bit },
            other => *other,
        };
        let route = send(gate, input, frames, up);
        r.check(
            route.game,
            format!("at top level the release of {name} is passed too"),
        );
    }
    let rm = gate.right_mouse(app_flags_now(frames));
    r.check(
        rm.game && !rm.ring,
        "at top level right mouse is passed to the game (never in the ring)",
    );
    let h = send(gate, input, frames, InputEvent::KeyDown { hid: 0x0B });
    r.check(
        h.ring && !h.game,
        "at top level an ordinary key is still blocked from the game",
    );
    send(gate, input, frames, InputEvent::KeyUp { hid: 0x0B });
    settle(input);
    r.check(
        app_flags_now(frames) & app_flags::AT_TOP_LEVEL != 0,
        "back inputs at top level leave the app at top level",
    );

    // Below top level: the app handles back itself and the runner keeps it from the game.
    let mut opens = 0;
    let mut returns = 0;
    let mut open_sub = |gate: &mut Gate| -> bool {
        if app_flags_now(frames) & app_flags::AT_TOP_LEVEL == 0 {
            return true;
        }
        send(gate, input, frames, InputEvent::KeyDown { hid: 0x28 });
        send(gate, input, frames, InputEvent::KeyUp { hid: 0x28 });
        opens += 1;
        wait_flag(frames, false)
    };
    for (ev, name) in &back_down {
        let ok = open_sub(gate);
        r.check(
            ok,
            format!("Enter opens the sub-screen: app_flags bit 2 cleared ({name} round)"),
        );
        // an ordinary key and the right mouse button while below top level
        let h = send(gate, input, frames, InputEvent::PadButtonDown { bit: 15 });
        r.check(
            h.ring && !h.game,
            "below top level an ordinary pad button is blocked from the game",
        );
        send(gate, input, frames, InputEvent::PadButtonUp { bit: 15 });
        let rm = gate.right_mouse(app_flags_now(frames));
        r.check(
            !rm.game && !rm.ring,
            "below top level right mouse is kept from the game and not sent to the ring",
        );
        // the back press itself
        let route = send(gate, input, frames, *ev);
        r.check(
            route.ring && !route.game,
            format!("below top level {name} goes to the ring and is BLOCKED from the game"),
        );
        returns += 1;
        let back_at_top = wait_flag(frames, true);
        r.check(
            back_at_top,
            format!("the app handled {name} itself and returned to top level (bit 2 set)"),
        );
        // the release arrives after the flag flipped: it must get the decision of its press
        let up = match ev {
            InputEvent::KeyDown { hid } => InputEvent::KeyUp { hid: *hid },
            InputEvent::PadButtonDown { bit } => InputEvent::PadButtonUp { bit: *bit },
            other => *other,
        };
        let route = send(gate, input, frames, up);
        r.check(
            !route.game,
            format!(
                "the release of {name} is blocked like its press, although the app is at top now"
            ),
        );
    }
    // and at top level again the next Escape passes
    let route = send(gate, input, frames, InputEvent::KeyDown { hid: 0x29 });
    r.check(
        route.ring && route.game,
        "back at top level again: Escape is passed to the game",
    );
    send(gate, input, frames, InputEvent::KeyUp { hid: 0x29 });
    settle(input);

    if log.path.is_some() {
        let ok = log.wait_for(
            mark,
            &[
                "KEY_DOWN id=41 [Escape]",
                "KEY_DOWN id=42 [Backspace]",
                "PAD_BUTTON_DOWN id=13 [B]",
            ],
        );
        r.check(ok, "app log shows Escape, Backspace and pad B");
        // let the final APP_FLAGS line land before counting
        std::thread::sleep(Duration::from_millis(100));
        let text = log.since(mark);
        let sub = text.matches("(screen Sub, top_level=false)").count();
        let top = text.matches("(screen Top, top_level=true)").count();
        r.check(
            sub == opens,
            format!("app log: {opens} switches to the sub-screen (found {sub})"),
        );
        r.check(
            top == returns,
            format!("app log: {returns} returns to top level (found {top})"),
        );
        r.check(
            text.contains("APP_FLAGS 0x07 -> 0x03 (screen Sub, top_level=false)")
                && text.contains("APP_FLAGS 0x03 -> 0x07 (screen Top, top_level=true)"),
            "app log: APP_FLAGS 0x07 -> 0x03 on opening and 0x03 -> 0x07 on going back",
        );
    }
    r.check(
        gate.blocked > 0 && gate.passed > 0,
        format!(
            "gate counted blocked ({}) and passed ({}) inputs",
            gate.blocked, gate.passed
        ),
    );
}
