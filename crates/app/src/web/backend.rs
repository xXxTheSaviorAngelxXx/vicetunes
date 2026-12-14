//! [`WebBackend`]: the phone UI on Spotify's own web player, which runs hidden in the system
//! WebView2 as the engine.
//!
//! Like the other backends it is a shell around shared memory: reads are snapshots, actions hand a
//! command to the page script, answers arrive as messages and bump the revision. All knowledge of
//! Spotify's page lives in `script.js`; this file only speaks the script's message schema
//! (`schema.rs`) and treats everything from the page as untrusted.

use super::life::{In, Life, Out, Phase};
use super::notices;
use super::radio::{self, Act, Ctx, RadioOwner};
use super::schema::{self, DeviceItem, Item, Np, PageMsg, Repeat, TrackItem};
use crate::ui::backend::UiBackend;
use crate::ui::covers::{CoverCache, CoverImage, CoverSize, Policy};
use crate::ui::live::recents;
use crate::ui::model::*;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use webhost::{Cmd, Config, Engine, Event, HostMode};

pub const SCRIPT: &str = include_str!("script.js");
const LIB_FRESH: Duration = Duration::from_secs(300);
const COLL_FRESH: Duration = Duration::from_secs(120);
/// How long an action may go unanswered before the banner says so.
const PENDING_TTL: Duration = Duration::from_secs(20);
const NOTICE_TTL: Duration = Duration::from_secs(6);
const LOCAL_ECHO: Duration = Duration::from_secs(3);
/// A play/pause press is shown for at most this long without an answer (the page tries for 8 s).
const WISH_TTL: Duration = Duration::from_secs(10);
/// The page is kept rendered this long after the last list request, then hidden again.
const RENDER_LINGER: Duration = Duration::from_secs(8);
/// While the phone is away the page is told to give its memory back again this often. WebView2 trims
/// a page when its memory target goes from normal to low, and a page that plays music keeps
/// growing again: measured over 3.5 minutes of playback, the private working set of the whole
/// tree averaged 233 MB without this and 103 MB with it (sawtooth between 45 and 175 MB), with
/// the same CPU, playback position in step with the clock and the same resume time.
const RETRIM_EVERY: Duration = Duration::from_secs(30);

fn retrim_due(ui_visible: bool, now: Instant, at: Instant) -> bool {
    !ui_visible && now >= at
}
const KEEP_COLLECTIONS: usize = 6;
pub const LIKED_URI: &str = "spotify:collection:tracks";
/// The id of this phone in the device list and in `Playback::device`.
pub const THIS_ID: &str = "web";
/// The id of the device that has the playback while it is another one.
pub const CURRENT_ID: &str = "cur";
pub const THIS_NAME: &str = "ViceTunes (this phone)";
/// Two device-list reads are never closer than this (the page opens a panel for each).
const DEVICES_GAP: Duration = Duration::from_millis(1500);

pub struct WebOptions {
    pub data_dir: PathBuf,
    /// Where recent searches live (the app directory).
    pub app_dir: PathBuf,
    pub url: String,
    pub viewport: (i32, i32),
    pub scale: f64,
    /// How the page is kept while nothing needs it rendered.
    pub idle_mode: HostMode,
    pub low_memory: bool,
    pub browser_args: Vec<String>,
    pub first_run: bool,
    pub extra_hosts: Vec<String>,
    pub virtual_host: Option<(String, PathBuf)>,
    pub script: Option<String>,
    /// A local test page (`--web-fixture`) has no Spotify login: treat the login as present.
    pub assume_login: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Library(LibraryTab),
    Collection,
    Search(u64),
    Queue,
    Action(&'static str),
    /// The device picker is read.
    Devices,
    /// Playback is moved to a device (true: to this phone).
    Transfer(bool),
}

struct Pending {
    what: What,
    at: Instant,
    /// For lists: the key they fill.
    key: Option<ItemRef>,
}

#[derive(Default)]
struct Lib {
    entries: Vec<Entry>,
    state: LoadState,
    end: bool,
    fetched: Option<Instant>,
    inflight: Option<u64>,
    liked_total: Option<u64>,
}

struct Coll {
    item: ItemRef,
    title: String,
    sub: String,
    cover: Option<Cover>,
    tracks: Vec<Track>,
    uris: Vec<String>,
    state: LoadState,
    end: bool,
    fetched: Option<Instant>,
    inflight: Option<u64>,
}

#[derive(Default)]
struct SearchData {
    query: String,
    generation: u64,
    state: LoadState,
    results: Vec<Entry>,
}

/// The device picker as it was read last (only when the Devices screen asked for it).
#[derive(Default)]
struct DevicesData {
    items: Vec<DeviceItem>,
    inflight: Option<u64>,
    asked: Option<Instant>,
}

/// Another device has the playback. The page's own strip says so; sound in this page overrules
/// it (a page that plays and is heard here is the player), and a page that is only paused or
/// silent never counts as remote by itself.
pub(super) fn effective_remote(np: &Np, audible: bool) -> bool {
    np.remote && !(audible && np.playing)
}

/// A device kind from its name, for the icon only.
fn kind_of(name: &str) -> DeviceKind {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["airpods", "buds", "headphone", "headset"]) {
        DeviceKind::Headphones
    } else if has(&[
        "echo", "sonos", "speaker", "homepod", "alexa", "nest", "soundbar", "tv", "receiver",
    ]) {
        DeviceKind::Speaker
    } else if has(&[
        "iphone", "android", "pixel", "galaxy", "phone", "ipad", "tablet",
    ]) {
        DeviceKind::Phone
    } else {
        DeviceKind::Computer
    }
}

/// The id a row of the picker has in the device list.
fn device_id_of(i: &DeviceItem) -> String {
    if i.this {
        THIS_ID.to_string()
    } else if i.current {
        CURRENT_ID.to_string()
    } else if !i.key.is_empty() {
        format!("k{}", i.key)
    } else {
        format!("i{}", i.index)
    }
}

fn devices_of(items: &[DeviceItem]) -> Vec<Device> {
    items
        .iter()
        .map(|i| Device {
            id: device_id_of(i),
            name: if i.this {
                THIS_NAME.to_string()
            } else {
                i.name.clone()
            },
            kind: if i.this {
                DeviceKind::Phone
            } else {
                kind_of(&i.name)
            },
            is_this: i.this,
            is_active: i.current,
            note: if i.this {
                "Spotify web player".into()
            } else {
                "Spotify Connect".into()
            },
        })
        .collect()
}

/// After our own resume the page needs a moment before WebView2 reports audio again. A new pause
/// inside this time is still our music: do not wait for that report.
const RESUME_GRACE: Duration = Duration::from_secs(4);
/// Asking again whether the music is local, when the page says "playing" but WebView2 does not
/// report audio yet (the report lags a track start by a few hundred ms).
const AUDIO_RETRIES: u8 = 3;
const AUDIO_RETRY_EVERY: Duration = Duration::from_millis(200);

/// Follows the game's pause menu (`host_flags` bit 4). We only ever pause music that this page
/// plays itself, and only resume what we paused.
#[derive(Default)]
struct MenuPause {
    /// The pause bit is set right now.
    active: bool,
    /// Waiting for WebView2 to say whether the page itself plays audio.
    checking: bool,
    /// We paused the page and have not sent the matching resume.
    owned: bool,
    /// WebView2 says the page plays audio (it reports every change).
    audible: bool,
    /// We resumed the page ourselves at this time.
    resumed_at: Option<Instant>,
    retries: u8,
    retry_at: Option<Instant>,
    /// The last command sent: (pause?, when).
    sent: Option<(bool, Instant)>,
    /// Id of the last pause command, so its answer can be matched.
    pause_id: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Edge {
    /// Ask WebView2 whether the audio is local first.
    Check,
    Pause,
    Resume,
    Nothing,
}

impl MenuPause {
    /// The pause bit changed. `track_ok`: the page shows a track and it is not an advertisement.
    fn edge(&mut self, paused: bool, now: Instant, track_ok: bool) -> Edge {
        self.active = paused;
        self.checking = false;
        self.retries = 0;
        self.retry_at = None;
        if !paused {
            return if std::mem::take(&mut self.owned) {
                self.resumed_at = Some(now);
                Edge::Resume
            } else {
                Edge::Nothing
            };
        }
        if self.owned || !track_ok {
            return Edge::Nothing;
        }
        let ours = self
            .resumed_at
            .is_some_and(|t| now.duration_since(t) < RESUME_GRACE);
        if self.audible || ours {
            self.owned = true;
            return Edge::Pause;
        }
        self.checking = true;
        Edge::Check
    }

    /// The answer to a [`Edge::Check`]. True: pause now.
    fn audio(&mut self, local: bool, track_ok: bool) -> bool {
        if !std::mem::take(&mut self.checking) || !self.active || !local || !track_ok {
            return false;
        }
        self.owned = true;
        true
    }

    /// An answer of "no audio" for a page that says it plays: look again a few times.
    fn again(&mut self, now: Instant, page_says_playing: bool, track_ok: bool) -> bool {
        if !self.active
            || self.owned
            || !page_says_playing
            || !track_ok
            || self.retries >= AUDIO_RETRIES
        {
            return false;
        }
        self.retries += 1;
        self.checking = true;
        self.retry_at = Some(now + AUDIO_RETRY_EVERY);
        true
    }

    /// The page must stay rendered (and shown): a hidden page may not start playback again.
    fn holds_page(&self) -> bool {
        self.owned || self.checking
    }
}

pub(super) struct Data {
    life: Life,
    np: Np,
    np_at: Instant,
    health_missing: Vec<String>,
    libs: HashMap<LibraryTab, Lib>,
    colls: Vec<Coll>,
    titles: HashMap<ItemRef, Entry>,
    search: SearchData,
    queue: QueueView,
    queue_wanted: bool,
    devices: DevicesData,
    /// The page has a Connect button (the device list can be read). Assumed until the page says no.
    connect_ok: bool,
    recents: Vec<String>,
    transient: Option<(u64, Instant, Notice)>,
    seq: u64,
    pending: HashMap<u64, Pending>,
    menu: MenuPause,
    radio: RadioOwner,
    vol: u8,
    seek: Option<(u32, Instant)>,
    /// What the last press of play/pause asked for (its command id, music on?, when): shown at once,
    /// until the page answers.
    wish: Option<(u64, bool, Instant)>,
    ui_visible: bool,
    rendered: bool,
    pub(super) render_until: Instant,
    last_tick: Instant,
    /// When the page's memory is trimmed next while the phone is away.
    retrim_at: Instant,
    /// What the page said about the track last time; the queue is read again when it changes.
    last_track_key: String,
    engine_gen: u64,
    /// The fallback page view is open: the page stays rendered.
    pub(super) page_open: bool,
    /// A text field of the page has the focus.
    pub(super) page_editing: bool,
}

#[cfg(test)]
pub(super) type Sent = Mutex<Vec<(String, serde_json::Value)>>;

pub(super) struct Shared {
    rev: AtomicU64,
    data: Mutex<Data>,
    engine: Mutex<Option<Engine>>,
    next_id: AtomicU64,
    covers: Arc<CoverCache>,
    opts: WebOptions,
    started: Instant,
    /// Set by the page view when Back has nothing left to go back to.
    pub(super) page_leave: std::sync::atomic::AtomicBool,
    /// Every command sent to the page script (tests look at what was and was not asked).
    #[cfg(test)]
    pub(super) sent: Sent,
}

impl Data {
    /// Another device has the playback (see [`effective_remote`]).
    pub(super) fn is_remote(&self) -> bool {
        effective_remote(&self.np, self.menu.audible)
    }

