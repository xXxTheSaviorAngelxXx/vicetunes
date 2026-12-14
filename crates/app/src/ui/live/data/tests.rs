use super::*;

fn img(w: u32) -> api::Image {
    api::Image {
        url: format!("https://i.example/{w}"),
        height: Some(w),
        width: Some(w),
    }
}

fn artist(name: &str) -> api::Artist {
    api::Artist {
        id: Some(format!("id-{name}")),
        name: name.into(),
        uri: None,
        images: vec![img(640), img(160)],
    }
}

fn album(name: &str) -> api::Album {
    api::Album {
        id: Some(format!("al-{name}")),
        name: name.into(),
        uri: None,
        album_type: None,
        release_date: None,
        total_tracks: None,
        images: vec![img(640), img(300), img(64)],
        artists: vec![artist("Emotions"), artist("Other")],
    }
}

fn track(id: Option<&str>, name: &str, with_album: bool) -> api::Track {
    api::Track {
        id: id.map(String::from),
        name: name.into(),
        uri: id.map(|i| format!("spotify:track:{i}")),
        duration_ms: 215_000,
        explicit: false,
        is_local: false,
        is_playable: None,
        track_number: None,
        album: with_album.then(|| album("Welcome")),
        artists: vec![artist("Emotions"), artist("Other")],
    }
}

#[test]
fn uris_and_ids_round_trip() {
    assert_eq!(id_from_uri("spotify:track:abc123"), Some("abc123".into()));
    assert_eq!(id_from_uri("spotify:episode:e9"), Some("episode:e9".into()));
    assert_eq!(id_from_uri("spotify:album:x"), None);
    assert_eq!(id_from_uri("spotify:track:"), None);
    assert_eq!(id_from_uri("spotify:track:a:b"), None);
    assert_eq!(id_from_uri("https://x"), None);
    assert_eq!(track_uri("abc123"), "spotify:track:abc123");
    assert_eq!(track_uri("episode:e9"), "spotify:episode:e9");
    for u in ["spotify:track:abc", "spotify:episode:xyz"] {
        assert_eq!(track_uri(&id_from_uri(u).unwrap()), u);
    }
    let r = |kind, id: &str| ItemRef {
        kind,
        id: id.into(),
    };
    assert_eq!(
        item_uri(&r(ItemKind::Playlist, "p1")).unwrap(),
        "spotify:playlist:p1"
    );
    assert_eq!(
        item_uri(&r(ItemKind::Album, "a1")).unwrap(),
        "spotify:album:a1"
    );
    assert_eq!(
        item_uri(&r(ItemKind::Artist, "r1")).unwrap(),
        "spotify:artist:r1"
    );
    assert_eq!(
        item_uri(&r(ItemKind::Track, "t1")).unwrap(),
        "spotify:track:t1"
    );
    assert_eq!(
        item_uri(&liked_ref()),
        None,
        "Liked Songs has no single URI"
    );
}

#[test]
fn tracks_map_with_the_list_size_cover_and_skip_unplayable_entries() {
    let t = track_from_api(&track(Some("t1"), "Vice City", true), None).unwrap();
    assert_eq!(
        (
            t.id.as_str(),
            t.title.as_str(),
            t.artist.as_str(),
            t.album.as_str()
        ),
        ("t1", "Vice City", "Emotions, Other", "Welcome")
    );
    assert_eq!(t.duration_ms, 215_000);
    assert_eq!(
        t.cover.as_deref(),
        Some("https://i.example/300"),
        "the 300 px image: smallest of at least 160"
    );
    // album track listings have no album object: the album's own name and cover are used
    let fb_cover: Cover = "https://i.example/album".into();
    let t = track_from_api(
        &track(Some("t2"), "B side", false),
        Some(("Welcome", Some(&fb_cover))),
    )
    .unwrap();
    assert_eq!(
        (t.album.as_str(), t.cover.as_deref()),
        ("Welcome", Some("https://i.example/album"))
    );
    // no id (a local file) or flagged local: not playable through Spotify
    assert!(track_from_api(&track(None, "Local", true), None).is_none());
    let mut local = track(Some("t3"), "Local", true);
    local.is_local = true;
    assert!(track_from_api(&local, None).is_none());
    // the placeholder is stable per track
    let a = track_from_api(&track(Some("t1"), "x", true), None)
        .unwrap()
        .art;
    let b = track_from_api(&track(Some("t1"), "y", true), None)
        .unwrap()
        .art;
    assert_eq!(a, b);
}

