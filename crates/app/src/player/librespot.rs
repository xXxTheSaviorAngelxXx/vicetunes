//! `LibrespotPlayer`: librespot in-process. Registers the PC as the Spotify Connect device
//! "ViceTunes (GTA VI)" (spirc, announced through Spotify's cloud: no mDNS unless `discovery` is
//! on), plays through the rodio backend and turns librespot's player events into `StateEvent`s.
//!
//! Login: see [`super::login`]. The Web API token from our own Client ID cannot log librespot in
//! (Spotify closed that path in Aug 2026, librespot#1737), so librespot keeps its own stored
//! login, created once by `vicetunes librespot-login` and encrypted with DPAPI.

use super::connect::{transfer_to_us, ConnectPlayer};
use super::guard::{self, LoadGuard, Trip};
use super::login::LoginStore;
use super::supervisor::{FailKind, LibrespotFactory, RunningBackend, StartError};
use super::uri::{queueable, resolve_play, resolve_tracks, PlayTarget};
use super::{BackendKind, Player, PlayerError};
use crate::api::{Api, RepeatMode};
use crate::config::PlayerSection;
use crate::state::{OurDevice, StateEvent, StateHub, TrackInfo};
use async_trait::async_trait;
use librespot::connect::{
    ConnectConfig, LoadContextOptions, LoadRequest, LoadRequestOptions, PlayingTrack, Spirc,
};
use librespot::core::{
    authentication::Credentials, cache::Cache, config::DeviceType, config::SessionConfig,
    error::ErrorKind, session::Session, spotify_uri::SpotifyUri, Error as LsError,
};
use librespot::metadata::audio::{AudioItem, UniqueFields};
use librespot::playback::{
    audio_backend::{self, Sink, SinkError, SinkResult},
    config::{AudioFormat, PlayerConfig},
    convert::Converter,
    decoder::AudioPacket,
    mixer::{self, MixerConfig},
    player::{Player as LsPlayer, PlayerEvent},
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

pub fn percent_to_u16(p: u8) -> u16 {
    (u32::from(p.min(100)) * 65535 / 100) as u16
}

pub fn u16_to_percent(v: u16) -> u8 {
    ((u32::from(v) * 100 + 32767) / 65535) as u8
}

/// Choose the smallest image that is at least the Now Playing cover size, else the largest.
fn art_url(item: &AudioItem) -> Option<String> {
    let mut covers: Vec<_> = item.covers.iter().collect();
    covers.sort_by_key(|c| c.width);
    covers
        .iter()
        .find(|c| c.width >= crate::state::NOW_PLAYING_ART_PX as i32)
        .or(covers.last())
        .map(|c| c.url.clone())
}

pub fn track_from_audio_item(item: &AudioItem) -> TrackInfo {
    let (artists, album) = match &item.unique_fields {
        UniqueFields::Track { artists, album, .. } => (
            artists.0.iter().map(|a| a.name.clone()).collect(),
            album.clone(),
        ),
        UniqueFields::Local { artists, album, .. } => (
            artists.iter().cloned().collect(),
            album.clone().unwrap_or_default(),
        ),
        UniqueFields::Episode { show_name, .. } => (vec![show_name.clone()], show_name.clone()),
    };
    TrackInfo {
        id: Some(item.track_id.to_id()),
        uri: item.uri.clone(),
        name: item.name.clone(),
        artists,
        album,
        art_url: art_url(item),
        duration_ms: u64::from(item.duration_ms),
    }
}

/// Map a librespot player event to a state event (None = irrelevant for the state).
pub fn map_event(ev: &PlayerEvent) -> Option<StateEvent> {
    Some(match ev {
        PlayerEvent::Loading {
            track_id,
            position_ms,
            ..
        } => StateEvent::Loading {
            uri: track_id.to_uri(),
            position_ms: u64::from(*position_ms),
        },
        PlayerEvent::TrackChanged { audio_item } => {
            StateEvent::TrackMeta(track_from_audio_item(audio_item))
        }
        PlayerEvent::Playing {
            track_id,
            position_ms,
            ..
        } => StateEvent::Playing {
            uri: track_id.to_uri(),
            position_ms: u64::from(*position_ms),
        },
        PlayerEvent::Paused {
            track_id,
            position_ms,
            ..
        } => StateEvent::Paused {
            uri: track_id.to_uri(),
            position_ms: u64::from(*position_ms),
        },
        PlayerEvent::Seeked {
            track_id,
            position_ms,
            ..
        }
        | PlayerEvent::PositionCorrection {
            track_id,
            position_ms,
            ..
        } => StateEvent::Seeked {
            uri: track_id.to_uri(),
            position_ms: u64::from(*position_ms),
        },
        PlayerEvent::Stopped { .. } => StateEvent::Stopped,
        PlayerEvent::Unavailable { track_id, .. } => StateEvent::Unavailable {
            uri: track_id.to_uri(),
        },
        PlayerEvent::VolumeChanged { volume } => StateEvent::Volume(u16_to_percent(*volume)),
        PlayerEvent::ShuffleChanged { shuffle } => StateEvent::Shuffle(*shuffle),
        PlayerEvent::RepeatChanged { context, track } => StateEvent::Repeat(if *track {
            RepeatMode::Track
        } else if *context {
            RepeatMode::Context
        } else {
            RepeatMode::Off
        }),
        PlayerEvent::SetQueue {
            context_uri,
            next_tracks,
            ..
        } => StateEvent::Queue {
            context_uri: context_uri.clone(),
            next: next_tracks.iter().map(|t| t.uri.clone()).collect(),
        },
        _ => return None,
    })
}

/// Sort a librespot error into something the supervisor can schedule retries for.
pub fn classify(kind: ErrorKind, text: &str) -> StartError {
    let t = text.to_ascii_lowercase();
    let fk = if t.contains("premium") {
        FailKind::NotPremium
    } else if kind == ErrorKind::Unavailable
        || t.contains("503")
        || t.contains("service unavailable")
    {
        FailKind::ServiceUnavailable
    } else if matches!(
        kind,
        ErrorKind::Unauthenticated | ErrorKind::PermissionDenied
    ) || t.contains("bad credentials")
        || t.contains("badcredentials")
        || t.contains("invalid_credentials")
        || t.contains("invalid credentials")
    {
        FailKind::Rejected
    } else if kind == ErrorKind::DeadlineExceeded
        || t.contains("connection")
        || t.contains("timed out")
        || t.contains("dns")
        || t.contains("network")
    {
        FailKind::Network
    } else {
        FailKind::Other
    };
    StartError {
        kind: fk,
        message: text.to_string(),
    }
}

fn classify_err(e: &LsError) -> StartError {
    classify(e.kind, &e.to_string())
}

/// Used when no audio output could be opened: playback errors out instead of killing the process.
struct NoSink(String);

impl Sink for NoSink {
    fn start(&mut self) -> SinkResult<()> {
        Err(SinkError::ConnectionRefused(self.0.clone()))
    }
    fn write(&mut self, _: AudioPacket, _: &mut Converter) -> SinkResult<()> {
        Err(SinkError::NotConnected(self.0.clone()))
    }
}

fn open_sink(device: Option<String>) -> Box<dyn Sink> {
    let Some(build) = audio_backend::find(Some("rodio".to_string())) else {
        return Box::new(NoSink("the rodio audio backend is not compiled in".into()));
    };
    // The rodio backend panics when there is no usable output device; keep that out of the player thread.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        build(device, AudioFormat::default())
    })) {
        Ok(s) => s,
        Err(_) => {
            log::error!("no usable audio output device: playback will fail until ViceTunes is restarted with one (set [player] audio_device in config.toml)");
            Box::new(NoSink("no usable audio output device".into()))
        }
    }
}

