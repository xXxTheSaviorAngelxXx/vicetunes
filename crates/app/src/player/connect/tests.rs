//! ConnectPlayer and ApiPoller against a mock Web API (real HTTP on 127.0.0.1).

use super::*;
use crate::api::client::{api_with, logged_in_store};
use crate::testutil::{serve, Mock, Recorded, Reply};

fn our() -> OurDevice {
    OurDevice {
        id: "ourid".into(),
        name: "ViceTunes (GTA VI)".into(),
    }
}

fn player(m: &Mock) -> (ConnectPlayer, Arc<StateHub>) {
    let api = Arc::new(api_with(&m.base, "http://127.0.0.1:1", logged_in_store()));
    let hub = StateHub::new(our());
    (ConnectPlayer::new(api, hub.clone()), hub)
}

fn q(r: &Recorded) -> std::collections::HashMap<String, String> {
    url::form_urlencoded::parse(r.query.as_bytes())
        .into_owned()
        .collect()
}

fn body(r: &Recorded) -> serde_json::Value {
    serde_json::from_str(&r.body).unwrap_or(serde_json::Value::Null)
}

const NO_DEVICE: &str = r#"{"error":{"status":404,"message":"Player command failed: No active device found","reason":"NO_ACTIVE_DEVICE"}}"#;

#[tokio::test]
async fn simple_commands_hit_the_right_endpoints() {
    let m = serve(|_, _| Reply::empty(204)).await;
    let (p, _) = player(&m);
    p.pause().await.unwrap();
    p.next().await.unwrap();
    p.prev().await.unwrap();
    p.seek(61_500).await.unwrap();
    p.volume(35).await.unwrap();
    p.volume(250).await.unwrap(); // clamped by the api layer
    p.shuffle(true).await.unwrap();
    p.repeat(RepeatMode::Track).await.unwrap();
    p.add_to_queue("spotify:track:abc").await.unwrap();

    let seen: Vec<(String, String)> = (0..m.count())
        .map(|i| (m.request(i).method, m.request(i).path))
        .collect();
    let want = [
        ("PUT", "/me/player/pause"),
        ("POST", "/me/player/next"),
        ("POST", "/me/player/previous"),
        ("PUT", "/me/player/seek"),
        ("PUT", "/me/player/volume"),
        ("PUT", "/me/player/volume"),
        ("PUT", "/me/player/shuffle"),
        ("PUT", "/me/player/repeat"),
        ("POST", "/me/player/queue"),
    ];
    for (i, (meth, path)) in want.iter().enumerate() {
        assert_eq!(
            (seen[i].0.as_str(), seen[i].1.as_str()),
            (*meth, *path),
            "request {i}"
        );
    }
    assert_eq!(q(&m.request(3))["position_ms"], "61500");
    assert_eq!(q(&m.request(4))["volume_percent"], "35");
    assert_eq!(q(&m.request(5))["volume_percent"], "100");
    assert_eq!(q(&m.request(6))["state"], "true");
    assert_eq!(q(&m.request(7))["state"], "track");
    assert_eq!(q(&m.request(8))["uri"], "spotify:track:abc");
}

#[tokio::test]
async fn play_shapes_the_body_from_uri_and_context() {
    let m = serve(|_, _| Reply::empty(204)).await;
    let (p, _) = player(&m);
    p.play("spotify:track:t1", Some("spotify:playlist:pl1"))
        .await
        .unwrap();
    p.play("spotify:track:t2", None).await.unwrap();
    p.play("https://open.spotify.com/album/al1?si=x", None)
        .await
        .unwrap();
    assert_eq!(m.request(0).path, "/me/player/play");
    assert_eq!(
        body(&m.request(0)),
        serde_json::json!({"context_uri":"spotify:playlist:pl1","offset":{"uri":"spotify:track:t1"}})
    );
    assert_eq!(
        body(&m.request(1)),
        serde_json::json!({"uris":["spotify:track:t2"]})
    );
    assert_eq!(
        body(&m.request(2)),
        serde_json::json!({"context_uri":"spotify:album:al1"})
    );
    // Garbage never reaches the network.
    assert!(matches!(
        p.play("not a uri", None).await,
        Err(PlayerError::Invalid(_))
    ));
    assert!(matches!(
        p.add_to_queue("spotify:album:al1").await,
        Err(PlayerError::Invalid(_))
    ));
    assert_eq!(m.count(), 3);
}

