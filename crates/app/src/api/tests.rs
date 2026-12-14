//! Endpoint paths, query/body shapes, model parsing against hand-written fixtures (shaped like the
//! post-February-2026 API), and pagination.

use super::client::{api_with, logged_in_store};
use super::*;
use crate::testutil::{serve, Mock, Recorded, Reply};

fn api(m: &Mock) -> Api {
    api_with(&m.base, "http://127.0.0.1:1", logged_in_store())
}

fn q(r: &Recorded) -> std::collections::HashMap<String, String> {
    url::form_urlencoded::parse(r.query.as_bytes())
        .into_owned()
        .collect()
}

// ---- fixtures -----------------------------------------------------------------------------

const TRACK: &str = r#"{"id":"t1","name":"Vice City","uri":"spotify:track:t1","duration_ms":215000,"explicit":false,
 "track_number":3,"type":"track","is_local":false,"unknown_future_field":{"a":1},
 "artists":[{"id":"a1","name":"Emotions","type":"artist"},{"id":"a2","name":"Other"}],
 "album":{"id":"al1","name":"Welcome","album_type":"album","release_date":"1984","total_tracks":9,
          "images":[{"url":"https://i/640","height":640,"width":640},{"url":"https://i/64","height":64,"width":64}],
          "artists":[{"id":"a1","name":"Emotions"}]}}"#;

fn playlist_json(i: usize) -> String {
    format!(
        r#"{{"id":"pl{i}","name":"List {i}","uri":"spotify:playlist:pl{i}","collaborative":false,"public":null,
        "owner":{{"id":"u1","display_name":"Alex"}},"images":null,"snapshot_id":"s",
        "items":{{"href":"https://api.spotify.com/v1/playlists/pl{i}/items","total":{i}}}}}"#
    )
}

fn paged_json(items: &[String], total: usize, offset: usize, limit: usize, next: bool) -> String {
    format!(
        r#"{{"href":"x","limit":{limit},"offset":{offset},"total":{total},"previous":null,
        "next":{},"items":[{}]}}"#,
        if next {
            r#""https://evil.example/steal-token?offset=50""#
        } else {
            "null"
        },
        items.join(",")
    )
}

// ---- models ------------------------------------------------------------------------------

