//! [`SpotifyBackend`]: the phone UI on the player's real Spotify.
//!
//! The UI thread is synchronous and must never wait for the network, so this backend is a thin
//! shell around shared memory:
//!
//! * **Reads are snapshots.** Playback comes from the [`StateHub`] (the one source of truth: events
//!   from the built-in player plus polls of the Web API), lists come from caches that background
//!   tasks fill. The UI asks again whenever [`UiBackend::revision`] moves; the revision is bumped
//!   only when something the screens show really changed.
//! * **Actions are messages.** A press becomes an [`Action`] on a channel; one task sends them to
//!   the [`Player`] (the supervisor's `HubPlayer`, so librespot or the Connect fallback). The UI
//!   does not assume it worked: it shows whatever the next snapshot says, and a failure becomes a
//!   short notice on the banner.
//! * **Lists are lazy.** Library tabs, opened playlists and albums, devices and search results are
//!   fetched on demand, a page at a time, with loading and failure states instead of blank screens.
//!
//! Nothing here depends on the phone being visible: playback is Spotify's and the supervisor's.
//! Hiding the UI only tells the hub to poll less often.

mod act;
mod data;
mod load;
pub mod recents;
pub mod services;

use super::backend::UiBackend;
use super::covers::{CoverCache, CoverImage, CoverSize, Policy};
use super::model::*;
use super::notices;
use crate::api::{self, Api};
use crate::player::cmd::Cmd;
use crate::player::supervisor::{BackendStatus, FailKind};
use crate::player::{BackendKind, Player, PlayerError};
use crate::state::StateHub;
use act::{Action, Jump};
use services::Services;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

/// What the backend works with once logged in. Tests build one from fakes.
pub struct Deps {
    pub api: Arc<Api>,
    pub hub: Arc<StateHub>,
    /// The supervisor's player: librespot, or the Connect fallback, or nothing yet.
    pub player: Arc<dyn Player>,
    /// Controls whatever device is active through the Web API; used when `player` has nothing.
    pub remote: Arc<dyn Player>,
    pub status: watch::Receiver<BackendStatus>,
}

/// Limits that keep memory and request counts reasonable.
pub const MAX_PLAYLISTS: usize = 200;
pub const MAX_ALBUMS: usize = 200;
pub const MAX_LIKED: usize = 500;
pub const MAX_COLLECTION_TRACKS: usize = 500;
/// Opened collections kept in memory (the most recently used).
pub const KEEP_COLLECTIONS: usize = 6;
/// How long before a library tab is fetched again.
pub const LIBRARY_FRESH: Duration = Duration::from_secs(300);
pub const DEVICES_FRESH: Duration = Duration::from_secs(3);
/// How long an action's failure stays on the banner.
pub const NOTICE_TTL: Duration = Duration::from_secs(6);
/// How long a typed volume or seek is shown before the real state must agree.
const LOCAL_ECHO: Duration = Duration::from_secs(3);
/// Retry of the setup check while there is no login.
const SETUP_RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Lib {
    pub entries: Vec<Entry>,
    pub state: LoadState,
    pub next: Option<usize>,
    pub total: Option<u64>,
    pub fetched: Option<Instant>,
    pub inflight: bool,
}

pub(crate) struct Coll {
    pub item: ItemRef,
    pub tracks: Vec<Track>,
    pub state: LoadState,
    pub next: Option<usize>,
    pub complete: bool,
    pub inflight: bool,
    pub fetched: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Devs {
    pub list: Vec<api::Device>,
    pub state: LoadState,
    pub fetched: Option<Instant>,
    pub inflight: bool,
}

#[derive(Default)]
pub(crate) struct Search {
    pub query: String,
    /// Bumped by every new search; a result is used only if its number is still current.
    pub generation: u64,
    pub state: LoadState,
    pub results: Vec<Entry>,
    pub task: Option<tokio::task::AbortHandle>,
}

pub(crate) struct Data {
    pub deps: Option<Arc<Deps>>,
    pub setup: Option<Notice>,
    pub status: Option<BackendStatus>,
    pub poll_error: Option<Arc<PlayerError>>,
    pub transient: Option<(u64, Notice)>,
    pub seq: u64,
    pub libs: HashMap<LibraryTab, Lib>,
    pub colls: Vec<Coll>,
    /// What we know about items seen in lists, for the heading of an opened collection.
    pub titles: HashMap<ItemRef, Entry>,
    pub devices: Devs,
    pub search: Search,
    pub recents: Vec<String>,
    pub vol: Option<(u8, Instant)>,
    pub seek: Option<(u32, Instant)>,
    pub visible: bool,
}

pub(crate) struct Shared {
    rev: AtomicU64,
    pub data: Mutex<Data>,
    pub handle: Handle,
    pub dir: PathBuf,
    pub covers: Arc<CoverCache>,
    pub services: Mutex<Option<Services>>,
    pub ttl: Duration,
    /// One write of the recent searches at a time; holds the list last written.
    pub saved_recents: Mutex<Option<Vec<String>>>,
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Something the screens show has changed.
    pub fn bump(&self) {
        self.rev.fetch_add(1, Ordering::Relaxed);
    }

