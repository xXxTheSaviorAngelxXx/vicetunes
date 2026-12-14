//! Backend selection: which [`Player`] is live, switching on failure, retrying librespot.
//!
//! * `connect`: only [`ConnectPlayer`](super::connect::ConnectPlayer).
//! * `librespot`: only librespot. While it is down, commands fail with "not available" and it is
//!   retried with backoff.
//! * `auto` (default): librespot first; if its login or session fails (incl. HTTP 503 from login5,
//!   issue librespot#1771, or a non-Premium account) commands go to `ConnectPlayer`, the reason is
//!   recorded in [`BackendStatus`], and librespot is retried later with exponential backoff.
//!   Playback is never moved back on its own: only the command target changes.
//!
//! [`Selector`] is the pure decision logic (unit-tested with explicit times); [`Supervisor`] runs
//! it against a [`LibrespotFactory`] (the real one, or a fake in tests).

// Only the librespot player produces events and failure kinds: a build without it leaves them unused.
#![cfg_attr(not(feature = "librespot-backend"), allow(dead_code))]

use super::{BackendKind, HandOver, Player, PlayerError};
use crate::api::RepeatMode;
use crate::config::PlayerBackend;
use crate::state::StateHub;
use async_trait::async_trait;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

/// Why librespot could not start (decides how soon we try again).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    /// No stored librespot login: run `vicetunes librespot-login`.
    NoCredentials,
    /// Spotify rejected the stored login.
    Rejected,
    /// The account is not Premium.
    NotPremium,
    /// Spotify answered 5xx (e.g. login5 503, librespot#1771) or the service is unavailable.
    ServiceUnavailable,
    /// Spotify refused the audio key of a track (librespot#1649): this account cannot stream
    /// through librespot. Playback was stopped, not skipped.
    KeyRefused,
    /// Several tracks in a row failed to load; playback was stopped instead of skipping on.
    LoadFailures,
    /// Network or audio device problem, session dropped.
    Network,
    Other,
}

impl FailKind {
    fn base_delay(self) -> Duration {
        match self {
            FailKind::NoCredentials => Duration::from_secs(60),
            FailKind::Rejected => Duration::from_secs(120),
            FailKind::NotPremium => Duration::from_secs(600),
            FailKind::ServiceUnavailable => Duration::from_secs(30),
            FailKind::KeyRefused => Duration::from_secs(900),
            FailKind::LoadFailures => Duration::from_secs(300),
            FailKind::Network => Duration::from_secs(10),
            FailKind::Other => Duration::from_secs(30),
        }
    }
    fn max_delay(self) -> Duration {
        match self {
            FailKind::NotPremium => Duration::from_secs(3600),
            FailKind::KeyRefused => Duration::from_secs(7200),
            FailKind::LoadFailures => Duration::from_secs(3600),
            FailKind::NoCredentials => Duration::from_secs(300),
            _ => Duration::from_secs(900),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            FailKind::NoCredentials => "no librespot login",
            FailKind::Rejected => "login rejected",
            FailKind::NotPremium => "not Premium",
            FailKind::ServiceUnavailable => "Spotify service unavailable",
            FailKind::KeyRefused => "Spotify refused the audio key",
            FailKind::LoadFailures => "tracks keep failing to load",
            FailKind::Network => "network or audio error",
            FailKind::Other => "error",
        }
    }

    /// The session itself was fine but playing through it is not: playback has been stopped and
    /// should be handed to another device.
    pub fn is_degraded(self) -> bool {
        matches!(self, FailKind::KeyRefused | FailKind::LoadFailures)
    }
}

#[derive(Debug, Clone)]
pub struct StartError {
    pub kind: FailKind,
    pub message: String,
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)
    }
}

/// Delay before retry number `attempt` (1-based): base, doubling, capped.
pub fn backoff(kind: FailKind, attempt: u32) -> Duration {
    let exp = attempt.saturating_sub(1).min(16);
    kind.base_delay()
        .saturating_mul(1u32 << exp)
        .min(kind.max_delay())
}

