//! Playback: the [`Player`] trait and its implementations.
//!
//! * [`connect::ConnectPlayer`]: drives whatever Spotify Connect device is active through the Web
//!   API (the official desktop app, a phone, ...). Always available, needs no audio of our own.
//! * `librespot::LibrespotPlayer` (feature `librespot-backend`): plays in-process and registers
//!   as the Connect device "ViceTunes (GTA VI)".
//! * [`supervisor::Supervisor`]: picks one of them (config `auto|librespot|connect`), falls back to
//!   `ConnectPlayer` when librespot cannot log in, and retries librespot with backoff.

pub mod cmd;
pub mod connect;
pub mod guard;
#[cfg(feature = "librespot-backend")]
pub mod librespot;
#[cfg(feature = "librespot-backend")]
pub mod login;
pub mod supervisor;
pub mod uri;

use crate::api::{ApiError, RepeatMode};
use async_trait::async_trait;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Librespot,
    Connect,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BackendKind::Librespot => "librespot",
            BackendKind::Connect => "connect",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error(transparent)]
    Api(#[from] ApiError),
    /// There is no device that could take the command.
    #[error("{0}")]
    NoDevice(String),
    /// The backend is not running (librespot could not log in, or its session ended).
    #[error("the {backend} player is not available: {reason}")]
    Unavailable {
        backend: &'static str,
        reason: String,
    },
    #[error("invalid request: {0}")]
    Invalid(String),
}

impl PlayerError {
    /// The backend itself is broken (as opposed to this one command being refused).
    #[allow(dead_code)] // used by the UI to decide when to show "player unavailable" (M4)
    pub fn backend_down(&self) -> bool {
        matches!(self, PlayerError::Unavailable { .. })
    }
}

/// Everything the UI and CLI ask a player to do. Commands never write `PlaybackState`; the state
/// follows from player events and the Web API poll.
#[async_trait]
pub trait Player: Send + Sync {
    fn kind(&self) -> BackendKind;
    /// Play a track or episode (optionally inside `ctx`, a playlist/album/artist URI) or a whole
    /// context (album, playlist, artist, show).
    async fn play(&self, uri: &str, ctx: Option<&str>) -> Result<(), PlayerError>;
    /// Play a loose list of tracks or episodes in order (Liked Songs, search results, an artist's
    /// top songs), the first one now. At most 100 uris (the Web API limit).
    async fn play_tracks(&self, _uris: &[String]) -> Result<(), PlayerError> {
        Err(PlayerError::Invalid(
            "this player cannot play a list of tracks".into(),
        ))
    }
    async fn pause(&self) -> Result<(), PlayerError>;
    async fn resume(&self) -> Result<(), PlayerError>;
    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError>;
    async fn next(&self) -> Result<(), PlayerError>;
    async fn prev(&self) -> Result<(), PlayerError>;
    /// Percent, 0 to 100.
    async fn volume(&self, percent: u8) -> Result<(), PlayerError>;
    async fn shuffle(&self, on: bool) -> Result<(), PlayerError>;
    async fn repeat(&self, mode: RepeatMode) -> Result<(), PlayerError>;
    async fn add_to_queue(&self, uri: &str) -> Result<(), PlayerError>;
    /// Move playback to the ViceTunes device ("Play here").
    async fn transfer_here(&self) -> Result<(), PlayerError>;
    /// The in-process player has given up (e.g. Spotify refuses its audio keys): move playback
    /// to another online device, preferring a computer such as the official desktop app. The
    /// default does nothing, which leaves playback paused.
    async fn hand_over(&self) -> Result<HandOver, PlayerError> {
        Ok(HandOver::NoDevice)
    }
}

/// What happened to playback when the librespot player gave up (see [`Player::hand_over`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOver {
    /// Playback was transferred to this device (name).
    Transferred(String),
    /// No other usable device is online: playback stays paused.
    NoDevice,
}