    /// The name of the device that has the playback: what the page said, else the device list's
    /// current row, else a plain "another device".
    fn remote_name(&self) -> String {
        if !self.np.device.is_empty() {
            return self.np.device.clone();
        }
        self.devices
            .items
            .iter()
            .find(|i| i.current && !i.this)
            .map_or_else(|| "another device".to_string(), |i| i.name.clone())
    }

    /// Whether music is on as the phone shows it: the last press until the page has answered it.
    fn shown_playing(&self, now: Instant) -> bool {
        match self.wish {
            Some((_, on, at)) if now.duration_since(at) < WISH_TTL => on,
            _ => self.np.playing,
        }
    }
}

impl Shared {
    pub(super) fn lock(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn bump(&self) {
        self.rev.fetch_add(1, Ordering::Relaxed);
    }
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub(super) fn send(&self, cmd: Cmd) {
        if let Some(e) = self
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            e.send(cmd);
        }
    }

    /// One command to the page script. Runs with a user gesture so the page treats a press as
    /// one (its own autoplay rules then apply as for a person clicking).
    fn script_cmd(&self, id: u64, op: &str, mut args: serde_json::Value) {
        args["id"] = json!(id);
        args["op"] = json!(op);
        log::debug!("page command {op} #{id}");
        #[cfg(test)]
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((op.to_string(), args.clone()));
        let js = format!(
            "window.__vtv1&&window.__vtv1.cmd({})",
            serde_json::to_string(&args.to_string()).unwrap_or_else(|_| "\"\"".into())
        );
        self.send(Cmd::Cdp {
            method: "Runtime.evaluate".into(),
            params: json!({"expression": js, "userGesture": true}).to_string(),
            reply: None,
        });
    }

    fn new_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Another device has the playback: say so and do nothing to it. True = the caller stops.
    fn blocked_by_remote(&self) -> bool {
        let name = {
            let d = self.lock();
            if !d.is_remote() {
                return false;
            }
            d.remote_name()
        };
        self.notify(notices::playing_elsewhere(&name));
        true
    }

    fn notify(&self, n: Notice) {
        let mut d = self.lock();
        d.seq += 1;
        let id = d.seq;
        d.transient = Some((id, Instant::now() + NOTICE_TTL, n));
        drop(d);
        self.bump();
    }

    /// Keep the page rendered for a while (lists need layout; Now Playing does not).
    pub(super) fn want_render(&self, d: &mut Data) {
        d.render_until = Instant::now() + RENDER_LINGER;
        if !d.rendered {
            d.rendered = true;
            self.send(Cmd::Visible(true));
        }
    }

    /// Send the pause or the resume of the game menu to the page. A pause is pressed first (the music
    /// is playing, so the page is not throttled) and the page is shown afterwards, so it is shown
    /// and ready when the menu closes. A resume shows the page first: a hidden page may not start
    /// playback.
    fn menu_cmd(&self, d: &mut Data, paused: bool) {
        let id = self.new_id();
        d.menu.sent = Some((paused, Instant::now()));
        if paused {
            d.menu.pause_id = id;
            self.script_cmd(id, "menu", json!({"paused": true}));
            self.want_render(d);
        } else {
            self.want_render(d);
            self.script_cmd(id, "menu", json!({"paused": false}));
        }
    }

    /// Send a radio action to the page: `play`, `pause` or `forget` (see `script.js` `radioOp`). Like
    /// the menu, play shows the page first (a hidden page may not start playback) and pause presses
    /// first.
    fn radio_cmd(&self, d: &mut Data, action: &str) {
        let id = self.new_id();
        log::info!("radio: {action}");
        if action == "play" {
            self.want_render(d);
            self.script_cmd(id, "radio", json!({"action": action}));
        } else {
            self.script_cmd(id, "radio", json!({"action": action}));
            if action == "pause" {
                self.want_render(d);
            }
        }
    }

    fn apply(self: &Arc<Self>, outs: Vec<Out>) {
        for o in outs {
            match o {
                Out::Reload => self.send(Cmd::Reload),
                Out::CheckLogin => self.send(Cmd::CheckLogin),
                Out::OpenLogin => self.send(Cmd::OpenLogin),
                Out::CloseLogin => self.send(Cmd::CloseLogin),
                Out::RestartEngine => self.restart_engine(),
            }
        }
    }

    fn restart_engine(self: &Arc<Self>) {
        let me = self.clone();
        let old = self.engine.lock().unwrap_or_else(|e| e.into_inner()).take();
        std::thread::Builder::new()
            .name("vicetunes-web-restart".into())
            .spawn(move || {
                if let Some(old) = old {
                    old.shutdown(Duration::from_secs(3));
                }
                let gen = {
                    let mut d = me.lock();
                    d.engine_gen += 1;
                    d.rendered = false;
                    d.pending.clear();
                    d.devices.inflight = None;
                    d.engine_gen
                };
                let e = me.make_engine(gen);
                *me.engine.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                me.bump();
            })
            .ok();
    }

    fn make_engine(self: &Arc<Self>, gen: u64) -> Engine {
        let me = Arc::downgrade(self);
        let o = &self.opts;
        Engine::start(Config {
            data_dir: o.data_dir.clone(),
            start_url: o.url.clone(),
            viewport: o.viewport,
            scale: o.scale,
            script: o.script.clone().unwrap_or_else(|| SCRIPT.to_string()),
            browser_args: o.browser_args.clone(),
            low_memory: o.low_memory,
            extra_hosts: o.extra_hosts.clone(),
            virtual_host: o.virtual_host.clone(),
            mode: o.idle_mode,
            on_event: Arc::new(move |e| {
                if let Some(sh) = me.upgrade() {
                    sh.on_event(gen, e);
                }
            }),
        })
    }

    fn life_in(self: &Arc<Self>, ev: In) {
        let now = self.now_ms();
        let (outs, changed) = {
            let mut d = self.lock();
            let before = d.life.phase().clone();
            let outs = d.life.on(ev, now);
            (outs, *d.life.phase() != before)
        };
        if changed {
            self.bump();
        }
        self.apply(outs);
    }

    /// Engine thread: something happened in the browser.
    fn on_event(self: &Arc<Self>, gen: u64, ev: Event) {
        if self.lock().engine_gen != gen {
            return;
        }
        match ev {
            Event::Ready { runtime } => {
                log::info!("web engine up (WebView2 {runtime})");
                let percent = self.lock().vol;
                self.send(Cmd::LocalVolume(percent));
                self.life_in(In::EngineReady);
            }
            Event::RuntimeMissing => self.life_in(In::RuntimeMissing),
            Event::StartFailed(why) => {
                log::warn!("web engine failed to start: {why}");
                self.life_in(In::StartFailed("See the log for details".into()));
            }
            Event::NavDone {
                ok, error, host, ..
            } => {
                log::debug!("page loaded: ok={ok} error={error} host={host}");
                self.life_in(In::NavDone { ok, error });
            }
            Event::NavStarted { .. } => {
                let mut d = self.lock();
                d.menu = MenuPause::default();
                d.radio.page_reset();
            }
            Event::AudioState(on) => {
                let mut d = self.lock();
                let before = d.is_remote();
                d.menu.audible = on;
                d.radio.audio(on);
                let changed = d.is_remote() != before;
                drop(d);
                if changed {
                    self.bump();
                }
            }
            Event::AudioPlaying(local) => {
                let mut d = self.lock();
                let before = d.is_remote();
                d.menu.audible = local;
                d.radio.audio(local);
                // Music on another device is never paused by the game's menu.
                let remote = d.is_remote();
                let track_ok = d.np.has_track && !d.np.ad && !remote;
                let playing = d.np.playing;
                if d.menu.audio(local, track_ok) {
                    self.menu_cmd(&mut d, true);
                } else {
                    d.menu.again(Instant::now(), playing && !local, track_ok);
                }
                drop(d);
                if remote != before {
                    self.bump();
                }
            }
            Event::LoginCookie(found) => {
                self.life_in(In::LoginCookie(found || self.opts.assume_login))
            }
            Event::LoginWindow { open } => self.life_in(In::LoginWindow(open)),
            Event::ProcessFailed { kind } => {
                log::warn!("browser process failed (kind {kind})");
                self.life_in(In::ProcessFailed { kind });
            }
            Event::Blocked { host } => log::info!("navigation to {host} refused"),
            Event::Message(m) => {
                if let Some(msg) = schema::parse(&m) {
                    self.on_msg(msg);
                } else {
                    log::debug!("ignored a page message that did not validate");
                }
            }
            Event::Closed => {}
        }
    }

