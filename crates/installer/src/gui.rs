//! The installer window: Slint draws a [`View`], this file feeds it and carries the player's
//! clicks to the wizard model. Jobs run on worker threads; their answers come back through the
//! event loop, so the window never waits for the disk.

use crate::generated::{BtnV, CardV, DetV, InstallerWindow, ItemV, S};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use vicetunes_installer::cli::Options;
use vicetunes_installer::cliapp::Setup;
use vicetunes_installer::services::{failure_event, Services};
use vicetunes_installer::wizard::{Action, ButtonKind, Effect, Event, Model, View};

fn text(s: &str) -> SharedString {
    SharedString::from(s)
}

/// Copies a view into the Slint properties.
pub fn apply(ui: &InstallerWindow, v: &View, actions: &mut ActionMap) {
    let s = ui.global::<S>();
    s.set_page(v.page.code());
    s.set_title(text(&v.title));
    s.set_lead(text(&v.lead));
    s.set_steps(ModelRc::new(VecModel::from(
        v.steps.iter().map(|t| text(t)).collect::<Vec<_>>(),
    )));
    s.set_step(v.step);
    s.set_busy_text(text(&v.busy_text));
    match &v.notice {
        Some(n) => {
            s.set_has_notice(true);
            s.set_notice_tone(tone(n.tone));
            s.set_notice_title(text(&n.title));
            s.set_notice_text(text(&n.text));
        }
        None => s.set_has_notice(false),
    }
    match &v.status {
        Some(n) => {
            s.set_has_status(true);
            s.set_status_tone(tone(n.tone));
            s.set_status_title(text(&n.title));
            s.set_status_text(text(&n.text));
        }
        None => s.set_has_status(false),
    }
    s.set_cards(ModelRc::new(VecModel::from(
        v.cards
            .iter()
            .map(|c| CardV {
                name: text(&c.name),
                path: text(&c.path),
                how: text(&c.how),
                badge: text(&c.badge),
                tone: tone(c.tone),
                installed: c.installed_here,
                selected: c.selected,
            })
            .collect::<Vec<_>>(),
    )));
    s.set_selected(v.selected);
    s.set_items(ModelRc::new(VecModel::from(
        v.items
            .iter()
            .map(|i| ItemV {
                tone: tone(i.tone),
                title: text(&i.title),
                text: text(&i.text),
                fix: text(&i.fix),
            })
            .collect::<Vec<_>>(),
    )));
    s.set_details(ModelRc::new(VecModel::from(
        v.details
            .iter()
            .map(|d| DetV {
                name: text(&d.name),
                place: text(&d.place),
                action: text(&d.action),
                tone: tone(d.tone),
            })
            .collect::<Vec<_>>(),
    )));
    s.set_details_open(v.details_open);
    match &v.check {
        Some(c) => {
            s.set_has_check(true);
            s.set_check_label(text(&c.label));
            s.set_check_checked(c.checked);
            s.set_check_note(text(&c.note));
        }
        None => s.set_has_check(false),
    }
    s.set_hint(text(&v.hint));
    s.set_version(text(&v.version));

    // Buttons: the primary one has its own place; About lives in the sidebar.
    actions.left.clear();
    actions.primary = None;
    actions.escape = v.escape;
    let mut left = Vec::new();
    let mut has_about = false;
    for b in &v.buttons {
        let bv = BtnV {
            label: text(&b.label),
            kind: match b.kind {
                ButtonKind::Primary => 0,
                ButtonKind::Secondary => 1,
                ButtonKind::Quiet => 2,
            },
            enabled: b.enabled,
        };
        if b.action == Action::About {
            has_about = true;
        } else if b.kind == ButtonKind::Primary {
            s.set_primary(bv);
            actions.primary = Some((b.action, b.enabled));
        } else {
            left.push(bv);
            actions.left.push((b.action, b.enabled));
        }
    }
    s.set_has_primary(actions.primary.is_some());
    s.set_has_about(has_about);
    s.set_buttons(ModelRc::new(VecModel::from(left)));
}

fn tone(t: vicetunes_installer::wizard::Tone) -> i32 {
    use vicetunes_installer::wizard::Tone;
    match t {
        Tone::Plain => 0,
        Tone::Ok => 1,
        Tone::Warn => 2,
        Tone::Bad => 3,
    }
}

/// Which action each button of the current view stands for.
#[derive(Default)]
pub struct ActionMap {
    left: Vec<(Action, bool)>,
    primary: Option<(Action, bool)>,
    escape: Option<Action>,
}

struct Shared {
    model: RefCell<Model>,
    services: Arc<Services>,
    ui: slint::Weak<InstallerWindow>,
    actions: RefCell<ActionMap>,
    timer: Timer,
    phase: Cell<f32>,
}