pub struct LibrespotPlayer {
    spirc: Arc<Spirc>,
    api: Arc<Api>,
    hub: Arc<StateHub>,
    /// Controls whatever other device has playback (the phone, the official app).
    remote: ConnectPlayer,
}

impl LibrespotPlayer {
    fn down(e: LsError) -> PlayerError {
        PlayerError::Unavailable {
            backend: "librespot",
            reason: e.to_string(),
        }
    }

    /// Another device has playback: commands for "the player" go to it through the Web API.
    fn remote_has_playback(&self) -> bool {
        let st = self.hub.current();
        st.device.as_ref().is_some_and(|d| !d.is_us)
    }
}

#[async_trait]
impl Player for LibrespotPlayer {
    fn kind(&self) -> BackendKind {
        BackendKind::Librespot
    }

    async fn play(&self, uri: &str, ctx: Option<&str>) -> Result<(), PlayerError> {
        let opts = |start_at: Option<String>| LoadRequestOptions {
            start_playing: true,
            seek_to: 0,
            context_options: None::<LoadContextOptions>,
            playing_track: start_at.map(PlayingTrack::Uri),
        };
        let req = match resolve_play(uri, ctx)? {
            PlayTarget::Context { uri, start_at } => {
                LoadRequest::from_context_uri(uri, opts(start_at))
            }
            PlayTarget::Tracks(t) => LoadRequest::from_tracks(t, opts(None)),
        };
        // Playing something here makes this device the active one.
        self.spirc.activate().map_err(Self::down)?;
        self.spirc.load(req).map_err(Self::down)?;
        Ok(())
    }

