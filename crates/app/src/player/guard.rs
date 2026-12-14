//! Safety net for tracks that cannot be loaded.
//!
//! Since Nov 2026 Spotify refuses audio keys for many librespot sessions (librespot#1649). The
//! key request fails, librespot then feeds the still-encrypted file to the decoder, the track is
//! reported as unavailable and Spirc moves on to the next one, which fails the same way: the
//! queue is skipped through at full speed. [`LoadGuard`] stops that. After a key refusal, or after
//! [`MAX_FAILURES`] failed loads within [`WINDOW`], it says "trip": the librespot session is ended
//! (which pauses playback) and, in `auto` mode, the supervisor hands playback to the fallback.
//!
//! Everything here is pure (times are passed in) so it is unit-tested without Spotify.
//! [`KeyWatch`] bridges the one thing librespot only reports through its log: the refused key.

// Only the librespot player feeds the guard.
#![cfg_attr(not(feature = "librespot-backend"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// This many failed loads within [`WINDOW`] trip the guard.
pub const MAX_FAILURES: usize = 2;
pub const WINDOW: Duration = Duration::from_secs(10);
/// A key refusal counts for a track failure that follows within this time.
pub const KEY_REFUSAL_FRESH: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trip {
    /// Spotify answered the audio-key request with an error.
    KeyRefused,
    /// Several tracks in a row could not be loaded (other reasons).
    RepeatedFailures,
}

#[derive(Debug, Default)]
pub struct LoadGuard {
    failures: VecDeque<Instant>,
}

impl LoadGuard {
    pub fn new() -> LoadGuard {
        LoadGuard::default()
    }

    /// A track could not be loaded or decoded. `key_refused`: Spotify refused its audio key.
    pub fn load_failed(&mut self, now: Instant, key_refused: bool) -> Option<Trip> {
        if key_refused {
            self.failures.clear();
            return Some(Trip::KeyRefused);
        }
        self.failures.push_back(now);
        while self
            .failures
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > WINDOW)
        {
            self.failures.pop_front();
        }
        if self.failures.len() >= MAX_FAILURES {
            self.failures.clear();
            Some(Trip::RepeatedFailures)
        } else {
            None
        }
    }

    /// A track really started playing: the failures were not consecutive after all.
    pub fn playing(&mut self) {
        self.failures.clear();
    }
}

/// When the last audio-key refusal was logged (ms since the Unix epoch, 0 = never).
#[derive(Debug, Default)]
pub struct KeyWatch(AtomicU64);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_millis() as u64)
        .max(1)
}

impl KeyWatch {
    pub const fn new() -> KeyWatch {
        KeyWatch(AtomicU64::new(0))
    }

    pub fn note_refusal(&self) {
        self.0.store(now_ms(), Ordering::Relaxed);
    }

    /// Was a key refused within `fresh`? Consumes the observation.
    pub fn take_recent(&self, fresh: Duration) -> bool {
        let at = self.0.swap(0, Ordering::Relaxed);
        at != 0 && now_ms().saturating_sub(at) <= fresh.as_millis() as u64
    }
}

/// Process-wide watch, fed by [`observe`] from the log formatter.
pub static KEYS: KeyWatch = KeyWatch::new();

/// Called for every log record that is printed (see `main.rs`). librespot reports a refused key
/// only as an error log line from `librespot_core::audio_key`.
pub fn observe(target: &str, message: &str) {
    if target.ends_with("audio_key") && message.starts_with("error audio key") {
        KEYS.note_refusal();
    }
}

/// Log targets whose per-chunk warnings flood the console when a file is still encrypted
/// ("skipping junk at N bytes", "invalid mpeg audio header", hundreds per track). The one-line
/// per-track summary replaces them; set `RUST_LOG=symphonia=warn` to see them again.
pub const NOISY_TARGETS: &[&str] = &[
    "symphonia_bundle_mp3",
    "symphonia_bundle_flac",
    "symphonia_format_ogg",
    "symphonia_core",
];

#[cfg(test)]
mod tests;
