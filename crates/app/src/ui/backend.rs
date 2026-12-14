//! What the UI needs from the rest of the app. [`SpotifyBackend`](super::live::SpotifyBackend) is the real
//! implementation (StateHub + Supervisor + Web API); [`MockBackend`](super::mock::MockBackend) fakes it
//! with invented data for `--ui-demo`, `--ui-shots` and the tests.
//!
//! Everything here runs on the UI thread and must never wait for the network: reads are snapshots
//! and actions only hand work to a background task. A backend bumps [`UiBackend::revision`] whenever
//! anything the UI shows (other than the running position) really changed, from either side, so the
//! UI redraws only then. The UI never assumes an action worked: it shows what the next snapshot says.

use super::covers::{CoverImage, CoverSize};
use super::model::*;

pub trait UiBackend {
    /// Changes whenever playback state, queue, devices, library, recents or search results change.
    fn revision(&self) -> u64;

    /// Called a few times a second from the UI loop: let the backend move its clock, drain its
    /// event channel, and so on. The default does nothing.
    fn poll(&mut self) {}

    /// Pause menu edge, also delivered while the phone is put away.
    fn game_pause(&mut self, _paused: bool) {}

    /// The game's radio station bits changed (also delivered while the phone is put away):
    /// `tuned` = ViceTunes is tuned in the player's vehicle, `picked` = the player chose another
    /// station or Radio Off. Called on every change of either.
    fn radio_flags(&mut self, _tuned: bool, _picked: bool) {}

    /// The music is playing audibly on this machine right now (`app_flags` bit 3 for the runner).
    fn playing_audibly(&self) -> bool {
        false
    }

    /// The real track for the now-playing mapping: `None` for an advertisement, no track or a
    /// logged-out player.
    fn radio_now(&self) -> Option<super::nowplaying::RadioNow> {
        None
    }

    // ---- reads -------------------------------------------------------------------------------
    /// Current playback; `position_ms` is the position at this moment.
    fn playback(&self) -> Playback;
    fn queue(&self) -> QueueView;
    fn devices(&self) -> Vec<Device>;
    fn library(&self, tab: LibraryTab) -> Vec<Entry>;
    /// Contents of a playlist, album, artist (top songs) or Liked Songs. After [`open_collection`]
    /// it can be a placeholder that is still `Loading`.
    fn collection(&self, item: &ItemRef) -> Option<Collection>;
    /// Newest first, at most 10.
    fn recent_searches(&self) -> Vec<String>;
    /// Results of the last [`search`](Self::search).
    fn search_results(&self) -> Vec<Entry>;

    /// Is a library tab loading, empty, or did it fail? (`Idle` for the mock: nothing to wait for.)
    fn library_state(&self, _tab: LibraryTab) -> LoadState {
        LoadState::Ready
    }
    /// Same for the last search.
    fn search_state(&self) -> LoadState {
        LoadState::Ready
    }
    /// A message for the banner (login, network, player problems), or an action that failed.
    fn notice(&self) -> Option<Notice> {
        None
    }
    /// Spotify can add to the queue but not take items out of it. False = the UI offers no remove.
    fn can_remove_from_queue(&self) -> bool {
        true
    }
    /// A cover that is already in memory (and a background download when it is not).
    fn cover(&self, _url: &str, _size: CoverSize) -> Option<CoverImage> {
        None
    }
    /// Changes when a cover arrived or failed: the UI redraws without reloading anything else.
    fn cover_revision(&self) -> u64 {
        0
    }

    // ---- loading (all of it in the background) ----------------------------------------------
    /// The UI opened this collection: start loading its first page.
    fn open_collection(&mut self, _item: &ItemRef) {}
    /// The UI needs this (a library tab, the device list, the next page of something).
    fn want(&mut self, _want: Want) {}
    /// False = the player has no reliable device list: the Devices tab is hidden and the device
    /// chip on Now Playing is only a label.
    fn devices_supported(&self) -> bool {
        true
    }
    /// The real page as a simple view (the fallback), if this backend has one.
    fn page_view(&mut self) -> Option<&mut dyn PageView> {
        None
    }
    fn page_view_supported(&self) -> bool {
        false
    }
    /// The phone UI is shown or hidden. Playback never depends on it; a hidden UI only makes the
    /// backend poll less.
    fn set_visible(&mut self, _visible: bool) {}

    // ---- playback actions --------------------------------------------------------------------
    fn play_pause(&mut self);
    fn next(&mut self);
    fn previous(&mut self);
    /// Absolute position.
    fn seek(&mut self, position_ms: u32);
    fn set_volume(&mut self, percent: u8);
    fn set_shuffle(&mut self, on: bool);
    fn set_repeat(&mut self, mode: RepeatMode);
    /// Start a playlist/album/artist/liked from the top, or one track (`Track`).
    fn play_item(&mut self, item: &ItemRef);
    /// Start a track of an opened collection, queueing the rest of it after.
    fn play_track_in(&mut self, collection: &ItemRef, index: usize);
    /// Skip straight to a queue entry (flat index, user queue first).
    fn play_queue_item(&mut self, index: usize);
    fn remove_queue_item(&mut self, index: usize);
    /// Move playback to a Connect device.
    fn transfer_to(&mut self, device_id: &str);
    /// "Play here": move the playback to this phone.
    fn play_here(&mut self) {
        let id = self
            .devices()
            .iter()
            .find(|d| d.is_this)
            .map(|d| d.id.clone());
        if let Some(id) = id {
            self.transfer_to(&id);
        }
    }

    // ---- search ------------------------------------------------------------------------------
    /// Run a search; results show up in `search_results` (maybe later, with a revision bump).
    fn search(&mut self, query: &str);
    /// The user submitted this query: remember it in the recent list.
    fn commit_search(&mut self, query: &str);
    fn remove_recent(&mut self, index: usize);
    fn clear_recent(&mut self);
}

/// The fallback: the real Spotify page as a simple view with mouse, wheel, typing, a pad cursor
/// and back. The backend renders the page into 512x1024 frames and turns the raw phone input into
/// page input; while it is [`active`](Self::active) the UI loop hands it every input event and
/// shows its frames instead of the phone screens.
pub trait PageView {
    fn active(&self) -> bool;
    fn open(&mut self);
    fn close(&mut self);
    fn input(&mut self, ev: vphone_proto::InputEvent, now_ms: u64);
    /// Time passes (cursor movement from a stick, held scroll).
    fn tick(&mut self, now_ms: u64);
    fn needs_ticks(&self) -> bool;
    /// Copy the newest frame (BGRA, 512x1024) if it is new since the last call.
    fn take_frame(&mut self, out: &mut [u8]) -> bool;
}
