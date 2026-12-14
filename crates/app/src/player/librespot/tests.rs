//! Pure parts of the librespot backend: event mapping, error classification, volume scale and the
//! encrypted login store. (Nothing here talks to Spotify.)

use super::*;

const TRACK: &str = "spotify:track:4uLU6hMCjMI75M1A2tKUQC";

fn uri() -> SpotifyUri {
    SpotifyUri::from_uri(TRACK).unwrap()
}

#[test]
fn volume_scale_round_trips_and_clamps() {
    assert_eq!(percent_to_u16(0), 0);
    assert_eq!(percent_to_u16(100), 65535);
    assert_eq!(percent_to_u16(250), 65535);
    assert_eq!(u16_to_percent(0), 0);
    assert_eq!(u16_to_percent(65535), 100);
    for p in 0..=100u8 {
        assert_eq!(u16_to_percent(percent_to_u16(p)), p, "{p}");
    }
}

#[test]
fn player_events_map_to_state_events() {
    let id = uri();
    assert_eq!(
        map_event(&PlayerEvent::Playing {
            play_request_id: 1,
            track_id: id.clone(),
            position_ms: 1234
        }),
        Some(StateEvent::Playing {
            uri: TRACK.into(),
            position_ms: 1234
        })
    );
    assert_eq!(
        map_event(&PlayerEvent::Paused {
            play_request_id: 1,
            track_id: id.clone(),
            position_ms: 5
        }),
        Some(StateEvent::Paused {
            uri: TRACK.into(),
            position_ms: 5
        })
    );
    assert_eq!(
        map_event(&PlayerEvent::Seeked {
            play_request_id: 1,
            track_id: id.clone(),
            position_ms: 90_000
        }),
        Some(StateEvent::Seeked {
            uri: TRACK.into(),
            position_ms: 90_000
        })
    );
    assert!(matches!(
        map_event(&PlayerEvent::PositionCorrection {
            play_request_id: 1,
            track_id: id.clone(),
            position_ms: 7
        }),
        Some(StateEvent::Seeked { .. })
    ));
    assert_eq!(
        map_event(&PlayerEvent::Stopped {
            play_request_id: 1,
            track_id: id
        }),
        Some(StateEvent::Stopped)
    );
    assert_eq!(
        map_event(&PlayerEvent::VolumeChanged { volume: 32768 }),
        Some(StateEvent::Volume(50))
    );
    assert_eq!(
        map_event(&PlayerEvent::ShuffleChanged { shuffle: true }),
        Some(StateEvent::Shuffle(true))
    );
    for ((c, t), want) in [
        ((false, false), RepeatMode::Off),
        ((true, false), RepeatMode::Context),
        ((false, true), RepeatMode::Track),
        ((true, true), RepeatMode::Track),
    ] {
        assert_eq!(
            map_event(&PlayerEvent::RepeatChanged {
                context: c,
                track: t
            }),
            Some(StateEvent::Repeat(want))
        );
    }
    assert_eq!(
        map_event(&PlayerEvent::SetQueue {
            context_uri: "spotify:playlist:p".into(),
            current_track: None,
            next_tracks: vec![librespot::playback::player::QueueTrack {
                uri: "spotify:track:n".into(),
                provider: "queue".into()
            }],
            prev_tracks: vec![],
        }),
        Some(StateEvent::Queue {
            context_uri: "spotify:playlist:p".into(),
            next: vec!["spotify:track:n".into()]
        })
    );
    // Events that carry nothing for the state.
    assert_eq!(
        map_event(&PlayerEvent::Preloading { track_id: uri() }),
        None
    );
    assert_eq!(
        map_event(&PlayerEvent::PlayRequestIdChanged { play_request_id: 3 }),
        None
    );
}

#[test]
fn login_errors_are_classified_for_the_fallback_schedule() {
    let k = |kind, text: &str| classify(kind, text).kind;
    assert_eq!(
        k(
            ErrorKind::Unavailable,
            "Service unavailable { Response status code: 503 Service Unavailable }"
        ),
        FailKind::ServiceUnavailable
    );
    assert_eq!(
        k(ErrorKind::Unknown, "login5 returned 503"),
        FailKind::ServiceUnavailable
    );
    assert_eq!(
        k(ErrorKind::PermissionDenied, "PremiumAccountRequired"),
        FailKind::NotPremium
    );
    assert_eq!(
        k(ErrorKind::Unauthenticated, "Bad credentials"),
        FailKind::Rejected
    );
    assert_eq!(
        k(
            ErrorKind::FailedPrecondition,
            "FaultyRequest(INVALID_CREDENTIALS)"
        ),
        FailKind::Rejected
    );
    assert_eq!(k(ErrorKind::DeadlineExceeded, "slow"), FailKind::Network);
    assert_eq!(
        k(ErrorKind::Unknown, "Connection reset by peer"),
        FailKind::Network
    );
    assert_eq!(k(ErrorKind::Internal, "weird"), FailKind::Other);
    let e = classify(ErrorKind::Unavailable, "503");
    assert_eq!(e.message, "503");
}

#[test]
fn stored_login_is_encrypted_and_round_trips() {
    let t = tempfile::tempdir().unwrap();
    let store = LoginStore::new(t.path());
    assert!(store.load().unwrap().is_none());
    let creds = Credentials::with_password("someone", "TOP-SECRET-BLOB-VALUE");
    store.save(&creds).unwrap();
    let raw = std::fs::read(store.path()).unwrap();
    let hay = String::from_utf8_lossy(&raw);
    assert!(!hay.contains("TOP-SECRET-BLOB-VALUE"));
    assert!(!hay.contains("someone"));
    let back = store.load().unwrap().unwrap();
    assert_eq!(back.username.as_deref(), Some("someone"));
    assert_eq!(back.auth_data, creds.auth_data);
    store.clear().unwrap();
    store.clear().unwrap();
    assert!(store.load().unwrap().is_none());
    std::fs::write(store.path(), b"garbage").unwrap();
    assert!(store.load().unwrap_err().contains("librespot-login"));
}
