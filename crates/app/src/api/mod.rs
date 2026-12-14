//! Web API module: not every endpoint has a caller yet (the UI and players arrive in M3/M4).
#![allow(dead_code)]

//! Every Spotify Web API call lives here (plan rule: API churn stays in one module).
//!
//! Hand-written client on reqwest (rustls) + serde instead of `rspotify`; see docs/spotify-setup.md
//! for the reasoning. Paths are the post-February-2026 ones:
//! playlist contents are `/playlists/{id}/items`, library listings are `/me/albums` and `/me/tracks`,
//! search takes at most 10 results per request, and there is no recommendations, audio-features,
//! or `product` field.

pub mod client;
pub mod error;
pub mod models;

pub use client::RetryPolicy;
pub use error::ApiError;
pub use models::*;

use crate::auth::Session;
use client::{Request, Transport, API_BASE};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Largest page each endpoint accepts.
const PAGE_PLAYLISTS: usize = 50;
const PAGE_LIBRARY: usize = 50;
const PAGE_PLAYLIST_ITEMS: usize = 100;
const PAGE_ALBUM_TRACKS: usize = 50;
/// Search limit in Development Mode (Feb 2026), and `offset + limit` may not pass 1000.
pub const SEARCH_PAGE: usize = 10;
pub const SEARCH_WINDOW: usize = 1000;

/// One page of a list: what it holds, the list's total, and where the next page starts.
#[derive(Debug, Clone, PartialEq)]
pub struct PageOf<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub next_offset: Option<usize>,
}

pub struct Api {
    t: Transport,
}

/// Spotify ids are base62; refuse anything else before it goes into a URL path.
fn check_id(id: &str) -> Result<&str, ApiError> {
    if !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(id)
    } else {
        Err(ApiError::BadRequest {
            status: 400,
            message: format!("not a Spotify id: {id:?}"),
        })
    }
}

impl Api {
    pub fn new(session: Arc<Session>) -> Api {
        Api::with_base(session, API_BASE, RetryPolicy::default())
    }

    pub fn with_base(session: Arc<Session>, base: &str, policy: RetryPolicy) -> Api {
        Api {
            t: Transport::new(session, base, policy),
        }
    }

    async fn get<T: DeserializeOwned>(&self, req: Request) -> Result<T, ApiError> {
        self.t.send(&req).await?.decode()
    }

    async fn cmd(&self, req: Request) -> Result<(), ApiError> {
        self.t.send(&req).await.map(|_| ())
    }

    /// Follow `limit`/`offset` until `next` is null, `max` items are collected, or the page is
    /// empty. Never follows the `next` URL itself, so the bearer token only ever goes to our base.
    async fn paged<T: DeserializeOwned>(
        &self,
        path: &str,
        extra: &[(&str, &str)],
        page_size: usize,
        max: usize,
    ) -> Result<Vec<T>, ApiError> {
        let mut out: Vec<T> = Vec::new();
        let mut offset = 0usize;
        while out.len() < max {
            let limit = page_size.min(max - out.len());
            let mut req = Request::new(Method::GET, path)
                .q("limit", limit)
                .q("offset", offset);
            for (k, v) in extra {
                req = req.q(k, v);
            }
            let page: Page<T> = self.get(req).await?;
            let raw = page.items.len();
            let more = page.next.is_some();
            out.extend(page.items.into_iter().flatten());
            offset += raw;
            if raw == 0 || !more {
                break;
            }
        }
        out.truncate(max);
        Ok(out)
    }

    // ---- profile -------------------------------------------------------------------------

    /// `GET /me`. Note: `product` is no longer returned to Development Mode apps.
    pub async fn me(&self) -> Result<UserProfile, ApiError> {
        self.get(Request::new(Method::GET, "/me")).await
    }

    // ---- library -------------------------------------------------------------------------

    /// `GET /me/playlists` (50 per page).
    pub async fn my_playlists(&self, max: usize) -> Result<Vec<Playlist>, ApiError> {
        self.paged("/me/playlists", &[], PAGE_PLAYLISTS, max).await
    }

    /// `GET /playlists/{id}/items` (100 per page). Spotify-owned editorial playlists give 404 and
    /// playlists you neither own nor collaborate on may give 403 in Development Mode.
    pub async fn playlist_items(
        &self,
        playlist_id: &str,
        max: usize,
    ) -> Result<Vec<PlaylistEntry>, ApiError> {
        let id = check_id(playlist_id)?;
        self.paged(
            &format!("/playlists/{id}/items"),
            &[("additional_types", "track,episode")],
            PAGE_PLAYLIST_ITEMS,
            max,
        )
        .await
    }

    /// `GET /me/albums`.
    pub async fn saved_albums(&self, max: usize) -> Result<Vec<SavedAlbum>, ApiError> {
        self.paged("/me/albums", &[], PAGE_LIBRARY, max).await
    }

