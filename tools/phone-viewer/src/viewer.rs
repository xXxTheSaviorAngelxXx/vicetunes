//! The fake phone window: plays the runner role of the VPhone Screen Protocol.

use crate::gamepad::Pad;
use crate::gate::Gate;
use crate::keymap::hid_usage;
use crate::link::Link;
use softbuffer::{Context, Surface};
use std::collections::HashSet;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vphone_proto::draw::{text_width, Canvas};
use vphone_proto::layout::{app_flags, FRAME_BYTES, FRAME_HEIGHT, FRAME_WIDTH};
use vphone_proto::runner::at_top_level;
use vphone_proto::{InputEvent, Names, PollResult};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::{Window, WindowId};

const TICK: Duration = Duration::from_millis(16);
const PIXELS_PER_NOTCH: f32 = 40.0;

pub struct Options {
    pub names: Names,
    pub scale: f32,
    pub gamepad: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum PendingMove {
    Touch(f32, f32),
    Hover(f32, f32),
}

struct Viewer {
    link: Link,
    window: Option<Arc<Window>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    win_w: u32,
    win_h: u32,
    xmap: Vec<usize>,
    ymap: Vec<usize>,
    /// Newest accepted frame (512x1024 BGRA), or a status screen.
    frame: Vec<u8>,
    have_frame: bool,
    status_text: String,
    display: Vec<u32>,
    needs_redraw: bool,
    // input state
    left_down: bool,
    cursor: (f32, f32),
    inside: bool,
    pending: Option<PendingMove>,
    held_keys: HashSet<u32>,
    focused: bool,
    pad: Option<Pad>,
    pad_events: Vec<InputEvent>,
    gate: Gate,
    // stats
    seq: u32,
    frames_in_window: u32,
    fps: f32,
    fps_since: Instant,
    last_title: Instant,
    last_alive: Instant,
    writer_alive: bool,
    writer_pid: u32,
    last_tick: Instant,
}

impl Viewer {
    fn new(opts: Options) -> Viewer {
        let link = Link::new(opts.names);
        let pad = if opts.gamepad { Pad::new() } else { None };
        let win_w = (FRAME_WIDTH as f32 * opts.scale).round() as u32;
        let win_h = (FRAME_HEIGHT as f32 * opts.scale).round() as u32;
        let mut v = Viewer {
            link,
            window: None,
            surface: None,
            win_w,
            win_h,
            xmap: Vec::new(),
            ymap: Vec::new(),
            frame: vec![0; FRAME_BYTES],
            have_frame: false,
            status_text: String::new(),
            display: vec![0; (win_w * win_h) as usize],
            needs_redraw: true,
            left_down: false,
            cursor: (0.0, 0.0),
            inside: false,
            pending: None,
            held_keys: HashSet::new(),
            focused: false,
            pad,
            pad_events: Vec::new(),
            gate: Gate::new(),
            seq: 0,
            frames_in_window: 0,
            fps: 0.0,
            fps_since: Instant::now(),
            last_title: Instant::now() - Duration::from_secs(1),
            last_alive: Instant::now(),
            writer_alive: true,
            writer_pid: 0,
            last_tick: Instant::now() - TICK,
        };
        v.build_maps();
        v.set_status("WAITING FOR APP");
        v
    }

    fn build_maps(&mut self) {
        self.xmap = (0..self.win_w as usize)
            .map(|x| (x * FRAME_WIDTH as usize / self.win_w as usize).min(FRAME_WIDTH as usize - 1))
            .collect();
        self.ymap = (0..self.win_h as usize)
            .map(|y| {
                (y * FRAME_HEIGHT as usize / self.win_h as usize).min(FRAME_HEIGHT as usize - 1)
            })
            .collect();
    }