    pub fn deps(&self) -> Option<Arc<Deps>> {
        self.lock().deps.clone()
    }

    /// Show `n` on the banner for a few seconds (an action failed, or Spotify cannot do that).
    pub fn notify(self: &Arc<Self>, n: Notice) {
        let id = {
            let mut d = self.lock();
            d.seq += 1;
            let id = d.seq;
            d.transient = Some((id, n));
            id
        };
        self.bump();
        let me = self.clone();
        let ttl = self.ttl;
        self.handle.spawn(async move {
            tokio::time::sleep(ttl).await;
            let gone = {
                let mut d = me.lock();
                if d.transient.as_ref().is_some_and(|(i, _)| *i == id) {
                    d.transient = None;
                    true
                } else {
                    false
                }
            };
            if gone {
                me.bump();
            }
        });
    }

    pub fn fail_player(self: &Arc<Self>, e: &PlayerError, what: &str) {
        log::warn!("{what}: {e}");
        self.notify(notices::from_player(e, what));
    }

    pub fn fail_api(self: &Arc<Self>, e: &api::ApiError, what: &str) {
        log::warn!("{what}: {e}");
        self.notify(notices::from_api(e, what));
    }

    /// The login exists and the services are running: remember them and start watching.
    pub fn attach(self: &Arc<Self>, deps: Arc<Deps>) {
        {
            let mut d = self.lock();
            d.setup = None;
            d.status = Some(deps.status.borrow().clone());
            d.deps = Some(deps.clone());
            // Lists that failed for lack of a login are tried again when asked for.
            for lib in d.libs.values_mut() {
                if matches!(lib.state, LoadState::Failed(_)) {
                    lib.state = LoadState::Idle;
                }
            }
            deps.hub.set_idle(!d.visible);
        }
        self.bump();
        let me = self.clone();
        self.handle.spawn(async move { me.watch(deps).await });
        // The most used list is ready before the player opens it.
        self.load_library(LibraryTab::Playlists, false);
    }

    /// Follow the hub, the supervisor and the poll error; bump the revision when any of them changes.
    async fn watch(self: Arc<Self>, deps: Arc<Deps>) {
        let mut st = deps.hub.subscribe();
        let mut status = deps.status.clone();
        let mut perr = deps.hub.poll_error();
        loop {
            tokio::select! {
                r = st.changed() => { if r.is_err() { return; } st.borrow_and_update(); }
                r = status.changed() => {
                    if r.is_err() { return; }
                    let s = status.borrow_and_update().clone();
                    self.lock().status = Some(s);
                }
                r = perr.changed() => {
                    if r.is_err() { return; }
                    let e = perr.borrow_and_update().clone();
                    self.lock().poll_error = e;
                }
            }
            self.bump();
        }
    }