    fn on_msg(self: &Arc<Self>, msg: PageMsg) {
        log::debug!(
            "page message: {}",
            match &msg {
                PageMsg::Np(_) => "np",
                PageMsg::Health(_) => "health",
                PageMsg::Lib { .. } => "lib",
                PageMsg::Coll { .. } => "coll",
                PageMsg::Search { .. } => "search",
                PageMsg::Queue { .. } => "queue",
                PageMsg::Devices { .. } => "devices",
                PageMsg::Ack { ok, .. } =>
                    if *ok {
                        "ack ok"
                    } else {
                        "ack refused"
                    },
                PageMsg::Err { .. } => "err",
                PageMsg::Focus { .. } => "focus",
            }
        );
        match msg {
            PageMsg::Np(np) => self.on_np(np),
            PageMsg::Health(h) => {
                self.life_in(In::PageLoggedOut(h.logged_out));
                let mut d = self.lock();
                let connect_ok = !h.missing.iter().any(|m| m == "connectBtn");
                if d.connect_ok != connect_ok {
                    d.connect_ok = connect_ok;
                    self.bump();
                }
                // Features the player bar must have; the library list is only judged when asked.
                let missing: Vec<String> = h
                    .missing
                    .into_iter()
                    .filter(|m| {
                        matches!(
                            m.as_str(),
                            "playpause" | "next" | "prev" | "position" | "progress"
                        )
                    })
                    .collect();
                if d.health_missing != missing {
                    d.health_missing = missing;
                    drop(d);
                    self.bump();
                }
            }
            PageMsg::Lib {
                id,
                tab,
                items,
                end,
                liked,
            } => self.on_lib(id, &tab, items, end, liked),
            PageMsg::Coll {
                id,
                uri,
                title,
                sub,
                cover,
                tracks,
                end,
            } => self.on_coll(id, &uri, title, sub, cover, tracks, end),
            PageMsg::Search { id, query, items } => self.on_search(id, &query, items),
            PageMsg::Queue {
                id,
                context,
                user,
                up,
            } => {
                let mut d = self.lock();
                if d.pending.remove(&id).is_none() {
                    return;
                }
                d.queue = QueueView {
                    context_name: context,
                    user_queue: user.iter().map(track_of).collect(),
                    upcoming: up.iter().map(track_of).collect(),
                };
                drop(d);
                self.bump();
            }
            PageMsg::Devices { id, items } => {
                let mut d = self.lock();
                match d.pending.remove(&id) {
                    Some(Pending {
                        what: What::Devices,
                        ..
                    }) => {}
                    _ => return,
                }
                d.devices.inflight = None;
                d.devices.items = items;
                drop(d);
                self.bump();
            }
            PageMsg::Ack { id, ok, why } => self.on_ack(id, ok, &why),
            PageMsg::Err { id, why } => self.on_err(id, &why),
            PageMsg::Focus { editable } => self.lock().page_editing = editable,
        }
    }

    fn on_np(self: &Arc<Self>, np: Np) {
        log::debug!(
            "np playing={} remote={} pos={} ad={} title_len={} vol={:?} shuffle={} repeat={:?}",
            np.playing,
            np.remote,
            np.pos_ms,
            np.ad,
            np.title.len(),
            np.volume,
            np.shuffle,
            np.repeat
        );
        let mut d = self.lock();
        let key = format!("{}\u{1}{}", np.title, np.artist);
        let track_changed = key != d.last_track_key;
        let changed = {
            let mut a = d.np.clone();
            let mut b = np.clone();
            // The position moves on its own; it is not a reason to redraw everything.
            a.pos_ms = 0;
            b.pos_ms = 0;
            a != b
        };
        let jump = (i64::from(np.pos_ms) - i64::from(position_of(&d.np, d.np_at, Instant::now())))
            .abs()
            > 2500;
        if let Some((paused, at)) = d.menu.sent {
            if at.elapsed() > Duration::from_secs(3) {
                d.menu.sent = None;
            } else if paused != np.playing && !np.ad && np.has_track {
                log::info!(
                    "menu paused={paused}: page playback changed in {} ms",
                    at.elapsed().as_millis()
                );
                d.menu.sent = None;
            }
        }
        d.np = np;
        d.np_at = Instant::now();
        let want_queue = track_changed && d.queue_wanted;
        if track_changed {
            d.last_track_key = key;
        }
        drop(d);
        if changed || jump {
            self.bump();
        }
        if want_queue {
            self.request_queue();
        }
    }

    fn on_lib(
        self: &Arc<Self>,
        id: u64,
        tab: &str,
        items: Vec<Item>,
        end: bool,
        liked: Option<String>,
    ) {
        let tab = if tab == "albums" {
            LibraryTab::Albums
        } else {
            LibraryTab::Playlists
        };
        let mut d = self.lock();
        let Some(p) = d.pending.remove(&id) else {
            return;
        };
        if p.what != What::Library(tab) {
            return;
        }
        let entries: Vec<Entry> = items.iter().filter_map(entry_of).collect();
        for e in &entries {
            d.titles.insert(e.item.clone(), e.clone());
        }
        let liked_total = liked.as_deref().and_then(songs_in);
        let lib = d.libs.entry(tab).or_default();
        lib.entries = entries;
        lib.end = end;
        lib.inflight = None;
        lib.fetched = Some(Instant::now());
        lib.state = LoadState::Ready;
        if liked_total.is_some() {
            lib.liked_total = liked_total;
        }
        drop(d);
        self.bump();
    }

    #[allow(clippy::too_many_arguments)]
    fn on_coll(
        self: &Arc<Self>,
        id: u64,
        uri: &str,
        title: String,
        sub: String,
        cover: Option<String>,
        tracks: Vec<TrackItem>,
        end: bool,
    ) {
        let mut d = self.lock();
        let Some(p) = d.pending.remove(&id) else {
            return;
        };
        let Some(item) = p.key.or_else(|| item_ref_of(uri)) else {
            return;
        };
        let Some(c) = d.colls.iter_mut().find(|c| c.item == item) else {
            return;
        };
        c.inflight = None;
        c.fetched = Some(Instant::now());
        // A reply with fewer tracks than we already show (the page started over) is not used.
        if tracks.len() >= c.tracks.len() {
            c.tracks = tracks.iter().map(track_of).collect();
            c.uris = tracks.iter().map(|t| t.uri.clone()).collect();
        }
        if !title.is_empty() {
            c.title = title;
        }
        if !sub.is_empty() {
            c.sub = sub;
        }
        c.cover = cover.map(Arc::from);
        c.end = end;
        c.state = LoadState::Ready;
        drop(d);
        self.bump();
    }

    fn on_search(self: &Arc<Self>, id: u64, query: &str, items: Vec<Item>) {
        let mut d = self.lock();
        let Some(p) = d.pending.remove(&id) else {
            return;
        };
        let What::Search(generation) = p.what else {
            return;
        };
        if generation != d.search.generation {
            return; // an older search; a newer one is on its way
        }
        let _ = query;
        d.search.results = items.iter().filter_map(entry_of).collect();
        for e in d.search.results.clone() {
            d.titles.insert(e.item.clone(), e);
        }
        d.search.state = LoadState::Ready;
        drop(d);
        self.bump();
    }

    fn on_ack(self: &Arc<Self>, id: u64, ok: bool, why: &str) {
        let mut d = self.lock();
        if d.wish.is_some_and(|(w, _, _)| w == id) {
            d.wish = None;
            self.bump();
        }
        let Some(p) = d.pending.remove(&id) else {
            if id == d.menu.pause_id && id != 0 {
                log::debug!("menu pause answered ok={ok} ({why})");
                if !ok {
                    d.menu.sent = None;
                }
                if !ok && d.menu.owned {
                    // The page did not pause (nothing was playing, an ad, a disabled button): there is
                    // nothing to resume, and the page need not stay shown.
                    d.menu.owned = false;
                }
            }
            return;
        };
        let remote_name = d.remote_name();
        drop(d);
        if ok {
            if let What::Transfer(here) = p.what {
                // The page confirmed the move (its strip is gone or names the new device).
                self.notify(if here {
                    notices::moved_here()
                } else {
                    notices::switched()
                });
                // The list changed: read it again at once (the Devices screen may be open).
                self.lock().devices.asked = None;
                self.request_devices();
            }
            return;
        }
        let label = match p.what {
            What::Action(l) => l,
            What::Transfer(_) => "Couldn't switch",
            _ => "That",
        };
        log::info!("page refused '{label}': {why}");
        self.fail_pending(&p, why);
        if let What::Transfer(here) = p.what {
            self.notify(notices::could_not_switch(here));
            return;
        }
        self.notify(match why {
            "remote" => notices::playing_elsewhere(&remote_name),
            "connect-missing" | "devices-missing" | "devices-empty" | "this-missing"
            | "no-change" => notices::could_not_play_here(),
            "disabled" => notices::not_allowed(label),
            "missing" | "play-missing" | "row-missing" | "queue-missing" | "library-missing" => {
                notices::page_changed()
            }
            _ => notices::no_answer(label),
        });
    }

    fn on_err(self: &Arc<Self>, id: u64, why: &str) {
        let p = self.lock().pending.remove(&id);
        if let Some(p) = p {
            log::info!("page could not read a list: {why}");
            self.fail_pending(&p, why);
            // The device list is a bonus: say it softly, never "the page changed".
            self.notify(if p.what == What::Devices {
                notices::devices_unreadable()
            } else {
                notices::page_changed()
            });
        }
    }

    /// A list that could not be read ends in a plain failure text instead of a blank screen.
    fn fail_pending(&self, p: &Pending, _why: &str) {
        let mut d = self.lock();
        let text = "Couldn't load. Try again.".to_string();
        match p.what {
            What::Library(tab) => {
                if let Some(l) = d.libs.get_mut(&tab) {
                    l.inflight = None;
                    if l.entries.is_empty() {
                        l.state = LoadState::Failed(text);
                    }
                }
            }
            What::Collection => {
                if let Some(key) = &p.key {
                    if let Some(c) = d.colls.iter_mut().find(|c| &c.item == key) {
                        c.inflight = None;
                        if c.tracks.is_empty() {
                            c.state = LoadState::Failed(text);
                        }
                    }
                }
            }
            What::Search(g) if g == d.search.generation => {
                d.search.state = LoadState::Failed(text);
            }
            What::Devices => d.devices.inflight = None,
            _ => {}
        }
        drop(d);
        self.bump();
    }

    fn request_queue(self: &Arc<Self>) {
        let id = self.new_id();
        {
            let mut d = self.lock();
            d.queue_wanted = true;
            d.pending.insert(
                id,
                Pending {
                    what: What::Queue,
                    at: Instant::now(),
                    key: None,
                },
            );
            self.want_render(&mut d);
        }
        self.script_cmd(id, "queue", json!({}));
    }

    fn request_library(self: &Arc<Self>, tab: LibraryTab, more: bool) {
        if tab == LibraryTab::Liked {
            let liked = liked_ref();
            self.request_collection(&liked, more);
            return;
        }
        let id = self.new_id();
        let have;
        {
            let mut d = self.lock();
            let lib = d.libs.entry(tab).or_default();
            if lib.inflight.is_some() || (more && lib.end) {
                return;
            }
            lib.inflight = Some(id);
            have = lib.entries.len();
            if lib.entries.is_empty() {
                lib.state = LoadState::Loading;
            }
            d.pending.insert(
                id,
                Pending {
                    what: What::Library(tab),
                    at: Instant::now(),
                    key: None,
                },
            );
            self.want_render(&mut d);
        }
        self.bump();
        self.script_cmd(
            id,
            "library",
            json!({"tab": if tab == LibraryTab::Albums {"albums"} else {"playlists"}, "more": more, "have": if more { have } else { 0 }}),
        );
    }