#[tokio::test]
async fn resume_with_no_active_device_wakes_a_computer_and_retries() {
    let m = serve(|_, r| match (r.method.as_str(), r.path.as_str()) {
        ("PUT", "/me/player/play") if !r.query.contains("device_id") => Reply::json(404, NO_DEVICE),
        ("PUT", "/me/player/play") => Reply::empty(204),
        ("GET", "/me/player/devices") => Reply::json(
            200,
            r#"{"devices":[
              {"id":"ourid","name":"ViceTunes (GTA VI)","type":"Computer","is_active":false},
              {"id":"phone1","name":"iPhone","type":"Smartphone","is_active":false},
              {"id":"restricted","name":"Web","type":"Computer","is_restricted":true},
              {"id":"desk1","name":"DESKTOP","type":"Computer","is_active":false}]}"#,
        ),
        _ => Reply::empty(404),
    })
    .await;
    let (p, _) = player(&m);
    p.resume().await.unwrap();
    assert_eq!(m.count(), 3);
    assert_eq!(m.request(2).path, "/me/player/play");
    assert_eq!(
        q(&m.request(2))["device_id"],
        "desk1",
        "prefers a usable computer, never ourselves"
    );
}

#[tokio::test]
async fn no_device_anywhere_is_a_clear_error_and_pause_does_not_wake() {
    let m = serve(|_, r| match r.path.as_str() {
        "/me/player/devices" => Reply::json(200, r#"{"devices":[]}"#),
        _ => Reply::json(404, NO_DEVICE),
    })
    .await;
    let (p, _) = player(&m);
    let e = p.play("spotify:track:t1", None).await.unwrap_err();
    assert!(matches!(e, PlayerError::NoDevice(_)), "{e}");
    let e = p.pause().await.unwrap_err();
    assert!(matches!(e, PlayerError::NoDevice(_)), "{e}");
    assert!(e.to_string().contains("transfer-here"));
}

#[tokio::test]
async fn premium_required_is_passed_through() {
    let m = serve(|_, _| {
        Reply::json(
            403,
            r#"{"error":{"status":403,"message":"Player command failed: Premium required","reason":"PREMIUM_REQUIRED"}}"#,
        )
    })
    .await;
    let (p, _) = player(&m);
    assert!(matches!(
        p.next().await,
        Err(PlayerError::Api(ApiError::PremiumRequired))
    ));
}

#[tokio::test]
async fn transfer_here_finds_our_device_by_id_or_name() {
    let m = serve(|_, r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/me/player/devices") => Reply::json(
            200,
            r#"{"devices":[{"id":"phone1","name":"iPhone","type":"Smartphone"},
                           {"id":"zzz","name":"ViceTunes (GTA VI)","type":"Computer"}]}"#,
        ),
        _ => Reply::empty(204),
    })
    .await;
    let (p, _) = player(&m);
    p.transfer_here().await.unwrap();
    assert_eq!(m.request(1).method, "PUT");
    assert_eq!(m.request(1).path, "/me/player");
    assert_eq!(
        body(&m.request(1)),
        serde_json::json!({"device_ids":["zzz"],"play":true})
    );

    let none = serve(|_, _| {
        Reply::json(
            200,
            r#"{"devices":[{"id":"phone1","name":"iPhone","type":"Smartphone"}]}"#,
        )
    })
    .await;
    let (p2, _) = player(&none);
    let e = p2.transfer_here().await.unwrap_err();
    assert!(matches!(e, PlayerError::NoDevice(_)));
    assert!(e.to_string().contains("ViceTunes (GTA VI)"));
    assert_eq!(none.count(), 1, "no PUT when the device is not online");
}

