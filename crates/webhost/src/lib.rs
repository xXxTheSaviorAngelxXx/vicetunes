//! The browser engine behind ViceTunes' web mode: Spotify's own web player in the system WebView2
//! runtime, hosted by a hidden window on a thread of its own, plus a visible login window that
//! shares the same profile.
//!
//! This crate knows nothing about Spotify's page. It starts and stops the browser, enforces which
//! addresses may be opened ([`policy`]), denies the permissions the player never needs, hands
//! messages from the injected script to the app and runs the commands the app sends back.
//!
//! Privacy rules, enforced here by construction:
//! * keyboard and text input never pass through this crate (the app does not forward any);
//! * cookies are only ever asked for by NAME (`Event::LoginCookie`); a cookie's value is never
//!   read, logged or stored;
//! * page addresses in logs are reduced to host names.

pub mod policy;

#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod job;

#[cfg(windows)]
pub use engine::Engine;

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// What the app asks the engine to do. All of it runs on the engine thread, in order.
pub enum Cmd {
    /// Top-level navigation of the hidden player (the allow-list applies).
    Navigate(String),
    Reload,
    /// Run a script in the player page. The completion value (a JSON string) goes to `reply`.
    Eval {
        js: String,
        reply: Option<Sender<String>>,
    },
    /// A DevTools Protocol call (for example `Input.dispatchMouseEvent`) on the player page.
    Cdp {
        method: String,
        params: String,
        reply: Option<Sender<String>>,
    },
    /// Open (or bring to the front) the visible login window.
    OpenLogin,
    CloseLogin,
    /// Ask whether the login cookie exists; the answer is `Event::LoginCookie`.
    CheckLogin,
    /// Lower or restore the browser's memory target (hidden = low).
    MemoryLow(bool),
    /// Show or hide the player view (a hidden page renders nothing; audio goes on).
    Visible(bool),
    /// Does the page play audio right now? Answer: `Event::AudioPlaying`.
    CheckAudio,
    /// Set gain on the audio session owned by this browser profile.
    LocalVolume(u8),
    /// Close everything and end the thread.
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The runtime is up and the player page is being loaded.
    Ready {
        runtime: String,
    },
    /// The WebView2 runtime is not installed.
    RuntimeMissing,
    /// Browser or profile could not be started (reason is short and free of paths and addresses).
    StartFailed(String),
    /// A message the injected script posted: raw JSON text, at most [`MAX_MESSAGE`] bytes, from
    /// the player page only.
    Message(String),
    NavStarted {
        host: String,
    },
    /// A top-level navigation finished.
    NavDone {
        host: String,
        path: String,
        ok: bool,
        /// WebView2 error status (0 = none).
        error: i32,
    },
    /// Whether a cookie called `sp_dc` exists in the profile (its value is never read).
    LoginCookie(bool),
    LoginWindow {
        open: bool,
    },
    /// The answer to `Cmd::CheckAudio`.
    AudioPlaying(bool),
    /// The page started or stopped playing audio (WebView2 reports it on change). Lets the app know
    /// at once, without asking, whether the music is local.
    AudioState(bool),
    /// A browser process died (value of COREWEBVIEW2_PROCESS_FAILED_KIND).
    ProcessFailed {
        kind: i32,
    },
    /// The player page was refused a navigation (host name only).
    Blocked {
        host: String,
    },
    /// The engine thread has finished.
    Closed,
}

pub const MAX_MESSAGE: usize = 512 * 1024;

pub struct Config {
    /// WebView2 user data folder (the profile).
    pub data_dir: PathBuf,
    pub start_url: String,
    /// Size of the hidden page's viewport in device pixels, and the rasterization scale.
    pub viewport: (i32, i32),
    pub scale: f64,
    /// Script that runs in every document of the player page before its own scripts.
    pub script: String,
    /// Extra Chromium switches (unsupported by Microsoft; used only after measuring).
    pub browser_args: Vec<String>,
    /// Lower the memory target while nothing is shown.
    pub low_memory: bool,
    /// Extra host names allowed for the player page (local test pages only).
    pub extra_hosts: Vec<String>,
    /// Map `host` to a local folder (local test pages only).
    pub virtual_host: Option<(String, PathBuf)>,
    /// How the player view is hosted (see [`HostMode`]).
    pub mode: HostMode,
    pub on_event: Arc<dyn Fn(Event) + Send + Sync>,
}

/// How the player view is kept while nothing is shown. Which one is used is decided by
/// measurement: a hidden page does not run rendering
/// updates, so virtualised lists may stay empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMode {
    /// `IsVisible = false`, window never shown.
    Hidden,
    /// `IsVisible = true` but the window is never shown.
    Unmapped,
    /// Window shown (without activation) far outside every monitor, as a tool window.
    Offscreen,
    /// A normal visible window on the desktop (debugging only).
    OnScreen,
}