    fn request_collection(self: &Arc<Self>, item: &ItemRef, more: bool) {
        let Some(uri) = uri_of(item) else { return };
        let id = self.new_id();
        let have;
        {
            let mut d = self.lock();
            let idx = match d.colls.iter().position(|c| &c.item == item) {
                Some(i) => i,
                None => {
                    d.colls.push(Coll {
                        item: item.clone(),
                        title: String::new(),
                        sub: String::new(),
                        cover: None,
                        tracks: Vec::new(),
                        uris: Vec::new(),
                        state: LoadState::Loading,
                        end: false,
                        fetched: None,
                        inflight: None,
                    });
                    while d.colls.len() > KEEP_COLLECTIONS {
                        d.colls.remove(0);
                    }
                    d.colls.len() - 1
                }
            };
            let c = &mut d.colls[idx];
            if c.inflight.is_some() || (more && c.end) {
                return;
            }
            c.inflight = Some(id);
            have = c.tracks.len();
            if c.tracks.is_empty() {
                c.state = LoadState::Loading;
            }
            d.pending.insert(
                id,
                Pending {
                    what: What::Collection,
                    at: Instant::now(),
                    key: Some(item.clone()),
                },
            );
            self.want_render(&mut d);
        }
        self.bump();
        self.script_cmd(id, "open", json!({"uri": uri, "more": more, "have": have}));
    }

    /// Read the device picker (only when the Devices screen asks, or after a move).
    fn request_devices(self: &Arc<Self>) {
        let id = self.new_id();
        {
            let mut d = self.lock();
            let now = Instant::now();
            if !d.connect_ok
                || !d.life.ready()
                || d.devices.inflight.is_some()
                || d.devices
                    .asked
                    .is_some_and(|t| now.duration_since(t) < DEVICES_GAP)
            {
                return;
            }
            d.devices.asked = Some(now);
            d.devices.inflight = Some(id);
            d.pending.insert(
                id,
                Pending {
                    what: What::Devices,
                    at: now,
                    key: None,
                },
            );
            self.want_render(&mut d);
        }
        self.script_cmd(id, "devices", json!({}));
    }

    /// Run a player action; when the web player is not usable, say why instead.
    fn action(
        self: &Arc<Self>,
        label: &'static str,
        op: &str,
        args: serde_json::Value,
    ) -> Option<u64> {
        self.action_as(What::Action(label), op, args)
    }

