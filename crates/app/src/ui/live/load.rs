//! The background fetching behind the lists: library tabs, opened collections, devices and search.
//! Every function here is called on the UI thread, returns at once, and does its network work on
//! the runtime; results land in [`Data`](super::Data) and bump the revision.

use super::data;
use super::*;
use crate::api::{ApiError, SearchType};

/// Songs fetched for an artist page (search returns ten per request in Development Mode).
const ARTIST_SONGS: usize = 20;

/// A short line for a list that failed to load (the banner says more when it is a login or
/// connection problem). Never a raw error.
pub(super) fn failure_text(e: &ApiError) -> String {
    match e {
        ApiError::Network(_) | ApiError::Auth(crate::auth::AuthError::Transient(_)) => {
            "Couldn't load. Check the connection.".into()
        }
        ApiError::Auth(_) | ApiError::Unauthorized | ApiError::InsufficientScope(_) => {
            "Spotify login needed. Run: vicetunes login".into()
        }
        ApiError::RateLimited { .. } | ApiError::QuotaExceeded { .. } => {
            "Spotify says slow down. Try again soon.".into()
        }
        ApiError::NotFound(_) | ApiError::Forbidden(_) => "Spotify won't show this one.".into(),
        _ => "Couldn't load this. Try again later.".into(),
    }
}

struct Fetched {
    entries: Vec<Entry>,
    next: Option<usize>,
    total: Option<u64>,
}

impl Shared {
    // ---- library ------------------------------------------------------------------------------
    /// Fetch the first page of a tab (`more = false`: replaces what is there) or the next one.
    pub fn load_library(self: &Arc<Self>, tab: LibraryTab, more: bool) {
        let Some(deps) = self.deps() else {
            self.lock().libs.entry(tab).or_default().state =
                LoadState::Failed("Not connected to Spotify yet.".into());
            self.bump();
            return;
        };
        let offset = {
            let mut d = self.lock();
            let lib = d.libs.entry(tab).or_default();
            if lib.inflight {
                return;
            }
            let cap = match tab {
                LibraryTab::Playlists => MAX_PLAYLISTS,
                LibraryTab::Albums => MAX_ALBUMS,
                LibraryTab::Liked => MAX_LIKED,
            };
            let offset = if more {
                match lib.next {
                    Some(n) if lib.entries.len() < cap => n,
                    _ => return,
                }
            } else {
                0
            };
            lib.inflight = true;
            if lib.entries.is_empty() {
                lib.state = LoadState::Loading;
            }
            offset
        };
        self.bump();
        let me = self.clone();
        self.handle.spawn(async move {
            let res: Result<Fetched, ApiError> = async {
                Ok(match tab {
                    LibraryTab::Playlists => {
                        let p = deps.api.playlists_page(offset).await?;
                        Fetched {
                            entries: p.items.iter().map(data::playlist_entry).collect(),
                            next: p.next_offset,
                            total: Some(p.total),
                        }
                    }
                    LibraryTab::Albums => {
                        let p = deps.api.saved_albums_page(offset).await?;
                        Fetched {
                            entries: p
                                .items
                                .iter()
                                .filter_map(|a| data::album_entry(&a.album))
                                .collect(),
                            next: p.next_offset,
                            total: Some(p.total),
                        }
                    }
                    LibraryTab::Liked => {
                        let p = deps.api.liked_tracks_page(offset).await?;
                        Fetched {
                            entries: p
                                .items
                                .iter()
                                .filter_map(|s| data::track_from_api(&s.track, None))
                                .map(|t| data::track_entry(&t))
                                .collect(),
                            next: p.next_offset,
                            total: Some(p.total),
                        }
                    }
                })
            }
            .await;
            let mut err = None;
            {
                let mut d = me.lock();
                match res {
                    Ok(f) => {
                        for e in &f.entries {
                            d.titles.insert(e.item.clone(), e.clone());
                        }
                        let lib = d.libs.entry(tab).or_default();
                        lib.inflight = false;
                        if more {
                            lib.entries.extend(f.entries);
                        } else {
                            lib.entries = f.entries;
                        }
                        lib.next = f.next;
                        lib.total = f.total;
                        lib.state = LoadState::Ready;
                        lib.fetched = Some(Instant::now());
                        if d.titles.len() > 2000 {
                            let keep: std::collections::HashSet<ItemRef> = d
                                .libs
                                .values()
                                .flat_map(|l| l.entries.iter().map(|e| e.item.clone()))
                                .chain(d.search.results.iter().map(|e| e.item.clone()))
                                .collect();
                            d.titles.retain(|k, _| keep.contains(k));
                        }
                    }
                    Err(e) => {
                        let lib = d.libs.entry(tab).or_default();
                        lib.inflight = false;
                        if lib.entries.is_empty() {
                            lib.state = LoadState::Failed(failure_text(&e));
                        }
                        lib.fetched = Some(Instant::now());
                        err = Some(e);
                    }
                }
            }
            if let Some(e) = err {
                me.fail_api(&e, "Couldn't load your library");
            }
            me.bump();
        });
    }

