//! The real backend against fakes: a scripted Web API server (like the API's own tests), a
//! recording player and a hand-fed state hub. Covers snapshot and action mapping, lazy loading,
//! stale search results, failure messages, the degraded state, and that nothing the UI calls ever
//! waits for the network.

use super::*;
use crate::api::client::{api_with, logged_in_store};
use crate::config::PlayerBackend;
use crate::player::supervisor::{BackendStatus, FailKind};
use crate::player::HandOver;
use crate::state::{ContextInfo, DeviceInfo, OurDevice, QueueItem, Snapshot, TrackInfo};
use crate::testutil::{serve, Mock, Recorded, Reply};
use async_trait::async_trait;

// ---- fakes ----------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ok,
    Unavailable,
    NoDevice,
}

struct FakePlayer {
    name: &'static str,
    calls: Arc<Mutex<Vec<String>>>,
    mode: Mutex<Mode>,
    delay: Duration,
}

impl FakePlayer {
    fn new(name: &'static str, calls: Arc<Mutex<Vec<String>>>) -> Arc<FakePlayer> {
        Arc::new(FakePlayer {
            name,
            calls,
            mode: Mutex::new(Mode::Ok),
            delay: Duration::ZERO,
        })
    }
    fn set(&self, m: Mode) {
        *self.mode.lock().unwrap() = m;
    }
    async fn rec(&self, what: String) -> Result<(), PlayerError> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.calls
            .lock()
            .unwrap()
            .push(format!("{}:{what}", self.name));
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode::Ok => Ok(()),
            Mode::Unavailable => Err(PlayerError::Unavailable {
                backend: "librespot",
                reason: "not running".into(),
            }),
            Mode::NoDevice => Err(PlayerError::NoDevice("none".into())),
        }
    }
}

#[async_trait]
impl Player for FakePlayer {
    fn kind(&self) -> BackendKind {
        BackendKind::Connect
    }
    async fn play(&self, uri: &str, ctx: Option<&str>) -> Result<(), PlayerError> {
        self.rec(format!("play {uri} ctx={}", ctx.unwrap_or("-")))
            .await
    }
    async fn play_tracks(&self, uris: &[String]) -> Result<(), PlayerError> {
        self.rec(format!("tracks {}", uris.join(","))).await
    }
    async fn pause(&self) -> Result<(), PlayerError> {
        self.rec("pause".into()).await
    }
    async fn resume(&self) -> Result<(), PlayerError> {
        self.rec("resume".into()).await
    }
    async fn seek(&self, ms: u64) -> Result<(), PlayerError> {
        self.rec(format!("seek {ms}")).await
    }
    async fn next(&self) -> Result<(), PlayerError> {
        self.rec("next".into()).await
    }
    async fn prev(&self) -> Result<(), PlayerError> {
        self.rec("prev".into()).await
    }
    async fn volume(&self, p: u8) -> Result<(), PlayerError> {
        self.rec(format!("vol {p}")).await
    }
    async fn shuffle(&self, on: bool) -> Result<(), PlayerError> {
        self.rec(format!("shuffle {on}")).await
    }
    async fn repeat(&self, m: api::RepeatMode) -> Result<(), PlayerError> {
        self.rec(format!("repeat {}", m.as_str())).await
    }
    async fn add_to_queue(&self, uri: &str) -> Result<(), PlayerError> {
        self.rec(format!("queue {uri}")).await
    }
    async fn transfer_here(&self) -> Result<(), PlayerError> {
        self.rec("transfer_here".into()).await
    }
    async fn hand_over(&self) -> Result<HandOver, PlayerError> {
        Ok(HandOver::NoDevice)
    }
}

const OURS: &str = "oursoursoursoursoursoursoursoursoursours";

fn our() -> OurDevice {
    OurDevice {
        id: OURS.into(),
        name: "ViceTunes (GTA VI)".into(),
    }
}

fn status(active: Option<BackendKind>, degraded: bool, kind: Option<FailKind>) -> BackendStatus {
    BackendStatus {
        mode: PlayerBackend::Librespot,
        active,
        fallback_reason: None,
        fail_kind: kind,
        attempts: 0,
        retry_at: None,
        degraded,
        note: None,
        moved_to: None,
    }
}

struct Rig {
    b: SpotifyBackend,
    hub: Arc<StateHub>,
    local: Arc<FakePlayer>,
    remote: Arc<FakePlayer>,
    calls: Arc<Mutex<Vec<String>>>,
    status_tx: watch::Sender<BackendStatus>,
    m: Mock,
    dir: tempfile::TempDir,
}

async fn rig_with(router: impl Fn(usize, &Recorded) -> Reply + Send + Sync + 'static) -> Rig {
    let m = serve(router).await;
    let api = Arc::new(api_with(&m.base, &m.base, logged_in_store()));
    let hub = StateHub::new(our());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let local = FakePlayer::new("local", calls.clone());
    let remote = FakePlayer::new("remote", calls.clone());
    let (status_tx, status_rx) = watch::channel(status(Some(BackendKind::Librespot), false, None));
    let deps = Arc::new(Deps {
        api,
        hub: hub.clone(),
        player: local.clone(),
        remote: remote.clone(),
        status: status_rx,
    });
    let dir = tempfile::tempdir().unwrap();
    let b = SpotifyBackend::with_deps(
        Handle::current(),
        dir.path().to_path_buf(),
        deps,
        Policy {
            allow_insecure: true,
        },
        Duration::from_millis(250),
    );
    Rig {
        b,
        hub,
        local,
        remote,
        calls,
        status_tx,
        m,
        dir,
    }
}

