//! Who owns the music while the game's ViceTunes radio station is in play.
//!
//! The runner tells the app four things in `host_flags` (see `docs/protocol.md` 2.6): the station is
//! tuned in the player's vehicle (`RADIO_TUNED`), the player picked a stock station or Radio Off in
//! the wheel (`RADIO_PICKED`, a level that the runner clears when music starts again or the station
//! is tuned). This state machine turns changes of those bits into at most one action for the page.
//!
//! Principles (the same as the pause menu's, see `MenuPause`):
//! - We only pause music that this page plays itself (WebView2 reports audio), and only ever start
//!   music when the station is tuned and this document has played audio locally before (so a track
//!   that plays on another device, or a page with nothing to play, is never touched).
//! - Never during an advertisement, never without a track.
//! - No skip, no seek: only the page's own play/pause.
//! - Tuning in starts the music only if it is paused; leaving the car (or the radio going off) pauses
//!   it only if the station started it; the player's own choice of another station pauses it always.
//! - A pause the player made by hand while tuned stays until the station is tuned again.
//! - The game's pause menu keeps its own ownership (`MenuPause`); the two compose: the menu resumes
//!   what the menu paused, the station never resumes by itself except on the tuned edge.

/// What the page and WebView2 say right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ctx {
    /// The page shows a track and it is not an advertisement.
    pub track_ok: bool,
    /// The page says it is playing.
    pub playing: bool,
    /// WebView2 says this document makes sound right now.
    pub audible: bool,
    /// The game's pause menu is open.
    pub menu_active: bool,
    /// Another device has the playback (and this page does not make sound): never ours to touch.
    pub remote: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Nothing,
    /// Press the page's play button.
    Play,
    /// Press the page's pause button.
    Pause,
    /// The station took the music over from the pause menu: the menu must not resume it later.
    ForgetMenu,
}

#[derive(Debug, Default)]
pub struct RadioOwner {
    tuned: bool,
    picked: bool,
    /// The station started the music that is playing now (and did not find it playing).
    started: bool,
    /// This document has played audio locally at least once (reset when the page is reloaded).
    local_seen: bool,
}

impl RadioOwner {
    /// WebView2 reported audio in this document.
    pub fn audio(&mut self, on: bool) {
        if on {
            self.local_seen = true;
        }
    }

    /// The page was reloaded: forget what was learned about it.
    pub fn page_reset(&mut self) {
        self.local_seen = false;
        self.started = false;
    }

    #[cfg(test)]
    /// The station is gone from the host's view (no runner, not alive): nothing is owned.
    pub fn reset(&mut self) {
        *self = RadioOwner {
            local_seen: self.local_seen,
            ..RadioOwner::default()
        };
    }

    #[cfg(test)]
    pub fn tuned(&self) -> bool {
        self.tuned
    }

    #[cfg(test)]
    pub fn picked(&self) -> bool {
        self.picked
    }

    /// The host's bits changed (or were read again): `tuned` is `RADIO_TUNED`, `picked` is
    /// `RADIO_PICKED`. Returns what to do about the page.
    pub fn flags(&mut self, tuned: bool, picked: bool, c: &Ctx) -> Act {
        let (was_tuned, was_picked) = (self.tuned, self.picked);
        self.tuned = tuned;
        self.picked = picked;
        let local = c.audible && !c.remote;
        // The music is on another device: the station neither starts it nor pauses it, and what it
        // started earlier is not its to stop any more.
        if c.remote {
            self.started = false;
            return Act::Nothing;
        }
        // The player chose another station or Radio Off: our music must not play over it.
        if picked && !was_picked {
            self.started = false;
            return if c.track_ok && c.playing && local && !c.menu_active {
                Act::Pause
            } else {
                Act::Nothing
            };
        }
        if tuned && !was_tuned {
            self.started = false;
            if picked || c.menu_active || !c.track_ok || c.playing || !self.local_seen {
                return Act::Nothing;
            }
            self.started = true;
            return Act::Play;
        }
        if !tuned && was_tuned {
            let ours = std::mem::take(&mut self.started);
            if !ours {
                return Act::Nothing;
            }
            if c.menu_active {
                // The menu paused our music; the player is out of the car now: leave it paused.
                return Act::ForgetMenu;
            }
            return if c.track_ok && c.playing && local {
                Act::Pause
            } else {
                Act::Nothing
            };
        }
        Act::Nothing
    }
}

