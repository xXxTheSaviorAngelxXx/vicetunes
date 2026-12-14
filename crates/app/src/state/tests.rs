//! Ordering rules of the state: events vs polls, last touched wins, interpolation, and the
//! reconciler schedule (with tokio's paused clock).

use super::*;
use crate::api::RepeatMode;
use std::sync::atomic::{AtomicUsize, Ordering};

fn our() -> OurDevice {
    OurDevice {
        id: "ourid".into(),
        name: "ViceTunes (GTA VI)".into(),
    }
}

const POLL_INTERVAL: Duration = Duration::from_secs(5);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn track(uri: &str, name: &str, dur: u64) -> TrackInfo {
    TrackInfo {
        id: Some(uri.rsplit(':').next().unwrap().into()),
        uri: uri.into(),
        name: name.into(),
        artists: vec!["Artist".into()],
        album: "Album".into(),
        art_url: Some(format!("https://art/{name}")),
        duration_ms: dur,
    }
}

fn snap(t: Option<TrackInfo>, pos: u64, playing: bool, dev_name: &str, is_us: bool) -> Snapshot {
    Snapshot {
        track: t,
        position_ms: pos,
        is_playing: playing,
        shuffle: false,
        repeat: RepeatMode::Off,
        volume: Some(50),
        device: Some(DeviceInfo {
            id: Some(if is_us {
                "ourid".into()
            } else {
                "other".into()
            }),
            name: dev_name.into(),
            kind: "Computer".into(),
            is_us,
        }),
        context: None,
        queue: None,
    }
}

fn model() -> (StateModel, Instant) {
    let t0 = Instant::now();
    (StateModel::new(our(), t0), t0)
}

fn play(m: &mut StateModel, uri: &str, pos: u64, at: Instant) {
    m.apply_event(StateEvent::TrackMeta(track(uri, "Song", 200_000)), at);
    m.apply_event(
        StateEvent::Playing {
            uri: uri.into(),
            position_ms: pos,
        },
        at,
    );
}

#[test]
fn event_sets_state_and_marks_us_active() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 5_000, t0);
    let s = m.state();
    assert!(s.is_playing);
    assert!(s.is_ours());
    assert_eq!(s.track.as_ref().unwrap().name, "Song");
    assert_eq!(s.last_change.unwrap().source, ChangeSource::Event);
    assert_eq!(s.position_at_time(t0 + ms(2_000)), 7_000);
}

#[test]
fn metadata_may_arrive_before_or_after_playing() {
    let (mut m, t0) = model();
    // After: placeholder first, then enriched.
    m.apply_event(
        StateEvent::Playing {
            uri: "spotify:track:a".into(),
            position_ms: 0,
        },
        t0,
    );
    assert_eq!(m.state().track.as_ref().unwrap().name, "");
    m.apply_event(
        StateEvent::TrackMeta(track("spotify:track:a", "A", 1000)),
        t0,
    );
    assert_eq!(m.state().track.as_ref().unwrap().name, "A");
    // Before: metadata for the next track is cached and used when it starts.
    m.apply_event(
        StateEvent::TrackMeta(track("spotify:track:b", "B", 1000)),
        t0,
    );
    assert_eq!(m.state().track.as_ref().unwrap().name, "A");
    m.apply_event(
        StateEvent::Loading {
            uri: "spotify:track:b".into(),
            position_ms: 0,
        },
        t0,
    );
    assert_eq!(m.state().track.as_ref().unwrap().name, "B");
}

#[test]
fn poll_that_started_before_an_event_is_discarded() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0 + ms(1000));
    // Request sent at +900 (before the event at +1000), answered at +1500: it still shows the old world.
    let old = snap(None, 0, false, "x", false);
    let out = m.apply_poll(old, t0 + ms(900), t0 + ms(1500));
    assert_eq!(out, PollOutcome::Stale);
    assert!(m.state().is_playing, "event must survive the stale poll");
}