async fn rig() -> Rig {
    rig_with(|_, r| default_router(r)).await
}

fn default_router(r: &Recorded) -> Reply {
    match r.path.as_str() {
        "/me/playlists" => Reply::json(200, &page(&[playlist(1), playlist(2)], 2, 0, false)),
        "/me/tracks" => Reply::json(200, &page(&[saved(1)], 1, 0, false)),
        "/me/albums" => Reply::json(200, &page(&[], 0, 0, false)),
        "/me/player/devices" => Reply::json(
            200,
            &format!(
                r#"{{"devices":[{{"id":"{OURS}","name":"ViceTunes (GTA VI)","type":"Computer","is_active":false}},
                {{"id":"phone1","name":"iPhone","type":"Smartphone","is_active":true,"volume_percent":40}}]}}"#
            ),
        ),
        _ => Reply::empty(404),
    }
}

fn page(items: &[String], total: usize, offset: usize, next: bool) -> String {
    format!(
        r#"{{"href":"x","limit":50,"offset":{offset},"total":{total},"next":{},"items":[{}]}}"#,
        if next {
            r#""https://api.example/next""#
        } else {
            "null"
        },
        items.join(",")
    )
}

fn playlist(i: usize) -> String {
    format!(
        r#"{{"id":"pl{i}","name":"List {i}","uri":"spotify:playlist:pl{i}","images":[{{"url":"https://i.example/pl{i}","width":300,"height":300}}],
        "owner":{{"id":"u"}},"items":{{"total":{i}}}}}"#
    )
}

fn track_json(i: usize) -> String {
    format!(
        r#"{{"id":"tr{i}","name":"Song {i}","uri":"spotify:track:tr{i}","duration_ms":200000,"type":"track",
        "artists":[{{"id":"a1","name":"Artist"}}],
        "album":{{"id":"al1","name":"Album","images":[{{"url":"https://i.example/al1","width":300,"height":300}}],"artists":[]}}}}"#
    )
}

fn saved(i: usize) -> String {
    format!(
        r#"{{"added_at":"2025-01-01T00:00:00Z","track":{}}}"#,
        track_json(i)
    )
}

fn entry(i: usize) -> String {
    format!(
        r#"{{"added_at":"x","is_local":false,"item":{}}}"#,
        track_json(i)
    )
}

fn q(r: &Recorded) -> std::collections::HashMap<String, String> {
    url::form_urlencoded::parse(r.query.as_bytes())
        .into_owned()
        .collect()
}

fn calls(r: &Rig) -> Vec<String> {
    r.calls.lock().unwrap().clone()
}

async fn until(what: &str, cond: impl FnMut() -> bool) {
    until_for(what, 300, cond).await
}

