//! The one `PlaybackState` every consumer (UI, CLI) renders from.
//!
//! Plan rule: nobody assumes their own button press is the truth. State only changes through
//! * **events** from the local player (librespot: track changed, paused, seeked, volume ...),
//! * **polls** of the Web API (`GET /me/player`, every 5 s and once shortly after any change from
//!   either side), which also see everything events cannot (another device took over, the phone
//!   changed the queue while we are not the active device, ...).
//!
//! Commands never write state. They only *touch* it (see [`StateModel::touch`]): a poll that was
//! started before the latest touch (plus a short settle time) may still describe the world from
//! before the change, so it is discarded and repeated. Whatever was touched last wins.
//!
//! [`StateModel`] is the pure, synchronous core (all times are passed in, so the ordering rules are
//! unit-tested without sleeping). [`StateHub`] wraps it in a `tokio::sync::watch` channel plus the
//! reconciler task that does the polling.

// Only the librespot player produces events and failure kinds: a build without it leaves them unused.
#![cfg_attr(not(feature = "librespot-backend"), allow(dead_code))]

use crate::api::{self, Playable, RepeatMode};
use crate::player::PlayerError;
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

/// A poll that started less than this after the latest touch may predate the change: discard it.
pub const SETTLE: Duration = Duration::from_millis(350);
/// Polls after a local command (the Web API lags a little behind the player).
pub const COMMAND_POLLS: [Duration; 3] = [
    Duration::from_millis(400),
    Duration::from_millis(1200),
    Duration::from_millis(2500),
];
/// One poll after a player event (the event itself already updated the state).
pub const EVENT_POLL: Duration = Duration::from_millis(1000);
/// Width in pixels the Now Playing cover is drawn at: the track art URL is the smallest image at
/// least this wide (Spotify offers 640 / 300 / 64), so the cover stays sharp.
pub const NOW_PLAYING_ART_PX: u32 = 340;
/// A polled position closer than this to our interpolated one is just jitter: keep ours.
pub const DRIFT_TOLERANCE_MS: u64 = 1500;
/// While nobody looks at the UI the regular poll interval is multiplied by this.
pub const IDLE_FACTOR: u32 = 3;
/// After repeated failed polls the interval doubles per failure, up to this many times the normal one.
pub const MAX_BACKOFF_FACTOR: u32 = 16;

#[derive(Debug, Clone, PartialEq)]
pub struct TrackInfo {
    pub id: Option<String>,
    pub uri: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub art_url: Option<String>,
    pub duration_ms: u64,
}