#[test]
fn poll_inside_the_settle_window_is_discarded_after_it_applies() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    let paused = snap(
        Some(track("spotify:track:a", "Song", 200_000)),
        0,
        false,
        "ViceTunes (GTA VI)",
        true,
    );
    assert_eq!(
        m.apply_poll(paused.clone(), t0 + ms(100), t0 + ms(200)),
        PollOutcome::Stale
    );
    assert!(m.state().is_playing);
    let out = m.apply_poll(paused, t0 + ms(400), t0 + ms(500));
    assert_eq!(out, PollOutcome::Applied { changed: true });
    assert!(!m.state().is_playing);
    assert_eq!(m.state().last_change.unwrap().source, ChangeSource::Poll);
}

#[test]
fn commands_only_touch_they_never_change_fields() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    let rev = m.state().rev;
    m.touch(t0 + ms(1000));
    assert_eq!(m.state().rev, rev);
    assert!(m.state().is_playing);
    // A poll that started before the command and says "paused" must not win...
    let paused = snap(
        Some(track("spotify:track:a", "Song", 200_000)),
        0,
        false,
        "ViceTunes (GTA VI)",
        true,
    );
    assert_eq!(
        m.apply_poll(paused.clone(), t0 + ms(900), t0 + ms(1100)),
        PollOutcome::Stale
    );
    // ...one that started after the settle time does.
    assert!(matches!(
        m.apply_poll(paused, t0 + ms(1400), t0 + ms(1500)),
        PollOutcome::Applied { changed: true }
    ));
    assert!(!m.state().is_playing);
}

#[test]
fn last_touched_wins_between_phone_and_game() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    // The phone skips: our player has not told us yet, but the poll (later than the last touch) shows it.
    let phone_skip = snap(
        Some(track("spotify:track:b", "B", 100_000)),
        0,
        true,
        "ViceTunes (GTA VI)",
        true,
    );
    assert!(matches!(
        m.apply_poll(phone_skip, t0 + ms(2000), t0 + ms(2100)),
        PollOutcome::Applied { changed: true }
    ));
    assert_eq!(m.state().track.as_ref().unwrap().uri, "spotify:track:b");
    // Then the game skips: the event is newer and wins...
    play(&mut m, "spotify:track:c", 0, t0 + ms(3000));
    assert_eq!(m.state().track.as_ref().unwrap().uri, "spotify:track:c");
    // ...and the phone's earlier answer (request sent before the event) no longer counts.
    let late = snap(
        Some(track("spotify:track:b", "B", 100_000)),
        50_000,
        true,
        "ViceTunes (GTA VI)",
        true,
    );
    assert_eq!(
        m.apply_poll(late, t0 + ms(2900), t0 + ms(3200)),
        PollOutcome::Stale
    );
    assert_eq!(m.state().track.as_ref().unwrap().uri, "spotify:track:c");
}

#[test]
fn another_device_taking_over_is_seen_by_the_poll() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    let other = snap(
        Some(track("spotify:track:z", "Z", 100_000)),
        30_000,
        true,
        "Alex's iPhone",
        false,
    );
    m.apply_poll(other, t0 + ms(5000), t0 + ms(5100));
    let s = m.state();
    assert!(!s.is_ours());
    assert_eq!(s.device.as_ref().unwrap().name, "Alex's iPhone");
    assert_eq!(s.track.as_ref().unwrap().uri, "spotify:track:z");
    // Nothing active at all (HTTP 204).
    m.apply_poll(Snapshot::nothing(), t0 + ms(10_000), t0 + ms(10_100));
    assert!(m.state().device.is_none() && m.state().track.is_none() && !m.state().is_playing);
}

#[test]
fn position_interpolates_only_while_playing_and_clamps() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 10_000, t0);
    assert_eq!(m.state().position_at_time(t0 + ms(3_000)), 13_000);
    assert_eq!(m.state().position_at_time(t0 + ms(500_000)), 200_000); // clamped to the duration
    m.apply_event(
        StateEvent::Paused {
            uri: "spotify:track:a".into(),
            position_ms: 13_000,
        },
        t0 + ms(3_000),
    );
    assert_eq!(m.state().position_at_time(t0 + ms(60_000)), 13_000);
}