/// Published for the UI and CLI: what is live and why.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendStatus {
    pub mode: PlayerBackend,
    /// `None` while librespot-only mode has no running player yet.
    pub active: Option<BackendKind>,
    /// Why librespot is not the active backend (None when it is, or when not wanted).
    pub fallback_reason: Option<String>,
    /// The kind of that failure, for the UI to word it (None while librespot is up).
    pub fail_kind: Option<FailKind>,
    pub attempts: u32,
    pub retry_at: Option<Instant>,
    /// Librespot is up but cannot play (e.g. the audio key was refused): playback was stopped.
    pub degraded: bool,
    /// What was done about it ("playback moved to X", "no other device online: paused").
    pub note: Option<String>,
    /// After a degraded stop: the device playback was handed to, if any.
    pub moved_to: Option<String>,
}

impl BackendStatus {
    pub fn describe(&self, now: Instant) -> String {
        let active = self.active.map_or("none", BackendKind::as_str);
        if self.degraded {
            let why = self.fallback_reason.as_deref().unwrap_or("unknown");
            let note = self.note.as_deref().unwrap_or("playback stopped");
            let retry = self.retry_at.map_or(String::new(), |at| {
                format!(
                    "; librespot retried in {}s",
                    at.saturating_duration_since(now).as_secs()
                )
            });
            return format!(
                "DEGRADED: librespot cannot play ({why}). {note}. backend {active} (mode {:?}){retry}",
                self.mode
            );
        }
        match (&self.fallback_reason, self.retry_at) {
            (Some(why), Some(at)) => format!(
                "backend {active} (mode {:?}); librespot unavailable: {why}; retry in {}s (attempt {})",
                self.mode,
                at.saturating_duration_since(now).as_secs(),
                self.attempts + 1
            ),
            (Some(why), None) => {
                format!("backend {active} (mode {:?}); librespot unavailable: {why}", self.mode)
            }
            _ => format!("backend {active} (mode {:?})", self.mode),
        }
    }
}

/// Pure decision logic.
#[derive(Debug, Clone)]
pub struct Selector {
    mode: PlayerBackend,
    active: Option<BackendKind>,
    attempts: u32,
    retry_at: Option<Instant>,
    reason: Option<String>,
    fail_kind: Option<FailKind>,
    degraded: bool,
    note: Option<String>,
    moved_to: Option<String>,
}

impl Selector {
    pub fn new(mode: PlayerBackend) -> Selector {
        Selector {
            mode,
            active: match mode {
                PlayerBackend::Connect | PlayerBackend::Auto => Some(BackendKind::Connect),
                PlayerBackend::Librespot => None,
            },
            attempts: 0,
            retry_at: None,
            reason: None,
            fail_kind: None,
            degraded: false,
            note: None,
            moved_to: None,
        }
    }

    pub fn wants_librespot(&self) -> bool {
        self.mode != PlayerBackend::Connect
    }

    /// Time to (re)start librespot?
    pub fn should_start(&self, now: Instant) -> bool {
        self.wants_librespot()
            && self.active != Some(BackendKind::Librespot)
            && self.retry_at.is_none_or(|t| t <= now)
    }

    /// When the supervisor should look again (None = nothing scheduled).
    pub fn next_wake(&self) -> Option<Instant> {
        if self.active == Some(BackendKind::Librespot) || !self.wants_librespot() {
            None
        } else {
            self.retry_at
        }
    }

    pub fn started(&mut self) {
        self.active = Some(BackendKind::Librespot);
        self.attempts = 0;
        self.retry_at = None;
        self.reason = None;
        self.fail_kind = None;
        self.degraded = false;
        self.note = None;
        self.moved_to = None;
    }

    /// Record what was done after a degraded failure (shown by `status()`).
    pub fn set_note(&mut self, note: String, moved_to: Option<String>) {
        self.note = Some(note);
        self.moved_to = moved_to;
    }

    /// Librespot failed to start, or its session ended. Returns the retry delay.
    pub fn failed(&mut self, err: &StartError, now: Instant) -> Duration {
        self.attempts += 1;
        let d = backoff(err.kind, self.attempts);
        self.retry_at = Some(now + d);
        self.reason = Some(err.to_string());
        self.fail_kind = Some(err.kind);
        self.degraded = err.kind.is_degraded();
        self.note = None;
        self.moved_to = None;
        self.active = match self.mode {
            PlayerBackend::Librespot => None,
            _ => Some(BackendKind::Connect),
        };
        d
    }