impl TrackInfo {
    /// Only the URI is known (metadata arrives a moment later).
    pub fn placeholder(uri: &str) -> TrackInfo {
        TrackInfo {
            id: uri.rsplit(':').next().map(str::to_string),
            uri: uri.to_string(),
            name: String::new(),
            artists: Vec::new(),
            album: String::new(),
            art_url: None,
            duration_ms: 0,
        }
    }
    pub fn artist_line(&self) -> String {
        self.artists.join(", ")
    }
    fn has_metadata(&self) -> bool {
        !self.name.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub id: Option<String>,
    pub name: String,
    /// Spotify's device type string ("Computer", "Smartphone", ...).
    pub kind: String,
    /// True when this is the ViceTunes librespot device.
    pub is_us: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextInfo {
    pub uri: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueItem {
    pub uri: String,
    pub name: Option<String>,
    pub artists: Vec<String>,
    /// A small cover (about 300 px) when the Web API gave one.
    pub art_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeSource {
    /// A local player event (librespot).
    Event,
    /// The Web API poll: a change made elsewhere (phone, another app) or confirmation lag.
    Poll,
}

impl ChangeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeSource::Event => "event",
            ChangeSource::Poll => "poll",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LastChange {
    pub source: ChangeSource,
    pub at: Instant,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackState {
    /// Bumped on every user-visible change (not on the natural advance of the position).
    pub rev: u64,
    pub track: Option<TrackInfo>,
    /// Position in the track at `position_at`; use [`PlaybackState::position_at_time`].
    pub position_ms: u64,
    pub position_at: Instant,
    pub is_playing: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    /// Volume of the active device in percent.
    pub volume: Option<u8>,
    pub device: Option<DeviceInfo>,
    pub context: Option<ContextInfo>,
    pub queue: Vec<QueueItem>,
    pub last_change: Option<LastChange>,
}

impl PlaybackState {
    pub fn empty(now: Instant) -> PlaybackState {
        PlaybackState {
            rev: 0,
            track: None,
            position_ms: 0,
            position_at: now,
            is_playing: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            volume: None,
            device: None,
            context: None,
            queue: Vec::new(),
            last_change: None,
        }
    }

    /// Interpolated position at `now`: advances while playing, clamped to the track length.
    pub fn position_at_time(&self, now: Instant) -> u64 {
        let mut p = self.position_ms;
        if self.is_playing {
            p += now.saturating_duration_since(self.position_at).as_millis() as u64;
        }
        match &self.track {
            Some(t) if t.duration_ms > 0 => p.min(t.duration_ms),
            _ => p,
        }
    }

    /// True when the ViceTunes device is the active one.
    pub fn is_ours(&self) -> bool {
        self.device.as_ref().is_some_and(|d| d.is_us)
    }

    /// One-line description for the `connect` command.
    pub fn describe(&self, now: Instant) -> String {
        use crate::cli::fmt_ms;
        let what = match &self.track {
            Some(t) if t.has_metadata() => format!("{} - {}", t.name, t.artist_line()),
            Some(t) => format!("({})", t.uri),
            None => "(nothing)".to_string(),
        };
        let dur = self
            .track
            .as_ref()
            .map_or(String::new(), |t| format!("/{}", fmt_ms(t.duration_ms)));
        let dev = self.device.as_ref().map_or("no device".to_string(), |d| {
            format!("{}{}", d.name, if d.is_us { " (us)" } else { "" })
        });
        let src = self
            .last_change
            .map_or("-", |c| c.source.as_str())
            .to_string();
        format!(
            "#{} {} {what} [{}{dur}] shuffle={} repeat={} vol={} dev={dev} ctx={} queue={} via={src}",
            self.rev,
            if self.is_playing { "PLAY " } else { "PAUSE" },
            fmt_ms(self.position_at_time(now)),
            if self.shuffle { "on" } else { "off" },
            self.repeat.as_str(),
            self.volume.map_or("?".to_string(), |v| format!("{v}%")),
            self.context.as_ref().map_or("-".to_string(), |c| c
                .name
                .clone()
                .unwrap_or_else(|| c.uri.clone())),
            self.queue.len(),
        )
    }
}

/// What the local player tells us. Each is a fact about the player, not a request.
#[derive(Debug, Clone, PartialEq)]
pub enum StateEvent {
    /// Metadata for a track (librespot `TrackChanged`); may arrive before or after `Playing`.
    TrackMeta(TrackInfo),
    Loading {
        uri: String,
        position_ms: u64,
    },
    Playing {
        uri: String,
        position_ms: u64,
    },
    Paused {
        uri: String,
        position_ms: u64,
    },
    /// Position jumped (seek, buffer underrun correction).
    Seeked {
        uri: String,
        position_ms: u64,
    },
    Stopped,
    /// The track could not be played; the player moves on by itself.
    Unavailable {
        uri: String,
    },
    Volume(u8),
    Shuffle(bool),
    Repeat(RepeatMode),
    /// Context and upcoming tracks (URIs only; names come from polls).
    Queue {
        context_uri: String,
        next: Vec<String>,
    },
}

/// What a Web API poll found, in our own terms. `queue: None` = not fetched this time.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub track: Option<TrackInfo>,
    pub position_ms: u64,
    pub is_playing: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub volume: Option<u8>,
    pub device: Option<DeviceInfo>,
    pub context: Option<ContextInfo>,
    pub queue: Option<Vec<QueueItem>>,
}

fn track_from_api(t: &api::Track) -> TrackInfo {
    let art = t
        .album
        .as_ref()
        .and_then(|a| api::pick_image(&a.images, NOW_PLAYING_ART_PX))
        .map(|i| i.url.clone());
    TrackInfo {
        id: t.id.clone(),
        uri: t.uri.clone().unwrap_or_else(|| {
            t.id.as_deref()
                .map_or(String::new(), |i| format!("spotify:track:{i}"))
        }),
        name: t.name.clone(),
        artists: t.artists.iter().map(|a| a.name.clone()).collect(),
        album: t.album.as_ref().map_or(String::new(), |a| a.name.clone()),
        art_url: art,
        duration_ms: t.duration_ms,
    }
}

pub fn track_from_playable(p: &Playable) -> Option<TrackInfo> {
    match p {
        Playable::Track(t) => Some(track_from_api(t)),
        Playable::Episode(e) => Some(TrackInfo {
            id: e.id.clone(),
            uri: e.uri.clone().unwrap_or_else(|| {
                e.id.as_deref()
                    .map_or(String::new(), |i| format!("spotify:episode:{i}"))
            }),
            name: e.name.clone(),
            artists: Vec::new(),
            album: String::new(),
            art_url: api::pick_image(&e.images, NOW_PLAYING_ART_PX).map(|i| i.url.clone()),
            duration_ms: e.duration_ms,
        }),
        Playable::Unknown => None,
    }
}

pub fn queue_from_api(q: &api::Queue) -> Vec<QueueItem> {
    q.queue
        .iter()
        .filter_map(|p| {
            let t = track_from_playable(p)?;
            // List thumbnails are drawn at about 160 px: the 300 px image is plenty.
            let small = match p {
                Playable::Track(t) => t
                    .album
                    .as_ref()
                    .and_then(|a| api::pick_image(&a.images, 160)),
                Playable::Episode(e) => api::pick_image(&e.images, 160),
                Playable::Unknown => None,
            };
            Some(QueueItem {
                uri: t.uri,
                name: Some(t.name),
                artists: t.artists,
                art_url: small.map(|i| i.url.clone()).or(t.art_url),
            })
        })
        .collect()
}

/// The identity of our own librespot device, to recognise it in poll results.
#[derive(Debug, Clone, PartialEq)]
pub struct OurDevice {
    pub id: String,
    pub name: String,
}

impl OurDevice {
    pub fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: Some(self.id.clone()),
            name: self.name.clone(),
            kind: "Computer".into(),
            is_us: true,
        }
    }
    pub fn matches(&self, d: &api::Device) -> bool {
        d.id.as_deref() == Some(self.id.as_str()) || d.name == self.name
    }
}

impl Snapshot {
    /// `None` (HTTP 204, no active device) becomes the empty snapshot.
    pub fn from_api(p: Option<&api::PlaybackState>, our: &OurDevice) -> Snapshot {
        let Some(p) = p else {
            return Snapshot::nothing();
        };
        Snapshot {
            track: p.item.as_ref().and_then(track_from_playable),
            position_ms: p.progress_ms.unwrap_or(0),
            is_playing: p.is_playing,
            shuffle: p.shuffle_state,
            repeat: p.repeat_state,
            volume: p.device.as_ref().and_then(|d| d.volume_percent),
            device: p.device.as_ref().map(|d| DeviceInfo {
                id: d.id.clone(),
                name: d.name.clone(),
                kind: d.kind.clone(),
                is_us: our.matches(d),
            }),
            context: p
                .context
                .as_ref()
                .and_then(|c| c.uri.clone())
                .map(|uri| ContextInfo { uri, name: None }),
            queue: None,
        }
    }

    pub fn nothing() -> Snapshot {
        Snapshot {
            track: None,
            position_ms: 0,
            is_playing: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            volume: None,
            device: None,
            context: None,
            queue: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollOutcome {
    /// Applied; `changed` says whether anything visible differed.
    Applied { changed: bool },
    /// Started before the latest touch had settled: discarded, ask again later.
    Stale,
}

const META_CACHE: usize = 16;

/// Pure state machine. All time comes in as arguments.
pub struct StateModel {
    st: PlaybackState,
    our: OurDevice,
    touched: Option<Instant>,
    meta: VecDeque<TrackInfo>,
}

impl StateModel {
    pub fn new(our: OurDevice, now: Instant) -> StateModel {
        StateModel {
            st: PlaybackState::empty(now),
            our,
            touched: None,
            meta: VecDeque::new(),
        }
    }

    pub fn state(&self) -> &PlaybackState {
        &self.st
    }

    pub fn touched_at(&self) -> Option<Instant> {
        self.touched
    }

    /// A command was sent (from our side). No field changes: only the staleness clock moves.
    pub fn touch(&mut self, now: Instant) {
        self.touched = Some(now);
    }

    fn changed(&mut self, src: ChangeSource, now: Instant) {
        self.st.rev += 1;
        self.st.last_change = Some(LastChange {
            source: src,
            at: now,
        });
    }

    fn remember(&mut self, t: &TrackInfo) {
        if !t.has_metadata() {
            return;
        }
        self.meta.retain(|m| m.uri != t.uri);
        self.meta.push_back(t.clone());
        while self.meta.len() > META_CACHE {
            self.meta.pop_front();
        }
    }

    fn known(&self, uri: &str) -> TrackInfo {
        self.meta
            .iter()
            .find(|m| m.uri == uri)
            .cloned()
            .unwrap_or_else(|| TrackInfo::placeholder(uri))
    }

    /// Make `uri` the current track. Returns true if the track changed.
    fn set_track(&mut self, uri: &str) -> bool {
        if self.st.track.as_ref().is_some_and(|t| t.uri == uri) {
            return false;
        }
        self.st.track = Some(self.known(uri));
        true
    }

    fn set_position(&mut self, ms: u64, now: Instant) -> bool {
        let moved = ms.abs_diff(self.st.position_at_time(now)) > 300;
        self.st.position_ms = ms;
        self.st.position_at = now;
        moved
    }

    fn mark_ours(&mut self) -> bool {
        if self.st.is_ours() {
            return false;
        }
        self.st.device = Some(self.our.info());
        true
    }

    /// Apply a player event. Returns true if the visible state changed.
    pub fn apply_event(&mut self, ev: StateEvent, now: Instant) -> bool {
        self.touched = Some(now);
        let mut changed = false;
        match ev {
            StateEvent::TrackMeta(t) => {
                self.remember(&t);
                match &self.st.track {
                    Some(cur) if cur.uri == t.uri && *cur != t => {
                        self.st.track = Some(t);
                        changed = true;
                    }
                    _ => {}
                }
            }
            StateEvent::Loading { uri, position_ms } => {
                changed |= self.set_track(&uri);
                changed |= self.mark_ours();
                changed |= self.set_position(position_ms, now);
            }
            StateEvent::Playing { uri, position_ms } => {
                changed |= self.set_track(&uri);
                changed |= self.mark_ours();
                if !self.st.is_playing {
                    self.st.is_playing = true;
                    changed = true;
                }
                changed |= self.set_position(position_ms, now);
            }
            StateEvent::Paused { uri, position_ms } => {
                changed |= self.set_track(&uri);
                changed |= self.mark_ours();
                if self.st.is_playing {
                    self.st.is_playing = false;
                    changed = true;
                }
                changed |= self.set_position(position_ms, now);
            }
            StateEvent::Seeked { uri, position_ms } => {
                changed |= self.set_track(&uri);
                changed |= self.set_position(position_ms, now);
            }
            StateEvent::Stopped => {
                if self.st.is_playing {
                    self.st.is_playing = false;
                    changed = true;
                }
            }
            StateEvent::Unavailable { .. } => {}
            StateEvent::Volume(v) => {
                if self.st.volume != Some(v) {
                    self.st.volume = Some(v);
                    changed = true;
                }
            }
            StateEvent::Shuffle(s) => {
                if self.st.shuffle != s {
                    self.st.shuffle = s;
                    changed = true;
                }
            }
            StateEvent::Repeat(r) => {
                if self.st.repeat != r {
                    self.st.repeat = r;
                    changed = true;
                }
            }
            StateEvent::Queue { context_uri, next } => {
                if !context_uri.is_empty()
                    && self.st.context.as_ref().map(|c| c.uri.as_str()) != Some(&context_uri)
                {
                    self.st.context = Some(ContextInfo {
                        uri: context_uri,
                        name: None,
                    });
                    changed = true;
                }
                let q: Vec<QueueItem> = next
                    .into_iter()
                    .map(|uri| {
                        // Keep names we already learned from an earlier poll.
                        match self.st.queue.iter().find(|q| q.uri == uri) {
                            Some(old) => old.clone(),
                            None => QueueItem {
                                uri,
                                name: None,
                                artists: Vec::new(),
                                art_url: None,
                            },
                        }
                    })
                    .collect();
                if self.st.queue != q {
                    self.st.queue = q;
                    changed = true;
                }
            }
        }
        if changed {
            self.changed(ChangeSource::Event, now);
        }
        changed
    }

    /// Apply a poll result. `started` is when the request was sent, `received` when the reply came.
    pub fn apply_poll(
        &mut self,
        snap: Snapshot,
        started: Instant,
        received: Instant,
    ) -> PollOutcome {
        if let Some(t) = self.touched {
            if started < t + SETTLE {
                return PollOutcome::Stale;
            }
        }
        let mut changed = false;
        let st = &mut self.st;

        // Track: the poll is newer than any touch, so it wins. Keep our richer metadata when it is
        // the same track.
        let new_uri = snap.track.as_ref().map(|t| t.uri.clone());
        let old_uri = st.track.as_ref().map(|t| t.uri.clone());
        let track_changed = new_uri != old_uri;
        if track_changed {
            st.track = snap.track.clone().map(|mut t| {
                if let Some(k) = self.meta.iter().find(|m| m.uri == t.uri) {
                    if t.art_url.is_none() {
                        t.art_url = k.art_url.clone();
                    }
                }
                t
            });
            changed = true;
        } else if let (Some(cur), Some(p)) = (st.track.as_mut(), snap.track.as_ref()) {
            if !cur.has_metadata() && p.has_metadata() {
                *cur = p.clone();
                changed = true;
            } else if cur.art_url.is_none() && p.art_url.is_some() {
                cur.art_url = p.art_url.clone();
                changed = true;
            }
        }
        if let Some(t) = st.track.clone() {
            self.remember(&t);
        }
        let st = &mut self.st;

        // Position: the reply describes the player at about the middle of the request.
        let mid = started + received.saturating_duration_since(started) / 2;
        let interpolated = st.position_at_time(mid);
        let drift = snap.position_ms.abs_diff(interpolated);
        let play_flag_changed = st.is_playing != snap.is_playing;
        st.is_playing = snap.is_playing;
        if track_changed || play_flag_changed || drift > DRIFT_TOLERANCE_MS {
            st.position_ms = snap.position_ms;
            st.position_at = mid;
            changed |= track_changed || play_flag_changed || drift > 300;
        }
        if st.shuffle != snap.shuffle {
            st.shuffle = snap.shuffle;
            changed = true;
        }
        if st.repeat != snap.repeat {
            st.repeat = snap.repeat;
            changed = true;
        }
        // Volume: librespot reports 0..65535, Spotify percent; one point of rounding is not a change.
        let vol_differs = match (st.volume, snap.volume) {
            (Some(a), Some(b)) => a.abs_diff(b) > 1,
            (None, None) => false,
            _ => true,
        };
        if vol_differs {
            st.volume = snap.volume;
            changed = true;
        }
        if st.device != snap.device {
            st.device = snap.device.clone();
            changed = true;
        }
        // Context: keep a name we already resolved for the same URI.
        let ctx = match (&snap.context, &st.context) {
            (Some(n), Some(o)) if n.uri == o.uri && n.name.is_none() => Some(o.clone()),
            (n, _) => n.clone(),
        };
        if st.context != ctx {
            st.context = ctx;
            changed = true;
        }
        if let Some(q) = snap.queue {
            if st.queue != q {
                st.queue = q;
                changed = true;
            }
        }
        if changed {
            self.changed(ChangeSource::Poll, received);
        }
        PollOutcome::Applied { changed }
    }
}

/// Something that can fetch a [`Snapshot`] of the world (the Web API; fakes in tests).
#[async_trait]
pub trait Poller: Send + Sync {
    async fn poll(&self) -> Result<Snapshot, PlayerError>;
}

struct Inner {
    model: StateModel,
    /// Polls requested at these instants (sorted, earliest first).
    scheduled: Vec<Instant>,
}

/// The shared state: a watch channel for consumers and the entry points for producers.
pub struct StateHub {
    tx: watch::Sender<PlaybackState>,
    inner: Mutex<Inner>,
    wake: Notify,
    our: OurDevice,
    /// Why the last poll failed (None while polls succeed). Consumers show it; nothing here acts on it.
    poll_error: watch::Sender<Option<Arc<PlayerError>>>,
    /// Nobody is looking (the phone UI is hidden): poll less often. Playback itself is unaffected.
    idle: AtomicBool,
}

impl StateHub {
    pub fn new(our: OurDevice) -> Arc<StateHub> {
        let model = StateModel::new(our.clone(), Instant::now());
        let (tx, _) = watch::channel(model.state().clone());
        Arc::new(StateHub {
            tx,
            inner: Mutex::new(Inner {
                model,
                scheduled: Vec::new(),
            }),
            wake: Notify::new(),
            our,
            poll_error: watch::channel(None).0,
            idle: AtomicBool::new(false),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn our_device(&self) -> &OurDevice {
        &self.our
    }

    pub fn subscribe(&self) -> watch::Receiver<PlaybackState> {
        self.tx.subscribe()
    }

    pub fn current(&self) -> PlaybackState {
        self.tx.borrow().clone()
    }

    /// The reason the latest poll failed, or `None` while polling works.
    pub fn poll_error(&self) -> watch::Receiver<Option<Arc<PlayerError>>> {
        self.poll_error.subscribe()
    }

    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.idle.load(Ordering::Relaxed)
    }

    /// Tell the reconciler whether anybody is looking. While idle it polls IDLE_FACTOR times less
    /// often; going active again asks for a poll right away.
    pub fn set_idle(&self, idle: bool) {
        if self.idle.swap(idle, Ordering::Relaxed) && !idle {
            self.request_poll();
        }
    }

    fn publish(&self, g: &Inner) {
        let st = g.model.state().clone();
        self.tx.send_replace(st);
    }

    /// A player event happened.
    pub fn event(&self, ev: StateEvent) {
        let now = Instant::now();
        let mut g = self.lock();
        let changed = g.model.apply_event(ev, now);
        if changed {
            self.publish(&g);
        }
        g.scheduled.push(now + EVENT_POLL);
        drop(g);
        self.wake.notify_one();
    }

    /// We sent a command: the world is about to change; reconcile soon (three times, the Web API lags).
    pub fn command_sent(&self) {
        let now = Instant::now();
        let mut g = self.lock();
        g.model.touch(now);
        g.scheduled.extend(COMMAND_POLLS.iter().map(|d| now + *d));
        drop(g);
        self.wake.notify_one();
    }

    /// Ask for one reconcile poll as soon as sensible.
    pub fn request_poll(&self) {
        self.lock().scheduled.push(Instant::now());
        self.wake.notify_one();
    }

    /// Apply a poll result (public for tests and for the reconciler).
    pub fn apply_poll(&self, snap: Snapshot, started: Instant, received: Instant) -> PollOutcome {
        let mut g = self.lock();
        let out = g.model.apply_poll(snap, started, received);
        if matches!(out, PollOutcome::Applied { changed: true }) {
            self.publish(&g);
        }
        out
    }

    /// The regular interval for the current conditions: slower while idle, and doubling for every
    /// consecutive failure (a dead network or an expired login must not be hammered).
    fn scaled(&self, interval: Duration, failures: u32) -> Duration {
        let mut f = if self.idle.load(Ordering::Relaxed) {
            IDLE_FACTOR
        } else {
            1
        };
        if failures > 0 {
            f = f.saturating_mul((1u32 << failures.min(4)).min(MAX_BACKOFF_FACTOR));
        }
        interval.saturating_mul(f)
    }

    /// Publish a failure only when it is a different one (or gone): watchers are woken for changes.
    pub(crate) fn set_poll_error(&self, e: Option<Arc<PlayerError>>) {
        self.poll_error.send_if_modified(|cur| {
            let same = match (&*cur, &e) {
                (None, None) => true,
                (Some(a), Some(b)) => a.to_string() == b.to_string(),
                _ => false,
            };
            if !same {
                *cur = e;
            }
            !same
        });
    }

    /// Poll every `interval`, plus the extra polls requested by events and commands, until `stop`
    /// turns true. A poll that came back stale is simply asked again.
    pub async fn run_reconciler(
        self: Arc<Self>,
        poller: Arc<dyn Poller>,
        interval: Duration,
        mut stop: watch::Receiver<bool>,
    ) {
        let mut next_regular = Instant::now();
        let mut last_error_log: Option<Instant> = None;
        let mut failures: u32 = 0;
        loop {
            let (due, touched) = {
                let g = self.lock();
                (g.scheduled.iter().min().copied(), g.model.touched_at())
            };
            let mut wake_at = next_regular;
            if let Some(d) = due {
                // Never start a poll that would be discarded as stale.
                let earliest = touched.map_or(d, |t| d.max(t + SETTLE));
                wake_at = wake_at.min(earliest);
            }
            tokio::select! {
                _ = tokio::time::sleep_until(wake_at) => {}
                _ = self.wake.notified() => { continue; }
                r = stop.changed() => {
                    if r.is_err() || *stop.borrow() { return; }
                    continue;
                }
            }
            let now = Instant::now();
            {
                let mut g = self.lock();
                g.scheduled.retain(|t| *t > now);
            }
            let started = Instant::now();
            let res = poller.poll().await;
            let received = Instant::now();
            match res {
                Ok(snap) => {
                    failures = 0;
                    next_regular = received + self.scaled(interval, 0);
                    self.set_poll_error(None);
                    if self.apply_poll(snap, started, received) == PollOutcome::Stale {
                        // Try again once the touch has settled.
                        let mut g = self.lock();
                        g.scheduled.push(received + SETTLE);
                    }
                }
                Err(e) => {
                    failures = failures.saturating_add(1);
                    next_regular = received + self.scaled(interval, failures);
                    // At most one line per minute: a dead network must not flood the console.
                    if last_error_log
                        .is_none_or(|t| received.duration_since(t) > Duration::from_secs(60))
                    {
                        log::warn!("state poll failed: {e}");
                        last_error_log = Some(received);
                    }
                    self.set_poll_error(Some(Arc::new(e)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
