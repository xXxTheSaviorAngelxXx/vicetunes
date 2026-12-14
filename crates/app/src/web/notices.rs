//! Banner texts for web mode (same shape as `ui::notices`: one line of about 28 characters, a
//! second of about 36).

use crate::ui::model::{Notice, NoticeKind as K, Severity};

fn problem(kind: K, title: &str, detail: &str) -> Notice {
    Notice::new(kind, Severity::Problem, title, detail)
}

pub fn starting() -> Notice {
    Notice::new(K::Failed, Severity::Info, "Starting Spotify", "One moment")
}

pub fn not_logged_in() -> Notice {
    problem(
        K::NotLoggedIn,
        "Log in to Spotify",
        "Press play, or open ViceTunes on your PC",
    )
}

pub fn offline() -> Notice {
    problem(
        K::Offline,
        "Can't reach Spotify",
        "Check the connection. Retrying",
    )
}

pub fn runtime_missing() -> Notice {
    problem(
        K::PlayerOff,
        "Microsoft WebView2 is missing",
        "Install it from microsoft.com",
    )
}

pub fn failed(reason: &str) -> Notice {
    problem(K::PlayerOff, "Spotify can't start", reason)
}

/// A feature of Spotify's page did not answer: say so and point at the plain page view.
pub fn page_changed() -> Notice {
    Notice::new(
        K::Failed,
        Severity::Info,
        "Spotify changed its page",
        "This phone > Open Spotify's page",
    )
}

pub fn not_allowed(what: &str) -> Notice {
    Notice::new(
        K::Unsupported,
        Severity::Info,
        what,
        "Spotify doesn't allow that now",
    )
}

pub fn no_answer(what: &str) -> Notice {
    problem(K::Failed, what, "Spotify's page didn't answer")
}

/// A device name cut to fit the banner's title line.
fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}

/// Skip, seek and the like were pressed while another device has the playback: nothing was sent.
pub fn playing_elsewhere(device: &str) -> Notice {
    Notice::new(
        K::Unsupported,
        Severity::Info,
        &format!("Playing on {}", short(device, 16)),
        "Choose Play here first",
    )
}

/// The move to this phone worked (the page confirmed it).
pub fn moved_here() -> Notice {
    Notice::new(
        K::Unsupported,
        Severity::Info,
        "Playing here now",
        "Music moved to this phone",
    )
}

/// The move to another device worked.
pub fn switched() -> Notice {
    Notice::new(
        K::Unsupported,
        Severity::Info,
        "Switched device",
        "Spotify moved the music",
    )
}

/// A move was asked for and the page did not do it.
pub fn could_not_switch(here: bool) -> Notice {
    Notice::new(
        K::Failed,
        Severity::Info,
        if here {
            "Couldn't play here"
        } else {
            "Couldn't switch device"
        },
        "Spotify didn't move the music",
    )
}

/// Play was pressed while another device had the playback and moving it here did not work: the
/// other device was left alone.
pub fn could_not_play_here() -> Notice {
    Notice::new(
        K::Failed,
        Severity::Info,
        "Couldn't play here",
        "Nothing was changed. Try Play here",
    )
}

/// The device list could not be read: the Devices screen stays as it is, without a list.
pub fn devices_unreadable() -> Notice {
    Notice::new(
        K::Failed,
        Severity::Info,
        "Can't read the device list",
        "Spotify's page didn't show it",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_notices_fit_the_banner_and_have_no_dashes() {
        let all = [
            playing_elsewhere("Laptop"),
            playing_elsewhere(&"Very long device name indeed".repeat(3)),
            moved_here(),
            switched(),
            could_not_switch(true),
            could_not_switch(false),
            could_not_play_here(),
            devices_unreadable(),
        ];
        for n in all {
            assert!(n.title.chars().count() <= 28, "{}", n.title);
            assert!(n.detail.chars().count() <= 36, "{}", n.detail);
            assert!(!n.title.contains('\u{2014}') && !n.detail.contains('\u{2014}'));
        }
        assert_eq!(playing_elsewhere("Laptop").title, "Playing on Laptop");
        assert_eq!(playing_elsewhere("Laptop").detail, "Choose Play here first");
    }
}