    /// `GET /me/tracks` (Liked Songs).
    pub async fn liked_tracks(&self, max: usize) -> Result<Vec<SavedTrack>, ApiError> {
        self.paged("/me/tracks", &[], PAGE_LIBRARY, max).await
    }

    // ---- one page at a time (the UI loads lists lazily) -------------------------------------

    /// `limit`/`offset` page of `path`: the items present in it (nulls dropped), the list's total,
    /// and where the next page starts (`None` at the end).
    async fn page_at<T: DeserializeOwned>(
        &self,
        path: &str,
        extra: &[(&str, &str)],
        offset: usize,
        limit: usize,
    ) -> Result<PageOf<T>, ApiError> {
        let mut req = Request::new(Method::GET, path)
            .q("limit", limit)
            .q("offset", offset);
        for (k, v) in extra {
            req = req.q(k, v);
        }
        let page: Page<T> = self.get(req).await?;
        let raw = page.items.len();
        let next_offset = (raw > 0 && page.next.is_some()).then_some(offset + raw);
        Ok(PageOf {
            items: page.items.into_iter().flatten().collect(),
            total: page.total,
            next_offset,
        })
    }

    pub async fn playlists_page(&self, offset: usize) -> Result<PageOf<Playlist>, ApiError> {
        self.page_at("/me/playlists", &[], offset, PAGE_PLAYLISTS)
            .await
    }

    pub async fn saved_albums_page(&self, offset: usize) -> Result<PageOf<SavedAlbum>, ApiError> {
        self.page_at("/me/albums", &[], offset, PAGE_LIBRARY).await
    }

    pub async fn liked_tracks_page(&self, offset: usize) -> Result<PageOf<SavedTrack>, ApiError> {
        self.page_at("/me/tracks", &[], offset, PAGE_LIBRARY).await
    }

    pub async fn playlist_items_page(
        &self,
        playlist_id: &str,
        offset: usize,
    ) -> Result<PageOf<PlaylistEntry>, ApiError> {
        let id = check_id(playlist_id)?;
        self.page_at(
            &format!("/playlists/{id}/items"),
            &[("additional_types", "track,episode")],
            offset,
            PAGE_PLAYLIST_ITEMS,
        )
        .await
    }

    /// `GET /albums/{id}/tracks`: the tracks of an album (without their album object).
    pub async fn album_tracks_page(
        &self,
        album_id: &str,
        offset: usize,
    ) -> Result<PageOf<Track>, ApiError> {
        let id = check_id(album_id)?;
        self.page_at(
            &format!("/albums/{id}/tracks"),
            &[],
            offset,
            PAGE_ALBUM_TRACKS,
        )
        .await
    }

    // ---- search --------------------------------------------------------------------------

