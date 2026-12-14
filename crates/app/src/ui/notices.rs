//! The short messages the banner shows. Every failure the player can hit maps to one of these;
//! raw error text never reaches the screen. `title` fits one line (about 28 characters) and
//! `detail` another (about 36), so they are written to be that short.
//!
//! Which messages are *sticky* (shown while the condition holds: not logged in, offline, the
//! player cannot play) and which are *transient* (an action that failed, shown a few seconds) is
//! decided by the backend; this module only words them.

use super::model::{Notice, NoticeKind as K, Severity};
use crate::api::ApiError;
use crate::auth::AuthError;
use crate::player::supervisor::FailKind;
use crate::player::PlayerError;

fn problem(kind: K, title: &str, detail: &str) -> Notice {
    Notice::new(kind, Severity::Problem, title, detail)
}

pub fn no_client_id() -> Notice {
    problem(
        K::NoClientId,
        "Spotify isn't set up",
        "Run: vicetunes login",
    )
}

pub fn not_logged_in() -> Notice {
    problem(
        K::NotLoggedIn,
        "Not logged in to Spotify",
        "Run: vicetunes login",
    )
}

pub fn login_expired() -> Notice {
    problem(
        K::LoginExpired,
        "Spotify login expired",
        "Run: vicetunes login",
    )
}

pub fn offline() -> Notice {
    problem(
        K::Offline,
        "Can't reach Spotify",
        "Check the internet connection",
    )
}

pub fn rate_limited() -> Notice {
    problem(
        K::RateLimited,
        "Spotify says slow down",
        "Waiting a moment, then retrying",
    )
}

pub fn quota_exceeded() -> Notice {
    problem(
        K::RateLimited,
        "Spotify request limit reached",
        "Try again in a little while",
    )
}

pub fn not_premium() -> Notice {
    problem(
        K::NotPremium,
        "Spotify Premium needed",
        "Playback needs a Premium account",
    )
}

pub fn no_active_device() -> Notice {
    problem(
        K::NoActiveDevice,
        "No device to play on",
        "Open Devices and pick Play here",
    )
}

pub fn account_not_allowed() -> Notice {
    problem(
        K::AccountNotAllowed,
        "Account not allowed",
        "Add it under User Management",
    )
}

/// The audio key was refused: ViceTunes cannot stream on this account. `moved_to` names the device
/// playback was handed to, if any.
pub fn player_degraded(moved_to: Option<&str>) -> Notice {
    let detail = match moved_to {
        Some(name) => format!("Playing on {} instead", short(name, 14)),
        None => "Playback is paused. Use another device".to_string(),
    };
    Notice {
        kind: K::PlayerDegraded,
        severity: Severity::Problem,
        title: "Spotify won't stream here".into(),
        detail,
    }
}

/// The built-in player is not running (see [`FailKind`]); remote control still works.
pub fn player_off(kind: Option<FailKind>) -> Notice {
    let (title, detail) = match kind {
        Some(FailKind::NoCredentials) => (
            "Built-in player not set up",
            "Run: vicetunes librespot-login",
        ),
        Some(FailKind::Rejected) => (
            "Built-in player login failed",
            "Run: vicetunes librespot-login",
        ),
        Some(FailKind::NotPremium) => (
            "Spotify Premium needed",
            "The built-in player needs Premium",
        ),
        Some(FailKind::ServiceUnavailable) => {
            ("Spotify's player is down", "Retrying in the background")
        }
        Some(FailKind::Network) => ("Player lost the connection", "Reconnecting ..."),
        Some(FailKind::KeyRefused) => return player_degraded(None),
        Some(FailKind::LoadFailures) => ("Tracks fail to load", "Playback stopped. Try again"),
        Some(FailKind::Other) | None => ("Built-in player is off", "Remote control still works"),
    };
    problem(K::PlayerOff, title, detail)
}

pub fn unsupported(what: &str) -> Notice {
    Notice::new(
        K::Unsupported,
        Severity::Info,
        what,
        "Spotify doesn't allow that",
    )
}

pub fn failed(what: &str) -> Notice {
    problem(K::Failed, what, "Please try again")
}

pub fn info(title: &str, detail: &str) -> Notice {
    Notice::new(K::Failed, Severity::Info, title, detail)
}

/// A Web API failure while doing `what` ("Couldn't open the playlist").
pub fn from_api(e: &ApiError, what: &str) -> Notice {
    match e {
        ApiError::Auth(a) => from_auth(a),
        ApiError::Unauthorized | ApiError::InsufficientScope(_) => login_expired(),
        ApiError::PremiumRequired => not_premium(),
        ApiError::UserNotRegistered(_) => account_not_allowed(),
        ApiError::NoActiveDevice => no_active_device(),
        ApiError::QuotaExceeded { .. } => quota_exceeded(),
        ApiError::RateLimited { .. } => rate_limited(),
        ApiError::Network(_) => offline(),
        ApiError::Server { .. } => {
            problem(K::Failed, "Spotify had a problem", "Try again in a moment")
        }
        ApiError::NotFound(_) => failed("Spotify can't find that"),
        ApiError::Forbidden(_) | ApiError::BadRequest { .. } | ApiError::Decode(_) => failed(what),
    }
}

pub fn from_auth(e: &AuthError) -> Notice {
    match e {
        AuthError::NotLoggedIn => not_logged_in(),
        AuthError::ReauthRequired(_) => login_expired(),
        AuthError::InvalidClient(_) => problem(
            K::NoClientId,
            "Spotify Client ID rejected",
            "Run: vicetunes login",
        ),
        AuthError::Transient(_) => offline(),
        AuthError::Protocol(_) | AuthError::Store(_) => problem(
            K::LoginExpired,
            "Can't read the Spotify login",
            "Run: vicetunes login",
        ),
    }
}