    async fn play_tracks(&self, uris: &[String]) -> Result<(), PlayerError> {
        let PlayTarget::Tracks(t) = resolve_tracks(uris)? else {
            unreachable!("resolve_tracks gives a track list")
        };
        let req = LoadRequest::from_tracks(
            t,
            LoadRequestOptions {
                start_playing: true,
                seek_to: 0,
                context_options: None::<LoadContextOptions>,
                playing_track: None,
            },
        );
        self.spirc.activate().map_err(Self::down)?;
        self.spirc.load(req).map_err(Self::down)?;
        Ok(())
    }

    async fn pause(&self) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.pause().await;
        }
        self.spirc.pause().map_err(Self::down)
    }

    async fn resume(&self) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.resume().await;
        }
        self.spirc.play().map_err(Self::down)
    }

    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.seek(position_ms).await;
        }
        let ms = u32::try_from(position_ms).unwrap_or(u32::MAX);
        self.spirc.set_position_ms(ms).map_err(Self::down)
    }

    async fn next(&self) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.next().await;
        }
        self.spirc.next().map_err(Self::down)
    }

    async fn prev(&self) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.prev().await;
        }
        self.spirc.prev().map_err(Self::down)
    }

    async fn volume(&self, percent: u8) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.volume(percent).await;
        }
        self.spirc
            .set_volume(percent_to_u16(percent))
            .map_err(Self::down)
    }

    async fn shuffle(&self, on: bool) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.shuffle(on).await;
        }
        self.spirc.shuffle(on).map_err(Self::down)
    }

    async fn repeat(&self, mode: RepeatMode) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.repeat(mode).await;
        }
        let (ctx, track) = match mode {
            RepeatMode::Off => (false, false),
            RepeatMode::Context => (true, false),
            RepeatMode::Track => (false, true),
        };
        self.spirc.repeat(ctx).map_err(Self::down)?;
        self.spirc.repeat_track(track).map_err(Self::down)
    }

    async fn add_to_queue(&self, uri: &str) -> Result<(), PlayerError> {
        if self.remote_has_playback() {
            return self.remote.add_to_queue(uri).await;
        }
        let uri = queueable(uri)?;
        let parsed =
            SpotifyUri::from_uri(&uri).map_err(|e| PlayerError::Invalid(format!("{uri}: {e}")))?;
        self.spirc.add_to_queue(parsed).map_err(Self::down)
    }

    async fn transfer_here(&self) -> Result<(), PlayerError> {
        // Through the Web API so the other device is told to hand over (and the queue moves).
        match transfer_to_us(&self.api, self.hub.our_device()).await {
            Ok(()) => {
                self.hub.command_sent();
                Ok(())
            }
            Err(PlayerError::NoDevice(_)) => {
                // Not in Spotify's device list yet: take control directly.
                self.spirc.activate().map_err(Self::down)?;
                self.hub.command_sent();
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

/// The real [`LibrespotFactory`].
pub struct RealLibrespot {
    pub dir: PathBuf,
    pub cfg: PlayerSection,
    pub api: Arc<Api>,
}

#[async_trait]
impl LibrespotFactory for RealLibrespot {
    async fn start(
        &self,
        hub: Arc<StateHub>,
        stop: watch::Receiver<bool>,
    ) -> Result<RunningBackend, StartError> {
        start_librespot(self, hub, stop).await
    }
}

async fn start_librespot(
    f: &RealLibrespot,
    hub: Arc<StateHub>,
    mut stop: watch::Receiver<bool>,
) -> Result<RunningBackend, StartError> {
    let other = |m: String| StartError {
        kind: FailKind::Other,
        message: m,
    };
    let store = LoginStore::new(&f.dir);
    let creds: Credentials = match store.load() {
        Ok(Some(c)) => c,
        Ok(None) => {
            return Err(StartError {
                kind: FailKind::NoCredentials,
                message: "no librespot login stored; run `vicetunes librespot-login`".into(),
            })
        }
        Err(e) => return Err(other(e)),
    };
    let stored_blob = creds.auth_data.clone();

    let our = hub.our_device().clone();
    let cache = Cache::new(
        None::<&std::path::Path>,
        Some(f.dir.join("librespot").as_path()),
        None,
        None,
    )
    .map_err(|e| other(format!("cannot create the librespot cache: {e}")))?
    .with_memory_credentials();

    let session_config = SessionConfig {
        device_id: our.id.clone(),
        ..SessionConfig::default()
    };
    let session = Session::new(session_config, Some(cache.clone()));

    let mixer = mixer::find(None).ok_or_else(|| other("no mixer available".into()))?(
        MixerConfig::default(),
    )
    .map_err(|e| other(format!("mixer: {e}")))?;

    let device = f.cfg.audio_device.clone();
    let player = LsPlayer::new(
        PlayerConfig::default(),
        session.clone(),
        mixer.get_soft_volume(),
        move || open_sink(device),
    );

    let initial = cache
        .volume()
        .unwrap_or_else(|| percent_to_u16(f.cfg.initial_volume));
    let connect_config = ConnectConfig {
        name: our.name.clone(),
        device_type: DeviceType::Computer,
        initial_volume: initial,
        emit_set_queue_events: true,
        ..ConnectConfig::default()
    };

    // Event pump first, so nothing between login and the first track is missed. It also runs the
    // load guard: a refused audio key (or repeated load failures) must stop playback, not skip on.
    let mut events = player.get_player_event_channel();
    let (trip_tx, mut trip_rx) = tokio::sync::mpsc::unbounded_channel::<StartError>();
    {
        let hub = hub.clone();
        let cache = cache.clone();
        tokio::spawn(async move {
            let mut guard = LoadGuard::new();
            while let Some(ev) = events.recv().await {
                if let PlayerEvent::VolumeChanged { volume } = &ev {
                    cache.save_volume(*volume);
                }
                log::debug!("player event: {ev:?}");
                match &ev {
                    PlayerEvent::Playing { .. } => guard.playing(),
                    PlayerEvent::Unavailable { track_id, .. } => {
                        let key = guard::KEYS.take_recent(guard::KEY_REFUSAL_FRESH);
                        log::error!(
                            "track {} could not be played ({})",
                            track_id.to_uri(),
                            if key {
                                "Spotify refused its audio key"
                            } else {
                                "load failed"
                            }
                        );
                        if let Some(trip) = guard.load_failed(Instant::now(), key) {
                            let _ = trip_tx.send(trip_error(trip));
                        }
                    }
                    _ => {}
                }
                if let Some(se) = map_event(&ev) {
                    hub.event(se);
                }
            }
        });
    }

    let spirc_new = Spirc::new(
        connect_config,
        session.clone(),
        creds,
        player.clone(),
        mixer,
    );
    let (spirc, spirc_task) = tokio::select! {
        r = spirc_new => match r {
            Ok(x) => x,
            Err(e) => {
                session.shutdown();
                return Err(classify_err(&e));
            }
        },
        _ = stop.changed() => {
            session.shutdown();
            return Err(other("stopped while logging in".into()));
        }
    };

    // The stored login may have been refreshed during connect: keep the newest.
    if let Some(newer) = cache.credentials() {
        if newer.auth_data != stored_blob {
            if let Err(e) = store.save(&newer) {
                log::warn!("could not update the stored librespot login: {e}");
            }
        }
    }

    if f.cfg.discovery {
        spawn_discovery(&our, &f.cfg.device_name);
    }

    let (exit_tx, exit_rx) = oneshot::channel();
    let spirc = Arc::new(spirc);
    {
        let spirc = spirc.clone();
        let mut stop = stop.clone();
        tokio::spawn(async move {
            let mut task = Box::pin(spirc_task);
            tokio::select! {
                _ = &mut task => {
                    let _ = exit_tx.send(StartError {
                        kind: FailKind::Network,
                        message: "the Spotify Connect session ended".into(),
                    });
                }
                Some(err) = trip_rx.recv() => {
                    // Stop at once: pause, then end the session so Spirc cannot advance to the
                    // next track. The supervisor hands playback to another device.
                    log::error!("{err}: pausing and ending the librespot session; not skipping through the queue");
                    let _ = spirc.pause();
                    let _ = spirc.shutdown();
                    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
                    let _ = exit_tx.send(err);
                }
                _ = stop.changed() => {
                    let _ = spirc.shutdown();
                    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
                    let _ = exit_tx.send(StartError { kind: FailKind::Other, message: "stopped".into() });
                }
            }
        });
    }

    let remote = ConnectPlayer::new(f.api.clone(), hub.clone());
    let lp = LibrespotPlayer {
        spirc,
        api: f.api.clone(),
        hub,
        remote,
    };
    Ok(RunningBackend {
        player: Arc::new(lp),
        exited: exit_rx,
    })
}

/// The reason shown to the user when the load guard trips.
fn trip_error(trip: Trip) -> StartError {
    match trip {
        Trip::KeyRefused => StartError {
            kind: FailKind::KeyRefused,
            message: "Spotify refused the audio key for this track (librespot#1649: Spotify no longer gives librespot sessions decryption keys on many accounts)".into(),
        },
        Trip::RepeatedFailures => StartError {
            kind: FailKind::LoadFailures,
            message: format!(
                "{} tracks in a row could not be loaded within {} s",
                guard::MAX_FAILURES,
                guard::WINDOW.as_secs()
            ),
        },
    }
}

/// LAN announcement (mDNS) for the optional `discovery` setting. Credentials offered through it
/// are ignored: the cloud-announced device already works, this only makes the device visible to
/// clients on the same network without them asking Spotify's servers.
fn spawn_discovery(our: &OurDevice, name: &str) {
    use futures_util::StreamExt;
    let built = librespot::discovery::Discovery::builder(
        our.id.clone(),
        SessionConfig::default().client_id,
    )
    .name(name.to_string())
    .device_type(DeviceType::Computer)
    .launch();
    match built {
        Ok(mut d) => {
            log::info!("LAN discovery (mDNS) is on");
            tokio::spawn(async move {
                while d.next().await.is_some() {
                    log::debug!(
                        "a Spotify app on the LAN picked this device (credentials ignored)"
                    );
                }
            });
        }
        Err(e) => log::warn!("LAN discovery could not start: {e}"),
    }
}

#[cfg(test)]
mod tests;

/// `vicetunes audio-check`: open the audio output exactly as the player does, idle for `secs`.
pub async fn audio_check(secs: f64) -> Result<(), String> {
    let session = Session::new(SessionConfig::default(), None);
    let mixer = mixer::find(None).ok_or("no mixer available")?(MixerConfig::default())
        .map_err(|e| format!("mixer: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    let player = LsPlayer::new(
        PlayerConfig::default(),
        session,
        mixer.get_soft_volume(),
        move || {
            let r = std::panic::catch_unwind(|| {
                audio_backend::find(Some("rodio".into())).map(|b| b(None, AudioFormat::default()))
            });
            let ok = matches!(r, Ok(Some(_)));
            let _ = tx.send(ok);
            match r {
                Ok(Some(s)) => s,
                _ => Box::new(NoSink("no usable audio output device".into())) as Box<dyn Sink>,
            }
        },
    );
    let ok = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(10)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| "the audio output did not open within 10 s".to_string())?;
    if !ok {
        return Err("no usable audio output device (see the log above)".into());
    }
    println!(
        "audio output opened; idling for {secs} s (measure CPU/RAM now, pid {})",
        std::process::id()
    );
    tokio::time::sleep(Duration::from_secs_f64(secs)).await;
    drop(player);
    println!("done");
    Ok(())
}