    /// `GET /search`, paging 10 at a time (Development Mode maximum) until each requested type has
    /// `per_type` results, runs out, or the 1000-result window is exhausted.
    pub async fn search(
        &self,
        query: &str,
        types: &[SearchType],
        per_type: usize,
    ) -> Result<SearchResults, ApiError> {
        let q = query.trim();
        if q.is_empty() || q.chars().count() > 250 {
            return Err(ApiError::BadRequest {
                status: 400,
                message: "search text must be 1 to 250 characters".into(),
            });
        }
        let mut active: BTreeSet<SearchType> = types.iter().copied().collect();
        let mut all = SearchResults::default();
        let mut offset = 0usize;
        while !active.is_empty() && offset < SEARCH_WINDOW {
            let limit = per_type
                .saturating_sub(offset)
                .min(SEARCH_PAGE)
                .min(SEARCH_WINDOW - offset);
            if limit == 0 {
                break;
            }
            let type_list = active
                .iter()
                .map(|t| t.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let page: SearchResults = self
                .get(
                    Request::new(Method::GET, "/search")
                        .q("q", q)
                        .q("type", type_list)
                        .q("limit", limit)
                        .q("offset", offset),
                )
                .await?;
            // Types whose page was empty or has no `next` are finished: stop asking for them.
            active.retain(|t| page.has_more(*t));
            all.merge(page);
            offset += limit;
        }
        Ok(all)
    }

    // ---- player --------------------------------------------------------------------------

    /// `GET /me/player`; `None` when nothing is active (HTTP 204).
    pub async fn player_state(&self) -> Result<Option<PlaybackState>, ApiError> {
        let r = self
            .t
            .send(&Request::new(Method::GET, "/me/player").q("additional_types", "track,episode"))
            .await?;
        if r.status == reqwest::StatusCode::NO_CONTENT || r.body.trim().is_empty() {
            return Ok(None);
        }
        r.decode().map(Some)
    }

    /// `GET /me/player/currently-playing`; `None` when nothing is playing (HTTP 204).
    pub async fn currently_playing(&self) -> Result<Option<PlaybackState>, ApiError> {
        let r = self
            .t
            .send(
                &Request::new(Method::GET, "/me/player/currently-playing")
                    .q("additional_types", "track,episode"),
            )
            .await?;
        if r.status == reqwest::StatusCode::NO_CONTENT || r.body.trim().is_empty() {
            return Ok(None);
        }
        r.decode().map(Some)
    }

    /// `GET /me/player/devices`.
    pub async fn devices(&self) -> Result<Vec<Device>, ApiError> {
        let l: DeviceList = self
            .get(Request::new(Method::GET, "/me/player/devices"))
            .await?;
        Ok(l.devices)
    }

    /// `PUT /me/player`: move playback to one device (the API takes exactly one id).
    pub async fn transfer_playback(&self, device_id: &str, play: bool) -> Result<(), ApiError> {
        self.cmd(
            Request::new(Method::PUT, "/me/player")
                .json(json!({ "device_ids": [device_id], "play": play })),
        )
        .await
    }

    /// `PUT /me/player/play`. An empty request resumes.
    pub async fn play(&self, what: &PlayRequest, device_id: Option<&str>) -> Result<(), ApiError> {
        let mut req = Request::new(Method::PUT, "/me/player/play").q_opt("device_id", device_id);
        let body = serde_json::to_value(what).map_err(|e| ApiError::Decode(e.to_string()))?;
        if body.as_object().is_some_and(|o| !o.is_empty()) {
            req = req.json(body);
        }
        self.cmd(req).await
    }

    pub async fn resume(&self, device_id: Option<&str>) -> Result<(), ApiError> {
        self.play(&PlayRequest::default(), device_id).await
    }

    pub async fn pause(&self, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(Request::new(Method::PUT, "/me/player/pause").q_opt("device_id", device_id))
            .await
    }

    pub async fn next(&self, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(Request::new(Method::POST, "/me/player/next").q_opt("device_id", device_id))
            .await
    }

    pub async fn previous(&self, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(Request::new(Method::POST, "/me/player/previous").q_opt("device_id", device_id))
            .await
    }

    pub async fn seek(&self, position_ms: u64, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(
            Request::new(Method::PUT, "/me/player/seek")
                .q("position_ms", position_ms)
                .q_opt("device_id", device_id),
        )
        .await
    }

    /// Volume 0 to 100 (clamped).
    pub async fn set_volume(&self, percent: u8, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(
            Request::new(Method::PUT, "/me/player/volume")
                .q("volume_percent", percent.min(100))
                .q_opt("device_id", device_id),
        )
        .await
    }

    pub async fn set_shuffle(&self, on: bool, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(
            Request::new(Method::PUT, "/me/player/shuffle")
                .q("state", on)
                .q_opt("device_id", device_id),
        )
        .await
    }

    pub async fn set_repeat(
        &self,
        mode: RepeatMode,
        device_id: Option<&str>,
    ) -> Result<(), ApiError> {
        self.cmd(
            Request::new(Method::PUT, "/me/player/repeat")
                .q("state", mode.as_str())
                .q_opt("device_id", device_id),
        )
        .await
    }

    /// `GET /me/player/queue`.
    pub async fn queue(&self) -> Result<Queue, ApiError> {
        self.get(Request::new(Method::GET, "/me/player/queue"))
            .await
    }

    /// Display name of a playback context URI (`spotify:playlist:ID`, album, artist, show, or the
    /// Liked Songs collection). `None` when the context is not readable (Spotify-owned playlists
    /// give 404 in Development Mode).
    pub async fn context_name(&self, uri: &str) -> Result<Option<String>, ApiError> {
        let parts: Vec<&str> = uri
            .strip_prefix("spotify:")
            .unwrap_or(uri)
            .split(':')
            .collect();
        let path = match parts.as_slice() {
            ["user", _, "collection"] => return Ok(Some("Liked Songs".into())),
            [kind @ ("playlist" | "album" | "artist" | "show"), id] => {
                format!("/{kind}s/{}", check_id(id)?)
            }
            _ => return Ok(None),
        };
        let mut req = Request::new(Method::GET, path);
        if parts[0] == "playlist" {
            req = req.q("fields", "name");
        }
        match self.get::<serde_json::Value>(req).await {
            Ok(v) => Ok(v.get("name").and_then(|n| n.as_str()).map(str::to_string)),
            Err(ApiError::NotFound(_) | ApiError::Forbidden(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `POST /me/player/queue?uri=...` (a track or episode URI).
    pub async fn add_to_queue(&self, uri: &str, device_id: Option<&str>) -> Result<(), ApiError> {
        self.cmd(
            Request::new(Method::POST, "/me/player/queue")
                .q("uri", uri)
                .q_opt("device_id", device_id),
        )
        .await
    }
}

#[cfg(test)]
mod tests;