#[test]
fn me_without_product_is_premium_unknown() {
    let u: UserProfile = serde_json::from_str(
        r#"{"id":"u1","display_name":null,"uri":"spotify:user:u1","images":null,"external_urls":{},"type":"user"}"#,
    )
    .unwrap();
    assert_eq!(u.premium(), Premium::Unknown);
    assert_eq!(u.name(), "u1");
    assert!(u.images.is_empty());
    let p: UserProfile = serde_json::from_str(r#"{"id":"u","product":"premium"}"#).unwrap();
    assert_eq!(p.premium(), Premium::Yes);
    let f: UserProfile = serde_json::from_str(r#"{"id":"u","product":"free"}"#).unwrap();
    assert_eq!(f.premium(), Premium::No);
}

#[test]
fn playlist_track_count_new_old_and_missing() {
    let new: Playlist = serde_json::from_str(&playlist_json(7)).unwrap();
    assert_eq!(new.track_count(), Some(7));
    assert!(new.images.is_empty());
    let old: Playlist =
        serde_json::from_str(r#"{"id":"a","name":"n","tracks":{"href":"h","total":12}}"#).unwrap();
    assert_eq!(old.track_count(), Some(12));
    // Both present (transition period): no duplicate-field error, new name wins.
    let both: Playlist =
        serde_json::from_str(r#"{"id":"a","name":"n","items":{"total":5},"tracks":{"total":99}}"#)
            .unwrap();
    assert_eq!(both.track_count(), Some(5));
    // Someone else's playlist: metadata only.
    let other: Playlist = serde_json::from_str(r#"{"id":"a","name":"n"}"#).unwrap();
    assert_eq!(other.track_count(), None);
}

#[test]
fn playlist_entries_item_track_null_episode_local() {
    let json = format!(
        r#"{{"items":[
        {{"added_at":"2026-01-01T00:00:00Z","is_local":false,"item":{TRACK}}},
        {{"is_local":false,"track":{TRACK}}},
        {{"is_local":false,"item":null}},
        {{"is_local":false,"item":{{"type":"episode","id":"e1","name":"Pod","duration_ms":1000,"images":[]}}}},
        {{"is_local":true,"item":{{"type":"track","id":null,"name":"My mp3","is_local":true,"duration_ms":5,"artists":[]}}}},
        {{"item":{{"type":"audiobook-chapter-from-the-future"}}}},
        null
        ],"total":7,"limit":100,"offset":0,"next":null}}"#
    );
    let page: Page<PlaylistEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(page.items.len(), 7);
    let e: Vec<_> = page.present().collect();
    assert_eq!(e.len(), 6);
    assert!(matches!(e[0].playable(), Some(Playable::Track(t)) if t.name == "Vice City"));
    assert!(matches!(e[1].playable(), Some(Playable::Track(_))));
    assert!(e[2].playable().is_none());
    assert!(matches!(e[3].playable(), Some(Playable::Episode(ep)) if ep.name == "Pod"));
    assert!(matches!(e[4].playable(), Some(Playable::Track(t)) if t.id.is_none() && t.is_local));
    assert!(matches!(e[5].playable(), Some(Playable::Unknown)));
}

#[test]
fn track_and_album_fields() {
    let t: Track = serde_json::from_str(TRACK).unwrap();
    assert_eq!(t.artist_names(), "Emotions, Other");
    let al = t.album.unwrap();
    assert_eq!(al.total_tracks, Some(9));
    assert_eq!(pick_image(&al.images, 100).unwrap().url, "https://i/640");
    assert_eq!(pick_image(&al.images, 1).unwrap().url, "https://i/64");
    assert_eq!(pick_image(&al.images, 9999).unwrap().url, "https://i/640");
    assert!(pick_image(&[], 1).is_none());
}

#[test]
fn page_tolerates_null_items_and_missing_fields() {
    let p: Page<Track> = serde_json::from_str(r#"{"items":null}"#).unwrap();
    assert!(p.items.is_empty() && p.next.is_none());
    let p: Page<Track> =
        serde_json::from_str(&format!(r#"{{"items":[null,{TRACK},null],"total":3}}"#)).unwrap();
    assert_eq!(p.items.len(), 3);
    assert_eq!(p.present().count(), 1);
}

#[test]
fn playback_state_full_and_minimal() {
    let json = format!(
        r#"{{"device":{{"id":"d1","is_active":true,"is_private_session":false,"is_restricted":false,
        "name":"ViceTunes (GTA VI)","type":"Computer","volume_percent":55,"supports_volume":true}},
        "repeat_state":"context","shuffle_state":true,"smart_shuffle":false,
        "context":{{"type":"playlist","uri":"spotify:playlist:pl1","href":"h","external_urls":{{}}}},
        "timestamp":1760000000000,"progress_ms":12345,"is_playing":true,
        "item":{TRACK},"currently_playing_type":"track",
        "actions":{{"disallows":{{"resuming":true}}}}}}"#
    );
    let s: PlaybackState = serde_json::from_str(&json).unwrap();
    assert!(s.is_playing && s.shuffle_state);
    assert_eq!(s.repeat_state, RepeatMode::Context);
    assert_eq!(s.device.as_ref().unwrap().volume_percent, Some(55));
    assert_eq!(s.device.as_ref().unwrap().kind, "Computer");
    assert!(matches!(&s.item, Some(Playable::Track(t)) if t.name == "Vice City"));
    assert_eq!(s.context.unwrap().kind, "playlist");
    assert!(s.actions.unwrap().disallows["resuming"]);

    let min: PlaybackState = serde_json::from_str(r#"{"is_playing":false}"#).unwrap();
    assert_eq!(min.repeat_state, RepeatMode::Off);
    assert!(min.item.is_none() && min.device.is_none());
    // An ad: item null, type "ad".
    let ad: PlaybackState =
        serde_json::from_str(r#"{"is_playing":true,"item":null,"currently_playing_type":"ad"}"#)
            .unwrap();
    assert!(ad.item.is_none());
}

#[test]
fn devices_and_queue() {
    let d: DeviceList = serde_json::from_str(
        r#"{"devices":[{"id":"x","is_active":false,"name":"Phone","type":"Smartphone","volume_percent":null},
                       {"id":null,"is_active":true,"is_restricted":true,"name":"Restricted","type":"Speaker"}]}"#,
    )
    .unwrap();
    assert_eq!(d.devices.len(), 2);
    assert!(d.devices[1].id.is_none() && d.devices[1].is_restricted);
    let qu: Queue = serde_json::from_str(&format!(
        r#"{{"currently_playing":{TRACK},"queue":[{TRACK},{{"type":"episode","name":"E","id":"e"}}]}}"#
    ))
    .unwrap();
    assert_eq!(qu.queue.len(), 2);
    assert!(qu.currently_playing.is_some());
    let empty: Queue = serde_json::from_str(r#"{"currently_playing":null,"queue":[]}"#).unwrap();
    assert!(empty.queue.is_empty());
}

#[test]
fn search_results_merge_and_has_more() {
    let a: SearchResults = serde_json::from_str(
        r#"{"tracks":{"items":[{"name":"a"}],"total":3,"next":"n"},"artists":{"items":[],"total":0,"next":null}}"#,
    )
    .unwrap();
    assert!(a.has_more(SearchType::Track));
    assert!(!a.has_more(SearchType::Artist));
    assert!(!a.has_more(SearchType::Album));
    let b: SearchResults =
        serde_json::from_str(r#"{"tracks":{"items":[{"name":"b"},null],"total":3,"next":null}}"#)
            .unwrap();
    let mut m = SearchResults::default();
    m.merge(a);
    m.merge(b);
    assert_eq!(m.tracks.as_ref().unwrap().items.len(), 3);
    assert!(!m.has_more(SearchType::Track));
}

// ---- endpoints ---------------------------------------------------------------------------

#[tokio::test]
async fn me_path() {
    let m = serve(|_, _| Reply::json(200, r#"{"id":"u1","display_name":"Alex"}"#)).await;
    let p = api(&m).me().await.unwrap();
    assert_eq!(
        (m.request(0).method.as_str(), m.request(0).path.as_str()),
        ("GET", "/me")
    );
    assert_eq!(p.name(), "Alex");
}

#[tokio::test]
async fn my_playlists_pages_by_50_and_never_follows_next_urls() {
    // 120 playlists; `next` deliberately points at a hostile host.
    let m = serve(|_, r| {
        let query = q(r);
        let off: usize = query["offset"].parse().unwrap();
        let lim: usize = query["limit"].parse().unwrap();
        let end = (off + lim).min(120);
        let items: Vec<String> = (off..end).map(playlist_json).collect();
        Reply::json(200, &paged_json(&items, 120, off, lim, end < 120))
    })
    .await;
    let all = api(&m).my_playlists(usize::MAX).await.unwrap();
    assert_eq!(all.len(), 120);
    assert_eq!(all[119].id, "pl119");
    assert_eq!(m.count(), 3);
    for (i, off) in [0, 50, 100].iter().enumerate() {
        let r = m.request(i);
        assert_eq!(r.path, "/me/playlists");
        assert_eq!(q(&r)["limit"], "50");
        assert_eq!(q(&r)["offset"], off.to_string());
    }
}

#[tokio::test]
async fn max_caps_the_result_and_the_page_size() {
    let m = serve(|_, r| {
        let query = q(r);
        let off: usize = query["offset"].parse().unwrap();
        let lim: usize = query["limit"].parse().unwrap();
        let items: Vec<String> = (off..off + lim).map(playlist_json).collect();
        Reply::json(200, &paged_json(&items, 500, off, lim, true))
    })
    .await;
    let got = api(&m).my_playlists(60).await.unwrap();
    assert_eq!(got.len(), 60);
    assert_eq!(m.count(), 2);
    assert_eq!(q(&m.request(1))["limit"], "10");
}

#[tokio::test]
async fn pagination_survives_null_entries_and_stops_on_empty_page() {
    let m = serve(|n, _| {
        if n == 0 {
            Reply::json(
                200,
                &paged_json(&[playlist_json(1), "null".into()], 9, 0, 2, true),
            )
        } else {
            Reply::json(200, &paged_json(&[], 9, 2, 50, true))
        }
    })
    .await;
    let got = api(&m).my_playlists(usize::MAX).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(m.count(), 2);
    assert_eq!(
        q(&m.request(1))["offset"],
        "2",
        "offset counts the null entry"
    );
}

#[tokio::test]
async fn playlist_items_uses_the_new_items_path() {
    let entry = format!(r#"{{"added_at":"2026-01-01T00:00:00Z","is_local":false,"item":{TRACK}}}"#);
    let m = serve(move |_, _| {
        Reply::json(
            200,
            &paged_json(std::slice::from_ref(&entry), 1, 0, 100, false),
        )
    })
    .await;
    let got = api(&m)
        .playlist_items("37i9dQZF1DXcBWIGoYBM5M", 500)
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    let r = m.request(0);
    assert_eq!(r.path, "/playlists/37i9dQZF1DXcBWIGoYBM5M/items");
    assert_eq!(q(&r)["limit"], "100");
    assert_eq!(q(&r)["additional_types"], "track,episode");
}

#[tokio::test]
async fn playlist_id_cannot_inject_path_segments() {
    let m = serve(|_, _| Reply::json(200, "{}")).await;
    let a = api(&m);
    for bad in ["", "../me", "a/b", "a?x=1", "a b", "id%2f"] {
        assert!(
            matches!(
                a.playlist_items(bad, 10).await,
                Err(ApiError::BadRequest { .. })
            ),
            "{bad}"
        );
    }
    assert_eq!(m.count(), 0);
}

#[tokio::test]
async fn saved_albums_and_liked_tracks_paths() {
    let album = r#"{"added_at":"2026-01-01T00:00:00Z","album":{"id":"al","name":"Alb","artists":[{"name":"X"}],"images":[]}}"#;
    let track = format!(r#"{{"added_at":"2026-01-01T00:00:00Z","track":{TRACK}}}"#);
    let m = serve(move |_, r| match r.path.as_str() {
        "/me/albums" => Reply::json(200, &paged_json(&[album.to_string()], 1, 0, 50, false)),
        "/me/tracks" => Reply::json(
            200,
            &paged_json(std::slice::from_ref(&track), 1, 0, 50, false),
        ),
        _ => Reply::empty(404),
    })
    .await;
    let a = api(&m);
    assert_eq!(a.saved_albums(100).await.unwrap()[0].album.name, "Alb");
    assert_eq!(
        a.liked_tracks(100).await.unwrap()[0].track.name,
        "Vice City"
    );
}

fn search_handler(totals: [usize; 2]) -> impl Fn(usize, &Recorded) -> Reply + Send + Sync {
    // totals: [tracks, albums]
    move |_, r| {
        let query = q(r);
        let off: usize = query["offset"].parse().unwrap();
        let lim: usize = query["limit"].parse().unwrap();
        assert!(
            lim <= 10,
            "Development Mode allows at most 10, asked for {lim}"
        );
        assert!(off + lim <= 1000, "offset + limit must stay within 1000");
        let mut parts = Vec::new();
        for (name, total, ty) in [
            ("tracks", totals[0], "track"),
            ("albums", totals[1], "album"),
        ] {
            if query["type"].split(',').any(|t| t == ty) {
                let end = (off + lim).min(total);
                let items: Vec<String> = (off.min(end)..end)
                    .map(|i| {
                        if ty == "track" {
                            format!(r#"{{"id":"t{i}","name":"Track {i}","duration_ms":1000}}"#)
                        } else {
                            format!(r#"{{"id":"a{i}","name":"Album {i}"}}"#)
                        }
                    })
                    .collect();
                parts.push(format!(
                    r#""{name}":{}"#,
                    paged_json(&items, total, off, lim, end < total)
                ));
            }
        }
        Reply::json(200, &format!("{{{}}}", parts.join(",")))
    }
}

#[tokio::test]
async fn search_pages_by_ten_and_drops_finished_types() {
    let m = serve(search_handler([40, 12])).await;
    let r = api(&m)
        .search("  vice city ", &[SearchType::Track, SearchType::Album], 25)
        .await
        .unwrap();
    assert_eq!(r.tracks.as_ref().unwrap().items.len(), 25);
    assert_eq!(r.albums.as_ref().unwrap().items.len(), 12);
    assert_eq!(m.count(), 3);
    let (r0, r1, r2) = (m.request(0), m.request(1), m.request(2));
    assert_eq!(r0.path, "/search");
    assert_eq!(q(&r0)["q"], "vice city");
    assert_eq!(q(&r0)["type"], "track,album");
    assert_eq!(
        (q(&r0)["limit"].as_str(), q(&r0)["offset"].as_str()),
        ("10", "0")
    );
    assert_eq!(
        (q(&r1)["limit"].as_str(), q(&r1)["offset"].as_str()),
        ("10", "10")
    );
    // Albums ran out on page 2, so page 3 asks for tracks only, and only the 5 still wanted.
    assert_eq!(q(&r2)["type"], "track");
    assert_eq!(
        (q(&r2)["limit"].as_str(), q(&r2)["offset"].as_str()),
        ("5", "20")
    );
}

#[tokio::test]
async fn search_stops_at_the_1000_window() {
    let m = serve(search_handler([5000, 0])).await;
    let r = api(&m)
        .search("a", &[SearchType::Track], 5000)
        .await
        .unwrap();
    assert_eq!(r.tracks.unwrap().items.len(), 1000);
    assert_eq!(m.count(), 100);
}

#[tokio::test]
async fn search_single_page_makes_one_request_and_validates_input() {
    let m = serve(search_handler([3, 0])).await;
    let a = api(&m);
    let r = a.search("x", &[SearchType::Track], 5).await.unwrap();
    assert_eq!(r.tracks.unwrap().items.len(), 3);
    assert_eq!(m.count(), 1);
    assert_eq!(q(&m.request(0))["limit"], "5");
    assert!(matches!(
        a.search("   ", &SearchType::ALL, 5).await,
        Err(ApiError::BadRequest { .. })
    ));
    assert!(matches!(
        a.search(&"x".repeat(251), &SearchType::ALL, 5).await,
        Err(ApiError::BadRequest { .. })
    ));
    assert_eq!(m.count(), 1);
}

#[tokio::test]
async fn player_state_204_is_none_and_200_is_parsed() {
    let m = serve(|n, _| {
        if n == 0 {
            Reply::empty(204)
        } else {
            Reply::json(
                200,
                r#"{"is_playing":true,"shuffle_state":false,"repeat_state":"track","item":null}"#,
            )
        }
    })
    .await;
    let a = api(&m);
    assert!(a.player_state().await.unwrap().is_none());
    let s = a.player_state().await.unwrap().unwrap();
    assert_eq!(s.repeat_state, RepeatMode::Track);
    assert_eq!(m.request(0).path, "/me/player");
    assert_eq!(q(&m.request(0))["additional_types"], "track,episode");
}

#[tokio::test]
async fn devices_and_transfer() {
    let m = serve(|_, r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/me/player/devices") => Reply::json(
            200,
            r#"{"devices":[{"id":"d1","name":"PC","type":"Computer","is_active":true}]}"#,
        ),
        ("PUT", "/me/player") => Reply::empty(204),
        _ => Reply::empty(404),
    })
    .await;
    let a = api(&m);
    assert_eq!(a.devices().await.unwrap()[0].name, "PC");
    a.transfer_playback("d1", true).await.unwrap();
    let r = m.request(1);
    assert_eq!(r.header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(body, serde_json::json!({"device_ids":["d1"],"play":true}));
}

#[tokio::test]
async fn playback_commands_use_the_right_verbs_paths_and_params() {
    let m = serve(|_, _| Reply::empty(204)).await;
    let a = api(&m);
    a.pause(None).await.unwrap();
    a.resume(Some("dev 1")).await.unwrap();
    a.next(None).await.unwrap();
    a.previous(None).await.unwrap();
    a.seek(90_000, None).await.unwrap();
    a.set_volume(250, None).await.unwrap();
    a.set_shuffle(true, None).await.unwrap();
    a.set_repeat(RepeatMode::Context, None).await.unwrap();
    a.add_to_queue("spotify:track:abc", None).await.unwrap();
    a.play(
        &PlayRequest {
            context_uri: Some("spotify:playlist:pl1".into()),
            offset: Some(PlayOffset::Position(4)),
            position_ms: Some(0),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    a.play(
        &PlayRequest {
            uris: Some(vec!["spotify:track:t1".into()]),
            offset: Some(PlayOffset::Uri("spotify:track:t1".into())),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();

    let got: Vec<(String, String)> = (0..m.count())
        .map(|i| (m.request(i).method, m.request(i).path))
        .collect();
    let want = [
        ("PUT", "/me/player/pause"),
        ("PUT", "/me/player/play"),
        ("POST", "/me/player/next"),
        ("POST", "/me/player/previous"),
        ("PUT", "/me/player/seek"),
        ("PUT", "/me/player/volume"),
        ("PUT", "/me/player/shuffle"),
        ("PUT", "/me/player/repeat"),
        ("POST", "/me/player/queue"),
        ("PUT", "/me/player/play"),
        ("PUT", "/me/player/play"),
    ];
    for (g, w) in got.iter().zip(want) {
        assert_eq!((g.0.as_str(), g.1.as_str()), w);
    }
    // Spotify answers 411 to a body-less PUT without Content-Length; reqwest must send 0.
    assert_eq!(m.request(0).header("content-length"), Some("0"));
    assert_eq!(m.request(2).header("content-length"), Some("0"));
    assert_eq!(q(&m.request(1))["device_id"], "dev 1");
    assert_eq!(m.request(1).body, "", "plain resume sends no body");
    assert_eq!(q(&m.request(4))["position_ms"], "90000");
    assert_eq!(
        q(&m.request(5))["volume_percent"],
        "100",
        "volume is clamped"
    );
    assert_eq!(q(&m.request(6))["state"], "true");
    assert_eq!(q(&m.request(7))["state"], "context");
    assert_eq!(q(&m.request(8))["uri"], "spotify:track:abc");
    let b: serde_json::Value = serde_json::from_str(&m.request(9).body).unwrap();
    assert_eq!(
        b,
        serde_json::json!({"context_uri":"spotify:playlist:pl1","offset":{"position":4},"position_ms":0})
    );
    let b: serde_json::Value = serde_json::from_str(&m.request(10).body).unwrap();
    assert_eq!(
        b,
        serde_json::json!({"uris":["spotify:track:t1"],"offset":{"uri":"spotify:track:t1"}})
    );
}

#[tokio::test]
async fn queue_endpoint() {
    let m = serve(|_, _| {
        Reply::json(
            200,
            r#"{"currently_playing":{"type":"track","name":"Now","id":"n"},"queue":[{"type":"track","name":"Next","id":"x"}]}"#,
        )
    })
    .await;
    let qu = api(&m).queue().await.unwrap();
    assert_eq!(m.request(0).path, "/me/player/queue");
    assert_eq!(qu.queue[0].title(), Some("Next"));
    assert_eq!(qu.currently_playing.unwrap().title(), Some("Now"));
}

#[tokio::test]
async fn currently_playing_204() {
    let m = serve(|_, _| Reply::empty(204)).await;
    assert!(api(&m).currently_playing().await.unwrap().is_none());
    assert_eq!(m.request(0).path, "/me/player/currently-playing");
}

// ---- single pages (lazy loading in the UI) --------------------------------------------------

#[tokio::test]
async fn page_functions_report_the_next_offset_and_drop_nulls() {
    let m = serve(|_, r| {
        let o: usize = q(r).get("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
        match (r.path.as_str(), o) {
            ("/me/playlists", 0) => Reply::json(
                200,
                &paged_json(
                    &[playlist_json(1), "null".into(), playlist_json(2)],
                    120,
                    0,
                    50,
                    true,
                ),
            ),
            ("/me/playlists", 3) => {
                Reply::json(200, &paged_json(&[playlist_json(3)], 120, 3, 50, false))
            }
            _ => Reply::empty(404),
        }
    })
    .await;
    let a = api(&m);
    let p1 = a.playlists_page(0).await.unwrap();
    assert_eq!(p1.items.len(), 2);
    assert_eq!(p1.total, 120);
    assert_eq!(
        p1.next_offset,
        Some(3),
        "offset advances by the raw item count, nulls included"
    );
    let p2 = a.playlists_page(3).await.unwrap();
    assert_eq!((p2.items.len(), p2.next_offset), (1, None));
    let rec = m.log();
    assert_eq!(q(&rec[0]).get("limit").map(String::as_str), Some("50"));
    assert!(rec
        .iter()
        .all(|r| r.header("authorization") == Some("Bearer AT1")));
}

#[tokio::test]
async fn album_tracks_hit_their_endpoint_and_ids_are_checked() {
    let m = serve(|_, r| match r.path.as_str() {
        "/albums/al1/tracks" => {
            Reply::json(200, &paged_json(&[TRACK.to_string()], 1, 0, 50, false))
        }
        _ => Reply::empty(404),
    })
    .await;
    let a = api(&m);
    assert_eq!(a.album_tracks_page("al1", 0).await.unwrap().items.len(), 1);
    let rec = m.log();
    assert_eq!(rec[0].path, "/albums/al1/tracks");
    // ids go into URL paths: refuse anything that is not base62
    assert!(a.album_tracks_page("../x", 0).await.is_err());
}