/// The value of `app_flags` bit 3: the app plays audibly. The page says it plays and WebView2 hears
/// it (WebView2 alone lags a pause by about two seconds; the page alone cannot tell a remote device).
/// Another device that plays never counts, whatever else is reported.
pub fn playing_audibly(audible: bool, page_playing: bool, remote: bool) -> bool {
    audible && page_playing && !remote
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(track_ok: bool, playing: bool) -> Ctx {
        Ctx {
            track_ok,
            playing,
            audible: playing,
            menu_active: false,
            remote: false,
        }
    }

    fn seen() -> RadioOwner {
        let mut r = RadioOwner::default();
        r.audio(true);
        r
    }

    #[test]
    fn tuning_in_starts_paused_music_once() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        // Still tuned: nothing more, even if the page still says paused.
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Nothing);
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Nothing);
    }

    #[test]
    fn tuning_in_never_touches_music_that_already_plays() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, true)), Act::Nothing);
        // And leaving then does not pause what it did not start.
        assert_eq!(r.flags(false, false, &ctx(true, true)), Act::Nothing);
    }

    #[test]
    fn tuning_in_needs_a_track_and_local_audio_seen_and_no_pause_menu() {
        let mut r = seen();
        assert_eq!(
            r.flags(true, false, &ctx(false, false)),
            Act::Nothing,
            "no track or an ad"
        );
        let mut r = RadioOwner::default();
        assert_eq!(
            r.flags(true, false, &ctx(true, false)),
            Act::Nothing,
            "never played here"
        );
        let mut r = seen();
        let c = Ctx {
            menu_active: true,
            ..ctx(true, false)
        };
        assert_eq!(r.flags(true, false, &c), Act::Nothing, "the game is paused");
        // A page that was reloaded must play locally again first.
        let mut r = seen();
        r.page_reset();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Nothing);
    }

    #[test]
    fn leaving_the_car_pauses_only_what_the_station_started() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        assert_eq!(r.flags(false, false, &ctx(true, true)), Act::Pause);
        // Once is enough: a second fall does nothing.
        assert_eq!(r.flags(false, false, &ctx(true, true)), Act::Nothing);
        // Leaving when the music is on a remote device (not audible here): untouched.
        let mut r = seen();
        r.flags(true, false, &ctx(true, false));
        let remote = Ctx {
            audible: false,
            ..ctx(true, true)
        };
        assert_eq!(r.flags(false, false, &remote), Act::Nothing);
        // The player paused by hand while tuned: leaving does nothing.
        let mut r = seen();
        r.flags(true, false, &ctx(true, false));
        assert_eq!(r.flags(false, false, &ctx(true, false)), Act::Nothing);
    }

    #[test]
    fn a_manual_pause_while_tuned_stays_until_tuned_again() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        for _ in 0..5 {
            assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Nothing);
        }
        assert_eq!(r.flags(false, false, &ctx(true, false)), Act::Nothing);
        assert_eq!(
            r.flags(true, false, &ctx(true, false)),
            Act::Play,
            "tuned again"
        );
    }

    #[test]
    fn picking_another_station_pauses_whatever_plays_even_if_the_player_started_it() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, true)), Act::Nothing);
        assert_eq!(r.flags(true, true, &ctx(true, true)), Act::Pause);
        assert!(r.picked());
        // The level staying set does nothing more.
        assert_eq!(r.flags(true, true, &ctx(true, false)), Act::Nothing);
        // The runner clears it when the music starts again: nothing to do for us.
        assert_eq!(r.flags(true, false, &ctx(true, true)), Act::Nothing);
    }

    #[test]
    fn picking_leaves_alone_a_remote_device_an_ad_and_a_pause_menu() {
        let mut r = seen();
        let remote = Ctx {
            audible: false,
            ..ctx(true, true)
        };
        assert_eq!(r.flags(true, true, &remote), Act::Nothing);
        let mut r = seen();
        assert_eq!(
            r.flags(true, true, &ctx(false, true)),
            Act::Nothing,
            "an ad"
        );
        let mut r = seen();
        let menu = Ctx {
            menu_active: true,
            ..ctx(true, true)
        };
        assert_eq!(r.flags(true, true, &menu), Act::Nothing);
    }

    #[test]
    fn a_pick_cancels_what_the_station_started() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        assert_eq!(r.flags(true, true, &ctx(true, true)), Act::Pause);
        // Leaving afterwards does not pause a second time (or something the player started).
        assert_eq!(r.flags(false, true, &ctx(true, true)), Act::Nothing);
    }

    #[test]
    fn leaving_while_the_pause_menu_holds_our_music_forgets_the_menu_resume() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        let menu = Ctx {
            menu_active: true,
            ..ctx(true, false)
        };
        assert_eq!(r.flags(false, false, &menu), Act::ForgetMenu);
    }

    #[test]
    fn the_bit_for_the_runner_needs_the_page_and_the_ears() {
        assert!(playing_audibly(true, true, false));
        assert!(
            !playing_audibly(true, false, false),
            "WebView2 lags a pause"
        );
        assert!(!playing_audibly(false, true, false), "a remote device");
        assert!(
            !playing_audibly(true, true, true),
            "the page said another device plays"
        );
    }

    fn remote(playing: bool) -> Ctx {
        Ctx {
            remote: true,
            audible: false,
            ..ctx(true, playing)
        }
    }

    #[test]
    fn tuning_in_never_starts_music_that_waits_on_another_device() {
        let mut r = seen();
        assert_eq!(
            r.flags(true, false, &remote(false)),
            Act::Nothing,
            "paused on the laptop: the station must not press play there"
        );
        assert_eq!(r.flags(true, false, &remote(false)), Act::Nothing);
        // Leaving afterwards does nothing either.
        assert_eq!(r.flags(false, false, &remote(false)), Act::Nothing);
        // Playing on another device: untouched, tuning in and out.
        let mut r = seen();
        assert_eq!(r.flags(true, false, &remote(true)), Act::Nothing);
        assert_eq!(r.flags(false, false, &remote(true)), Act::Nothing);
    }

    #[test]
    fn picking_a_stock_station_never_pauses_another_device() {
        let mut r = seen();
        assert_eq!(r.flags(true, false, &remote(true)), Act::Nothing);
        assert_eq!(r.flags(true, true, &remote(true)), Act::Nothing);
        // Even a station that started our own music earlier lets go when the music moved away.
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        assert_eq!(r.flags(true, true, &remote(true)), Act::Nothing);
        assert_eq!(r.flags(false, true, &remote(true)), Act::Nothing);
        let mut r = seen();
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
        assert_eq!(
            r.flags(false, false, &remote(true)),
            Act::Nothing,
            "left the car after the music moved to another device"
        );
    }

    #[test]
    fn a_runner_that_goes_away_forgets_ownership_but_not_what_the_page_did() {
        let mut r = seen();
        r.flags(true, false, &ctx(true, false));
        r.reset();
        assert!(!r.tuned());
        // Tuned again later counts as a new tune-in.
        assert_eq!(r.flags(true, false, &ctx(true, false)), Act::Play);
    }
}
