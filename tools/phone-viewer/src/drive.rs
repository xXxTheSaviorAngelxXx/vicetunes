//! `phone-viewer --drive script.txt`: a headless runner that plays a script against a running
//! app (any mode): it sends input through the same gate as the window viewer and saves frames
//! as PNG files. One command per line, `#` starts a comment:
//!
//! ```text
//! wait 2.5            sleep
//! shot name           save the newest frame as <out>/name.png
//! change 5            wait up to 5 s for a new frame
//! settle 3            wait until frames stop changing for 0.5 s (at most 3 s)
//! touch 256 400       press and release at pixel (x, y) of the 512x1024 frame
//! hover 256 400       mouse move
//! wheel -3            wheel notches (positive = up)
//! key 28              HID usage down+up (0x28 = Enter)
//! pad 0               XInput button bit down+up (0 = D-pad up ... 12 = A, 13 = B)
//! text hello          type text (UTF-16 units)
//! back                Esc down+up (the runner's back)
//! expect-top true     check app_flags bit 2 (at top level)
//! expect-active       check app_flags bit 1
//! ```

use crate::gate::Gate;
use crate::link::Link;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vphone_proto::layout::*;
use vphone_proto::{FrameReader, InputEvent, InputWriter, Names};

pub struct Options {
    pub names: Names,
    pub script: PathBuf,
    pub out: PathBuf,
    pub timeout: Duration,
}

struct Ctx<'a> {
    gate: Gate,
    frames: &'a mut FrameReader,
    input: &'a InputWriter,
    buf: Vec<u8>,
    out: PathBuf,
    failures: u32,
}

impl Ctx<'_> {
    fn tick(&mut self) {
        let flags = self.frames.header().app_flags;
        self.gate.update_mode(self.input, flags, true, true);
        let mut b = std::mem::take(&mut self.buf);
        let _ = self.frames.poll(&mut b);
        self.buf = b;
    }

    fn pause(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn send(&mut self, ev: InputEvent) {
        self.tick();
        let flags = self.frames.header().app_flags;
        self.gate.input(self.input, flags, ev);
    }

    fn norm(x: f32, y: f32) -> (f32, f32) {
        (x / (FRAME_WIDTH - 1) as f32, y / (FRAME_HEIGHT - 1) as f32)
    }

    fn shot(&mut self, name: &str) {
        self.tick();
        if self.buf.len() != FRAME_BYTES {
            println!("  FAIL  {name}: no frame");
            self.failures += 1;
            return;
        }
        let mut rgba = Vec::with_capacity(self.buf.len());
        for p in self.buf.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
        let path = self.out.join(format!("{name}.png"));
        match write_png(&path, &rgba) {
            Ok(()) => println!("  shot  {}", path.display()),
            Err(e) => {
                println!("  FAIL  {name}: {e}");
                self.failures += 1;
            }
        }
    }

    fn check(&mut self, ok: bool, what: &str) {
        println!("  {}  {what}", if ok { "PASS" } else { "FAIL" });
        if !ok {
            self.failures += 1;
        }
    }
}

fn write_png(path: &Path, rgba: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), FRAME_WIDTH, FRAME_HEIGHT);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(rgba).map_err(|e| e.to_string())
}

fn num(args: &[&str], i: usize) -> f32 {
    args.get(i).and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

pub fn run(opts: Options) -> i32 {
    let script = match std::fs::read_to_string(&opts.script) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read {}: {e}", opts.script.display());
            return 2;
        }
    };
    let mut link = Link::new(opts.names.clone());
    let end = Instant::now() + opts.timeout;
    while Instant::now() < end && !(link.frames.is_some() && link.input.is_some()) {
        link.try_open();
        std::thread::sleep(Duration::from_millis(100));
    }
    let (Some(frames), Some(input)) = (link.frames.as_mut(), link.input.as_ref()) else {
        println!("  FAIL  the app's mappings did not appear");
        return 1;
    };
    let mut c = Ctx {
        gate: Gate::new(),
        frames,
        input,
        buf: Vec::new(),
        out: opts.out,
        failures: 0,
    };
    for (n, line) in script.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let a: Vec<&str> = rest.split_whitespace().collect();
        println!("{:>3}: {line}", n + 1);
        match cmd {
            "wait" => c.pause(Duration::from_secs_f32(num(&a, 0))),
            "shot" => c.shot(a.first().copied().unwrap_or("shot")),
            "change" => {
                c.tick();
                let seq = c.frames.header().seq;
                let end = Instant::now() + Duration::from_secs_f32(num(&a, 0).max(0.1));
                while Instant::now() < end && c.frames.header().seq == seq {
                    c.pause(Duration::from_millis(40));
                }
            }
            "settle" => {
                let end = Instant::now() + Duration::from_secs_f32(num(&a, 0).max(0.6));
                let mut last = c.frames.header().seq;
                let mut still = Instant::now();
                while Instant::now() < end {
                    c.pause(Duration::from_millis(50));
                    let s = c.frames.header().seq;
                    if s != last {
                        last = s;
                        still = Instant::now();
                    } else if still.elapsed() > Duration::from_millis(500) {
                        break;
                    }
                }
            }
            "touch" => {
                let (x, y) = Ctx::norm(num(&a, 0), num(&a, 1));
                c.send(InputEvent::Touch { id: 0, x, y });
                c.pause(Duration::from_millis(60));
                c.send(InputEvent::TouchUp { id: 0, x, y });
            }
            "hover" => {
                let (x, y) = Ctx::norm(num(&a, 0), num(&a, 1));
                c.send(InputEvent::Hover { x, y });
            }
            "wheel" => c.send(InputEvent::Wheel {
                notches: num(&a, 0),
            }),
            "key" => {
                let hid = a
                    .first()
                    .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                    .unwrap_or(0);
                c.send(InputEvent::KeyDown { hid });
                c.pause(Duration::from_millis(50));
                c.send(InputEvent::KeyUp { hid });
            }
            "pad" => {
                let bit = num(&a, 0) as u32;
                c.send(InputEvent::PadButtonDown { bit });
                c.pause(Duration::from_millis(60));
                c.send(InputEvent::PadButtonUp { bit });
            }
            "text" => {
                for u in rest.encode_utf16() {
                    c.send(InputEvent::Text { unit: u32::from(u) });
                }
            }
            "back" => {
                c.send(InputEvent::KeyDown { hid: 0x29 });
                c.pause(Duration::from_millis(50));
                c.send(InputEvent::KeyUp { hid: 0x29 });
            }
            "expect-top" => {
                let want = a.first().is_none_or(|s| *s != "false");
                let top = c.frames.header().app_flags & app_flags::AT_TOP_LEVEL != 0;
                c.check(top == want, &format!("at top level == {want}"));
            }
            "expect-active" => {
                let on = c.frames.header().app_flags & app_flags::ACTIVE != 0;
                c.check(on, "app active");
            }
            other => {
                println!("  FAIL  unknown command {other}");
                c.failures += 1;
            }
        }
    }
    c.gate.shutdown(c.input);
    println!("drive: {} failure(s)", c.failures);
    i32::from(c.failures > 0)
}