    /// Keep trying to start the services until there is a login (the player may run
    /// `vicetunes login` while the phone is already open).
    async fn bootstrap(self: Arc<Self>, mode: Option<crate::config::PlayerBackend>) {
        loop {
            match services::start(&self.dir, mode) {
                Ok(s) => {
                    let deps = s.deps.clone();
                    *self.services.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
                    self.attach(deps);
                    return;
                }
                Err(n) => {
                    let changed = {
                        let mut d = self.lock();
                        let changed = d.setup.as_ref() != Some(&n);
                        d.setup = Some(n);
                        changed
                    };
                    if changed {
                        self.bump();
                    }
                    tokio::time::sleep(SETUP_RETRY).await;
                }
            }
        }
    }
}

/// Stops the player and the pollers when the app closes. Call from outside the runtime; blocks for
/// a moment.
pub struct Shutdown(Arc<Shared>);

impl Shutdown {
    pub fn run(self) {
        let s = self
            .0
            .services
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(s) = s {
            self.0.handle.block_on(s.shutdown());
        }
    }
}

pub struct SpotifyBackend {
    sh: Arc<Shared>,
    tx: mpsc::UnboundedSender<Action>,
}

impl SpotifyBackend {
    /// The real thing: starts the services as soon as a login exists (until then the banner says
    /// what to do). `mode` overrides the configured player backend.
    pub fn launch(
        handle: Handle,
        dir: PathBuf,
        mode: Option<crate::config::PlayerBackend>,
    ) -> SpotifyBackend {
        let b = SpotifyBackend::build(handle.clone(), dir, Policy::default(), NOTICE_TTL);
        let sh = b.sh.clone();
        handle.spawn(async move { sh.bootstrap(mode).await });
        b
    }

    /// With ready-made parts (tests, and anything that wants to bring its own player).
    pub fn with_deps(
        handle: Handle,
        dir: PathBuf,
        deps: Arc<Deps>,
        covers: Policy,
        ttl: Duration,
    ) -> SpotifyBackend {
        let b = SpotifyBackend::build(handle, dir, covers, ttl);
        b.sh.attach(deps);
        b
    }

    fn build(handle: Handle, dir: PathBuf, covers: Policy, ttl: Duration) -> SpotifyBackend {
        let covers = CoverCache::new(handle.clone(), covers);
        let recents = recents::load(&dir);
        let sh = Arc::new(Shared {
            rev: AtomicU64::new(1),
            data: Mutex::new(Data {
                deps: None,
                setup: None,
                status: None,
                poll_error: None,
                transient: None,
                seq: 0,
                libs: HashMap::new(),
                colls: Vec::new(),
                titles: HashMap::new(),
                devices: Devs::default(),
                search: Search::default(),
                recents,
                vol: None,
                seek: None,
                visible: true,
            }),
            handle: handle.clone(),
            dir,
            covers,
            services: Mutex::new(None),
            ttl,
            saved_recents: Mutex::new(None),
        });
        let (tx, rx) = mpsc::unbounded_channel();
        handle.spawn(act::worker(sh.clone(), rx));
        SpotifyBackend { sh, tx }
    }

    /// A handle that stops the services after the backend has been handed to the UI.
    pub fn shutdown_handle(&self) -> Shutdown {
        Shutdown(self.sh.clone())
    }

    fn send(&self, a: Action) {
        let _ = self.tx.send(a);
    }

    fn cmd(&self, cmd: Cmd, what: &'static str) {
        self.send(Action::Cmd { cmd, what });
    }

    /// Everything the screens would show about the player right now, for tests and logs.
    #[cfg(test)]
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.sh
    }
}

fn repeat_to_ui(r: api::RepeatMode) -> RepeatMode {
    match r {
        api::RepeatMode::Off => RepeatMode::Off,
        api::RepeatMode::Context => RepeatMode::All,
        api::RepeatMode::Track => RepeatMode::One,
    }
}

fn repeat_to_api(r: RepeatMode) -> api::RepeatMode {
    match r {
        RepeatMode::Off => api::RepeatMode::Off,
        RepeatMode::All => api::RepeatMode::Context,
        RepeatMode::One => api::RepeatMode::Track,
    }
}

/// librespot is up and able to play: the only case where "Play here" makes sense.
fn local_ok(s: &BackendStatus) -> bool {
    s.active == Some(BackendKind::Librespot) && !s.degraded
}

fn degraded(s: &BackendStatus) -> bool {
    s.degraded
        && matches!(
            s.fail_kind,
            Some(FailKind::KeyRefused | FailKind::LoadFailures)
        )
}

impl UiBackend for SpotifyBackend {
    fn revision(&self) -> u64 {
        self.sh.rev.load(Ordering::Relaxed)
    }