/// Like `until`, with `tries` x 10 ms of patience.
async fn until_for(what: &str, tries: usize, mut cond: impl FnMut() -> bool) {
    for _ in 0..tries {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

fn track_info(i: usize) -> TrackInfo {
    TrackInfo {
        id: Some(format!("tr{i}")),
        uri: format!("spotify:track:tr{i}"),
        name: format!("Song {i}"),
        artists: vec!["Artist".into()],
        album: "Album".into(),
        art_url: Some("https://i.example/640".into()),
        duration_ms: 200_000,
    }
}

fn snap(track: Option<TrackInfo>, playing: bool, ours: bool) -> Snapshot {
    Snapshot {
        track,
        position_ms: 30_000,
        is_playing: playing,
        shuffle: false,
        repeat: api::RepeatMode::Off,
        volume: Some(40),
        device: Some(DeviceInfo {
            id: Some(if ours { OURS.into() } else { "phone1".into() }),
            name: if ours {
                "ViceTunes (GTA VI)".into()
            } else {
                "iPhone".into()
            },
            kind: if ours {
                "Computer".into()
            } else {
                "Smartphone".into()
            },
            is_us: ours,
        }),
        context: Some(ContextInfo {
            uri: "spotify:playlist:pl1".into(),
            name: Some("List 1".into()),
        }),
        queue: Some(vec![
            QueueItem {
                uri: "spotify:track:tr7".into(),
                name: Some("Song 7".into()),
                artists: vec!["Artist".into()],
                art_url: Some("https://i.example/q7".into()),
            },
            QueueItem {
                uri: "spotify:track:tr8".into(),
                name: Some("Song 8".into()),
                artists: vec![],
                art_url: None,
            },
        ]),
    }
}

fn feed(r: &Rig, s: Snapshot) {
    let now = tokio::time::Instant::now();
    r.hub.apply_poll(s, now, now);
}

fn pl(id: &str) -> ItemRef {
    ItemRef {
        kind: ItemKind::Playlist,
        id: id.into(),
    }
}

// ---- snapshots ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_is_a_snapshot_of_the_state_hub() {
    let r = rig().await;
    let idle = r.b.playback();
    assert!(idle.track.is_none() && !idle.playing && idle.local_ok);

    let rev = r.b.revision();
    feed(&r, snap(Some(track_info(1)), true, false));
    until("revision to move", || r.b.revision() != rev).await;
    let p = r.b.playback();
    let t = p.track.clone().unwrap();
    assert_eq!(
        (t.title.as_str(), t.artist.as_str(), t.album.as_str()),
        ("Song 1", "Artist", "Album")
    );
    assert_eq!(t.cover.as_deref(), Some("https://i.example/640"));
    assert!(p.playing && p.is_remote() && p.can_play_here());
    assert_eq!(p.volume, 40);
    assert_eq!(p.context_name.as_deref(), Some("List 1"));
    let d = p.device.clone().unwrap();
    assert_eq!(
        (d.name.as_str(), d.kind, d.is_this),
        ("iPhone", DeviceKind::Phone, false)
    );
    assert!(p.position_ms >= 30_000);

    let qv = r.b.queue();
    assert_eq!(qv.context_name, "List 1");
    assert!(
        qv.user_queue.is_empty(),
        "the Web API does not say what was added by hand"
    );
    assert_eq!(qv.upcoming.len(), 2);
    assert_eq!(qv.upcoming[0].title, "Song 7");
    assert_eq!(
        qv.upcoming[0].cover.as_deref(),
        Some("https://i.example/q7")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_revision_moves_only_for_real_changes() {
    let r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, true));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rev = r.b.revision();
    // The same state again, and time passing: nothing to redraw (the position is extrapolated).
    for _ in 0..5 {
        feed(&r, snap(Some(track_info(1)), true, true));
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(r.b.revision(), rev, "identical polls must not wake the UI");
    // A real change does.
    feed(&r, snap(Some(track_info(2)), true, true));
    until("revision after a track change", || r.b.revision() != rev).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_never_claims_to_play_here_while_the_player_is_degraded() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, true));
    assert!(r.b.playback().playing && r.b.playback().local_ok);
    assert!(r.b.notice().is_none());

    let mut s = status(
        Some(BackendKind::Librespot),
        true,
        Some(FailKind::KeyRefused),
    );
    s.moved_to = Some("Living Room".into());
    r.status_tx.send(s).unwrap();
    until("degraded notice", || r.b.notice().is_some()).await;
    let n = r.b.notice().unwrap();
    assert_eq!(n.kind, NoticeKind::PlayerDegraded);
    assert!(
        n.title.contains("won't stream") && n.detail.contains("Living Room"),
        "{n:?}"
    );
    let p = r.b.playback();
    assert!(
        !p.playing,
        "the last event said playing, but Spotify refused the audio"
    );
    assert!(!p.local_ok, "Play here is not offered");
    let devs = r.b.devices();
    assert_eq!(
        devs.iter().find(|d| d.is_this).unwrap().note,
        "Can't play audio"
    );

    // Nothing that needs audio on this PC is sent; the reason is shown instead.
    let before = calls(&r).len();
    r.b.play_pause();
    r.b.play_item(&pl("pl1"));
    r.b.transfer_to(OURS);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(calls(&r).len(), before, "{:?}", calls(&r));
    assert_eq!(r.b.notice().unwrap().kind, NoticeKind::PlayerDegraded);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn degraded_playback_moved_to_another_device_can_be_controlled_again() {
    let mut r = rig().await;
    r.status_tx
        .send(status(
            Some(BackendKind::Connect),
            true,
            Some(FailKind::KeyRefused),
        ))
        .unwrap();
    feed(&r, snap(Some(track_info(1)), true, false));
    until("status seen", || r.b.notice().is_some()).await;
    r.b.next();
    until("next sent", || !calls(&r).is_empty()).await;
    assert_eq!(calls(&r), ["local:next"]);
    // Playback is on the iPhone; the player stays unable to play here.
    assert!(!r.b.playback().local_ok);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_problems_get_short_plain_notices() {
    let r = rig().await;
    for (kind, want) in [
        (FailKind::NoCredentials, NoticeKind::PlayerOff),
        (FailKind::NotPremium, NoticeKind::PlayerOff),
        (FailKind::KeyRefused, NoticeKind::PlayerDegraded),
    ] {
        r.status_tx
            .send(status(None, kind.is_degraded(), Some(kind)))
            .unwrap();
        until("notice", || r.b.notice().is_some_and(|n| n.kind == want)).await;
    }
    r.status_tx
        .send(status(Some(BackendKind::Librespot), false, None))
        .unwrap();
    until("notice gone", || r.b.notice().is_none()).await;

    // A failed poll (offline, login expired) is shown while it lasts.
    r.hub
        .set_poll_error(Some(Arc::new(PlayerError::Api(api::ApiError::Network(
            "tcp connect error".into(),
        )))));
    until("offline", || {
        r.b.notice().is_some_and(|n| n.kind == NoticeKind::Offline)
    })
    .await;
    r.hub
        .set_poll_error(Some(Arc::new(PlayerError::Api(api::ApiError::Auth(
            crate::auth::AuthError::ReauthRequired("invalid_grant".into()),
        )))));
    until("expired", || {
        r.b.notice()
            .is_some_and(|n| n.kind == NoticeKind::LoginExpired)
    })
    .await;
    r.hub.set_poll_error(None);
    until("recovered", || r.b.notice().is_none()).await;
}

// ---- actions ------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn presses_become_the_right_player_calls() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, true));
    let b = &mut r.b;
    b.play_pause(); // playing -> pause
    b.next();
    b.previous();
    b.set_shuffle(true);
    b.set_repeat(RepeatMode::All);
    b.set_repeat(RepeatMode::One);
    b.play_item(&pl("pl1"));
    b.play_item(&ItemRef {
        kind: ItemKind::Album,
        id: "al1".into(),
    });
    b.play_item(&ItemRef {
        kind: ItemKind::Artist,
        id: "ar1".into(),
    });
    b.play_item(&ItemRef {
        kind: ItemKind::Track,
        id: "tr5".into(),
    });
    b.play_item(&ItemRef {
        kind: ItemKind::Track,
        id: "episode:ep1".into(),
    });
    until("all sent", || r.calls.lock().unwrap().len() >= 11).await;
    assert_eq!(
        calls(&r),
        [
            "local:pause",
            "local:next",
            "local:prev",
            "local:shuffle true",
            "local:repeat context",
            "local:repeat track",
            "local:play spotify:playlist:pl1 ctx=-",
            "local:play spotify:album:al1 ctx=-",
            "local:play spotify:artist:ar1 ctx=-",
            "local:play spotify:track:tr5 ctx=-",
            "local:play spotify:episode:ep1 ctx=-",
        ]
    );
    // not playing -> resume
    feed(&r, snap(Some(track_info(1)), false, true));
    until("paused", || !r.b.playback().playing).await;
    r.b.play_pause();
    until("resume sent", || calls(&r).len() >= 12).await;
    assert_eq!(calls(&r)[11], "local:resume");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn volume_and_seek_show_at_once_and_are_merged() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), false, true));
    for v in [45, 50, 55, 60] {
        r.b.set_volume(v);
    }
    assert_eq!(
        r.b.playback().volume,
        60,
        "typed volume is shown without waiting for the poll"
    );
    r.b.seek(61_000);
    assert_eq!(r.b.playback().position_ms, 61_000);
    until("sent", || calls(&r).iter().any(|c| c == "local:seek 61000")).await;
    let c = calls(&r);
    let vols: Vec<_> = c.iter().filter(|x| x.starts_with("local:vol")).collect();
    assert!(
        !vols.is_empty() && vols.len() <= 2,
        "merged, not four requests: {c:?}"
    );
    assert_eq!(*vols.last().unwrap(), "local:vol 60");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_volume_does_not_keep_showing_the_typed_value() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), false, true));
    r.local.set(Mode::NoDevice);
    r.b.set_volume(90);
    until("notice", || r.b.notice().is_some()).await;
    assert_eq!(r.b.notice().unwrap().kind, NoticeKind::NoActiveDevice);
    assert_eq!(r.b.playback().volume, 40, "back to what Spotify says");
    // and the notice goes away by itself
    until("notice expires", || r.b.notice().is_none()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn when_the_builtin_player_is_off_the_web_api_player_drives_the_active_device() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, false));
    r.local.set(Mode::Unavailable);
    r.b.play_pause();
    until("sent", || calls(&r).len() >= 2).await;
    assert_eq!(calls(&r), ["local:pause", "remote:pause"]);
    // "Play here" has no remote fallback: it is about this PC.
    r.b.transfer_to(OURS);
    until("transfer", || r.b.notice().is_some()).await;
    assert_eq!(calls(&r).last().unwrap(), "local:transfer_here");
    assert_eq!(r.b.notice().unwrap().kind, NoticeKind::PlayerOff);
    let _ = &r.remote;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transfer_goes_through_the_web_api_for_other_devices_and_the_player_for_this_one() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, false));
    r.b.transfer_to("phone2");
    until("PUT /me/player", || {
        r.m.log()
            .iter()
            .any(|x| x.method == "PUT" && x.path == "/me/player")
    })
    .await;
    let put = r.m.log().into_iter().find(|x| x.method == "PUT").unwrap();
    let body: serde_json::Value = serde_json::from_str(&put.body).unwrap();
    assert_eq!(body["device_ids"][0], "phone2");
    assert_eq!(body["play"], true, "keeps playing if it was playing");
    assert!(calls(&r).is_empty());
    r.b.transfer_to(OURS);
    until("here", || !calls(&r).is_empty()).await;
    assert_eq!(calls(&r), ["local:transfer_here"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_rows_play_inside_their_context_and_removal_is_refused_visibly() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, true));
    assert!(!r.b.can_remove_from_queue());
    r.b.play_queue_item(1);
    until("sent", || !calls(&r).is_empty()).await;
    assert_eq!(
        calls(&r),
        ["local:play spotify:track:tr8 ctx=spotify:playlist:pl1"]
    );
    r.b.remove_queue_item(0);
    assert_eq!(r.b.notice().unwrap().kind, NoticeKind::Unsupported);
    assert_eq!(
        calls(&r).len(),
        1,
        "nothing was sent: Spotify has no such call"
    );

    // Without a usable context the rest of the queue plays as a list.
    let mut s = snap(Some(track_info(1)), true, true);
    s.context = None;
    feed(&r, s);
    until("context gone", || r.b.playback().context_name.is_none()).await;
    r.b.play_queue_item(0);
    until("tracks", || calls(&r).len() >= 2).await;
    assert_eq!(
        calls(&r)[1],
        "local:tracks spotify:track:tr7,spotify:track:tr8"
    );
}