#[tokio::test(start_paused = true)]
async fn every_command_touches_the_state_hub_and_schedules_polls() {
    let m = serve(|_, _| Reply::empty(204)).await;
    let (p, hub) = player(&m);
    let poller = Arc::new(CountingPoller::default());
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(hub.clone().run_reconciler(
        poller.clone(),
        std::time::Duration::from_secs(3600),
        stop_rx,
    ));
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let base = poller.n();
    p.next().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    assert_eq!(poller.n() - base, 3);
    // The command did not change the state by itself (no optimistic update).
    assert_eq!(hub.current().rev, 0);
    stop_tx.send(true).unwrap();
    task.await.unwrap();
}

#[derive(Default)]
struct CountingPoller(std::sync::atomic::AtomicUsize);

impl CountingPoller {
    fn n(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl Poller for CountingPoller {
    async fn poll(&self) -> Result<Snapshot, PlayerError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Snapshot::nothing())
    }
}

const PLAYER_JSON: &str = r#"{"device":{"id":"ourid","name":"ViceTunes (GTA VI)","type":"Computer","is_active":true,"volume_percent":40},
 "repeat_state":"off","shuffle_state":false,"context":{"type":"playlist","uri":"spotify:playlist:pl1"},
 "progress_ms":1000,"is_playing":true,
 "item":{"type":"track","id":"t1","uri":"spotify:track:t1","name":"Vice City","duration_ms":215000,
 "artists":[{"name":"Emotions"}],"album":{"name":"Welcome","images":[{"url":"https://i/300","width":300}]}}}"#;

#[tokio::test]
async fn poller_builds_a_full_snapshot_and_caches_queue_and_context_name() {
    let m = serve(|_, r| match r.path.as_str() {
        "/me/player" => Reply::json(200, PLAYER_JSON),
        "/me/player/queue" => Reply::json(
            200,
            r#"{"currently_playing":null,"queue":[{"type":"track","id":"n1","uri":"spotify:track:n1","name":"Next One","duration_ms":1000,"artists":[{"name":"X"}]}]}"#,
        ),
        "/playlists/pl1" => Reply::json(200, r#"{"name":"Road Trip"}"#),
        _ => Reply::empty(404),
    })
    .await;
    let api = Arc::new(api_with(&m.base, "http://127.0.0.1:1", logged_in_store()));
    let poller = ApiPoller::new(api, our());
    let s = poller.poll().await.unwrap();
    assert_eq!(s.track.as_ref().unwrap().name, "Vice City");
    assert!(s.device.as_ref().unwrap().is_us);
    assert_eq!(
        s.context.as_ref().unwrap().name.as_deref(),
        Some("Road Trip")
    );
    let queue = s.queue.unwrap();
    assert_eq!(queue[0].name.as_deref(), Some("Next One"));
    assert_eq!(q(&m.request(2))["fields"], "name");
    let after_first = m.count();
    assert_eq!(after_first, 3);

    // Second poll: only /me/player (same track, queue fresh, context name known).
    let s2 = poller.poll().await.unwrap();
    assert!(s2.queue.is_none(), "unchanged queue is not refetched");
    assert_eq!(s2.context.unwrap().name.as_deref(), Some("Road Trip"));
    assert_eq!(m.count(), after_first + 1);
}

#[tokio::test]
async fn poller_nothing_playing_and_unreadable_context() {
    let m = serve(|_, r| match r.path.as_str() {
        "/me/player" => Reply::empty(204),
        _ => Reply::empty(404),
    })
    .await;
    let api = Arc::new(api_with(&m.base, "http://127.0.0.1:1", logged_in_store()));
    let poller = ApiPoller::new(api, our());
    assert_eq!(poller.poll().await.unwrap(), Snapshot::nothing());
    assert_eq!(m.count(), 1, "no queue request without a track");

    // A Spotify-owned playlist answers 404: the context simply has no name.
    let m2 = serve(|_, r| match r.path.as_str() {
        "/me/player" => Reply::json(200, PLAYER_JSON),
        "/me/player/queue" => Reply::json(200, r#"{"queue":[]}"#),
        _ => Reply::json(404, r#"{"error":{"status":404,"message":"Not found."}}"#),
    })
    .await;
    let api2 = Arc::new(api_with(&m2.base, "http://127.0.0.1:1", logged_in_store()));
    let s = ApiPoller::new(api2, our()).poll().await.unwrap();
    assert_eq!(s.context.unwrap().name, None);
}

#[test]
fn wake_target_prefers_computers_and_skips_restricted_and_ourselves() {
    let dev = |id: &str, name: &str, kind: &str, restricted: bool| Device {
        id: Some(id.into()),
        name: name.into(),
        kind: kind.into(),
        is_active: false,
        is_private_session: false,
        is_restricted: restricted,
        volume_percent: None,
        supports_volume: true,
    };
    let list = vec![
        dev("p", "Phone", "Smartphone", false),
        dev("r", "Restricted PC", "Computer", true),
        dev("ourid", "ViceTunes (GTA VI)", "Computer", false),
        dev("c", "Desktop", "Computer", false),
    ];
    assert_eq!(pick_wake_target(&list, &our()).as_deref(), Some("c"));
    assert_eq!(pick_wake_target(&list[..1], &our()).as_deref(), Some("p"));
    assert_eq!(pick_wake_target(&list[1..3], &our()), None);
}

#[tokio::test]
async fn hand_over_transfers_playback_to_a_usable_computer() {
    let m = serve(|_, r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/me/player/devices") => Reply::json(
            200,
            r#"{"devices":[
              {"id":"ourid","name":"ViceTunes (GTA VI)","type":"Computer","is_active":true},
              {"id":"phone1","name":"iPhone","type":"Smartphone","is_active":false},
              {"id":"desk1","name":"DESKTOP","type":"Computer","is_active":false}]}"#,
        ),
        ("PUT", "/me/player") => Reply::empty(204),
        _ => Reply::empty(404),
    })
    .await;
    let (p, _) = player(&m);
    assert_eq!(
        p.hand_over().await.unwrap(),
        HandOver::Transferred("DESKTOP".into())
    );
    let put = m.request(1);
    assert_eq!(
        (put.method.as_str(), put.path.as_str()),
        ("PUT", "/me/player")
    );
    assert_eq!(body(&put)["device_ids"][0], "desk1");
    assert_eq!(body(&put)["play"], true);
}