    // ---- reads -----------------------------------------------------------------------------
    fn playback(&self) -> Playback {
        let (deps, status, vol, seek) = {
            let d = self.sh.lock();
            (d.deps.clone(), d.status.clone(), d.vol, d.seek)
        };
        let Some(deps) = deps else {
            return Playback {
                local_ok: false,
                ..Playback::idle()
            };
        };
        let st = deps.hub.current();
        let now = tokio::time::Instant::now();
        let broken = status.as_ref().is_some_and(degraded);
        let mut pos = st.position_at_time(now).min(u64::from(u32::MAX)) as u32;
        let mut playing = st.is_playing;
        if broken && st.is_ours() {
            // Spotify refused the audio: nothing is playing here, whatever the last event said.
            playing = false;
        }
        if let Some((p, at)) = seek {
            if at.elapsed() < LOCAL_ECHO {
                pos = p + if playing {
                    at.elapsed().as_millis() as u32
                } else {
                    0
                };
            }
        }
        let volume = match vol {
            Some((v, at)) if at.elapsed() < LOCAL_ECHO => v,
            _ => st.volume.unwrap_or(50),
        };
        let device = st.device.as_ref().map(|d| data::device_from_info(d, true));
        Playback {
            track: st.track.as_ref().map(data::track_from_info),
            playing,
            position_ms: pos,
            shuffle: st.shuffle,
            repeat: repeat_to_ui(st.repeat),
            volume,
            device,
            context_name: st.context.as_ref().and_then(|c| c.name.clone()),
            local_ok: status.as_ref().is_some_and(local_ok),
        }
    }

    fn queue(&self) -> QueueView {
        let Some(deps) = self.sh.deps() else {
            return QueueView::default();
        };
        let st = deps.hub.current();
        QueueView {
            context_name: st
                .context
                .as_ref()
                .and_then(|c| c.name.clone())
                .unwrap_or_default(),
            // The Web API returns one merged list and does not say which songs were added by hand,
            // so none is labelled "Next in queue".
            user_queue: Vec::new(),
            upcoming: st.queue.iter().map(data::track_from_queue).collect(),
        }
    }

    fn devices(&self) -> Vec<Device> {
        let (deps, status, list) = {
            let d = self.sh.lock();
            (d.deps.clone(), d.status.clone(), d.devices.list.clone())
        };
        let Some(deps) = deps else { return Vec::new() };
        let st = deps.hub.current();
        let our = deps.hub.our_device();
        let active_id = st.device.as_ref().and_then(|d| d.id.clone());
        let mut out: Vec<Device> = list
            .iter()
            .filter(|d| d.id.is_some())
            .map(|d| {
                let is_this = our.matches(d);
                let id = d.id.clone().unwrap_or_default();
                Device {
                    is_active: Some(&id) == active_id.as_ref()
                        || (active_id.is_none() && d.is_active),
                    id,
                    name: d.name.clone(),
                    kind: data::device_kind(&d.kind),
                    is_this,
                    note: String::new(),
                }
            })
            .collect();
        if !out.iter().any(|d| d.is_this) {
            // This game's player is not in Spotify's list (not started, or not allowed): say so
            // instead of silently leaving it out.
            let broken = status.as_ref().is_some_and(|s| !local_ok(s));
            out.insert(
                0,
                Device {
                    id: our.id.clone(),
                    name: our.name.clone(),
                    kind: DeviceKind::Computer,
                    is_this: true,
                    is_active: st.is_ours(),
                    note: if status.as_ref().is_some_and(degraded) {
                        "Can't play audio".into()
                    } else if broken {
                        "Not available right now".into()
                    } else {
                        "Starting ...".into()
                    },
                },
            );
        } else if status.as_ref().is_some_and(degraded) {
            for d in out.iter_mut().filter(|d| d.is_this) {
                d.note = "Can't play audio".into();
            }
        }
        out
    }

    fn library(&self, tab: LibraryTab) -> Vec<Entry> {
        let d = self.sh.lock();
        let Some(lib) = d.libs.get(&tab) else {
            return Vec::new();
        };
        if tab == LibraryTab::Playlists && !lib.entries.is_empty() {
            let liked = d.libs.get(&LibraryTab::Liked).and_then(|l| l.total);
            let mut v = Vec::with_capacity(lib.entries.len() + 1);
            v.push(data::liked_entry(liked));
            v.extend(lib.entries.iter().cloned());
            return v;
        }
        lib.entries.clone()
    }