    pub fn status(&self) -> BackendStatus {
        BackendStatus {
            mode: self.mode,
            active: self.active,
            fallback_reason: self.reason.clone(),
            fail_kind: self.fail_kind,
            attempts: self.attempts,
            retry_at: self.retry_at,
            degraded: self.degraded,
            note: self.note.clone(),
            moved_to: self.moved_to.clone(),
        }
    }
}

/// A running librespot: the player plus a signal that fires (with a reason) when it ended.
pub struct RunningBackend {
    pub player: Arc<dyn Player>,
    pub exited: oneshot::Receiver<StartError>,
}

#[async_trait]
pub trait LibrespotFactory: Send + Sync {
    /// Log in, register the device and start playing events into `hub`. `stop` turns true on
    /// shutdown. Must return when the session is up (or failed), not when it ends.
    async fn start(
        &self,
        hub: Arc<StateHub>,
        stop: watch::Receiver<bool>,
    ) -> Result<RunningBackend, StartError>;
}

/// The `Player` everything else holds: forwards to whichever backend is live.
pub struct HubPlayer {
    current: RwLock<Option<Arc<dyn Player>>>,
    mode: PlayerBackend,
}

impl HubPlayer {
    fn new(mode: PlayerBackend) -> Arc<HubPlayer> {
        Arc::new(HubPlayer {
            current: RwLock::new(None),
            mode,
        })
    }

    fn set(&self, p: Option<Arc<dyn Player>>) {
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = p;
    }

    fn get(&self) -> Result<Arc<dyn Player>, PlayerError> {
        self.current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| PlayerError::Unavailable {
                backend: "librespot",
                reason: format!(
                    "not running yet or failed to start (mode {:?}); see the log or `vicetunes connect`",
                    self.mode
                ),
            })
    }
}

macro_rules! forward {
    ($self:ident . $m:ident ( $($a:expr),* )) => {
        $self.get()?.$m($($a),*).await
    };
}

#[async_trait]
impl Player for HubPlayer {
    fn kind(&self) -> BackendKind {
        self.get().map_or(BackendKind::Connect, |p| p.kind())
    }
    async fn play(&self, uri: &str, ctx: Option<&str>) -> Result<(), PlayerError> {
        forward!(self.play(uri, ctx))
    }
    async fn play_tracks(&self, uris: &[String]) -> Result<(), PlayerError> {
        forward!(self.play_tracks(uris))
    }
    async fn pause(&self) -> Result<(), PlayerError> {
        forward!(self.pause())
    }
    async fn resume(&self) -> Result<(), PlayerError> {
        forward!(self.resume())
    }
    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError> {
        forward!(self.seek(position_ms))
    }
    async fn next(&self) -> Result<(), PlayerError> {
        forward!(self.next())
    }
    async fn prev(&self) -> Result<(), PlayerError> {
        forward!(self.prev())
    }
    async fn volume(&self, percent: u8) -> Result<(), PlayerError> {
        forward!(self.volume(percent))
    }
    async fn shuffle(&self, on: bool) -> Result<(), PlayerError> {
        forward!(self.shuffle(on))
    }
    async fn repeat(&self, mode: RepeatMode) -> Result<(), PlayerError> {
        forward!(self.repeat(mode))
    }
    async fn add_to_queue(&self, uri: &str) -> Result<(), PlayerError> {
        forward!(self.add_to_queue(uri))
    }
    async fn transfer_here(&self) -> Result<(), PlayerError> {
        forward!(self.transfer_here())
    }
}

pub struct Supervisor {
    selector: Selector,
    factory: Arc<dyn LibrespotFactory>,
    fallback: Arc<dyn Player>,
    hub: Arc<StateHub>,
    player: Arc<HubPlayer>,
    status: watch::Sender<BackendStatus>,
}

/// Handles returned by [`Supervisor::spawn`].
pub struct SupervisorHandle {
    pub player: Arc<HubPlayer>,
    pub status: watch::Receiver<BackendStatus>,
    pub task: tokio::task::JoinHandle<()>,
}

