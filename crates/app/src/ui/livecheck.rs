//! `vicetunes --live-check`: a read-only look at the real backend, for the person setting this up
//! (and for verifying changes against a real account). It starts the backend in `connect` mode
//! (so it never starts the built-in player or registers a device), reads the library, devices,
//! player state, a playlist, a search and some covers, and prints only counts, flags and timings:
//! never names, titles, ids or tokens. It sends no playback command.

use super::backend::UiBackend;
use super::covers::CoverSize;
use super::live::SpotifyBackend;
use super::model::*;
use crate::config::{self, PlayerBackend};
use std::error::Error;
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn wait(what: &str, secs: u64, mut done: impl FnMut() -> bool) -> Option<Duration> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if done() {
            return Some(t.elapsed());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    println!("  {what}: not ready after {secs} s");
    None
}

fn ms(d: Option<Duration>) -> String {
    d.map_or("timeout".into(), |d| format!("{} ms", d.as_millis()))
}

fn state(s: &LoadState) -> String {
    match s {
        LoadState::Idle => "idle".into(),
        LoadState::Loading => "loading".into(),
        LoadState::Ready => "ready".into(),
        LoadState::Failed(_) => "failed".into(),
    }
}

pub fn run(backend: Option<PlayerBackend>) -> Result<ExitCode, Box<dyn Error>> {
    if matches!(
        backend,
        Some(PlayerBackend::Librespot | PlayerBackend::Auto)
    ) {
        return Err("--live-check is read-only and always uses `--backend connect`".into());
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let dir = config::app_dir()?;
    let mut b = SpotifyBackend::launch(rt.handle().clone(), dir, Some(PlayerBackend::Connect));
    let shutdown = b.shutdown_handle();
    println!("live check (read-only, connect mode; counts and timings only)");

    let started = Instant::now();
    b.want(Want::Library(LibraryTab::Playlists));
    let t = wait("login", 25, || {
        b.notice().is_some() || matches!(b.library_state(LibraryTab::Playlists), LoadState::Ready)
    });
    if let Some(n) = b.notice() {
        println!("  notice: {:?} ({})", n.kind, n.title);
    }
    let ready = wait("playlists", 25, || {
        !matches!(
            b.library_state(LibraryTab::Playlists),
            LoadState::Idle | LoadState::Loading
        )
    });
    // The first request may have been issued before the login was found: ask again once ready.
    if matches!(b.library_state(LibraryTab::Playlists), LoadState::Failed(_))
        && b.notice().is_none()
    {
        b.want(Want::Library(LibraryTab::Playlists));
        wait("playlists", 25, || {
            matches!(b.library_state(LibraryTab::Playlists), LoadState::Ready)
        });
    }
    println!(
        "  setup+playlists: {} (waited {}), {} entries, state {}",
        if b.notice().is_none() {
            "ok"
        } else {
            "problem"
        },
        ms(t.or(ready)),
        b.library(LibraryTab::Playlists).len(),
        state(&b.library_state(LibraryTab::Playlists)),
    );

    for tab in [LibraryTab::Albums, LibraryTab::Liked] {
        b.want(Want::Library(tab));
        let t = wait("library tab", 25, || {
            !matches!(b.library_state(tab), LoadState::Idle | LoadState::Loading)
        });
        println!(
            "  {}: {} entries, state {}, {}",
            tab.label(),
            b.library(tab).len(),
            state(&b.library_state(tab)),
            ms(t)
        );
    }

    b.want(Want::Devices);
    wait("devices", 15, || {
        !b.devices().is_empty() && b.devices().iter().any(|d| !d.is_this)
    });
    let devs = b.devices();
    println!(
        "  devices: {} listed, this PC listed: {}, one is active: {}",
        devs.len(),
        devs.iter().any(|d| d.is_this),
        devs.iter().any(|d| d.is_active)
    );

    let rev = b.revision();
    wait("player state", 5, || {
        b.revision() != rev || b.playback().track.is_some()
    });
    let p = b.playback();
    println!(
        "  player: track {}, playing {}, remote device {}, volume known {}, queue {} items, can play here: {}",
        p.track.is_some(),
        p.playing,
        p.is_remote(),
        p.volume != 50,
        b.queue().len(),
        p.local_ok
    );

    let first = b
        .library(LibraryTab::Playlists)
        .into_iter()
        .find(|e| e.item.kind == ItemKind::Playlist);
    if let Some(e) = first {
        b.open_collection(&e.item);
        let t = wait("playlist", 25, || {
            b.collection(&e.item)
                .is_some_and(|c| !matches!(c.state, LoadState::Loading))
        });
        let c = b.collection(&e.item).expect("opened");
        println!(
            "  first playlist: state {}, {} tracks loaded, complete {}, {}",
            state(&c.state),
            c.tracks.len(),
            c.complete,
            ms(t)
        );
    }
    let liked_ref = || ItemRef {
        kind: ItemKind::Liked,
        id: "liked".into(),
    };
    b.open_collection(&liked_ref());
    let t = wait("liked", 25, || {
        b.collection(&liked_ref())
            .is_some_and(|c| !matches!(c.state, LoadState::Loading))
    });
    let c = b.collection(&liked_ref()).expect("opened");
    println!(
        "  liked songs: state {}, {} tracks loaded, complete {}, {}",
        state(&c.state),
        c.tracks.len(),
        c.complete,
        ms(t)
    );

    // Covers of the first twelve playlists, the way the list screen asks for them.
    let urls: Vec<_> = b
        .library(LibraryTab::Playlists)
        .iter()
        .filter_map(|e| e.cover.clone())
        .take(12)
        .collect();
    for u in &urls {
        let _ = b.cover(u, CoverSize::Small);
    }
    let t = wait("covers", 20, || {
        urls.iter()
            .filter(|u| b.cover(u, CoverSize::Small).is_some())
            .count()
            >= urls.len()
    });
    let got = urls
        .iter()
        .filter(|u| b.cover(u, CoverSize::Small).is_some())
        .count();
    println!("  covers: {got} of {} loaded, {}", urls.len(), ms(t));

    b.search("queen");
    let t = wait("search", 15, || {
        !matches!(b.search_state(), LoadState::Loading | LoadState::Idle)
    });
    let r = b.search_results();
    let n = |k| r.iter().filter(|e| e.item.kind == k).count();
    println!(
        "  search: state {}, tracks {} artists {} albums {} playlists {}, {}",
        state(&b.search_state()),
        n(ItemKind::Track),
        n(ItemKind::Artist),
        n(ItemKind::Album),
        n(ItemKind::Playlist),
        ms(t)
    );
    if let Some(a) = r.iter().find(|e| e.item.kind == ItemKind::Artist) {
        b.open_collection(&a.item);
        let t = wait("artist", 15, || {
            b.collection(&a.item)
                .is_some_and(|c| !matches!(c.state, LoadState::Loading))
        });
        let c = b.collection(&a.item).expect("opened");
        println!(
            "  artist top tracks: state {}, {} tracks, {}",
            state(&c.state),
            c.tracks.len(),
            ms(t)
        );
    }
    if let Some(n) = b.notice() {
        println!("  notice at the end: {:?}", n.kind);
    }
    println!("done in {} ms", started.elapsed().as_millis());
    drop(b);
    shutdown.run();
    rt.shutdown_timeout(Duration::from_secs(2));
    Ok(ExitCode::SUCCESS)
}