#[test]
fn state_tracks_keep_the_large_cover_and_show_loading_until_metadata_arrives() {
    let mut info = TrackInfo::placeholder("spotify:track:abc");
    let t = track_from_info(&info);
    assert_eq!((t.id.as_str(), t.title.as_str()), ("abc", "Loading ..."));
    info.name = "Neon".into();
    info.artists = vec!["A".into(), "B".into()];
    info.art_url = Some("https://i.example/640".into());
    info.duration_ms = 1_000;
    let t = track_from_info(&info);
    assert_eq!((t.title.as_str(), t.artist.as_str()), ("Neon", "A, B"));
    assert_eq!(t.cover.as_deref(), Some("https://i.example/640"));
    let q = track_from_queue(&QueueItem {
        uri: "spotify:episode:e1".into(),
        name: None,
        artists: vec![],
        art_url: None,
    });
    assert_eq!(
        (q.id.as_str(), q.title.as_str()),
        ("episode:e1", "Loading ...")
    );
}

#[test]
fn entries_have_readable_subtitles() {
    let p = api::Playlist {
        id: "pl1".into(),
        name: "Night Drive".into(),
        uri: None,
        description: None,
        images: vec![img(640)],
        owner: None,
        collaborative: false,
        public: None,
        snapshot_id: None,
        items: Some(api::Count { total: Some(58) }),
        tracks: None,
    };
    let e = playlist_entry(&p);
    assert_eq!(
        (e.title.as_str(), e.subtitle.as_str()),
        ("Night Drive", "Playlist · 58 songs")
    );
    assert_eq!(e.cover.as_deref(), Some("https://i.example/640"));
    let mut one = p.clone();
    one.items = Some(api::Count { total: Some(1) });
    assert_eq!(playlist_entry(&one).subtitle, "Playlist · 1 song");
    one.items = None;
    assert_eq!(playlist_entry(&one).subtitle, "Playlist");
    let a = album_entry(&album("Welcome")).unwrap();
    assert_eq!(a.subtitle, "Album · Emotions, Other");
    assert_eq!(
        artist_entry(&artist("Emotions")).unwrap().subtitle,
        "Artist"
    );
    assert!(artist_entry(&api::Artist {
        id: None,
        ..artist("x")
    })
    .is_none());
    assert_eq!(liked_entry(Some(412)).subtitle, "412 songs");
    assert_eq!(liked_entry(None).item, liked_ref());
}

#[test]
fn search_results_are_composed_and_capped() {
    fn page<T>(items: Vec<T>) -> api::Page<T> {
        api::Page {
            items: items.into_iter().map(Some).collect(),
            ..api::Page::default()
        }
    }
    let r = api::SearchResults {
        tracks: Some(page(
            (0..10)
                .map(|i| track(Some(&format!("t{i}")), "T", true))
                .collect(),
        )),
        artists: Some(page((0..10).map(|i| artist(&format!("a{i}"))).collect())),
        albums: Some(page((0..10).map(|i| album(&format!("b{i}"))).collect())),
        playlists: None,
    };
    let e = search_entries(&r);
    let n = |k| e.iter().filter(|x| x.item.kind == k).count();
    assert_eq!(
        (
            n(ItemKind::Track),
            n(ItemKind::Artist),
            n(ItemKind::Album),
            n(ItemKind::Playlist)
        ),
        (SEARCH_TRACKS, SEARCH_ARTISTS, SEARCH_ALBUMS, 0)
    );
    assert_eq!(e[0].item.kind, ItemKind::Track, "songs first");
    assert!(e
        .iter()
        .find(|x| x.item.kind == ItemKind::Artist)
        .unwrap()
        .round());
    assert!(search_entries(&api::SearchResults::default()).is_empty());
}

#[test]
fn device_kinds_map_to_the_four_icons() {
    assert_eq!(device_kind("Smartphone"), DeviceKind::Phone);
    assert_eq!(device_kind("Tablet"), DeviceKind::Phone);
    assert_eq!(device_kind("Computer"), DeviceKind::Computer);
    assert_eq!(device_kind("Speaker"), DeviceKind::Speaker);
    assert_eq!(device_kind("TV"), DeviceKind::Speaker);
    assert_eq!(device_kind("whatever"), DeviceKind::Speaker);
    assert_eq!(short_name("Living Room", 14), "Living Room");
    assert_eq!(
        short_name("Living Room Speaker Pro", 14).chars().count(),
        14
    );
}