#[tokio::test]
async fn hand_over_with_only_ourselves_online_does_nothing() {
    let m = serve(|_, r| match r.path.as_str() {
        "/me/player/devices" => Reply::json(
            200,
            r#"{"devices":[{"id":"ourid","name":"ViceTunes (GTA VI)","type":"Computer","is_active":true}]}"#,
        ),
        _ => Reply::empty(404),
    })
    .await;
    let (p, _) = player(&m);
    assert_eq!(p.hand_over().await.unwrap(), HandOver::NoDevice);
    assert_eq!(m.count(), 1, "only the device list was read");
}

#[tokio::test]
async fn play_tracks_sends_a_uris_list_and_wakes_a_device_when_none_is_active() {
    let m = serve(|n, r| match (n, r.path.as_str()) {
        (0, "/me/player/play") => Reply::json(404, NO_DEVICE),
        (1, "/me/player/devices") => Reply::json(
            200,
            r#"{"devices":[{"id":"d1","name":"Desktop","type":"Computer","is_active":false}]}"#,
        ),
        _ => Reply::empty(204),
    })
    .await;
    let (p, _) = player(&m);
    let uris = vec!["spotify:track:a".to_string(), "spotify:track:b".to_string()];
    p.play_tracks(&uris).await.unwrap();
    assert_eq!(
        body(&m.request(0)),
        serde_json::json!({"uris":["spotify:track:a","spotify:track:b"]})
    );
    assert_eq!(q(&m.request(2))["device_id"], "d1");
    assert!(p
        .play_tracks(&["spotify:album:nope".to_string()])
        .await
        .is_err());
}