thread_local! {
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

fn post(ev: Event) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(sh) = SHARED.with(|c| c.borrow().clone()) {
            sh.dispatch(ev);
        }
    });
}

impl Shared {
    fn dispatch(self: &Rc<Self>, ev: Event) {
        let effects = self.model.borrow_mut().update(ev);
        self.render();
        for e in effects {
            self.run(e);
        }
    }

    fn render(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = self.model.borrow().view();
        apply(&ui, &view, &mut self.actions.borrow_mut());
        let busy = !view.busy_text.is_empty();
        if busy && !self.timer.running() {
            let weak = self.ui.clone();
            let me = Rc::downgrade(self);
            self.timer
                .start(TimerMode::Repeated, Duration::from_millis(33), move || {
                    let Some(sh) = me.upgrade() else { return };
                    let t = (sh.phase.get() + 0.012) % 2.0;
                    sh.phase.set(t);
                    if let Some(ui) = weak.upgrade() {
                        ui.global::<S>()
                            .set_phase(if t > 1.0 { 2.0 - t } else { t });
                    }
                });
        } else if !busy && self.timer.running() {
            self.timer.stop();
        }
    }

    fn run(self: &Rc<Self>, effect: Effect) {
        match effect {
            Effect::Quit => {
                if let Some(ui) = self.ui.upgrade() {
                    let _ = ui.hide();
                }
                return;
            }
            Effect::Browse => {
                use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
                // SAFETY: a plain query; the handle only names the window the dialog belongs to.
                let hwnd = unsafe { GetForegroundWindow() };
                self.services
                    .owner_window
                    .store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
        let services = self.services.clone();
        std::thread::spawn(move || {
            let fallback = failure_event(&effect);
            let answer =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| services.execute(effect)))
                    .unwrap_or(fallback);
            if let Some(ev) = answer {
                post(ev);
            }
        });
    }

    fn press_action(self: &Rc<Self>, a: Action) {
        self.dispatch(Event::Press(a));
    }
}

pub fn run(opts: &Options) -> Result<(), String> {
    let setup = Setup::from_options(opts)?;
    let user = setup.loc.user_name();
    let services = Arc::new(Services::from_setup(setup, !opts.no_env));
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .map_err(|e| format!("could not start the window system: {e}"))?;
    let ui = InstallerWindow::new().map_err(|e| format!("could not create the window: {e}"))?;
    let model = Model::new(&user, opts.folders.clone());
    let start = model.start();
    let shared = Rc::new(Shared {
        model: RefCell::new(model),
        services,
        ui: ui.as_weak(),
        actions: RefCell::new(ActionMap::default()),
        timer: Timer::default(),
        phase: Cell::new(0.0),
    });
    SHARED.with(|c| *c.borrow_mut() = Some(shared.clone()));

    let s = ui.global::<S>();
    {
        let sh = shared.clone();
        s.on_press(move |i| {
            let a = sh.actions.borrow().left.get(i as usize).copied();
            if let Some((a, true)) = a {
                sh.press_action(a);
            }
        });
        let sh = shared.clone();
        s.on_press_primary(move || {
            let p = sh.actions.borrow().primary;
            if let Some((a, true)) = p {
                sh.press_action(a);
            }
        });
        let sh = shared.clone();
        s.on_press_about(move || sh.press_action(Action::About));
        let sh = shared.clone();
        s.on_select(move |i| sh.dispatch(Event::Select(i as usize)));
        let sh = shared.clone();
        s.on_move(move |d| sh.dispatch(Event::Move(d)));
        let sh = shared.clone();
        s.on_set_check(move |b| sh.dispatch(Event::SetRemoveData(b)));
        let sh = shared.clone();
        s.on_escape(move || {
            let e = sh.actions.borrow().escape;
            if let Some(a) = e {
                sh.press_action(a);
            }
        });
    }
    {
        let sh = shared.clone();
        ui.window().on_close_requested(move || {
            if sh.model.borrow().is_busy() {
                slint::CloseRequestResponse::KeepWindowShown
            } else {
                slint::CloseRequestResponse::HideWindow
            }
        });
    }
    // A folder dropped on the window (Explorer sends the path).
    ui.window().on_winit_window_event(|_, event| {
        if let winit::event::WindowEvent::DroppedFile(p) = event {
            post(Event::Dropped(p.clone()));
        }
        EventResult::Propagate
    });

    shared.render();
    ui.show()
        .map_err(|e| format!("could not show the window: {e}"))?;
    for e in start {
        shared.run(e);
    }
    let result = slint::run_event_loop();
    SHARED.with(|c| *c.borrow_mut() = None);
    drop(ui);
    result.map_err(|e| format!("the window stopped: {e}"))
}