// ---- lists --------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_library_loads_lazily_with_states_and_pages() {
    let mut r = rig_with(
        |_, r| match (r.path.as_str(), q(r).get("offset").map(String::as_str)) {
            ("/me/playlists", Some("0")) => {
                Reply::json(200, &page(&[playlist(1), playlist(2)], 3, 0, true))
            }
            ("/me/playlists", Some("2")) => Reply::json(200, &page(&[playlist(3)], 3, 2, false)),
            ("/me/tracks", _) => Reply::json(200, &page(&[saved(1)], 412, 0, false)),
            _ => Reply::json(200, &page(&[], 0, 0, false)),
        },
    )
    .await;
    // attach() asked for the first page of Playlists already
    until("first page", || {
        r.b.library_state(LibraryTab::Playlists) == LoadState::Ready
    })
    .await;
    let l = r.b.library(LibraryTab::Playlists);
    assert_eq!(l[0].item.kind, ItemKind::Liked, "Liked Songs on top");
    assert_eq!(l.len(), 3);
    assert_eq!(l[1].title, "List 1");
    assert_eq!(l[1].cover.as_deref(), Some("https://i.example/pl1"));

    r.b.want(Want::MoreLibrary(LibraryTab::Playlists));
    until("second page", || {
        r.b.library(LibraryTab::Playlists).len() == 4
    })
    .await;
    // no third request for a list that has ended
    r.b.want(Want::MoreLibrary(LibraryTab::Playlists));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        r.m.log()
            .iter()
            .filter(|x| x.path == "/me/playlists")
            .count(),
        2
    );

    // a fresh list is not fetched again
    let n = r.m.count();
    r.b.want(Want::Library(LibraryTab::Playlists));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(r.m.log()[n..].iter().all(|x| x.path != "/me/playlists"));

    // Albums: not asked yet, then loading, then (empty) Ready: the UI says "No saved albums yet"
    assert_eq!(r.b.library_state(LibraryTab::Albums), LoadState::Idle);
    r.b.want(Want::Library(LibraryTab::Albums));
    assert_eq!(r.b.library_state(LibraryTab::Albums), LoadState::Loading);
    until("albums", || {
        r.b.library_state(LibraryTab::Albums) == LoadState::Ready
    })
    .await;
    assert!(r.b.library(LibraryTab::Albums).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failures_show_plain_text_and_a_banner_and_recover() {
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let f2 = fail.clone();
    let mut r = rig_with(move |_, r| match r.path.as_str() {
        "/api/token" => Reply::json(200, r#"{"access_token":"AT2","expires_in":3600}"#),
        "/me/playlists" if f2.load(Ordering::Relaxed) => Reply::json(
            401,
            r#"{"error":{"status":401,"message":"The access token expired"}}"#,
        ),
        "/me/playlists" => Reply::json(200, &page(&[playlist(1)], 1, 0, false)),
        _ => Reply::json(200, &page(&[], 0, 0, false)),
    })
    .await;
    until("failed", || {
        matches!(
            r.b.library_state(LibraryTab::Playlists),
            LoadState::Failed(_)
        )
    })
    .await;
    let LoadState::Failed(text) = r.b.library_state(LibraryTab::Playlists) else {
        unreachable!()
    };
    assert!(text.contains("vicetunes login"), "{text}");
    assert!(
        !text.contains("401") && !text.contains("token"),
        "no raw error: {text}"
    );
    assert_eq!(r.b.notice().unwrap().kind, NoticeKind::LoginExpired);
    // after the login is fixed, asking again works
    fail.store(false, Ordering::Relaxed);
    r.b.want(Want::Library(LibraryTab::Playlists));
    until("recovered", || {
        r.b.library_state(LibraryTab::Playlists) == LoadState::Ready
    })
    .await;
    assert_eq!(r.b.library(LibraryTab::Playlists).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_server_reads_as_offline() {
    let r = rig().await;
    let api = Arc::new(api_with(
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        logged_in_store(),
    ));
    let (_tx, rx) = watch::channel(status(Some(BackendKind::Librespot), false, None));
    let deps = Arc::new(Deps {
        api,
        hub: r.hub.clone(),
        player: r.local.clone(),
        remote: r.remote.clone(),
        status: rx,
    });
    let dir = tempfile::tempdir().unwrap();
    let b = SpotifyBackend::with_deps(
        Handle::current(),
        dir.path().into(),
        deps,
        Policy::default(),
        Duration::from_secs(5),
    );
    until_for("offline", 2000, || {
        b.notice().is_some_and(|n| n.kind == NoticeKind::Offline)
    })
    .await;
    let LoadState::Failed(text) = b.library_state(LibraryTab::Playlists) else {
        panic!("{:?}", b.library_state(LibraryTab::Playlists))
    };
    assert!(text.contains("connection"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collections_open_at_once_load_a_page_at_a_time_and_cap() {
    let mut r = rig_with(|_, r| {
        match (r.path.as_str(), q(r).get("offset").map(String::as_str)) {
            ("/playlists/pl1/items", Some("0")) => Reply::json(
                200,
                &page(&(1..=3).map(entry).collect::<Vec<_>>(), 5, 0, true),
            )
            .delayed(Duration::from_millis(80)),
            ("/playlists/pl1/items", Some("3")) => Reply::json(
                200,
                &page(&(4..=5).map(entry).collect::<Vec<_>>(), 5, 3, false),
            ),
            ("/playlists/empty/items", _) => Reply::json(200, &page(&[], 0, 0, false)),
            ("/playlists/bad/items", _) => Reply::json(
                404,
                r#"{"error":{"status":404,"message":"Not found"}}"#,
            ),
            ("/albums/al1/tracks", _) => Reply::json(
                200,
                &page(
                    &[
                        r#"{"id":"s1","name":"Side A","duration_ms":1000,"artists":[{"name":"X"}]}"#
                            .to_string(),
                    ],
                    1,
                    0,
                    false,
                ),
            ),
            ("/search", _) => Reply::json(
                200,
                &format!(
                    r#"{{"artists":{{"items":[{{"id":"a1","name":"Artist"}}],"total":1,"next":null}},
                        "tracks":{{"items":[{},{}],"total":2,"next":null}}}}"#,
                    // by the artist, and a namesake with another id
                    track_json(9),
                    track_json(10).replace(r#""id":"a1""#, r#""id":"someone-else""#)
                ),
            ),
            ("/me/playlists", _) => Reply::json(200, &page(&[playlist(1)], 1, 0, false)),
            _ => Reply::json(200, &page(&[], 0, 0, false)),
        }
    })
    .await;
    let pl1 = pl("pl1");
    until("playlists listed", || {
        r.b.library_state(LibraryTab::Playlists) == LoadState::Ready
    })
    .await;

    r.b.open_collection(&pl1);
    let c = r.b.collection(&pl1).expect("a placeholder at once");
    assert_eq!(c.state, LoadState::Loading);
    assert!(c.tracks.is_empty() && !c.complete);
    assert_eq!(
        c.title, "List 1",
        "the heading comes from the list it was opened from"
    );
    until("first page", || {
        r.b.collection(&pl1).unwrap().state == LoadState::Ready
    })
    .await;
    let c = r.b.collection(&pl1).unwrap();
    assert_eq!((c.tracks.len(), c.complete), (3, false));
    r.b.want(Want::MoreCollection(pl1.clone()));
    assert!(r.b.collection(&pl1).unwrap().loading_more());
    until("complete", || r.b.collection(&pl1).unwrap().complete).await;
    assert_eq!(r.b.collection(&pl1).unwrap().tracks.len(), 5);

    // play a track inside its playlist
    r.b.play_track_in(&pl1, 2);
    until("sent", || !calls(&r).is_empty()).await;
    assert_eq!(
        calls(&r)[0],
        "local:play spotify:track:tr3 ctx=spotify:playlist:pl1"
    );

    // empty: Ready with no tracks; failing: plain text
    let empty = pl("empty");
    r.b.open_collection(&empty);
    until("empty", || {
        r.b.collection(&empty).unwrap().state == LoadState::Ready
    })
    .await;
    assert!(r.b.collection(&empty).unwrap().tracks.is_empty());
    let bad = pl("bad");
    r.b.open_collection(&bad);
    until("failed", || {
        matches!(r.b.collection(&bad).unwrap().state, LoadState::Failed(_))
    })
    .await;

    // album tracks without an album object take the album's name
    let al = ItemRef {
        kind: ItemKind::Album,
        id: "al1".into(),
    };
    r.b.open_collection(&al);
    until("album", || {
        r.b.collection(&al).unwrap().state == LoadState::Ready
    })
    .await;
    assert_eq!(r.b.collection(&al).unwrap().tracks[0].title, "Side A");

    // artist: their songs found by search (the top-tracks call is closed to new apps), played as
    // a list; a namesake is not mixed in
    let ar = ItemRef {
        kind: ItemKind::Artist,
        id: "a1".into(),
    };
    r.b.search("artist"); // the artist is found in a search first, which is where its name comes from
    until("search", || !r.b.search_results().is_empty()).await;
    r.b.open_collection(&ar);
    until("artist", || r.b.collection(&ar).unwrap().complete).await;
    r.b.play_track_in(&ar, 0);
    until("list", || calls(&r).len() >= 2).await;
    assert_eq!(r.b.collection(&ar).unwrap().tracks.len(), 1);
    assert_eq!(calls(&r)[1], "local:tracks spotify:track:tr9");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn liked_songs_play_as_a_list_from_the_chosen_song() {
    let mut r = rig_with(|_, r| match r.path.as_str() {
        "/me/tracks" => Reply::json(
            200,
            &page(&(1..=4).map(saved).collect::<Vec<_>>(), 4, 0, false),
        ),
        _ => Reply::json(200, &page(&[], 0, 0, false)),
    })
    .await;
    r.b.want(Want::Library(LibraryTab::Liked));
    until("liked", || r.b.library(LibraryTab::Liked).len() == 4).await;
    let third = r.b.library(LibraryTab::Liked)[2].item.clone();
    r.b.play_item(&third);
    until("sent", || !calls(&r).is_empty()).await;
    assert_eq!(
        calls(&r)[0],
        "local:tracks spotify:track:tr3,spotify:track:tr4"
    );
    r.b.play_item(&data::liked_ref());
    until("from the top", || calls(&r).len() == 2).await;
    assert_eq!(
        calls(&r)[1],
        "local:tracks spotify:track:tr1,spotify:track:tr2,spotify:track:tr3,spotify:track:tr4"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_come_from_the_web_api_and_our_own_is_always_listed() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, false));
    // before the list arrives, this PC is still shown
    let d = r.b.devices();
    assert!(d.iter().any(|d| d.is_this));
    r.b.want(Want::Devices);
    until("devices", || r.b.devices().len() == 2).await;
    let d = r.b.devices();
    let phone = d.iter().find(|d| d.name == "iPhone").unwrap();
    assert!(phone.is_active, "the hub says playback is on the phone");
    assert_eq!(phone.kind, DeviceKind::Phone);
    let us = d.iter().find(|d| d.is_this).unwrap();
    assert!(!us.is_active);
    assert_eq!(us.id, OURS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_own_device_is_listed_with_a_reason() {
    let mut r = rig_with(|_, r| match r.path.as_str() {
        "/me/player/devices" => Reply::json(
            200,
            r#"{"devices":[{"id":"p","name":"Phone","type":"Smartphone","is_active":false}]}"#,
        ),
        _ => Reply::json(200, &page(&[], 0, 0, false)),
    })
    .await;
    r.b.want(Want::Devices);
    until("devices", || r.b.devices().len() == 2).await;
    let us = r.b.devices().into_iter().find(|d| d.is_this).unwrap();
    assert_eq!(us.note, "Starting ...");
    r.status_tx
        .send(status(None, false, Some(FailKind::NoCredentials)))
        .unwrap();
    until("note", || {
        r.b.devices()
            .iter()
            .any(|d| d.is_this && d.note == "Not available right now")
    })
    .await;
}

// ---- search -------------------------------------------------------------------------------------

fn search_reply(title: &str) -> Reply {
    Reply::json(
        200,
        &format!(
            r#"{{"tracks":{{"items":[{{"id":"x","name":"{title}","uri":"spotify:track:x","duration_ms":1,"artists":[{{"name":"A"}}],"album":{{"name":"B","images":[]}}}}],"total":1,"next":null}}}}"#
        ),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_old_search_never_overwrites_a_newer_one() {
    let mut r = rig_with(|_, r| {
        if r.path != "/search" {
            return default_router(r);
        }
        match q(r).get("q").map(String::as_str) {
            Some("first") => search_reply("OLD").delayed(Duration::from_millis(400)),
            _ => search_reply("NEW"),
        }
    })
    .await;
    r.b.search("first");
    assert_eq!(r.b.search_state(), LoadState::Loading);
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.b.search("second");
    until("new results", || r.b.search_state() == LoadState::Ready).await;
    assert_eq!(r.b.search_results()[0].title, "NEW");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        r.b.search_results()[0].title,
        "NEW",
        "the old answer was dropped"
    );
    assert_eq!(r.b.search_state(), LoadState::Ready);

    // clearing the box clears the results and cancels what is still running
    r.b.search("first");
    tokio::time::sleep(Duration::from_millis(30)).await;
    r.b.search("");
    assert!(r.b.search_results().is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        r.b.search_results().is_empty(),
        "late answer after clearing is dropped"
    );
    assert_eq!(r.b.search_state(), LoadState::Ready);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn searching_the_same_text_twice_asks_spotify_once() {
    let mut r = rig_with(|_, r| {
        if r.path == "/search" {
            search_reply("S")
        } else {
            default_router(r)
        }
    })
    .await;
    r.b.search("night drive");
    until("results", || !r.b.search_results().is_empty()).await;
    r.b.search("  night   drive ");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(r.m.log().iter().filter(|x| x.path == "/search").count(), 1);
    assert_eq!(r.b.search_results()[0].subtitle, "A · B");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_search_says_so_and_can_be_retried() {
    let mut r = rig_with(|_, r| {
        if r.path != "/search" {
            return default_router(r);
        }
        Reply::json(400, r#"{"error":{"status":400,"message":"bad"}}"#)
    })
    .await;
    r.b.search("abc");
    until("failed", || {
        matches!(r.b.search_state(), LoadState::Failed(_))
    })
    .await;
    assert!(r.b.search_results().is_empty());
    r.b.search("abc");
    assert_eq!(
        r.b.search_state(),
        LoadState::Loading,
        "the same text is tried again after a failure"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recent_searches_persist_across_restarts() {
    let mut r = rig().await;
    let dir = r.dir.path().to_path_buf();
    for q in ["işıl", "Zażółć", "night drive", "NIGHT DRIVE", "x"] {
        r.b.commit_search(q);
    }
    assert_eq!(
        r.b.recent_searches(),
        ["x", "NIGHT DRIVE", "Zażółć", "işıl"]
    );
    until("file written", || recents::load(&dir).len() == 4).await;
    r.b.remove_recent(0);
    until("removal saved", || recents::load(&dir).len() == 3).await;
    // "restart": a new backend on the same directory
    let deps = r.b.sh.deps().unwrap();
    let mut b2 = SpotifyBackend::with_deps(
        Handle::current(),
        dir.clone(),
        deps,
        Policy::default(),
        Duration::from_secs(1),
    );
    assert_eq!(b2.recent_searches(), ["NIGHT DRIVE", "Zażółć", "işıl"]);
    b2.clear_recent();
    until("cleared on disk", || recents::load(&dir).is_empty()).await;
}

// ---- the UI thread never waits ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_the_ui_calls_waits_for_the_network_or_the_player() {
    // Every answer takes a second and every player call too.
    let r = rig_with(|_, r| default_router(r).delayed(Duration::from_secs(1))).await;
    let slow = Arc::new(FakePlayer {
        name: "slow",
        calls: r.calls.clone(),
        mode: Mutex::new(Mode::Ok),
        delay: Duration::from_secs(1),
    });
    let deps = Arc::new(Deps {
        api: r.b.sh.deps().unwrap().api.clone(),
        hub: r.hub.clone(),
        player: slow.clone(),
        remote: slow,
        status: r.status_tx.subscribe(),
    });
    let dir = tempfile::tempdir().unwrap();
    let mut b = SpotifyBackend::with_deps(
        Handle::current(),
        dir.path().into(),
        deps,
        Policy::default(),
        Duration::from_secs(5),
    );
    feed(&r, snap(Some(track_info(1)), true, true));

    let t = Instant::now();
    let p = pl("pl1");
    for _ in 0..3 {
        b.want(Want::Library(LibraryTab::Playlists));
        b.want(Want::Library(LibraryTab::Albums));
        b.want(Want::Library(LibraryTab::Liked));
        b.want(Want::Devices);
        b.open_collection(&p);
        b.want(Want::MoreCollection(p.clone()));
        b.search("night drive");
        b.search("night drive 2");
        b.commit_search("night drive");
        b.play_pause();
        b.next();
        b.previous();
        b.seek(5000);
        b.set_volume(70);
        b.set_shuffle(true);
        b.set_repeat(RepeatMode::One);
        b.play_item(&p);
        b.play_track_in(&p, 0);
        b.play_queue_item(0);
        b.transfer_to("phone1");
        b.set_visible(false);
        b.set_visible(true);
        let _ = (
            b.playback(),
            b.queue(),
            b.devices(),
            b.library(LibraryTab::Playlists),
        );
        let _ = (
            b.collection(&p),
            b.search_results(),
            b.recent_searches(),
            b.notice(),
        );
        let _ = (
            b.library_state(LibraryTab::Liked),
            b.search_state(),
            b.revision(),
        );
        let _ = b.cover("https://i.example/x.jpg", CoverSize::Small);
    }
    let took = t.elapsed();
    assert!(
        took < Duration::from_millis(250),
        "UI calls took {took:?} with a 1 s network"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hiding_the_ui_slows_the_polling_and_never_touches_playback() {
    let mut r = rig().await;
    feed(&r, snap(Some(track_info(1)), true, true));
    assert!(!r.hub.is_idle());
    let before = calls(&r).len();
    r.b.set_visible(false);
    assert!(r.hub.is_idle());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        calls(&r).len(),
        before,
        "hiding sends no command: music keeps playing"
    );
    assert!(r.b.playback().playing);
    let rev = r.b.revision();
    r.b.set_visible(true);
    assert!(!r.hub.is_idle());
    assert!(r.b.revision() != rev, "coming back redraws");
}

// ---- covers and setup --------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn covers_load_in_the_background_and_announce_themselves() {
    let png = {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(64, 64))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    let r = rig_with(move |_, r| {
        if r.path.ends_with(".png") {
            Reply::bytes(200, "image/png", png.clone())
        } else {
            default_router(r)
        }
    })
    .await;
    let url = format!("{}/c.png", r.m.base);
    let rev = r.b.cover_revision();
    assert!(r.b.cover(&url, CoverSize::Small).is_none());
    until("cover", || r.b.cover(&url, CoverSize::Small).is_some()).await;
    assert!(r.b.cover_revision() > rev);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_login_the_banner_says_what_to_do_and_nothing_crashes() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = SpotifyBackend::launch(
        Handle::current(),
        dir.path().into(),
        Some(PlayerBackend::Connect),
    );
    until("setup notice", || b.notice().is_some()).await;
    let n = b.notice().unwrap();
    assert_eq!(n.kind, NoticeKind::NoClientId);
    assert!(n.detail.contains("vicetunes login"));
    assert!(b.playback().track.is_none());
    assert!(matches!(
        b.library_state(LibraryTab::Playlists),
        LoadState::Failed(_)
    ));
    b.want(Want::Library(LibraryTab::Playlists));
    b.play_pause();
    b.search("abc");
    let p = pl("x");
    b.open_collection(&p);
    assert!(matches!(
        b.collection(&p).unwrap().state,
        LoadState::Failed(_)
    ));
    assert!(matches!(b.search_state(), LoadState::Failed(_)));
    assert_eq!(
        b.notice().unwrap().kind,
        NoticeKind::NoClientId,
        "still the setup problem"
    );
}