    /// Show a status screen (only while no real frame has been received).
    fn set_status(&mut self, text: &str) {
        if self.have_frame || self.status_text == text {
            return;
        }
        self.status_text = text.to_string();
        let mut cv = Canvas::new(&mut self.frame, FRAME_WIDTH, FRAME_HEIGHT);
        cv.clear([0x0B, 0x0B, 0x12]);
        cv.stroke_rect(
            0,
            0,
            FRAME_WIDTH as i32,
            FRAME_HEIGHT as i32,
            2,
            [0x3A, 0x34, 0x66],
        );
        let lines: Vec<&str> = text.split('\n').collect();
        for (i, line) in lines.iter().enumerate() {
            let scale = if i == 0 { 4 } else { 2 };
            let w = text_width(line, scale);
            let y = 440 + i as i32 * 56;
            let c = if i == 0 {
                [0xFF, 0x4F, 0xA3]
            } else {
                [0xB9, 0xB5, 0xD6]
            };
            cv.text((FRAME_WIDTH as i32 - w) / 2, y, scale, line, c);
        }
        self.refresh_display();
    }

    /// Convert `frame` to the window-sized display buffer (nearest neighbour; 1:1 is a plain copy).
    fn refresh_display(&mut self) {
        let (w, h) = (self.win_w as usize, self.win_h as usize);
        if self.display.len() != w * h {
            self.display.resize(w * h, 0);
        }
        let fw = FRAME_WIDTH as usize;
        if w == fw && h == FRAME_HEIGHT as usize {
            for (d, s) in self.display.iter_mut().zip(self.frame.as_chunks::<4>().0) {
                *d = u32::from_le_bytes(*s) & 0x00FF_FFFF;
            }
        } else {
            for y in 0..h {
                let row = self.ymap[y] * fw;
                for x in 0..w {
                    let i = (row + self.xmap[x]) * 4;
                    let s = &self.frame[i..i + 4];
                    self.display[y * w + x] =
                        u32::from_le_bytes([s[0], s[1], s[2], s[3]]) & 0x00FF_FFFF;
                }
            }
        }
        self.needs_redraw = true;
    }

    /// The app's `app_flags` right now (0 while there is no frame mapping).
    fn app_flags(&self) -> u32 {
        self.link
            .frames
            .as_ref()
            .map_or(0, |f| f.header().app_flags)
    }

    /// Route one input through the runner rules: ring and/or game (protocol.md section 4).
    fn send(&mut self, ev: InputEvent) {
        let flags = self.app_flags();
        if let Some(input) = &self.link.input {
            self.gate.input(input, flags, ev);
        }
    }

    fn norm(&self, px: f64, py: f64) -> (f32, f32) {
        let x = (px / self.win_w as f64).clamp(0.0, 1.0) as f32;
        let y = (py / self.win_h as f64).clamp(0.0, 1.0) as f32;
        (x, y)
    }

    fn flush_move(&mut self) {
        match self.pending.take() {
            Some(PendingMove::Touch(x, y)) => self.send(InputEvent::Touch { id: 0, x, y }),
            Some(PendingMove::Hover(x, y)) => self.send(InputEvent::Hover { x, y }),
            None => {}
        }
    }

    fn release_everything(&mut self) {
        self.flush_move();
        if self.left_down {
            let (x, y) = self.cursor;
            self.send(InputEvent::TouchUp { id: 0, x, y });
            self.left_down = false;
        }
        self.held_keys.clear();
        if let Some(input) = &self.link.input {
            self.gate.focus_lost(input);
        }
    }

    fn on_key(&mut self, ev: &winit::event::KeyEvent) {
        if ev.repeat {
            return;
        }
        let PhysicalKey::Code(code) = ev.physical_key else {
            return;
        };
        let Some(usage) = hid_usage(code) else {
            log::debug!("unmapped key {code:?}");
            return;
        };
        // Every key is offered to the gate; it decides what reaches the ring and the game. Text
        // (kind 9) is only produced for presses and only reaches the ring in raw mode.
        match ev.state {
            ElementState::Pressed => {
                if self.held_keys.insert(usage) {
                    self.flush_move();
                    self.send(InputEvent::KeyDown { hid: usage });
                    if let Some(t) = &ev.text {
                        for c in t.chars().filter(|c| !c.is_control()) {
                            let mut buf = [0u16; 2];
                            for unit in c.encode_utf16(&mut buf) {
                                self.send(InputEvent::Text { unit: *unit as u32 });
                            }
                        }
                    }
                }
            }
            ElementState::Released => {
                if self.held_keys.remove(&usage) {
                    self.flush_move();
                    self.send(InputEvent::KeyUp { hid: usage });
                }
            }
        }
    }

