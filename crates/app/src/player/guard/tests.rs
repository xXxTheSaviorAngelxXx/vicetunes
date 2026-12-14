use super::*;

fn t(base: Instant, ms: u64) -> Instant {
    base + Duration::from_millis(ms)
}

#[test]
fn a_refused_key_trips_at_once() {
    let mut g = LoadGuard::new();
    assert_eq!(g.load_failed(Instant::now(), true), Some(Trip::KeyRefused));
}

#[test]
fn two_failures_within_ten_seconds_trip() {
    let base = Instant::now();
    let mut g = LoadGuard::new();
    assert_eq!(g.load_failed(t(base, 0), false), None);
    assert_eq!(
        g.load_failed(t(base, 9_900), false),
        Some(Trip::RepeatedFailures)
    );
    // The window starts over after a trip.
    assert_eq!(g.load_failed(t(base, 10_000), false), None);
}

#[test]
fn failures_further_apart_than_the_window_do_not_trip() {
    let base = Instant::now();
    let mut g = LoadGuard::new();
    assert_eq!(g.load_failed(t(base, 0), false), None);
    assert_eq!(g.load_failed(t(base, 10_500), false), None);
    assert_eq!(g.load_failed(t(base, 21_000), false), None);
}

#[test]
fn a_track_that_plays_resets_the_count() {
    let base = Instant::now();
    let mut g = LoadGuard::new();
    assert_eq!(g.load_failed(t(base, 0), false), None);
    g.playing();
    assert_eq!(
        g.load_failed(t(base, 1_000), false),
        None,
        "not consecutive"
    );
    assert_eq!(
        g.load_failed(t(base, 2_000), false),
        Some(Trip::RepeatedFailures)
    );
}

#[test]
fn key_watch_reports_a_fresh_refusal_once() {
    let w = KeyWatch::new();
    assert!(!w.take_recent(KEY_REFUSAL_FRESH), "nothing logged yet");
    w.note_refusal();
    assert!(w.take_recent(KEY_REFUSAL_FRESH));
    assert!(!w.take_recent(KEY_REFUSAL_FRESH), "consumed");
    w.note_refusal();
    std::thread::sleep(Duration::from_millis(30));
    assert!(!w.take_recent(Duration::from_millis(5)), "too old");
}

#[test]
fn observe_recognises_the_librespot_log_line() {
    // Uses the process-wide watch: drain it first, then check both directions.
    let _ = KEYS.take_recent(KEY_REFUSAL_FRESH);
    observe("librespot_core::audio_key", "Unable to load key");
    observe("something_else::audio_key", "fine");
    assert!(!KEYS.take_recent(KEY_REFUSAL_FRESH));
    observe("librespot_core::audio_key", "error audio key 0 1");
    assert!(KEYS.take_recent(KEY_REFUSAL_FRESH));
}
