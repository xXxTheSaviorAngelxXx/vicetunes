//! `ConnectPlayer`: drives whichever Spotify Connect device is active, through the Web API.
//!
//! This is the fallback when librespot cannot run, and the way one-shot CLI commands reach a
//! running `vicetunes connect`. It has no events: the state follows from the Web API poll
//! (`StateHub::run_reconciler`) that every command asks for.

use super::uri::{queueable, resolve_play, resolve_tracks, PlayTarget};
use super::{BackendKind, HandOver, Player, PlayerError};
use crate::api::{Api, ApiError, Device, PlayOffset, PlayRequest, RepeatMode};
use crate::state::{OurDevice, Poller, Snapshot, StateHub};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::time::Instant;

pub struct ConnectPlayer {
    api: Arc<Api>,
    hub: Arc<StateHub>,
}

/// Which device to wake when nothing is active, or to hand playback to when librespot gives up:
/// prefer a computer (the official desktop app), never a restricted device or ourselves.
fn pick_device<'a>(devices: &'a [Device], our: &OurDevice) -> Option<&'a Device> {
    let usable = |d: &&Device| d.id.is_some() && !d.is_restricted && !our.matches(d);
    devices
        .iter()
        .filter(usable)
        .find(|d| d.kind.eq_ignore_ascii_case("computer"))
        .or_else(|| devices.iter().find(usable))
}

fn pick_wake_target(devices: &[Device], our: &OurDevice) -> Option<String> {
    pick_device(devices, our).and_then(|d| d.id.clone())
}

pub(crate) fn play_request(target: &PlayTarget) -> PlayRequest {
    match target {
        PlayTarget::Context { uri, start_at } => PlayRequest {
            context_uri: Some(uri.clone()),
            offset: start_at.clone().map(PlayOffset::Uri),
            ..PlayRequest::default()
        },
        PlayTarget::Tracks(uris) => PlayRequest {
            uris: Some(uris.clone()),
            ..PlayRequest::default()
        },
    }
}

/// `PUT /me/player` to the ViceTunes device, looked up by id or name in the device list.
pub(crate) async fn transfer_to_us(api: &Api, our: &OurDevice) -> Result<(), PlayerError> {
    let devices = api.devices().await?;
    let ours = devices.iter().find(|d| our.matches(d) && d.id.is_some());
    match ours.and_then(|d| d.id.as_deref()) {
        Some(id) => Ok(api.transfer_playback(id, true).await?),
        None => Err(PlayerError::NoDevice(format!(
            "the device \"{}\" is not online in your Spotify account (is `vicetunes connect` running and logged in to librespot?)",
            our.name
        ))),
    }
}

impl ConnectPlayer {
    pub fn new(api: Arc<Api>, hub: Arc<StateHub>) -> ConnectPlayer {
        ConnectPlayer { api, hub }
    }

    /// Run a command on the active device; if there is none, wake another device and retry once.
    async fn with_wake<F, Fut>(&self, f: F) -> Result<(), PlayerError>
    where
        F: Fn(Option<String>) -> Fut,
        Fut: std::future::Future<Output = Result<(), ApiError>>,
    {
        let r = match f(None).await {
            Err(ApiError::NoActiveDevice) => {
                let devices = self.api.devices().await?;
                match pick_wake_target(&devices, self.hub.our_device()) {
                    Some(id) => f(Some(id)).await.map_err(PlayerError::from),
                    None => Err(PlayerError::NoDevice(
                        "no Spotify device is online: start the Spotify app (or `vicetunes connect`) first"
                            .into(),
                    )),
                }
            }
            other => other.map_err(PlayerError::from),
        };
        self.hub.command_sent();
        r
    }

    async fn plain<Fut>(&self, f: Fut) -> Result<(), PlayerError>
    where
        Fut: std::future::Future<Output = Result<(), ApiError>>,
    {
        let r = f.await.map_err(|e| match e {
            ApiError::NoActiveDevice => PlayerError::NoDevice(
                "no active Spotify device: play something in the Spotify app, or use `vicetunes transfer-here`"
                    .into(),
            ),
            e => PlayerError::Api(e),
        });
        self.hub.command_sent();
        r
    }
}

#[async_trait]
impl Player for ConnectPlayer {
    fn kind(&self) -> BackendKind {
        BackendKind::Connect
    }

    async fn play(&self, uri: &str, ctx: Option<&str>) -> Result<(), PlayerError> {
        let req = play_request(&resolve_play(uri, ctx)?);
        self.with_wake(|dev| {
            let req = req.clone();
            let api = self.api.clone();
            async move { api.play(&req, dev.as_deref()).await }
        })
        .await
    }