    // ---- collections --------------------------------------------------------------------------
    /// The UI opened a playlist, album, artist or Liked Songs: show a placeholder at once and
    /// fetch the first page (again, if what we have is old).
    pub fn open_collection(self: &Arc<Self>, item: &ItemRef) {
        {
            let mut d = self.lock();
            // most recently used last
            let pos = d.colls.iter().position(|c| &c.item == item);
            let mut c = match pos {
                Some(i) => d.colls.remove(i),
                None => Coll {
                    item: item.clone(),
                    tracks: Vec::new(),
                    state: LoadState::Loading,
                    next: None,
                    complete: false,
                    inflight: false,
                    fetched: None,
                },
            };
            let stale = c.fetched.is_none_or(|at| at.elapsed() > LIBRARY_FRESH)
                || matches!(c.state, LoadState::Failed(_));
            if stale && !c.inflight {
                // Keep the old tracks on screen while refreshing; the first page replaces them.
                if c.tracks.is_empty() {
                    c.state = LoadState::Loading;
                }
                c.next = None;
                c.complete = false;
            }
            d.colls.push(c);
            while d.colls.len() > KEEP_COLLECTIONS {
                d.colls.remove(0);
            }
        }
        self.bump();
        let need = {
            let d = self.lock();
            d.colls
                .iter()
                .find(|c| &c.item == item)
                .is_some_and(|c| !c.inflight && !c.complete && c.next.is_none())
        };
        if need {
            self.load_collection(item, false);
        }
    }

    /// Fetch the first (`more = false`) or the next page of an opened collection.
    pub fn load_collection(self: &Arc<Self>, item: &ItemRef, more: bool) {
        let Some(deps) = self.deps() else {
            if let Some(c) = self.lock().colls.iter_mut().find(|c| &c.item == item) {
                c.state = LoadState::Failed("Not connected to Spotify yet.".into());
            }
            self.bump();
            return;
        };
        let (offset, album_info) = {
            let mut d = self.lock();
            let head = d.titles.get(item).cloned();
            let Some(c) = d.colls.iter_mut().find(|c| &c.item == item) else {
                return;
            };
            if c.inflight || c.complete {
                return;
            }
            let offset = if more {
                match c.next {
                    Some(n) if c.tracks.len() < MAX_COLLECTION_TRACKS => n,
                    _ => return,
                }
            } else {
                0
            };
            c.inflight = true;
            // Loading the first page of nothing, or the next page below what is shown.
            c.state = LoadState::Loading;
            (offset, head.map(|h| (h.title, h.cover)))
        };
        self.bump();
        let me = self.clone();
        let item = item.clone();
        self.handle.spawn(async move {
            let res: Result<(Vec<Track>, Option<usize>), ApiError> = async {
                match item.kind {
                    ItemKind::Playlist => {
                        let p = deps.api.playlist_items_page(&item.id, offset).await?;
                        let t = p
                            .items
                            .iter()
                            .filter_map(|e| data::track_from_playable(e.playable()?, None))
                            .collect();
                        Ok((t, p.next_offset))
                    }
                    ItemKind::Album => {
                        let p = deps.api.album_tracks_page(&item.id, offset).await?;
                        let fb = album_info.as_ref().map(|(n, c)| (n.as_str(), c.as_ref()));
                        let t = p
                            .items
                            .iter()
                            .filter_map(|t| data::track_from_api(t, fb))
                            .collect();
                        Ok((t, p.next_offset))
                    }
                    ItemKind::Liked => {
                        let p = deps.api.liked_tracks_page(offset).await?;
                        let t = p
                            .items
                            .iter()
                            .filter_map(|s| data::track_from_api(&s.track, None))
                            .collect();
                        Ok((t, p.next_offset))
                    }
                    ItemKind::Artist => {
                        // The artist top-tracks endpoint answers 403 to apps in Development Mode, so an
                        // artist page is their songs found by search, keeping those that really are by
                        // this artist (by id, not by name).
                        let name = album_info.as_ref().map(|(n, _)| n.as_str()).unwrap_or("");
                        if name.is_empty() {
                            return Ok((Vec::new(), None));
                        }
                        let q = format!("artist:\"{}\"", name.replace('"', ""));
                        let r = deps
                            .api
                            .search(&q, &[SearchType::Track], ARTIST_SONGS)
                            .await?;
                        let mut seen = std::collections::HashSet::new();
                        let found = r.tracks.as_ref().map_or(0, |p| p.present().count());
                        let tracks: Vec<Track> = r
                            .tracks
                            .iter()
                            .flat_map(|p| p.present())
                            .filter(|t| {
                                t.artists
                                    .iter()
                                    .any(|a| a.id.as_deref() == Some(item.id.as_str()))
                            })
                            .filter_map(|t| data::track_from_api(t, None))
                            .filter(|t| seen.insert(t.id.clone()))
                            .collect();
                        log::debug!(
                            "artist page: {found} songs found, {} by this artist",
                            tracks.len()
                        );
                        Ok((tracks, None))
                    }
                    ItemKind::Track => Ok((Vec::new(), None)),
                }
            }
            .await;
            let mut err = None;
            {
                let mut d = me.lock();
                if let Some(c) = d.colls.iter_mut().find(|c| c.item == item) {
                    c.inflight = false;
                    c.fetched = Some(Instant::now());
                    match res {
                        Ok((tracks, next)) => {
                            if more {
                                c.tracks.extend(tracks);
                            } else {
                                c.tracks = tracks;
                            }
                            c.next = next;
                            c.complete = next.is_none() || c.tracks.len() >= MAX_COLLECTION_TRACKS;
                            c.state = LoadState::Ready;
                        }
                        Err(e) => {
                            if c.tracks.is_empty() {
                                c.state = LoadState::Failed(failure_text(&e));
                            } else {
                                c.state = LoadState::Ready;
                            }
                            // Do not keep asking for the next page of something that fails.
                            if more {
                                c.complete = true;
                            }
                            err = Some(e);
                        }
                    }
                }
            }
            if let Some(e) = err {
                me.fail_api(&e, "Couldn't open that");
            }
            me.bump();
        });
    }