    fn collection(&self, item: &ItemRef) -> Option<Collection> {
        let d = self.sh.lock();
        let c = d.colls.iter().find(|c| &c.item == item)?;
        let head = d.titles.get(item);
        Some(Collection {
            item: item.clone(),
            title: head.map_or_else(
                || {
                    if item.kind == ItemKind::Liked {
                        "Liked Songs".into()
                    } else {
                        String::new()
                    }
                },
                |e| e.title.clone(),
            ),
            subtitle: head.map_or_else(String::new, |e| e.subtitle.clone()),
            tracks: c.tracks.clone(),
            state: c.state.clone(),
            complete: c.complete,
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
        match d.libs.get(&tab) {
            Some(l) => l.state.clone(),
            None if d.deps.is_none() => LoadState::Failed("Not connected to Spotify yet.".into()),
            None => LoadState::Idle,
        }
    }

    fn search_state(&self) -> LoadState {
        self.sh.lock().search.state.clone()
    }

    fn notice(&self) -> Option<Notice> {
        let d = self.sh.lock();
        if let Some(n) = &d.setup {
            return Some(n.clone());
        }
        if let Some((_, n)) = &d.transient {
            return Some(n.clone());
        }
        let s = d.status.as_ref();
        if let Some(s) = s.filter(|s| degraded(s)) {
            return Some(notices::player_degraded(s.moved_to.as_deref()));
        }
        if let Some(e) = &d.poll_error {
            return Some(notices::from_player(e, "Couldn't reach Spotify"));
        }
        if let Some(s) = s {
            if s.fail_kind.is_some() {
                return Some(notices::player_off(s.fail_kind));
            }
        }
        None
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

    // ---- loading ----------------------------------------------------------------------------
    fn open_collection(&mut self, item: &ItemRef) {
        self.sh.open_collection(item);
    }

    fn want(&mut self, want: Want) {
        match want {
            Want::Library(tab) => {
                let stale = {
                    let d = self.sh.lock();
                    d.libs
                        .get(&tab)
                        .is_none_or(|l| match (&l.state, l.fetched) {
                            (LoadState::Ready, Some(at)) => at.elapsed() > LIBRARY_FRESH,
                            (LoadState::Loading, _) => false,
                            _ => true,
                        })
                };
                if stale {
                    self.sh.load_library(tab, false);
                }
                // The Playlists tab shows the Liked Songs total, which comes from the Liked tab.
                if tab == LibraryTab::Playlists
                    && !self.sh.lock().libs.contains_key(&LibraryTab::Liked)
                {
                    self.sh.load_library(LibraryTab::Liked, false);
                }
            }
            Want::MoreLibrary(tab) => self.sh.load_library(tab, true),
            Want::Devices => self.sh.load_devices(),
            Want::Queue => {}
            Want::MoreCollection(item) => self.sh.load_collection(&item, true),
        }
    }

    fn set_visible(&mut self, visible: bool) {
        let deps = {
            let mut d = self.sh.lock();
            d.visible = visible;
            d.deps.clone()
        };
        if let Some(deps) = deps {
            deps.hub.set_idle(!visible);
        }
        if visible {
            self.sh.bump();
        }
    }

    // ---- actions ----------------------------------------------------------------------------
    fn play_pause(&mut self) {
        let playing = self.playback().playing;
        if playing {
            self.cmd(Cmd::Pause, "Couldn't pause");
        } else {
            self.cmd(Cmd::Resume, "Couldn't play");
        }
    }

    fn next(&mut self) {
        self.cmd(Cmd::Next, "Couldn't skip");
    }

    fn previous(&mut self) {
        self.cmd(Cmd::Prev, "Couldn't go back");
    }

    fn seek(&mut self, position_ms: u32) {
        self.sh.lock().seek = Some((position_ms, Instant::now()));
        self.sh.bump();
        self.cmd(Cmd::Seek(u64::from(position_ms)), "Couldn't seek");
    }

    fn set_volume(&mut self, percent: u8) {
        let v = percent.min(100);
        self.sh.lock().vol = Some((v, Instant::now()));
        self.sh.bump();
        self.cmd(Cmd::Vol(v), "Couldn't change the volume");
    }

    fn set_shuffle(&mut self, on: bool) {
        self.cmd(Cmd::Shuffle(on), "Couldn't change shuffle");
    }

    fn set_repeat(&mut self, mode: RepeatMode) {
        self.cmd(Cmd::Repeat(repeat_to_api(mode)), "Couldn't change repeat");
    }

    fn play_item(&mut self, item: &ItemRef) {
        match item.kind {
            ItemKind::Liked => self.send(Action::PlayLiked { from: 0 }),
            ItemKind::Track => {
                // A liked song played from the Liked tab continues with the songs after it.
                let liked_uris: Option<Vec<String>> = {
                    let d = self.sh.lock();
                    d.libs.get(&LibraryTab::Liked).and_then(|l| {
                        let i = l.entries.iter().position(|e| &e.item == item)?;
                        Some(
                            l.entries[i..]
                                .iter()
                                .take(crate::player::uri::MAX_TRACK_LIST)
                                .map(|e| data::track_uri(&e.item.id))
                                .collect(),
                        )
                    })
                };
                match liked_uris {
                    Some(uris) if uris.len() > 1 => {
                        self.cmd(Cmd::PlayTracks(uris), "Couldn't play that");
                    }
                    _ => self.cmd(
                        Cmd::Play {
                            uri: data::track_uri(&item.id),
                            ctx: None,
                        },
                        "Couldn't play that",
                    ),
                }
            }
            _ => {
                if let Some(uri) = data::item_uri(item) {
                    self.cmd(Cmd::Play { uri, ctx: None }, "Couldn't play that");
                }
            }
        }
    }

    fn play_track_in(&mut self, collection: &ItemRef, index: usize) {
        let plan = {
            let d = self.sh.lock();
            let Some(c) = d.colls.iter().find(|c| &c.item == collection) else {
                return;
            };
            let Some(t) = c.tracks.get(index) else { return };
            match collection.kind {
                ItemKind::Playlist | ItemKind::Album => Cmd::Play {
                    uri: data::track_uri(&t.id),
                    ctx: data::item_uri(collection),
                },
                _ => Cmd::PlayTracks(
                    c.tracks[index..]
                        .iter()
                        .take(crate::player::uri::MAX_TRACK_LIST)
                        .map(|t| data::track_uri(&t.id))
                        .collect(),
                ),
            }
        };
        self.cmd(plan, "Couldn't play that");
    }

    fn play_queue_item(&mut self, index: usize) {
        let Some(deps) = self.sh.deps() else { return };
        let st = deps.hub.current();
        let Some(item) = st.queue.get(index) else {
            return;
        };
        let jump = if let Some(ctx) = st.context.as_ref().filter(|c| {
            c.uri.starts_with("spotify:playlist:")
                || c.uri.starts_with("spotify:album:")
                || c.uri.starts_with("spotify:artist:")
        }) {
            Jump::Play {
                uri: item.uri.clone(),
                ctx: ctx.uri.clone(),
            }
        } else {
            Jump::Tracks(
                st.queue[index..]
                    .iter()
                    .take(crate::player::uri::MAX_TRACK_LIST)
                    .map(|q| q.uri.clone())
                    .collect(),
            )
        };
        self.send(Action::Jump(jump));
    }

    fn remove_queue_item(&mut self, _index: usize) {
        // Spotify's Web API has no call for it, and the UI does not offer it (see
        // `can_remove_from_queue`); if it is asked anyway, say so rather than pretend.
        self.sh
            .notify(notices::unsupported("Can't remove queue items"));
    }

    fn transfer_to(&mut self, device_id: &str) {
        let (is_us, name) = {
            let deps = self.sh.deps();
            let ours = deps
                .as_ref()
                .is_some_and(|d| d.hub.our_device().id == device_id);
            let d = self.sh.lock();
            let name = d
                .devices
                .list
                .iter()
                .find(|x| x.id.as_deref() == Some(device_id))
                .map(|x| x.name.clone())
                .unwrap_or_default();
            (ours, name)
        };
        self.send(Action::Transfer {
            id: device_id.to_string(),
            is_us,
            name,
        });
    }

    // ---- search -----------------------------------------------------------------------------
    fn search(&mut self, query: &str) {
        self.sh.search(query);
    }

    fn commit_search(&mut self, query: &str) {
        {
            let mut d = self.sh.lock();
            recents::push(&mut d.recents, query);
        }
        self.sh.bump();
        self.sh.save_recents();
    }

    fn remove_recent(&mut self, index: usize) {
        {
            let mut d = self.sh.lock();
            if index < d.recents.len() {
                d.recents.remove(index);
            }
        }
        self.sh.bump();
        self.sh.save_recents();
    }

    fn clear_recent(&mut self) {
        self.sh.lock().recents.clear();
        self.sh.bump();
        self.sh.save_recents();
    }
}

#[cfg(test)]
mod tests;