    fn poll_frames(&mut self) {
        self.link.maintain();
        let Some(fr) = &mut self.link.frames else {
            self.set_status("WAITING FOR APP");
            return;
        };
        let mut buf = std::mem::take(&mut self.frame);
        // The status screen shares the buffer; poll() resizes it to the frame size.
        let result = fr.poll(&mut buf);
        match result {
            PollResult::New(info) => {
                self.frame = buf;
                self.have_frame = true;
                self.seq = info.seq;
                self.frames_in_window += 1;
                if info.width != FRAME_WIDTH || info.height != FRAME_HEIGHT {
                    log::warn!(
                        "app frame is {}x{}, viewer shows 512x1024 only",
                        info.width,
                        info.height
                    );
                    self.frame.resize(FRAME_BYTES, 0);
                }
                self.refresh_display();
            }
            PollResult::NoFrame
            | PollResult::Unchanged
            | PollResult::Torn
            | PollResult::Invalid => {
                if buf.len() != FRAME_BYTES {
                    buf.resize(FRAME_BYTES, 0);
                }
                self.frame = buf;
                if result == PollResult::Invalid {
                    log::debug!("invalid frame header, discarded");
                }
                if result == PollResult::NoFrame && !self.have_frame {
                    let extra = if self.link.input.is_none() {
                        "\nINPUT MAPPING MISSING"
                    } else {
                        ""
                    };
                    self.set_status(&format!("WAITING FOR FRAME{extra}"));
                }
            }
        }
    }

    /// Re-evaluate raw mode and write `host_flags` (rule 4.1).
    fn update_host_flags(&mut self) {
        let flags = self.app_flags();
        let visible = flags & app_flags::ACTIVE != 0 && self.have_frame && self.writer_alive;
        let Some(input) = &self.link.input else {
            return;
        };
        if self
            .gate
            .update_mode(input, flags, visible, self.writer_alive)
            && !self.gate.raw()
        {
            // raw mode ended: the gate sent kind 10, so forget what the viewer thinks is held
            self.held_keys.clear();
            self.left_down = false;
        }
    }