    fn action_as(self: &Arc<Self>, what: What, op: &str, args: serde_json::Value) -> Option<u64> {
        let (ready, outs) = {
            let mut d = self.lock();
            let now = self.now_ms();
            if d.life.ready() {
                (true, Vec::new())
            } else {
                (false, d.life.on(In::Retry, now))
            }
        };
        if !ready {
            self.apply(outs);
            self.bump();
            return None;
        }
        // A hidden page may not start playback: show it (briefly) while the press is handled.
        {
            let mut d = self.lock();
            self.want_render(&mut d);
        }
        let id = self.new_id();
        self.lock().pending.insert(
            id,
            Pending {
                what,
                at: Instant::now(),
                key: None,
            },
        );
        self.script_cmd(id, op, args);
        Some(id)
    }
}

// ---- conversions -----------------------------------------------------------------------------

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn item_ref_of(uri: &str) -> Option<ItemRef> {
    let mut p = uri.split(':');
    p.next()?;
    let kind = p.next()?;
    let id = p.next()?.to_string();
    let kind = match kind {
        "track" => ItemKind::Track,
        "album" => ItemKind::Album,
        "artist" => ItemKind::Artist,
        "playlist" => ItemKind::Playlist,
        "collection" if id == "tracks" => return Some(liked_ref()),
        _ => return None,
    };
    Some(ItemRef { kind, id })
}

pub fn liked_ref() -> ItemRef {
    ItemRef {
        kind: ItemKind::Liked,
        id: "liked".into(),
    }
}

pub fn uri_of(item: &ItemRef) -> Option<String> {
    Some(match item.kind {
        ItemKind::Liked => LIKED_URI.to_string(),
        ItemKind::Track => format!("spotify:track:{}", item.id),
        ItemKind::Album => format!("spotify:album:{}", item.id),
        ItemKind::Artist => format!("spotify:artist:{}", item.id),
        ItemKind::Playlist => format!("spotify:playlist:{}", item.id),
    })
    .filter(|u| schema::clean_uri(u).is_some())
}

fn entry_of(i: &Item) -> Option<Entry> {
    let item = item_ref_of(&i.uri)?;
    Some(Entry {
        art: Art::from_key(&i.uri),
        item,
        title: i.title.clone(),
        subtitle: i.sub.clone(),
        cover: i.cover.as_deref().map(Arc::from),
    })
}

fn track_of(t: &TrackItem) -> Track {
    let id = match item_ref_of(&t.uri) {
        Some(r) if r.kind == ItemKind::Track => r.id,
        _ => format!("t{:016x}", fnv(&format!("{}\u{1}{}", t.title, t.artist))),
    };
    Track {
        id,
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        duration_ms: t.dur_ms,
        art: Art::from_key(&format!("{}{}", t.title, t.artist)),
        cover: t.cover.as_deref().map(Arc::from),
    }
}

/// "PinnedPlaylist • 3,150 songs" gives 3150.
pub fn songs_in(s: &str) -> Option<u64> {
    let digits: String = s
        .split('•')
        .nth(1)?
        .chars()
        .take_while(|c| !c.is_alphabetic())
        .filter(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn position_of(np: &Np, at: Instant, now: Instant) -> u32 {
    let mut p = np.pos_ms;
    if np.playing && !np.ad {
        p = p.saturating_add(
            now.saturating_duration_since(at)
                .as_millis()
                .min(u128::from(u32::MAX)) as u32,
        );
    }
    if np.dur_ms > 0 {
        p = p.min(np.dur_ms);
    }
    p
}

fn repeat_of(r: Repeat) -> RepeatMode {
    match r {
        Repeat::Off => RepeatMode::Off,
        Repeat::All => RepeatMode::All,
        Repeat::One => RepeatMode::One,
    }
}

// ---- the backend -------------------------------------------------------------------------------

pub struct WebBackend {
    sh: Arc<Shared>,
    page: super::pageview::PageViewImpl,
}

/// Closes the browser when the app ends (profile saved, no process left behind).
pub struct Shutdown(Arc<Shared>);

impl Shutdown {
    pub fn run(self) {
        let e = self
            .0
            .engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(e) = e {
            e.shutdown(Duration::from_secs(5));
        }
    }
}

impl WebBackend {
    pub fn launch(handle: tokio::runtime::Handle, opts: WebOptions) -> WebBackend {
        let sh = Self::shared(handle, opts);
        let e = sh.make_engine(1);
        *sh.engine.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
        let page = super::pageview::PageViewImpl::new(sh.clone());
        WebBackend { sh, page }
    }

    /// Everything but the browser (tests use it as it is: commands are recorded, not sent).
    fn shared(handle: tokio::runtime::Handle, opts: WebOptions) -> Arc<Shared> {
        let recents = recents::load(&opts.app_dir);
        let first_run = opts.first_run;
        Arc::new(Shared {
            rev: AtomicU64::new(1),
            data: Mutex::new(Data {
                life: Life::new(first_run),
                np: Np::default(),
                np_at: Instant::now(),
                health_missing: Vec::new(),
                libs: HashMap::new(),
                colls: Vec::new(),
                titles: HashMap::new(),
                search: SearchData::default(),
                queue: QueueView::default(),
                queue_wanted: false,
                devices: DevicesData::default(),
                connect_ok: true,
                recents,
                transient: None,
                seq: 0,
                pending: HashMap::new(),
                menu: MenuPause::default(),
                radio: RadioOwner::default(),
                vol: 50,
                seek: None,
                wish: None,
                ui_visible: true,
                rendered: opts.idle_mode != HostMode::Hidden,
                render_until: Instant::now(),
                last_tick: Instant::now(),
                retrim_at: Instant::now() + RETRIM_EVERY,
                last_track_key: String::new(),
                engine_gen: 1,
                page_open: false,
                page_editing: false,
            }),
            engine: Mutex::new(None),
            next_id: AtomicU64::new(1),
            covers: CoverCache::new(handle, Policy::default()),
            opts,
            started: Instant::now(),
            page_leave: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            sent: Mutex::new(Vec::new()),
        })
    }

    pub fn shutdown_handle(&self) -> Shutdown {
        Shutdown(self.sh.clone())
    }

    /// Open the visible login window (the `--web-login` command and the first run use it).
    pub fn open_login(&self) {
        self.sh.send(Cmd::OpenLogin);
    }

    pub fn login_open(&self) -> bool {
        self.sh.lock().life.login_window_open()
    }

    pub fn phase(&self) -> Phase {
        self.sh.lock().life.phase().clone()
    }

    fn ready(&self) -> bool {
        self.sh.lock().life.ready()
    }
}

impl UiBackend for WebBackend {
    fn revision(&self) -> u64 {
        self.sh.rev.load(Ordering::Relaxed)
    }

    fn game_pause(&mut self, paused: bool) {
        let mut d = self.sh.lock();
        log::info!("game menu paused={paused}");
        d.wish = None;
        // Music on another device is never paused (or resumed) by the game's menu.
        let track_ok = d.np.has_track && !d.np.ad && !d.is_remote();
        match d.menu.edge(paused, Instant::now(), track_ok) {
            // A Connect device elsewhere may be playing. Only take control when WebView2 itself
            // reports audio in this document.
            Edge::Check => self.sh.send(Cmd::CheckAudio),
            Edge::Pause => self.sh.menu_cmd(&mut d, true),
            Edge::Resume => self.sh.menu_cmd(&mut d, false),
            Edge::Nothing => {}
        }
    }

    fn radio_flags(&mut self, tuned: bool, picked: bool) {
        let mut d = self.sh.lock();
        let c = Ctx {
            track_ok: d.np.has_track && !d.np.ad,
            playing: d.np.playing,
            audible: d.menu.audible,
            menu_active: d.menu.active,
            remote: d.is_remote(),
        };
        let act = d.radio.flags(tuned, picked, &c);
        log::info!("radio: tuned={tuned} picked={picked} -> {act:?}");
        if act != Act::Nothing {
            d.wish = None;
        }
        match act {
            Act::Nothing => {}
            Act::Play => self.sh.radio_cmd(&mut d, "play"),
            Act::Pause => self.sh.radio_cmd(&mut d, "pause"),
            Act::ForgetMenu => {
                d.menu.owned = false;
                self.sh.radio_cmd(&mut d, "forget");
            }
        }
    }

    fn playing_audibly(&self) -> bool {
        let d = self.sh.lock();
        radio::playing_audibly(d.menu.audible, d.np.playing, d.is_remote())
    }

    fn radio_now(&self) -> Option<crate::ui::nowplaying::RadioNow> {
        let d = self.sh.lock();
        let np = &d.np;
        // A song on another device is not what the radio station plays.
        (np.has_track && !np.ad && !np.title.trim().is_empty() && !d.is_remote()).then(|| {
            crate::ui::nowplaying::RadioNow {
                title: np.title.clone(),
                artist: np.artist.clone(),
                cover: np.cover.as_deref().map(Arc::from),
            }
        })
    }

    fn poll(&mut self) {
        let sh = self.sh.clone();
        let now = Instant::now();
        let mut d = sh.lock();
        if d.menu.retry_at.is_some_and(|t| now >= t) {
            d.menu.retry_at = None;
            if d.menu.checking && d.menu.active {
                sh.send(Cmd::CheckAudio);
            }
        }
        if now.duration_since(d.last_tick) < Duration::from_millis(250) {
            return;
        }
        d.last_tick = now;
        // While the phone is away, give memory back now and then (see `RETRIM_EVERY`).
        if retrim_due(d.ui_visible, now, d.retrim_at) {
            d.retrim_at = now + RETRIM_EVERY;
            sh.send(Cmd::MemoryLow(false));
            sh.send(Cmd::MemoryLow(true));
        }
        // Expire notices and unanswered requests.
        let mut changed = false;
        if d.transient
            .as_ref()
            .is_some_and(|(_, until, _)| now >= *until)
        {
            d.transient = None;
            changed = true;
        }
        let stale: Vec<u64> = d
            .pending
            .iter()
            .filter(|(_, p)| now.duration_since(p.at) > PENDING_TTL)
            .map(|(id, _)| *id)
            .collect();
        let mut expired = Vec::new();
        for id in stale {
            if let Some(p) = d.pending.remove(&id) {
                expired.push(p);
            }
        }
        // Hide the page again when nothing needs a rendered layout.
        let hide = d.rendered
            && sh.opts.idle_mode == HostMode::Hidden
            && now >= d.render_until
            && !d.page_open
            && !d.menu.holds_page()
            && !d
                .pending
                .values()
                .any(|p| !matches!(p.what, What::Action(_)));
        if hide {
            d.rendered = false;
        }
        let outs = d.life.on(In::Tick, sh.now_ms());
        drop(d);
        if hide {
            sh.send(Cmd::Visible(false));
        }
        for p in expired {
            sh.fail_pending(&p, "timeout");
            match p.what {
                What::Action(l) => sh.notify(notices::no_answer(l)),
                What::Transfer(here) => sh.notify(notices::could_not_switch(here)),
                _ => {}
            }
        }
        sh.apply(outs);
        if changed {
            sh.bump();
        }
    }

    // ---- reads --------------------------------------------------------------------------------
    fn playback(&self) -> Playback {
        let d = self.sh.lock();
        let np = &d.np;
        let now = Instant::now();
        let track = np.has_track.then(|| {
            if np.ad {
                Track {
                    id: "advertisement".into(),
                    title: "Advertisement".into(),
                    artist: "Spotify".into(),
                    album: String::new(),
                    duration_ms: np.dur_ms,
                    art: Art::from_key("advertisement"),
                    cover: None,
                }
            } else {
                Track {
                    id: format!("np{:016x}", fnv(&format!("{}\u{1}{}", np.title, np.artist))),
                    title: np.title.clone(),
                    artist: np.artist.clone(),
                    album: np.album.clone(),
                    duration_ms: np.dur_ms,
                    art: Art::from_key(&format!("{}{}", np.title, np.artist)),
                    cover: np.cover.as_deref().map(Arc::from),
                }
            }
        });
        let position = match d.seek {
            Some((p, at)) if now.duration_since(at) < LOCAL_ECHO => p,
            _ => position_of(np, d.np_at, now),
        };
        let volume = d.vol;
        Playback {
            track,
            playing: d.shown_playing(now),
            position_ms: position,
            shuffle: np.shuffle,
            repeat: repeat_of(np.repeat),
            volume,
            device: Some(if d.is_remote() {
                let name = d.remote_name();
                Device {
                    id: CURRENT_ID.into(),
                    kind: kind_of(&name),
                    name,
                    is_this: false,
                    is_active: true,
                    note: "Spotify Connect".into(),
                }
            } else {
                Device {
                    id: THIS_ID.into(),
                    name: THIS_NAME.into(),
                    kind: DeviceKind::Phone,
                    is_this: true,
                    is_active: true,
                    note: "Spotify web player".into(),
                }
            }),
            context_name: (!d.queue.context_name.is_empty()).then(|| d.queue.context_name.clone()),
            local_ok: true,
        }
    }

    fn queue(&self) -> QueueView {
        self.sh.lock().queue.clone()
    }

    fn devices(&self) -> Vec<Device> {
        devices_of(&self.sh.lock().devices.items)
    }

    fn devices_supported(&self) -> bool {
        // The page has its Connect button. When it does not (a page that changed), the Devices tab
        // is hidden as before and this phone simply plays here.
        self.sh.lock().connect_ok
    }

    fn library(&self, tab: LibraryTab) -> Vec<Entry> {
        let d = self.sh.lock();
        if tab == LibraryTab::Liked {
            return d
                .colls
                .iter()
                .find(|c| c.item.kind == ItemKind::Liked)
                .map(|c| {
                    c.tracks
                        .iter()
                        .zip(&c.uris)
                        .filter_map(|(t, u)| {
                            Some(Entry {
                                item: item_ref_of(u)?,
                                title: t.title.clone(),
                                subtitle: t.artist.clone(),
                                art: t.art,
                                cover: t.cover.clone(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        let Some(lib) = d.libs.get(&tab) else {
            return Vec::new();
        };
        let mut v = Vec::with_capacity(lib.entries.len() + 1);
        if tab == LibraryTab::Playlists && !lib.entries.is_empty() {
            v.push(Entry {
                item: liked_ref(),
                title: "Liked Songs".into(),
                subtitle: match lib.liked_total {
                    Some(n) => format!("{n} songs"),
                    None => "Your liked songs".into(),
                },
                art: Art::new(0x4B2BD6, 0x2EE6F2, 7),
                cover: None,
            });
        }
        v.extend(lib.entries.iter().cloned());
        v
    }

    fn collection(&self, item: &ItemRef) -> Option<Collection> {
        let d = self.sh.lock();
        let c = d.colls.iter().find(|c| &c.item == item)?;
        let head = d.titles.get(item);
        Some(Collection {
            item: item.clone(),
            title: if !c.title.is_empty() {
                c.title.clone()
            } else if item.kind == ItemKind::Liked {
                "Liked Songs".into()
            } else {
                head.map(|e| e.title.clone()).unwrap_or_default()
            },
            subtitle: if !c.sub.is_empty() {
                c.sub.clone()
            } else {
                head.map(|e| e.subtitle.clone()).unwrap_or_default()
            },
            tracks: c.tracks.clone(),
            state: c.state.clone(),
            complete: c.end,
        })
    }

    fn recent_searches(&self) -> Vec<String> {
        self.sh.lock().recents.clone()
    }

    fn search_results(&self) -> Vec<Entry> {
        self.sh.lock().search.results.clone()
    }

    fn library_state(&self, tab: LibraryTab) -> LoadState {
        let d = self.sh.lock();
        if !d.life.ready() {
            return LoadState::Failed("Not connected to Spotify yet.".into());
        }
        if tab == LibraryTab::Liked {
            return d
                .colls
                .iter()
                .find(|c| c.item.kind == ItemKind::Liked)
                .map_or(LoadState::Idle, |c| c.state.clone());
        }
        d.libs
            .get(&tab)
            .map_or(LoadState::Idle, |l| l.state.clone())
    }

    fn search_state(&self) -> LoadState {
        self.sh.lock().search.state.clone()
    }

    fn notice(&self) -> Option<Notice> {
        let d = self.sh.lock();
        if let Some((_, _, n)) = &d.transient {
            return Some(n.clone());
        }
        match d.life.phase() {
            Phase::Starting | Phase::Loading => Some(notices::starting()),
            Phase::NeedLogin => Some(notices::not_logged_in()),
            Phase::Offline => Some(notices::offline()),
            Phase::RuntimeMissing => Some(notices::runtime_missing()),
            Phase::Failed(why) => Some(notices::failed(why)),
            Phase::Ready => (!d.health_missing.is_empty()).then(notices::page_changed),
        }
    }

    fn page_view(&mut self) -> Option<&mut dyn crate::ui::backend::PageView> {
        Some(&mut self.page)
    }

    fn page_view_supported(&self) -> bool {
        true
    }

    fn can_remove_from_queue(&self) -> bool {
        false
    }

    fn cover(&self, url: &str, size: CoverSize) -> Option<CoverImage> {
        self.sh.covers.get(url, size)
    }

    fn cover_revision(&self) -> u64 {
        self.sh.covers.revision()
    }

    // ---- loading ------------------------------------------------------------------------------
    fn open_collection(&mut self, item: &ItemRef) {
        let fresh = {
            let d = self.sh.lock();
            d.colls.iter().find(|c| &c.item == item).is_some_and(|c| {
                c.state == LoadState::Ready && c.fetched.is_some_and(|t| t.elapsed() < COLL_FRESH)
            })
        };
        if fresh {
            // Shown at once; the page is not asked again within two minutes.
            return;
        }
        {
            // Start over, so the page's list and ours begin at the same row.
            let mut d = self.sh.lock();
            d.colls.retain(|c| &c.item != item);
        }
        self.sh.request_collection(item, false);
    }

    fn want(&mut self, want: Want) {
        match want {
            Want::Library(tab) => {
                let stale = {
                    let d = self.sh.lock();
                    if tab == LibraryTab::Liked {
                        d.colls
                            .iter()
                            .find(|c| c.item.kind == ItemKind::Liked)
                            .is_none_or(|c| {
                                c.state != LoadState::Ready
                                    || c.fetched.is_none_or(|t| t.elapsed() > LIB_FRESH)
                            })
                    } else {
                        d.libs
                            .get(&tab)
                            .is_none_or(|l| match (&l.state, l.fetched) {
                                (LoadState::Ready, Some(at)) => at.elapsed() > LIB_FRESH,
                                (LoadState::Loading, _) => false,
                                _ => true,
                            })
                    }
                };
                if stale && self.ready() {
                    if tab == LibraryTab::Liked {
                        let liked = liked_ref();
                        {
                            let mut d = self.sh.lock();
                            d.colls.retain(|c| c.item != liked);
                        }
                    }
                    self.sh.request_library(tab, false);
                }
            }
            Want::MoreLibrary(tab) => {
                if self.ready() {
                    self.sh.request_library(tab, true);
                }
            }
            Want::MoreCollection(item) => {
                if self.ready() {
                    self.sh.request_collection(&item, true);
                }
            }
            Want::Devices => {
                if self.ready() {
                    self.sh.request_devices();
                }
            }
            Want::Queue => {
                if self.ready() {
                    self.sh.request_queue();
                }
            }
        }
    }

    fn set_visible(&mut self, visible: bool) {
        if !visible {
            use crate::ui::backend::PageView as _;
            self.page.close();
        }
        {
            let mut d = self.sh.lock();
            d.ui_visible = visible;
            d.retrim_at = Instant::now() + RETRIM_EVERY;
        }
        // Closed: a low memory target. Open: normal.
        self.sh.send(Cmd::MemoryLow(!visible));
        if !visible {
            let mut d = self.sh.lock();
            if d.rendered && self.sh.opts.idle_mode == HostMode::Hidden && !d.menu.holds_page() {
                d.rendered = false;
                drop(d);
                self.sh.send(Cmd::Visible(false));
            }
        } else {
            self.sh.bump();
        }
    }

    // ---- playback actions -----------------------------------------------------------------------
    fn play_pause(&mut self) {
        // Say what is wanted, not "press": a second press while the page is still starting means the
        // opposite of what the phone shows, and a repeated click can never undo the first.
        // While another device plays, Play means "play here": the page moves the playback to this
        // phone first and only then plays. A pause is never sent to the other device.
        let (remote, shown) = {
            let d = self.sh.lock();
            (d.is_remote(), d.shown_playing(Instant::now()))
        };
        let want = remote || !shown;
        let label = if remote {
            "Couldn't play here"
        } else {
            "Couldn't play or pause"
        };
        if let Some(id) = self.sh.action(label, "toggle", json!({"want": want})) {
            self.sh.lock().wish = Some((id, want, Instant::now()));
            self.sh.bump();
        }
    }

    fn next(&mut self) {
        if self.sh.blocked_by_remote() {
            return;
        }
        self.sh.action("Couldn't skip", "next", json!({}));
    }

    fn previous(&mut self) {
        if self.sh.blocked_by_remote() {
            return;
        }
        self.sh.action("Couldn't go back", "prev", json!({}));
    }

    fn seek(&mut self, position_ms: u32) {
        if self.sh.blocked_by_remote() {
            return;
        }
        self.sh.lock().seek = Some((position_ms, Instant::now()));
        self.sh.bump();
        self.sh
            .action("Couldn't seek", "seek", json!({"ms": position_ms}));
    }

    fn set_volume(&mut self, percent: u8) {
        let v = percent.min(100);
        let mut d = self.sh.lock();
        d.vol = v;
        drop(d);
        self.sh.send(Cmd::LocalVolume(v));
        self.sh.bump();
    }

    fn set_shuffle(&mut self, on: bool) {
        if self.sh.blocked_by_remote() {
            return;
        }
        self.sh
            .action("Couldn't change shuffle", "shuffle", json!({"on": on}));
    }

    fn set_repeat(&mut self, mode: RepeatMode) {
        if self.sh.blocked_by_remote() {
            return;
        }
        let m = match mode {
            RepeatMode::Off => "off",
            RepeatMode::All => "all",
            RepeatMode::One => "one",
        };
        self.sh
            .action("Couldn't change repeat", "repeat", json!({"mode": m}));
    }

    fn play_item(&mut self, item: &ItemRef) {
        let Some(uri) = uri_of(item) else { return };
        if item.kind == ItemKind::Track {
            // A track from a list we know: play it in that list; otherwise through the search it
            // came from.
            let (coll, idx) = {
                let d = self.sh.lock();
                d.colls
                    .iter()
                    .find_map(|c| {
                        c.uris
                            .iter()
                            .position(|u| *u == uri)
                            .map(|i| (c.item.clone(), i))
                    })
                    .unzip()
            };
            if let (Some(c), Some(i)) = (coll, idx) {
                return self.play_track_in(&c, i);
            }
            let q = self.sh.lock().search.query.clone();
            self.sh.action(
                "Couldn't play that",
                "playSearch",
                json!({"q": q, "track": uri}),
            );
            return;
        }
        self.sh
            .action("Couldn't play that", "play", json!({"uri": uri}));
    }

    fn play_track_in(&mut self, collection: &ItemRef, index: usize) {
        let Some(curi) = uri_of(collection) else {
            return;
        };
        let track = {
            let d = self.sh.lock();
            d.colls
                .iter()
                .find(|c| &c.item == collection)
                .and_then(|c| c.uris.get(index).cloned())
        };
        let Some(track) = track.filter(|t| !t.is_empty()) else {
            return;
        };
        self.sh.lock().colls.iter().for_each(|_| {});
        {
            let mut d = self.sh.lock();
            self.sh.want_render(&mut d);
        }
        self.sh.action(
            "Couldn't play that",
            "playTrack",
            json!({"uri": curi, "track": track, "idx": index}),
        );
    }

    fn play_queue_item(&mut self, index: usize) {
        // The position alone is not enough: the queue moves on when a song ends.
        let song = {
            let mut d = self.sh.lock();
            self.sh.want_render(&mut d);
            let q = &d.queue;
            q.user_queue
                .iter()
                .chain(&q.upcoming)
                .nth(index)
                .map(|t| (t.title.clone(), t.artist.clone()))
        };
        let Some((title, artist)) = song else { return };
        self.sh.action(
            "Couldn't play that",
            "playQueue",
            json!({"index": index, "title": title, "artist": artist}),
        );
    }

    fn remove_queue_item(&mut self, _index: usize) {
        self.sh
            .notify(notices::not_allowed("Can't remove from queue"));
    }

    fn transfer_to(&mut self, device_id: &str) {
        if device_id == THIS_ID {
            return self.play_here();
        }
        // Only a device the last read of the picker listed; the page finds its row again by its
        // key or name.
        let args = {
            let d = self.sh.lock();
            d.devices
                .items
                .iter()
                .find(|i| device_id_of(i) == device_id)
                .map(|i| json!({"key": i.key, "name": i.name, "index": i.index}))
        };
        match args {
            Some(args) => {
                self.sh.action_as(What::Transfer(false), "transfer", args);
            }
            None => self.sh.notify(notices::could_not_switch(false)),
        }
    }

    fn play_here(&mut self) {
        self.sh
            .action_as(What::Transfer(true), "transfer", json!({"here": true}));
    }

    // ---- search ---------------------------------------------------------------------------------
    fn search(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            let mut d = self.sh.lock();
            d.search.generation += 1;
            d.search.query.clear();
            d.search.results.clear();
            d.search.state = LoadState::Idle;
            drop(d);
            self.sh.bump();
            return;
        }
        if !self.ready() {
            return;
        }
        let id = self.sh.new_id();
        {
            let mut d = self.sh.lock();
            if d.search.query == q
                && matches!(d.search.state, LoadState::Loading | LoadState::Ready)
            {
                return;
            }
            d.search.generation += 1;
            let generation = d.search.generation;
            d.search.query = q.to_string();
            d.search.state = LoadState::Loading;
            d.pending.insert(
                id,
                Pending {
                    what: What::Search(generation),
                    at: Instant::now(),
                    key: None,
                },
            );
            self.sh.want_render(&mut d);
        }
        self.sh.bump();
        self.sh.script_cmd(id, "search", json!({"q": q}));
    }

    fn commit_search(&mut self, query: &str) {
        let list = {
            let mut d = self.sh.lock();
            recents::push(&mut d.recents, query);
            d.recents.clone()
        };
        let dir = self.sh.opts.app_dir.clone();
        std::thread::spawn(move || {
            if let Err(e) = recents::save(&dir, &list) {
                log::warn!("could not save recent searches: {e}");
            }
        });
        self.sh.bump();
    }

    fn remove_recent(&mut self, index: usize) {
        let list = {
            let mut d = self.sh.lock();
            if index < d.recents.len() {
                d.recents.remove(index);
            }
            d.recents.clone()
        };
        let dir = self.sh.opts.app_dir.clone();
        std::thread::spawn(move || {
            let _ = recents::save(&dir, &list);
        });
        self.sh.bump();
    }

    fn clear_recent(&mut self) {
        self.sh.lock().recents.clear();
        let dir = self.sh.opts.app_dir.clone();
        std::thread::spawn(move || {
            let _ = recents::save(&dir, &[]);
        });
        self.sh.bump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_roundtrip() {
        let r = item_ref_of("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M").unwrap();
        assert_eq!(r.kind, ItemKind::Playlist);
        assert_eq!(
            uri_of(&r).unwrap(),
            "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"
        );
        assert_eq!(item_ref_of(LIKED_URI), Some(liked_ref()));
        assert_eq!(uri_of(&liked_ref()).as_deref(), Some(LIKED_URI));
        assert!(item_ref_of("spotify:show:abc").is_none());
        assert!(item_ref_of("spotify:collection:other").is_none());
        // an id from outside is never turned into a URI the page would be told to open
        let bad = ItemRef {
            kind: ItemKind::Album,
            id: "a/../b".into(),
        };
        assert!(uri_of(&bad).is_none());
    }

    #[test]
    fn liked_total_from_the_row_text() {
        assert_eq!(songs_in("PinnedPlaylist • 3,150 songs"), Some(3150));
        assert_eq!(songs_in("Playlist • 12 songs"), Some(12));
        assert_eq!(songs_in("Playlist • zorbey.ist"), None);
        assert_eq!(songs_in("nothing"), None);
    }

    #[test]
    fn menu_requires_current_local_audio_and_cancels_stale_checks() {
        let now = Instant::now();
        let mut m = MenuPause::default();
        assert_eq!(m.edge(true, now, true), Edge::Check);
        assert!(!m.audio(false, true));
        assert!(!m.owned);
        assert_eq!(m.edge(true, now, true), Edge::Check);
        assert_eq!(m.edge(false, now, true), Edge::Nothing);
        assert!(
            !m.audio(true, true),
            "a late answer after the menu closed is ignored"
        );
        assert_eq!(m.edge(true, now, true), Edge::Check);
        assert!(m.audio(true, true));
        assert!(!m.audio(true, true), "one answer, one pause");
        assert!(m.owned);
    }

    #[test]
    fn menu_never_touches_ads_or_an_empty_player() {
        let now = Instant::now();
        let mut m = MenuPause {
            audible: true,
            ..Default::default()
        };
        assert_eq!(m.edge(true, now, false), Edge::Nothing);
        assert!(!m.owned);
        assert_eq!(m.edge(false, now, false), Edge::Nothing);
        assert_eq!(
            m.edge(true, now, true),
            Edge::Pause,
            "audible music is paused at once"
        );
    }

    #[test]
    fn menu_pauses_at_once_when_webview_already_reports_audio_and_resumes_only_its_own() {
        let now = Instant::now();
        let mut m = MenuPause {
            audible: true,
            ..Default::default()
        };
        assert_eq!(m.edge(true, now, true), Edge::Pause);
        assert!(m.owned && m.holds_page());
        assert_eq!(m.edge(false, now, true), Edge::Resume);
        assert!(!m.owned);
        // The menu closing without our pause (remote music, user pause) resumes nothing.
        let mut n = MenuPause::default();
        assert_eq!(n.edge(true, now, true), Edge::Check);
        assert!(!n.audio(false, true));
        assert_eq!(n.edge(false, now, true), Edge::Nothing);
    }

    #[test]
    fn a_quick_second_menu_pauses_our_own_just_resumed_music() {
        let t0 = Instant::now();
        let mut m = MenuPause {
            audible: true,
            ..Default::default()
        };
        assert_eq!(m.edge(true, t0, true), Edge::Pause);
        assert_eq!(m.edge(false, t0, true), Edge::Resume);
        m.audible = false; // WebView2 has not reported the audio again yet
        assert_eq!(
            m.edge(true, t0 + Duration::from_millis(250), true),
            Edge::Pause
        );
        assert_eq!(
            m.edge(false, t0 + Duration::from_millis(400), true),
            Edge::Resume
        );
        // Much later the grace is over and the audio is asked again.
        assert_eq!(
            m.edge(true, t0 + Duration::from_secs(30), true),
            Edge::Check
        );
    }

    #[test]
    fn memory_is_trimmed_only_while_the_phone_is_away_and_on_time() {
        let t0 = Instant::now();
        let at = t0 + RETRIM_EVERY;
        assert!(!retrim_due(false, t0, at), "not yet");
        assert!(retrim_due(false, at, at));
        assert!(
            !retrim_due(true, at + RETRIM_EVERY, at),
            "never while the phone is open"
        );
    }

    #[test]
    fn menu_asks_again_a_few_times_while_the_page_says_playing() {
        let t0 = Instant::now();
        let mut m = MenuPause::default();
        assert_eq!(m.edge(true, t0, true), Edge::Check);
        assert!(!m.audio(false, true));
        for i in 0..AUDIO_RETRIES {
            assert!(m.again(t0, true, true), "retry {i}");
            assert!(m.checking && m.retry_at.is_some());
            assert!(!m.audio(false, true));
        }
        assert!(
            !m.again(t0, true, true),
            "gives up: another device may be playing"
        );
        // A page that does not say playing is not asked again.
        let mut n = MenuPause::default();
        assert_eq!(n.edge(true, t0, true), Edge::Check);
        assert!(!n.audio(false, true));
        assert!(!n.again(t0, false, true));
        // The retry that finds the audio pauses.
        let mut o = MenuPause::default();
        assert_eq!(o.edge(true, t0, true), Edge::Check);
        assert!(!o.audio(false, true));
        assert!(o.again(t0, true, true));
        assert!(o.audio(true, true) && o.owned);
    }

    #[test]
    fn position_extrapolates_only_while_playing() {
        let mut np = Np {
            pos_ms: 10_000,
            dur_ms: 12_000,
            playing: true,
            ..Default::default()
        };
        let at = Instant::now();
        let later = at + Duration::from_millis(1500);
        assert_eq!(position_of(&np, at, later), 11_500);
        assert_eq!(position_of(&np, at, at + Duration::from_secs(9)), 12_000);
        np.playing = false;
        assert_eq!(position_of(&np, at, later), 10_000);
        np.playing = true;
        np.ad = true;
        assert_eq!(
            position_of(&np, at, later),
            10_000,
            "an ad's clock is not ours to run"
        );
    }

    #[test]
    fn tracks_without_a_link_get_a_stable_id() {
        let t = TrackItem {
            uri: String::new(),
            title: "Creep".into(),
            artist: "Radiohead".into(),
            album: String::new(),
            dur_ms: 0,
            cover: None,
        };
        assert_eq!(track_of(&t).id, track_of(&t).id);
        let mut u = t.clone();
        u.title = "Creep 2".into();
        assert_ne!(track_of(&t).id, track_of(&u).id);
        let linked = TrackItem {
            uri: "spotify:track:70LcF31zb1H0PyJoS1Sx1r".into(),
            ..t
        };
        assert_eq!(track_of(&linked).id, "70LcF31zb1H0PyJoS1Sx1r");
    }

    // ---- another device plays --------------------------------------------------------------------
    /// A backend without a browser: what the page script is asked is recorded in `sh.sent`.
    fn rig() -> (tokio::runtime::Runtime, WebBackend) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join("vicetunes-remote-test-none");
        let sh = WebBackend::shared(
            rt.handle().clone(),
            WebOptions {
                data_dir: dir.clone(),
                app_dir: dir,
                url: "https://vicetunes.test/".into(),
                viewport: (512, 1024),
                scale: 1.0,
                idle_mode: HostMode::Hidden,
                low_memory: false,
                browser_args: Vec::new(),
                first_run: false,
                extra_hosts: Vec::new(),
                virtual_host: None,
                script: None,
                assume_login: true,
            },
        );
        sh.life_in(In::EngineReady);
        sh.life_in(In::NavDone { ok: true, error: 0 });
        sh.life_in(In::LoginCookie(true));
        let page = super::super::pageview::PageViewImpl::new(sh.clone());
        (rt, WebBackend { sh, page })
    }

    fn np_of(playing: bool, remote: bool, device: &str) -> Np {
        Np {
            title: "Song".into(),
            artist: "Band".into(),
            has_track: true,
            playing,
            remote,
            device: device.into(),
            dur_ms: 200_000,
            can: schema::Can {
                play: true,
                next: true,
                prev: true,
                seek: true,
            },
            ..Np::default()
        }
    }

    fn ops(b: &WebBackend) -> Vec<String> {
        b.sh.sent
            .lock()
            .unwrap()
            .iter()
            .map(|(o, _)| o.clone())
            .collect()
    }

    fn last_args(b: &WebBackend, op: &str) -> serde_json::Value {
        b.sh.sent
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(o, _)| o == op)
            .map(|(_, a)| a.clone())
            .unwrap_or_default()
    }

    fn forget(b: &WebBackend) {
        b.sh.sent.lock().unwrap().clear();
        b.sh.lock().transient = None;
    }

    fn notice_title(b: &WebBackend) -> Option<String> {
        b.notice().map(|n| n.title)
    }

    fn page_says(b: &WebBackend, json: &str) {
        b.sh.on_event(1, Event::Message(json.to_string()));
    }

    #[test]
    fn another_device_is_shown_with_its_name_and_never_as_this_phone() {
        let (_rt, b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        let p = b.playback();
        let d = p.device.as_ref().expect("a device");
        assert!(
            !d.is_this && d.is_active,
            "the playback belongs to the laptop"
        );
        assert_eq!(d.name, "Laptop");
        assert!(p.is_remote() && p.can_play_here());
        assert!(p.playing, "the page's play state is the laptop's");
        // The page said it plays elsewhere but not in which words (another language): still remote.
        b.sh.on_np(np_of(true, true, ""));
        assert_eq!(b.playback().device.unwrap().name, "another device");
    }

    #[test]
    fn a_page_that_is_only_paused_or_silent_is_never_remote() {
        let (_rt, b) = rig();
        b.sh.on_np(np_of(false, false, ""));
        assert!(b.playback().device.unwrap().is_this, "paused here");
        b.sh.on_np(np_of(true, false, ""));
        assert!(
            b.playback().device.unwrap().is_this,
            "the page says playing and WebView2 is silent: still this phone, only the strip says otherwise"
        );
        assert!(!b.sh.lock().is_remote());
        // Sound in this page overrules a strip that is still on its way out.
        b.sh.on_np(np_of(true, true, "Laptop"));
        b.sh.on_event(1, Event::AudioState(true));
        assert!(b.playback().device.unwrap().is_this);
        b.sh.on_event(1, Event::AudioState(false));
        assert!(!b.playback().device.unwrap().is_this);
    }

    #[test]
    fn skip_seek_shuffle_and_repeat_never_reach_another_device() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        forget(&b);
        b.next();
        assert_eq!(notice_title(&b).as_deref(), Some("Playing on Laptop"));
        assert_eq!(b.notice().unwrap().detail, "Choose Play here first");
        b.previous();
        b.seek(30_000);
        b.set_shuffle(true);
        b.set_repeat(RepeatMode::All);
        assert_eq!(ops(&b), Vec::<String>::new(), "nothing was sent");
        assert!(
            b.sh.lock().seek.is_none(),
            "no echo of a seek that did not happen"
        );
        // The volume is this phone's own and still works.
        b.set_volume(30);
        assert_eq!(b.playback().volume, 30);
        // The same presses go through when this phone plays.
        b.sh.on_np(np_of(true, false, ""));
        forget(&b);
        b.next();
        b.previous();
        b.set_shuffle(true);
        assert_eq!(ops(&b), ["next", "prev", "shuffle"]);
    }

    #[test]
    fn play_while_another_device_plays_means_play_here() {
        let (_rt, mut b) = rig();
        // Playing on the laptop: the phone shows Pause, a press does not pause the laptop.
        b.sh.on_np(np_of(true, true, "Laptop"));
        forget(&b);
        b.play_pause();
        assert_eq!(ops(&b), ["toggle"]);
        assert_eq!(last_args(&b, "toggle")["want"], true);
        // Paused on the laptop: the same.
        b.sh.on_np(np_of(false, true, "Laptop"));
        forget(&b);
        b.play_pause();
        assert_eq!(last_args(&b, "toggle")["want"], true);
        // Here it still toggles.
        b.sh.on_np(np_of(true, false, ""));
        b.sh.lock().wish = None;
        forget(&b);
        b.play_pause();
        assert_eq!(last_args(&b, "toggle")["want"], false);
    }

    #[test]
    fn choosing_something_to_play_is_left_to_the_page_which_moves_here_first() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        forget(&b);
        let list = ItemRef {
            kind: ItemKind::Playlist,
            id: "37i9dQZF1DXcBWIGoYBM5M".into(),
        };
        b.play_item(&list);
        assert_eq!(
            ops(&b),
            ["play"],
            "no silent drop, no press on the laptop from here"
        );
    }

    #[test]
    fn the_game_menu_never_touches_music_on_another_device() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        forget(&b);
        b.game_pause(true);
        {
            let d = b.sh.lock();
            assert!(!d.menu.owned && !d.menu.checking, "no check, no ownership");
        }
        b.game_pause(false);
        assert_eq!(ops(&b), Vec::<String>::new());
        // Late reports of sound do not change that.
        b.game_pause(true);
        b.sh.on_event(1, Event::AudioPlaying(false));
        b.game_pause(false);
        assert_eq!(ops(&b), Vec::<String>::new());
        // Our own music is still paused and resumed.
        b.sh.on_np(np_of(true, false, ""));
        b.sh.on_event(1, Event::AudioState(true));
        forget(&b);
        b.game_pause(true);
        b.game_pause(false);
        assert_eq!(ops(&b), ["menu", "menu"]);
    }

    #[test]
    fn music_that_moved_away_during_the_menu_is_not_resumed() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, false, ""));
        b.sh.on_event(1, Event::AudioState(true));
        b.game_pause(true);
        assert!(b.sh.lock().menu.owned);
        // The laptop takes over while the menu is open.
        b.sh.on_event(1, Event::AudioState(false));
        b.sh.on_np(np_of(false, true, "Laptop"));
        forget(&b);
        b.game_pause(false);
        // The resume is sent (the page refuses it: its own check) but the laptop is not asked to play.
        for (_, a) in b.sh.sent.lock().unwrap().iter() {
            assert_eq!(a["paused"], false);
        }
        assert!(!b.sh.lock().menu.owned);
    }

    #[test]
    fn the_radio_station_leaves_music_on_another_device_alone() {
        let (_rt, mut b) = rig();
        // This document has played here before (the station may start music that waits here) ...
        b.sh.on_event(1, Event::AudioState(true));
        b.sh.on_event(1, Event::AudioState(false));
        // ... but now the music waits on the laptop.
        b.sh.on_np(np_of(false, true, "Laptop"));
        forget(&b);
        b.radio_flags(true, false);
        b.radio_flags(true, true);
        b.radio_flags(false, true);
        assert_eq!(
            ops(&b),
            Vec::<String>::new(),
            "tuned, picked, left: nothing"
        );
        // Playing on the laptop: tuning in and picking another station do not pause it either.
        b.sh.on_np(np_of(true, true, "Laptop"));
        b.radio_flags(true, false);
        b.radio_flags(true, true);
        assert_eq!(ops(&b), Vec::<String>::new());
        // Here it still works: tuned in with paused music starts it.
        b.radio_flags(false, false);
        b.sh.on_np(np_of(false, false, ""));
        b.radio_flags(true, false);
        assert_eq!(ops(&b), ["radio"]);
        assert_eq!(last_args(&b, "radio")["action"], "play");
    }

    #[test]
    fn music_on_another_device_is_not_local_for_the_game() {
        let (_rt, b) = rig();
        // Remote and playing, nothing heard here.
        b.sh.on_np(np_of(true, true, "Laptop"));
        assert!(!b.playing_audibly(), "app_flags bit 3 stays clear");
        assert!(
            b.radio_now().is_none(),
            "the wheel shows no song of another device"
        );
        // The page is stale (strip still on) but its sound is heard here and it plays: local.
        b.sh.on_event(1, Event::AudioState(true));
        assert!(b.playing_audibly());
        assert!(b.radio_now().is_some());
        // Paused here, heard nothing, no strip: not playing, the song may still be named.
        b.sh.on_event(1, Event::AudioState(false));
        b.sh.on_np(np_of(false, false, ""));
        assert!(!b.playing_audibly());
        assert!(b.radio_now().is_some());
    }

    const PICKER: &str = r#"{"v":1,"t":"devices","id":ID,"items":[
        {"i":0,"k":"","n":"Laptop","cur":true,"me":false},
        {"i":1,"k":"devthisweb","n":"This web browser","cur":false,"me":true},
        {"i":2,"k":"devspeaker","n":"Kitchen Speaker","cur":false,"me":false}]}"#;

    fn read_devices(b: &mut WebBackend, json: &str) {
        b.sh.lock().devices.asked = None;
        let before = ops(b).iter().filter(|o| *o == "devices").count();
        b.want(Want::Devices);
        let sent = b.sh.sent.lock().unwrap().clone();
        let n = sent.iter().filter(|(o, _)| o == "devices").count();
        assert_eq!(n, before + 1, "one read per request");
        let id = sent.last().unwrap().1["id"].as_u64().unwrap();
        page_says(b, &json.replace("ID", &id.to_string()));
    }

    #[test]
    fn the_device_list_names_this_phone_marks_the_active_one_and_moves_playback() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        assert!(
            b.devices().is_empty(),
            "nothing is read behind the player's back"
        );
        assert!(ops(&b).iter().all(|o| o != "devices"));
        read_devices(&mut b, PICKER);
        let list = b.devices();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name, "Laptop");
        assert!(list[0].is_active && !list[0].is_this);
        assert_eq!(
            list[0].id,
            b.playback().device.unwrap().id,
            "the card and the list agree"
        );
        assert_eq!(list[1].name, "ViceTunes (this phone)");
        assert!(list[1].is_this && !list[1].is_active);
        assert_eq!(list[2].name, "Kitchen Speaker");
        // Choosing the speaker asks the page to move playback there, by its key and name.
        forget(&b);
        b.transfer_to(&list[2].id);
        assert_eq!(ops(&b), ["transfer"]);
        let a = last_args(&b, "transfer");
        assert_eq!(
            (a["key"].as_str(), a["name"].as_str()),
            (Some("devspeaker"), Some("Kitchen Speaker"))
        );
        // Choosing this phone: Play here.
        forget(&b);
        b.transfer_to(&list[1].id);
        assert_eq!(last_args(&b, "transfer")["here"], true);
        // A device the list never had is refused, with a notice, without a command.
        forget(&b);
        b.transfer_to("kgone");
        assert!(ops(&b).is_empty());
        assert_eq!(notice_title(&b).as_deref(), Some("Couldn't switch device"));
    }

