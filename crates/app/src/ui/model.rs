//! The UI-facing view-model: plain data the screens draw. It has no Slint, Spotify or player types
//! in it, so the real backend (librespot + Web API) and the [`MockBackend`](super::mock::MockBackend)
//! fill the same structs.

/// Procedural placeholder art: two gradient colours (0xRRGGBB) and a seed for the Now Playing
/// scene. It is what shows until a real cover has been downloaded, and when that fails.
/// [`Art::from_key`] gives every real item its own stable placeholder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Art {
    pub c1: u32,
    pub c2: u32,
    pub seed: u32,
}

impl Art {
    pub const fn new(c1: u32, c2: u32, seed: u32) -> Art {
        Art { c1, c2, seed }
    }

    /// A stable placeholder for anything with a name or id: the same key always gives the same
    /// colours, different keys usually differ.
    pub fn from_key(key: &str) -> Art {
        // FNV-1a: tiny, stable across runs (std's hasher is randomised).
        let mut h: u32 = 0x811c_9dc5;
        for b in key.bytes() {
            h ^= u32::from(b);
            h = h.wrapping_mul(0x0100_0193);
        }
        const PAIRS: [(u32, u32); 7] = [
            (0x7A1E6A, 0xFF4FA3),
            (0x0E5E73, 0x2EE6F2),
            (0x3A1450, 0xFFB547),
            (0x4B2BD6, 0x2EE6F2),
            (0xFF4F7B, 0xFFD36E),
            (0x2A1036, 0xFF4FA3),
            (0x1B3A8A, 0xFF4FA3),
        ];
        let (c1, c2) = PAIRS[(h % PAIRS.len() as u32) as usize];
        Art::new(c1, c2, h >> 8)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u32,
    pub art: Art,
    /// Where the real cover lives (an https image address); `None` = placeholder only.
    pub cover: Option<Cover>,
}

/// An image address. Cheap to clone, compared by content.
pub type Cover = std::sync::Arc<str>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn cycle(self) -> RepeatMode {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Phone,
    Computer,
    Speaker,
    Headphones,
}

impl DeviceKind {
    /// Number the .slint `DeviceIcon` understands.
    pub fn icon(self) -> i32 {
        match self {
            DeviceKind::Phone => 0,
            DeviceKind::Computer => 1,
            DeviceKind::Speaker => 2,
            DeviceKind::Headphones => 3,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Phone => "Phone",
            DeviceKind::Computer => "Computer",
            DeviceKind::Speaker => "Speaker",
            DeviceKind::Headphones => "Bluetooth",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    /// This game (the ViceTunes Connect device).
    pub is_this: bool,
    /// Where playback is happening right now.
    pub is_active: bool,
    /// Text under the name in the Devices list; empty means [`DeviceKind::label`].
    pub note: String,
}

impl Device {
    pub fn sub(&self) -> &str {
        if !self.note.is_empty() {
            &self.note
        } else {
            self.kind.label()
        }
    }
}

/// What the Now Playing screen, mini-player and Devices card show. One source of truth: the UI
/// never assumes its own button press is the current state.
#[derive(Clone, Debug, PartialEq)]
pub struct Playback {
    pub track: Option<Track>,
    pub playing: bool,
    /// Position right now (the backend extrapolates while playing; the UI asks once per second).
    pub position_ms: u32,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    /// 0 to 100.
    pub volume: u8,
    pub device: Option<Device>,
    /// "Night Drive" in "Playing from Night Drive".
    pub context_name: Option<String>,
    /// This game can play audio. False while the built-in player is broken (for example Spotify
    /// refused its audio key): "Play here" is not offered then.
    pub local_ok: bool,
}

impl Playback {
    pub fn idle() -> Playback {
        Playback {
            track: None,
            playing: false,
            position_ms: 0,
            shuffle: false,
            repeat: RepeatMode::Off,
            volume: 50,
            device: None,
            context_name: None,
            local_ok: true,
        }
    }
    /// Playing on a device that is not this game.
    pub fn is_remote(&self) -> bool {
        self.device.as_ref().is_some_and(|d| !d.is_this)
    }
    /// Another device has playback and this game could take it over.
    pub fn can_play_here(&self) -> bool {
        self.is_remote() && self.local_ok
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct QueueView {
    /// "Playing from" name.
    pub context_name: String,
    /// Songs the user added ("Next in queue").
    pub user_queue: Vec<Track>,
    /// "Next from [context]".
    pub upcoming: Vec<Track>,
}

impl QueueView {
    pub fn len(&self) -> usize {
        self.user_queue.len() + self.upcoming.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The track played after the current one.
    pub fn next(&self) -> Option<&Track> {
        self.user_queue.first().or(self.upcoming.first())
    }
    /// Queue entry by flat index (user queue first).
    pub fn get(&self, i: usize) -> Option<&Track> {
        if i < self.user_queue.len() {
            self.user_queue.get(i)
        } else {
            self.upcoming.get(i - self.user_queue.len())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibraryTab {
    Playlists,
    Albums,
    Liked,
}

impl LibraryTab {
    pub const ALL: [LibraryTab; 3] = [LibraryTab::Playlists, LibraryTab::Albums, LibraryTab::Liked];
    pub fn label(self) -> &'static str {
        match self {
            LibraryTab::Playlists => "Playlists",
            LibraryTab::Albums => "Albums",
            LibraryTab::Liked => "Liked",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Playlist,
    Album,
    Artist,
    Track,
    /// "Liked Songs".
    Liked,
}

/// Reference to something playable or openable.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemRef {
    pub kind: ItemKind,
    pub id: String,
}

/// A row in Library or in search results.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub item: ItemRef,
    pub title: String,
    pub subtitle: String,
    pub art: Art,
    pub cover: Option<Cover>,
}

impl Entry {
    /// Artists get a round cover.
    pub fn round(&self) -> bool {
        self.item.kind == ItemKind::Artist
    }
}

/// An opened playlist, album or artist.
#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub item: ItemRef,
    pub title: String,
    pub subtitle: String,
    pub tracks: Vec<Track>,
    /// Loading the first page, loading more, done, or failed.
    pub state: LoadState,
    /// Every track of it is in `tracks` (nothing more to page in).
    pub complete: bool,
}

impl Collection {
    /// A complete collection with nothing left to load (what the mock and the tests build).
    pub fn ready(item: ItemRef, title: String, subtitle: String, tracks: Vec<Track>) -> Collection {
        Collection {
            item,
            title,
            subtitle,
            tracks,
            state: LoadState::Ready,
            complete: true,
        }
    }
    /// More pages are being fetched while the first ones are already shown.
    pub fn loading_more(&self) -> bool {
        self.state == LoadState::Loading && !self.tracks.is_empty()
    }
}

/// Where a list that is fetched in the background stands. The screens show "Loading ...", the
/// failure text, or "nothing here" instead of a blank list.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum LoadState {
    /// Nothing asked yet.
    #[default]
    Idle,
    Loading,
    Ready,
    /// Short plain text for the player (never a raw error).
    Failed(String),
}

/// Something the UI asks the backend to have ready (it fetches in the background).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// The first page of a library tab (no-op when fresh).
    Library(LibraryTab),
    /// The next page of a library tab.
    MoreLibrary(LibraryTab),
    Devices,
    /// The next page of an opened collection.
    MoreCollection(ItemRef),
    /// The Queue screen opened (backends that do not stream the queue read it now).
    Queue,
}

/// How bad a [`Notice`] is: a problem the player has to act on or know about, or plain information.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Problem,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    NoClientId,
    NotLoggedIn,
    LoginExpired,
    Offline,
    RateLimited,
    NotPremium,
    NoActiveDevice,
    /// Spotify refused the audio key: the built-in player cannot play audio.
    PlayerDegraded,
    /// The built-in player is not running (not set up, rejected, service down).
    PlayerOff,
    AccountNotAllowed,
    /// The Web API cannot do this.
    Unsupported,
    Failed,
}

/// A short, plain message for the banner at the bottom of the phone. `title` is one line (about 28
/// characters fit), `detail` a second one (about 36). Never a raw error dump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
}

impl Notice {
    pub fn new(kind: NoticeKind, severity: Severity, title: &str, detail: &str) -> Notice {
        Notice {
            kind,
            severity,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

/// Format milliseconds as `m:ss` (or `h:mm:ss`).
pub fn fmt_time(ms: u32) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(0), "0:00");
        assert_eq!(fmt_time(98_000), "1:38");
        assert_eq!(fmt_time(234_999), "3:54");
        assert_eq!(fmt_time(3_723_000), "1:02:03");
    }

    #[test]
    fn repeat_cycles() {
        let mut r = RepeatMode::Off;
        for want in [RepeatMode::All, RepeatMode::One, RepeatMode::Off] {
            r = r.cycle();
            assert_eq!(r, want);
        }
    }
}