    fn on_tick(&mut self) {
        self.poll_frames();
        self.update_host_flags();
        self.flush_move();
        if self.focused && self.gate.raw() {
            if let Some(pad) = &mut self.pad {
                let mut evs = std::mem::take(&mut self.pad_events);
                pad.poll(&mut evs);
                pad.flush_axes(&mut evs);
                for e in evs.drain(..) {
                    self.send(e);
                }
                self.pad_events = evs;
            }
        } else if let Some(pad) = &mut self.pad {
            // keep the gilrs queue empty so stale presses do not arrive later, and report the
            // sticks afresh once pad input is forwarded again
            let mut sink = Vec::new();
            pad.poll(&mut sink);
            pad.forget_sent();
        }

        let now = Instant::now();
        if now.duration_since(self.last_alive) >= Duration::from_secs(1) {
            self.last_alive = now;
            if let Some(fr) = &self.link.frames {
                self.writer_pid = fr.header().writer_pid;
                self.writer_alive = fr.writer_alive();
            }
        }
        let el = now.duration_since(self.fps_since);
        if el >= Duration::from_millis(500) {
            self.fps = self.frames_in_window as f32 / el.as_secs_f32();
            self.frames_in_window = 0;
            self.fps_since = now;
        }
        if now.duration_since(self.last_title) >= Duration::from_millis(500) {
            self.last_title = now;
            self.update_title();
        }
        if self.needs_redraw {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn update_title(&self) {
        let Some(w) = &self.window else { return };
        let title = if self.link.frames.is_some() {
            format!(
                "ViceTunes phone viewer | seq {} | {:.0} fps | pid {}{}{}",
                self.seq,
                self.fps,
                self.writer_pid,
                if self.writer_alive { "" } else { " (dead)" },
                if self.gate.raw() {
                    format!(
                        " | raw{} | blocked {} passed {}",
                        if at_top_level(self.app_flags()) {
                            " top"
                        } else {
                            ""
                        },
                        self.gate.blocked,
                        self.gate.passed
                    )
                } else {
                    String::new()
                },
            )
        } else {
            "ViceTunes phone viewer | waiting for app".to_string()
        };
        w.set_title(&title);
    }

    fn redraw(&mut self) {
        let (Some(surface), Some(_)) = (&mut self.surface, &self.window) else {
            return;
        };
        let (Some(w), Some(h)) = (NonZeroU32::new(self.win_w), NonZeroU32::new(self.win_h)) else {
            return;
        };
        if surface.resize(w, h).is_err() {
            return;
        }
        match surface.buffer_mut() {
            Ok(mut buf) => {
                if buf.len() == self.display.len() {
                    buf.copy_from_slice(&self.display);
                }
                if let Err(e) = buf.present() {
                    log::warn!("present failed: {e}");
                }
            }
            Err(e) => log::warn!("buffer_mut failed: {e}"),
        }
        self.needs_redraw = false;
    }

    fn shutdown(&mut self) {
        if let Some(input) = &self.link.input {
            self.gate.shutdown(input);
        }
        log::info!(
            "viewer closed ({} events sent, {} dropped, {} inputs blocked from the game)",
            self.gate.sent,
            self.gate.dropped,
            self.gate.blocked
        );
    }
}

impl ApplicationHandler for Viewer {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("ViceTunes phone viewer")
            .with_inner_size(PhysicalSize::new(self.win_w, self.win_h))
            .with_resizable(false);
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                log::error!("cannot create window: {e}");
                el.exit();
                return;
            }
        };
        let surface =
            Context::new(window.clone()).and_then(|ctx| Surface::new(&ctx, window.clone()));
        match surface {
            Ok(s) => self.surface = Some(s),
            Err(e) => {
                log::error!("cannot create softbuffer surface: {e}");
                el.exit();
                return;
            }
        }
        self.window = Some(window);
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.shutdown();
                el.exit();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::Focused(f) => {
                self.focused = f;
                if !f {
                    log::debug!("focus lost");
                    self.release_everything();
                }
            }
            WindowEvent::CursorEntered { .. } => self.inside = true,
            WindowEvent::CursorLeft { .. } => {
                self.inside = false;
                self.pending = None;
                if self.left_down {
                    let (x, y) = self.cursor;
                    self.send(InputEvent::TouchUp { id: 0, x, y });
                    self.left_down = false;
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                log::trace!("cursor moved {:.0},{:.0}", position.x, position.y);
                self.inside = true;
                let (x, y) = self.norm(position.x, position.y);
                self.cursor = (x, y);
                self.pending = Some(if self.left_down {
                    PendingMove::Touch(x, y)
                } else {
                    PendingMove::Hover(x, y)
                });
            }
            WindowEvent::MouseInput { state, button, .. } => {
                log::trace!("mouse input {button:?} {state:?}");
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => {
                        self.flush_move();
                        self.left_down = true;
                        let (x, y) = self.cursor;
                        self.send(InputEvent::Touch { id: 0, x, y });
                    }
                    (MouseButton::Left, ElementState::Released) => {
                        self.flush_move();
                        if self.left_down {
                            self.left_down = false;
                            let (x, y) = self.cursor;
                            self.send(InputEvent::TouchUp { id: 0, x, y });
                        }
                    }
                    (MouseButton::Right, ElementState::Pressed) => {
                        // Never a ring event. Only its fate in the game is decided.
                        let flags = self.app_flags();
                        self.gate.right_mouse(flags);
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let notches = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / PIXELS_PER_NOTCH,
                };
                self.flush_move();
                self.send(InputEvent::Wheel { notches });
            }
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() {
            return;
        }
        let now = Instant::now();
        // Run the tick when due; winit wakes us at the deadline or on any event.
        if now.duration_since(self.last_tick) >= TICK {
            self.on_tick();
            self.last_tick = now;
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }
}

pub fn run(opts: Options) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut viewer = Viewer::new(opts);
    event_loop.run_app(&mut viewer)?;
    Ok(())
}