#[test]
fn poll_position_within_tolerance_keeps_our_anchor_beyond_it_reanchors() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    m.apply_event(StateEvent::Volume(50), t0);
    let t = Some(track("spotify:track:a", "Song", 200_000));
    let rev = m.state().rev;
    // At +10 s we interpolate 10 000; the API says 10 900: jitter, nothing changes.
    let out = m.apply_poll(
        snap(t.clone(), 10_900, true, "ViceTunes (GTA VI)", true),
        t0 + ms(10_000),
        t0 + ms(10_000),
    );
    assert_eq!(out, PollOutcome::Applied { changed: false });
    assert_eq!(m.state().rev, rev);
    assert_eq!(m.state().position_ms, 0);
    // Someone seeked on the phone: 60 000 while we think 20 000.
    let out = m.apply_poll(
        snap(t, 60_000, true, "ViceTunes (GTA VI)", true),
        t0 + ms(19_800),
        t0 + ms(20_200),
    );
    assert_eq!(out, PollOutcome::Applied { changed: true });
    // Anchored at the middle of the request.
    assert_eq!(m.state().position_ms, 60_000);
    assert_eq!(m.state().position_at, t0 + ms(20_000));
    assert_eq!(m.state().position_at_time(t0 + ms(21_000)), 61_000);
}

#[test]
fn rev_only_moves_on_visible_change() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    m.apply_event(StateEvent::Volume(50), t0 + ms(1));
    let r = m.state().rev;
    assert!(!m.apply_event(StateEvent::Volume(50), t0 + ms(2)));
    assert!(!m.apply_event(StateEvent::Shuffle(false), t0 + ms(2)));
    assert_eq!(m.state().rev, r);
    assert!(m.apply_event(StateEvent::Shuffle(true), t0 + ms(3)));
    assert!(m.apply_event(StateEvent::Repeat(RepeatMode::Track), t0 + ms(3)));
    assert_eq!(m.state().rev, r + 2);
}

#[test]
fn volume_rounding_difference_is_not_a_change() {
    let (mut m, t0) = model();
    play(&mut m, "spotify:track:a", 0, t0);
    m.apply_event(StateEvent::Volume(40), t0);
    let mut s = snap(
        Some(track("spotify:track:a", "Song", 200_000)),
        2000,
        true,
        "ViceTunes (GTA VI)",
        true,
    );
    s.volume = Some(41);
    assert_eq!(
        m.apply_poll(s.clone(), t0 + ms(2000), t0 + ms(2001)),
        PollOutcome::Applied { changed: false }
    );
    s.volume = Some(70);
    assert_eq!(
        m.apply_poll(s, t0 + ms(3000), t0 + ms(3001)),
        PollOutcome::Applied { changed: true }
    );
    assert_eq!(m.state().volume, Some(70));
}

#[test]
fn queue_events_keep_names_learned_from_polls_and_context_name_survives() {
    let (mut m, t0) = model();
    let mut s = snap(
        Some(track("spotify:track:a", "Song", 200_000)),
        0,
        true,
        "ViceTunes (GTA VI)",
        true,
    );
    s.context = Some(ContextInfo {
        uri: "spotify:playlist:p".into(),
        name: Some("Road Trip".into()),
    });
    s.queue = Some(vec![QueueItem {
        uri: "spotify:track:n1".into(),
        name: Some("Next One".into()),
        artists: vec!["X".into()],
        art_url: None,
    }]);
    m.apply_poll(s.clone(), t0, t0);
    // An event with the same queue (URIs only) must not wipe the names.
    m.apply_event(
        StateEvent::Queue {
            context_uri: "spotify:playlist:p".into(),
            next: vec!["spotify:track:n1".into(), "spotify:track:n2".into()],
        },
        t0 + ms(10),
    );
    let q = &m.state().queue;
    assert_eq!(q[0].name.as_deref(), Some("Next One"));
    assert_eq!(q[1].name, None);
    // A later poll without a context name keeps the one we know.
    s.context = Some(ContextInfo {
        uri: "spotify:playlist:p".into(),
        name: None,
    });
    s.queue = None;
    m.apply_poll(s, t0 + ms(2000), t0 + ms(2000));
    assert_eq!(
        m.state().context.as_ref().unwrap().name.as_deref(),
        Some("Road Trip")
    );
}