    // ---- devices ------------------------------------------------------------------------------
    pub fn load_devices(self: &Arc<Self>) {
        let Some(deps) = self.deps() else { return };
        {
            let mut d = self.lock();
            let dv = &mut d.devices;
            if dv.inflight || dv.fetched.is_some_and(|at| at.elapsed() < DEVICES_FRESH) {
                return;
            }
            dv.inflight = true;
            if dv.list.is_empty() {
                dv.state = LoadState::Loading;
            }
        }
        let me = self.clone();
        self.handle.spawn(async move {
            let res = deps.api.devices().await;
            let mut err = None;
            {
                let mut d = me.lock();
                d.devices.inflight = false;
                d.devices.fetched = Some(Instant::now());
                match res {
                    Ok(list) => {
                        d.devices.list = list;
                        d.devices.state = LoadState::Ready;
                    }
                    Err(e) => {
                        d.devices.state = LoadState::Failed(failure_text(&e));
                        err = Some(e);
                    }
                }
            }
            if let Some(e) = err {
                me.fail_api(&e, "Couldn't list devices");
            }
            me.bump();
        });
    }

    // ---- search -------------------------------------------------------------------------------
    /// Start a search, or clear the results (empty query). A search that is still running when a
    /// newer one starts is cancelled, and its answer would be thrown away even if it arrived.
    pub fn search(self: &Arc<Self>, query: &str) {
        let q = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let (generation, deps) = {
            let mut d = self.lock();
            if q == d.search.query && !matches!(d.search.state, LoadState::Failed(_)) {
                return;
            }
            d.search.generation += 1;
            d.search.query = q.clone();
            if let Some(t) = d.search.task.take() {
                t.abort();
            }
            d.search.results.clear();
            if q.is_empty() {
                d.search.state = LoadState::Ready;
                drop(d);
                self.bump();
                return;
            }
            d.search.state = LoadState::Loading;
            (d.search.generation, d.deps.clone())
        };
        self.bump();
        let Some(deps) = deps else {
            self.lock().search.state = LoadState::Failed("Not connected to Spotify yet.".into());
            self.bump();
            return;
        };
        let me = self.clone();
        let task = self.handle.spawn(async move {
            let res = deps
                .api
                .search(
                    &q,
                    &[
                        SearchType::Track,
                        SearchType::Artist,
                        SearchType::Album,
                        SearchType::Playlist,
                    ],
                    10,
                )
                .await;
            let mut err = None;
            {
                let mut d = me.lock();
                if d.search.generation != generation {
                    return; // a newer search has started: this answer is stale
                }
                d.search.task = None;
                match res {
                    Ok(r) => {
                        d.search.results = data::search_entries(&r);
                        for e in d.search.results.clone() {
                            d.titles.insert(e.item.clone(), e);
                        }
                        d.search.state = LoadState::Ready;
                    }
                    Err(e) => {
                        d.search.state = LoadState::Failed(failure_text(&e));
                        err = Some(e);
                    }
                }
            }
            if let Some(e) = err {
                me.fail_api(&e, "Search failed");
            }
            me.bump();
        });
        let mut d = self.lock();
        if d.search.generation == generation {
            d.search.task = Some(task.abort_handle());
        }
    }

    // ---- recents ------------------------------------------------------------------------------
    /// Write the recent searches on a background thread (never on the UI thread). Each write takes
    /// the list as it is when its turn comes, so quick changes cannot leave an older list on disk.
    pub fn save_recents(self: &Arc<Self>) {
        let me = self.clone();
        self.handle.spawn_blocking(move || {
            let mut saved = me.saved_recents.lock().unwrap_or_else(|e| e.into_inner());
            let list = me.lock().recents.clone();
            if saved.as_ref() == Some(&list) {
                return;
            }
            match recents::save(&me.dir, &list) {
                Ok(()) => *saved = Some(list),
                Err(e) => log::warn!("could not save recent searches: {e}"),
            }
        });
    }
}