    #[test]
    fn a_device_that_disappears_is_gone_from_the_next_read() {
        let (_rt, mut b) = rig();
        read_devices(&mut b, PICKER);
        assert_eq!(b.devices().len(), 3);
        read_devices(
            &mut b,
            r#"{"v":1,"t":"devices","id":ID,"items":[{"i":0,"k":"","n":"Laptop","cur":true,"me":false},{"i":1,"k":"devthisweb","n":"This web browser","cur":false,"me":true}]}"#,
        );
        let names: Vec<String> = b.devices().into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["Laptop", "ViceTunes (this phone)"]);
    }

    #[test]
    fn the_list_is_read_on_request_only_and_not_in_a_burst() {
        let (_rt, mut b) = rig();
        b.want(Want::Devices);
        b.want(Want::Devices);
        b.want(Want::Devices);
        assert_eq!(ops(&b).iter().filter(|o| *o == "devices").count(), 1);
        // A message nobody asked for is ignored.
        page_says(&b, &PICKER.replace("ID", "999999"));
        assert!(b.devices().is_empty());
    }

    #[test]
    fn an_unreadable_picker_leaves_an_empty_list_and_a_soft_note_not_an_error_screen() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        b.want(Want::Devices);
        let id = last_args(&b, "devices")["id"].as_u64().unwrap();
        page_says(
            &b,
            &format!(r#"{{"v":1,"t":"err","id":{id},"why":"connect-missing"}}"#),
        );
        assert!(b.devices().is_empty());
        assert_eq!(
            notice_title(&b).as_deref(),
            Some("Can't read the device list")
        );
        assert!(
            b.devices_supported(),
            "the tab stays, the screen says there is no list"
        );
        assert!(b.sh.lock().devices.inflight.is_none(), "can be asked again");
        // The playing-now card still knows who plays.
        assert_eq!(b.playback().device.unwrap().name, "Laptop");
    }

    #[test]
    fn no_connect_button_means_no_devices_tab_as_before() {
        let (_rt, b) = rig();
        assert!(b.devices_supported());
        page_says(
            &b,
            r#"{"v":1,"t":"health","health":{"features":{"playpause":true,"connectBtn":false}}}"#,
        );
        assert!(!b.devices_supported());
        page_says(
            &b,
            r#"{"v":1,"t":"health","health":{"features":{"playpause":true,"connectBtn":true}}}"#,
        );
        assert!(b.devices_supported());
    }

    #[test]
    fn a_confirmed_move_says_so_and_a_refused_one_says_why() {
        let (_rt, mut b) = rig();
        b.sh.on_np(np_of(true, true, "Laptop"));
        forget(&b);
        b.play_here();
        let id = last_args(&b, "transfer")["id"].as_u64().unwrap();
        page_says(&b, &format!(r#"{{"v":1,"t":"ack","id":{id},"ok":true}}"#));
        assert_eq!(notice_title(&b).as_deref(), Some("Playing here now"));
        forget(&b);
        b.play_here();
        let id = last_args(&b, "transfer")["id"].as_u64().unwrap();
        page_says(
            &b,
            &format!(r#"{{"v":1,"t":"ack","id":{id},"ok":false,"why":"no-change"}}"#),
        );
        assert_eq!(notice_title(&b).as_deref(), Some("Couldn't play here"));
        // Play was pressed, moving here failed: the notice says nothing was changed.
        forget(&b);
        b.play_pause();
        let id = last_args(&b, "toggle")["id"].as_u64().unwrap();
        page_says(
            &b,
            &format!(r#"{{"v":1,"t":"ack","id":{id},"ok":false,"why":"connect-missing"}}"#),
        );
        assert_eq!(
            b.notice().unwrap().detail,
            "Nothing was changed. Try Play here"
        );
        // The page itself refused a press because the other device plays.
        forget(&b);
        b.sh.on_np(np_of(true, false, ""));
        b.next();
        b.sh.on_np(np_of(true, true, "Laptop"));
        let id = last_args(&b, "next")["id"].as_u64().unwrap();
        page_says(
            &b,
            &format!(r#"{{"v":1,"t":"ack","id":{id},"ok":false,"why":"remote"}}"#),
        );
        assert_eq!(notice_title(&b).as_deref(), Some("Playing on Laptop"));
    }

    #[test]
    fn device_kinds_and_ids_are_stable() {
        assert_eq!(kind_of("Anna's iPhone"), DeviceKind::Phone);
        assert_eq!(kind_of("Echo Dot"), DeviceKind::Speaker);
        assert_eq!(kind_of("AirPods Pro"), DeviceKind::Headphones);
        assert_eq!(kind_of("Laptop"), DeviceKind::Computer);
        let item = |key: &str, i: u8| DeviceItem {
            key: key.into(),
            name: "x".into(),
            index: i,
            current: false,
            this: false,
        };
        assert_eq!(device_id_of(&item("abc", 3)), "kabc");
        assert_eq!(device_id_of(&item("", 3)), "i3");
    }
}