#[test]
fn snapshot_from_web_api_json() {
    let p: api::PlaybackState = serde_json::from_str(
        r#"{"device":{"id":"ourid","name":"ViceTunes (GTA VI)","type":"Computer","is_active":true,"volume_percent":35},
        "repeat_state":"context","shuffle_state":true,"context":{"type":"playlist","uri":"spotify:playlist:p"},
        "progress_ms":42000,"is_playing":true,
        "item":{"type":"track","id":"t1","uri":"spotify:track:t1","name":"Vice City","duration_ms":215000,
          "artists":[{"name":"Emotions"},{"name":"B"}],
          "album":{"name":"Welcome","images":[{"url":"https://i/640","width":640},{"url":"https://i/300","width":300},{"url":"https://i/64","width":64}]}}}"#,
    )
    .unwrap();
    let s = Snapshot::from_api(Some(&p), &our());
    let t = s.track.unwrap();
    assert_eq!(t.name, "Vice City");
    assert_eq!(t.artists, vec!["Emotions", "B"]);
    assert_eq!(t.album, "Welcome");
    // The smallest image that is at least as wide as the 340 px Now Playing cover.
    assert_eq!(t.art_url.as_deref(), Some("https://i/640"));
    assert_eq!(s.position_ms, 42_000);
    assert!(s.is_playing && s.shuffle);
    assert_eq!(s.repeat, RepeatMode::Context);
    assert_eq!(s.volume, Some(35));
    assert!(s.device.unwrap().is_us);
    assert_eq!(s.context.unwrap().uri, "spotify:playlist:p");
    // Matching by name works too (the id may differ).
    let mut other = p.clone();
    other.device.as_mut().unwrap().id = Some("different".into());
    assert!(
        Snapshot::from_api(Some(&other), &our())
            .device
            .unwrap()
            .is_us
    );
    other.device.as_mut().unwrap().name = "Phone".into();
    assert!(
        !Snapshot::from_api(Some(&other), &our())
            .device
            .unwrap()
            .is_us
    );
    assert_eq!(Snapshot::from_api(None, &our()), Snapshot::nothing());
}

// ---- the reconciler schedule -------------------------------------------------------------------

struct FakePoller {
    calls: Mutex<Vec<Instant>>,
    reply: Mutex<Snapshot>,
    count: AtomicUsize,
}