/// A player command failed while doing `what`.
pub fn from_player(e: &PlayerError, what: &str) -> Notice {
    match e {
        PlayerError::Api(a) => from_api(a, what),
        PlayerError::NoDevice(_) => no_active_device(),
        PlayerError::Unavailable { reason, .. } => {
            // Spotify's audio-key refusal shows up as "unavailable" on commands too.
            let r = reason.to_ascii_lowercase();
            if r.contains("audio key") || r.contains("degraded") {
                player_degraded(None)
            } else {
                problem(
                    K::PlayerOff,
                    "Built-in player isn't running",
                    "Remote control still works",
                )
            }
        }
        PlayerError::Invalid(_) => failed(what),
    }
}

/// Keep a device name short enough for the banner.
fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn api_errors() -> Vec<ApiError> {
        vec![
            ApiError::Auth(AuthError::NotLoggedIn),
            ApiError::Auth(AuthError::ReauthRequired("invalid_grant".into())),
            ApiError::Auth(AuthError::InvalidClient("x".into())),
            ApiError::Auth(AuthError::Transient("dns".into())),
            ApiError::Auth(AuthError::Protocol("p".into())),
            ApiError::Unauthorized,
            ApiError::PremiumRequired,
            ApiError::UserNotRegistered("secret detail".into()),
            ApiError::InsufficientScope("user-read-x".into()),
            ApiError::Forbidden("nope".into()),
            ApiError::NotFound("gone".into()),
            ApiError::NoActiveDevice,
            ApiError::BadRequest {
                status: 400,
                message: "bad".into(),
            },
            ApiError::QuotaExceeded { retry_after: None },
            ApiError::RateLimited {
                retry_after: Some(Duration::from_secs(9)),
            },
            ApiError::Server {
                status: 503,
                message: "x".into(),
            },
            ApiError::Network("tcp connect error: os error 10061".into()),
            ApiError::Decode("expected value at line 1".into()),
        ]
    }

    #[test]
    fn every_error_maps_to_a_short_plain_message() {
        let mut all = vec![];
        for e in api_errors() {
            all.push(from_api(&e, "Couldn't open that"));
            all.push(from_player(&PlayerError::Api(e), "Couldn't play that"));
        }
        for k in [
            None,
            Some(FailKind::NoCredentials),
            Some(FailKind::Rejected),
            Some(FailKind::NotPremium),
            Some(FailKind::ServiceUnavailable),
            Some(FailKind::KeyRefused),
            Some(FailKind::LoadFailures),
            Some(FailKind::Network),
            Some(FailKind::Other),
        ] {
            all.push(player_off(k));
        }
        all.push(player_degraded(Some(
            "Living Room speaker with a very long name indeed",
        )));
        all.push(from_player(&PlayerError::NoDevice("x".into()), "x"));
        all.push(from_player(
            &PlayerError::Invalid("x".into()),
            "Couldn't do that",
        ));
        all.push(from_player(
            &PlayerError::Unavailable {
                backend: "librespot",
                reason: "the audio key was refused".into(),
            },
            "x",
        ));
        for n in all {
            assert!(!n.title.is_empty() && !n.detail.is_empty(), "{n:?}");
            assert!(n.title.chars().count() <= 30, "title too long: {n:?}");
            assert!(n.detail.chars().count() <= 38, "detail too long: {n:?}");
            for text in [&n.title, &n.detail] {
                for leak in [
                    "HTTP",
                    "os error",
                    "expected value",
                    "invalid_grant",
                    "secret",
                    "user-read",
                    "tcp ",
                    "Err(",
                    "{",
                ] {
                    assert!(!text.contains(leak), "raw error text in {n:?}");
                }
            }
        }
    }

    #[test]
    fn the_important_cases_say_the_right_thing() {
        let t = |e: ApiError| from_api(&e, "x");
        assert_eq!(
            t(ApiError::Auth(AuthError::NotLoggedIn)).kind,
            K::NotLoggedIn
        );
        assert!(t(ApiError::Auth(AuthError::NotLoggedIn))
            .detail
            .contains("vicetunes login"));
        assert_eq!(t(ApiError::Unauthorized).kind, K::LoginExpired);
        assert_eq!(
            t(ApiError::Auth(AuthError::ReauthRequired("x".into()))).kind,
            K::LoginExpired
        );
        assert_eq!(t(ApiError::Network("x".into())).kind, K::Offline);
        assert_eq!(
            t(ApiError::Auth(AuthError::Transient("x".into()))).kind,
            K::Offline
        );
        assert_eq!(t(ApiError::PremiumRequired).kind, K::NotPremium);
        assert_eq!(t(ApiError::NoActiveDevice).kind, K::NoActiveDevice);
        assert_eq!(
            t(ApiError::RateLimited { retry_after: None }).kind,
            K::RateLimited
        );
        assert_eq!(
            t(ApiError::QuotaExceeded { retry_after: None }).kind,
            K::RateLimited
        );
        assert_eq!(
            player_off(Some(FailKind::NoCredentials)).detail,
            "Run: vicetunes librespot-login"
        );
        let d = player_degraded(Some("Living Room"));
        assert_eq!(d.kind, K::PlayerDegraded);
        assert!(d.title.contains("won't stream"), "{d:?}");
        assert!(d.detail.contains("Living Room"));
        assert_eq!(
            player_off(Some(FailKind::KeyRefused)).kind,
            K::PlayerDegraded
        );
    }
}