    async fn play_tracks(&self, uris: &[String]) -> Result<(), PlayerError> {
        let req = play_request(&resolve_tracks(uris)?);
        self.with_wake(|dev| {
            let req = req.clone();
            let api = self.api.clone();
            async move { api.play(&req, dev.as_deref()).await }
        })
        .await
    }

    async fn pause(&self) -> Result<(), PlayerError> {
        self.plain(self.api.pause(None)).await
    }

    async fn resume(&self) -> Result<(), PlayerError> {
        self.with_wake(|dev| {
            let api = self.api.clone();
            async move { api.resume(dev.as_deref()).await }
        })
        .await
    }

    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError> {
        self.plain(self.api.seek(position_ms, None)).await
    }

    async fn next(&self) -> Result<(), PlayerError> {
        self.plain(self.api.next(None)).await
    }

    async fn prev(&self) -> Result<(), PlayerError> {
        self.plain(self.api.previous(None)).await
    }

    async fn volume(&self, percent: u8) -> Result<(), PlayerError> {
        self.plain(self.api.set_volume(percent, None)).await
    }

    async fn shuffle(&self, on: bool) -> Result<(), PlayerError> {
        self.plain(self.api.set_shuffle(on, None)).await
    }

    async fn repeat(&self, mode: RepeatMode) -> Result<(), PlayerError> {
        self.plain(self.api.set_repeat(mode, None)).await
    }

    async fn add_to_queue(&self, uri: &str) -> Result<(), PlayerError> {
        let uri = queueable(uri)?;
        self.plain(self.api.add_to_queue(&uri, None)).await
    }

    async fn transfer_here(&self) -> Result<(), PlayerError> {
        let r = transfer_to_us(&self.api, self.hub.our_device()).await;
        self.hub.command_sent();
        r
    }

    async fn hand_over(&self) -> Result<HandOver, PlayerError> {
        let devices = self.api.devices().await?;
        let r = match pick_device(&devices, self.hub.our_device()) {
            Some(d) => {
                let id = d.id.clone().unwrap_or_default();
                self.api.transfer_playback(&id, true).await?;
                HandOver::Transferred(d.name.clone())
            }
            None => HandOver::NoDevice,
        };
        self.hub.command_sent();
        Ok(r)
    }
}

/// Web API poller: `GET /me/player`, the queue when the track changed (or every 30 s), and the
/// name of the current context (looked up once per context).
pub struct ApiPoller {
    api: Arc<Api>,
    our: OurDevice,
    memo: Mutex<Memo>,
}

#[derive(Default)]
struct Memo {
    queue_for: Option<(String, Option<Instant>)>,
    context_names: HashMap<String, Option<String>>,
}

const QUEUE_REFRESH: std::time::Duration = std::time::Duration::from_secs(30);

impl ApiPoller {
    pub fn new(api: Arc<Api>, our: OurDevice) -> ApiPoller {
        ApiPoller {
            api,
            our,
            memo: Mutex::new(Memo::default()),
        }
    }

    fn memo(&self) -> std::sync::MutexGuard<'_, Memo> {
        self.memo.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl Poller for ApiPoller {
    async fn poll(&self) -> Result<Snapshot, PlayerError> {
        let p = self.api.player_state().await?;
        let mut snap = Snapshot::from_api(p.as_ref(), &self.our);

        // Queue: only while something is loaded, and not on every poll.
        if let Some(t) = &snap.track {
            let need = {
                let m = self.memo();
                match &m.queue_for {
                    Some((uri, at)) if *uri == t.uri => {
                        at.is_none_or(|a| a.elapsed() > QUEUE_REFRESH)
                    }
                    _ => true,
                }
            };
            if need {
                match self.api.queue().await {
                    Ok(q) => {
                        snap.queue = Some(crate::state::queue_from_api(&q));
                        self.memo().queue_for = Some((t.uri.clone(), Some(Instant::now())));
                    }
                    // The queue is a bonus; a failure here must not hide the playback state.
                    Err(e) => log::debug!("queue fetch failed: {e}"),
                }
            }
        }

        // Context name, once per context URI.
        if let Some(c) = snap.context.as_mut() {
            let cached = self.memo().context_names.get(&c.uri).cloned();
            c.name = match cached {
                Some(n) => n,
                None => {
                    let n = self.api.context_name(&c.uri).await.unwrap_or_else(|e| {
                        log::debug!("context name lookup failed: {e}");
                        None
                    });
                    self.memo().context_names.insert(c.uri.clone(), n.clone());
                    n
                }
            };
        }
        Ok(snap)
    }
}

#[cfg(test)]
mod tests;