impl FakePoller {
    fn new(reply: Snapshot) -> Arc<FakePoller> {
        Arc::new(FakePoller {
            calls: Mutex::new(Vec::new()),
            reply: Mutex::new(reply),
            count: AtomicUsize::new(0),
        })
    }
    fn n(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Poller for FakePoller {
    async fn poll(&self) -> Result<Snapshot, PlayerError> {
        self.calls.lock().unwrap().push(Instant::now());
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(self.reply.lock().unwrap().clone())
    }
}

#[tokio::test(start_paused = true)]
async fn reconciler_polls_every_interval() {
    let hub = StateHub::new(our());
    let fake = FakePoller::new(Snapshot::nothing());
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(
        hub.clone()
            .run_reconciler(fake.clone(), POLL_INTERVAL, stop_rx),
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fake.n(), 1, "first poll right at the start");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(fake.n(), 2);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(fake.n(), 4);
    stop_tx.send(true).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn event_triggers_one_extra_poll_about_a_second_later_and_commands_three() {
    let hub = StateHub::new(our());
    let fake = FakePoller::new(Snapshot::nothing());
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(hub.clone().run_reconciler(
        fake.clone(),
        Duration::from_secs(3600),
        stop_rx,
    ));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(fake.n(), 1);

    hub.event(StateEvent::Shuffle(true));
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        fake.n(),
        1,
        "not yet: the poll waits for the Web API to catch up"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.n(), 2);

    hub.command_sent();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(fake.n(), 5, "a command is followed by three polls");
    stop_tx.send(true).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn hub_publishes_changes_to_subscribers() {
    let hub = StateHub::new(our());
    let mut rx = hub.subscribe();
    hub.event(StateEvent::Playing {
        uri: "spotify:track:a".into(),
        position_ms: 1000,
    });
    rx.changed().await.unwrap();
    let st = rx.borrow().clone();
    assert!(st.is_playing && st.is_ours());
    // An event that changes nothing does not wake subscribers.
    hub.event(StateEvent::Shuffle(false));
    assert!(!rx.has_changed().unwrap());
}

#[tokio::test(start_paused = true)]
async fn a_poll_started_after_the_event_settled_lets_the_other_side_win() {
    // The fake always reports "paused on us"; an event says playing. The poll right after the event
    // is inside the settle window of a later touch and must be retried, never applied early.
    let hub = StateHub::new(our());
    let mut s = snap(
        Some(track("spotify:track:a", "Song", 200_000)),
        0,
        false,
        "ViceTunes (GTA VI)",
        true,
    );
    s.volume = Some(50);
    let fake = FakePoller::new(s);
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(hub.clone().run_reconciler(
        fake.clone(),
        Duration::from_secs(3600),
        stop_rx,
    ));
    tokio::time::sleep(Duration::from_millis(10)).await;
    hub.event(StateEvent::Playing {
        uri: "spotify:track:a".into(),
        position_ms: 0,
    });
    // A command touches again 300 ms later; polls scheduled for the event (+1 s) are fine, the
    // command's own polls come after their settle time.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(hub.current().is_playing);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // The poll at +1 s (started well after the event) says paused: the other side wins.
    assert!(!hub.current().is_playing);
    stop_tx.send(true).unwrap();
    task.await.unwrap();
}

/// A poller that fails (or works) on demand.
struct FlakyPoller {
    ok: std::sync::atomic::AtomicBool,
    count: AtomicUsize,
}

impl FlakyPoller {
    fn new(ok: bool) -> Arc<FlakyPoller> {
        Arc::new(FlakyPoller {
            ok: std::sync::atomic::AtomicBool::new(ok),
            count: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl Poller for FlakyPoller {
    async fn poll(&self) -> Result<Snapshot, PlayerError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        if self.ok.load(Ordering::SeqCst) {
            Ok(Snapshot::nothing())
        } else {
            Err(PlayerError::Api(crate::api::ApiError::Network(
                "down".into(),
            )))
        }
    }
}

#[tokio::test(start_paused = true)]
async fn failed_polls_are_published_and_back_off() {
    let hub = StateHub::new(our());
    let mut err_rx = hub.poll_error();
    let poller = FlakyPoller::new(false);
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(
        hub.clone()
            .run_reconciler(poller.clone(), POLL_INTERVAL, stop_rx),
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(err_rx.has_changed().unwrap(), "the failure is published");
    assert!(err_rx.borrow_and_update().is_some());
    // Failure 1 -> next poll after 2x, failure 2 -> 4x, failure 3 -> 8x the interval.
    tokio::time::sleep(Duration::from_secs(10) + Duration::from_millis(100)).await;
    assert_eq!(poller.count.load(Ordering::SeqCst), 2);
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(poller.count.load(Ordering::SeqCst), 3);
    // The same failure again does not wake watchers.
    assert!(!err_rx.has_changed().unwrap());
    // Recovery clears it and returns to the normal interval.
    poller.ok.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(40)).await;
    assert!(err_rx.has_changed().unwrap());
    assert!(err_rx.borrow_and_update().is_none());
    let n = poller.count.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(poller.count.load(Ordering::SeqCst), n + 1);
    stop_tx.send(true).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn idle_ui_polls_less_often_and_waking_polls_at_once() {
    let hub = StateHub::new(our());
    let fake = FakePoller::new(Snapshot::nothing());
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(
        hub.clone()
            .run_reconciler(fake.clone(), POLL_INTERVAL, stop_rx),
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fake.n(), 1);
    hub.set_idle(true);
    // The poll already scheduled (at +5 s) still happens; after it the interval is 3x.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let after_first = fake.n();
    tokio::time::sleep(Duration::from_secs(13)).await;
    assert_eq!(fake.n(), after_first, "nothing within 3 x 5 s while idle");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(fake.n(), after_first + 1);
    // Becoming visible again polls right away.
    hub.set_idle(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fake.n(), after_first + 2);
    stop_tx.send(true).unwrap();
    task.await.unwrap();
}