impl Supervisor {
    /// Start supervising. `fallback` is the `ConnectPlayer` (or a fake).
    pub fn spawn(
        mode: PlayerBackend,
        factory: Arc<dyn LibrespotFactory>,
        fallback: Arc<dyn Player>,
        hub: Arc<StateHub>,
        stop: watch::Receiver<bool>,
    ) -> SupervisorHandle {
        let selector = Selector::new(mode);
        let player = HubPlayer::new(mode);
        if selector.status().active == Some(BackendKind::Connect) {
            player.set(Some(fallback.clone()));
        }
        let (status, status_rx) = watch::channel(selector.status());
        let sup = Supervisor {
            selector,
            factory,
            fallback,
            hub,
            player: player.clone(),
            status,
        };
        let task = tokio::spawn(sup.run(stop));
        SupervisorHandle {
            player,
            status: status_rx,
            task,
        }
    }

    fn publish(&self) {
        self.status.send_replace(self.selector.status());
    }

    fn use_fallback(&self) {
        match self.selector.status().active {
            Some(BackendKind::Connect) => self.player.set(Some(self.fallback.clone())),
            _ => self.player.set(None),
        }
    }

    async fn run(mut self, mut stop: watch::Receiver<bool>) {
        loop {
            if *stop.borrow() {
                return;
            }
            let now = Instant::now();
            if !self.selector.should_start(now) {
                match self.selector.next_wake() {
                    Some(at) => tokio::select! {
                        _ = tokio::time::sleep_until(at) => {}
                        _ = stop.changed() => {}
                    },
                    None => {
                        // Nothing to do (connect-only mode).
                        let _ = stop.changed().await;
                    }
                }
                continue;
            }
            log::info!("starting the librespot player");
            let started = tokio::select! {
                r = self.factory.start(self.hub.clone(), stop.clone()) => r,
                _ = stop.changed() => return,
            };
            match started {
                Ok(RunningBackend { player, exited }) => {
                    self.selector.started();
                    self.player.set(Some(player));
                    self.publish();
                    log::info!("librespot player is up; this PC is a Spotify Connect device");
                    let ended = tokio::select! {
                        e = exited => e.unwrap_or(StartError {
                            kind: FailKind::Other,
                            message: "the librespot task vanished".into(),
                        }),
                        _ = stop.changed() => return,
                    };
                    self.fail(ended, Instant::now()).await;
                }
                Err(e) => self.fail(e, Instant::now()).await,
            }
        }
    }

    async fn fail(&mut self, e: StartError, now: Instant) {
        let delay = self.selector.failed(&e, now);
        self.use_fallback();
        self.publish();
        if e.kind.is_degraded() {
            self.degraded(&e, delay).await;
            return;
        }
        let using = if self.selector.status().active == Some(BackendKind::Connect) {
            "falling back to the Connect player (drives the active Spotify device)"
        } else {
            "no player available until it recovers"
        };
        log::warn!(
            "librespot unavailable ({e}); {using}; retrying in {}s",
            delay.as_secs()
        );
    }

    /// librespot stopped playback on purpose (refused audio key, repeated load failures). Its
    /// session is already shut down, so nothing is skipping through the queue. In `auto` mode
    /// the fallback moves playback to another device (the official app, if online).
    async fn degraded(&mut self, e: &StartError, delay: Duration) {
        let mut moved_to = None;
        let note = if self.selector.status().active == Some(BackendKind::Connect) {
            match tokio::time::timeout(HANDOVER_TIMEOUT, self.fallback.hand_over()).await {
                Ok(Ok(HandOver::Transferred(name))) => {
                    let n = format!("playback paused here and moved to \"{name}\"");
                    moved_to = Some(name);
                    n
                }
                Ok(Ok(HandOver::NoDevice)) => {
                    "playback paused; no other Spotify device is online to take over".to_string()
                }
                Ok(Err(err)) => format!("playback paused; handing over failed: {err}"),
                Err(_) => "playback paused; handing over timed out".to_string(),
            }
        } else {
            "playback paused (librespot-only mode: no fallback)".to_string()
        };
        log::error!(
            "librespot degraded: {}. {note}. Retrying librespot in {}s",
            e.kind.as_str(),
            delay.as_secs()
        );
        self.selector.set_note(note, moved_to);
        self.publish();
    }
}

/// How long the fallback gets to move playback to another device.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(15);

#[cfg(test)]
mod tests;
