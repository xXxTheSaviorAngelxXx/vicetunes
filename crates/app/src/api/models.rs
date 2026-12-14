//! Typed models for the parts of the Web API we use.
//!
//! Spotify removes and renames fields without notice (Feb 2026: `tracks` -> `items` on playlists,
//! `track` -> `item` on playlist entries, `product`/`country` gone from `/me`, `popularity` and
//! `available_markets` gone almost everywhere). So: every field that is not essential is optional
//! or defaulted, unknown fields are ignored, lists may be `null`, and list entries may be `null`.

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

pub(crate) fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Image {
    pub url: String,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
}

/// Smallest image that is at least `min` pixels wide, else the largest available.
pub fn pick_image(images: &[Image], min: u32) -> Option<&Image> {
    let mut sized: Vec<&Image> = images.iter().collect();
    sized.sort_by_key(|i| i.width.unwrap_or(0));
    sized
        .iter()
        .find(|i| i.width.unwrap_or(0) >= min)
        .or(sized.last())
        .copied()
}

/// A page of results. `items` may contain `null`s (Spotify does this for unavailable entries).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Page<T> {
    #[serde(default, deserialize_with = "null_as_default")]
    pub items: Vec<Option<T>>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub limit: u64,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub next: Option<String>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Page {
            items: Vec::new(),
            total: 0,
            limit: 0,
            offset: 0,
            next: None,
        }
    }
}

impl<T> Page<T> {
    /// Present (non-null) items only.
    pub fn present(&self) -> impl Iterator<Item = &T> {
        self.items.iter().flatten()
    }
}

/// `GET /me`. In Development Mode Spotify no longer returns `product` or `country`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UserProfile {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub images: Vec<Image>,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub product: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Premium {
    Yes,
    No,
    /// Spotify does not tell Development Mode apps. A Premium-only action will say so (403).
    Unknown,
}

impl UserProfile {
    pub fn premium(&self) -> Premium {
        match self.product.as_deref() {
            Some("premium") => Premium::Yes,
            Some(_) => Premium::No,
            None => Premium::Unknown,
        }
    }
    pub fn name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Artist {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Album {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub album_type: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub total_tracks: Option<u32>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub images: Vec<Image>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub artists: Vec<Artist>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Track {
    /// `None` for local files.
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub is_local: bool,
    #[serde(default)]
    pub is_playable: Option<bool>,
    #[serde(default)]
    pub track_number: Option<u32>,
    #[serde(default)]
    pub album: Option<Album>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub artists: Vec<Artist>,
}

impl Track {
    pub fn artist_names(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Episode {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub images: Vec<Image>,
}

/// What can sit in a player slot or a playlist entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Playable {
    Track(Track),
    Episode(Episode),
    #[serde(other)]
    Unknown,
}

impl Playable {
    pub fn title(&self) -> Option<&str> {
        match self {
            Playable::Track(t) => Some(&t.name),
            Playable::Episode(e) => Some(&e.name),
            Playable::Unknown => None,
        }
    }
    pub fn duration_ms(&self) -> u64 {
        match self {
            Playable::Track(t) => t.duration_ms,
            Playable::Episode(e) => e.duration_ms,
            Playable::Unknown => 0,
        }
    }
}

/// `{ "total": n }` as found under `items` (new) or `tracks` (old) of a playlist.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Count {
    #[serde(default)]
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlaylistOwner {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub images: Vec<Image>,
    #[serde(default)]
    pub owner: Option<PlaylistOwner>,
    #[serde(default)]
    pub collaborative: bool,
    #[serde(default)]
    pub public: Option<bool>,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    /// Track count, new name (Feb 2026).
    #[serde(default)]
    pub items: Option<Count>,
    /// Track count, old name (deprecated, may still be sent).
    #[serde(default)]
    pub tracks: Option<Count>,
}

impl Playlist {
    pub fn track_count(&self) -> Option<u64> {
        self.items
            .as_ref()
            .and_then(|c| c.total)
            .or_else(|| self.tracks.as_ref().and_then(|c| c.total))
    }
}

/// One entry of `GET /playlists/{id}/items`: `item` (new) or `track` (deprecated).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlaylistEntry {
    #[serde(default)]
    pub added_at: Option<String>,
    #[serde(default)]
    pub is_local: bool,
    #[serde(default)]
    pub item: Option<Playable>,
    #[serde(default)]
    pub track: Option<Playable>,
}

impl PlaylistEntry {
    pub fn playable(&self) -> Option<&Playable> {
        self.item.as_ref().or(self.track.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SavedAlbum {
    #[serde(default)]
    pub added_at: Option<String>,
    pub album: Album,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SavedTrack {
    #[serde(default)]
    pub added_at: Option<String>,
    pub track: Track,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SearchType {
    Track,
    Album,
    Artist,
    Playlist,
}

impl SearchType {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchType::Track => "track",
            SearchType::Album => "album",
            SearchType::Artist => "artist",
            SearchType::Playlist => "playlist",
        }
    }
    pub const ALL: [SearchType; 4] = [
        SearchType::Track,
        SearchType::Album,
        SearchType::Artist,
        SearchType::Playlist,
    ];
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct SearchResults {
    #[serde(default)]
    pub tracks: Option<Page<Track>>,
    #[serde(default)]
    pub albums: Option<Page<Album>>,
    #[serde(default)]
    pub artists: Option<Page<Artist>>,
    #[serde(default)]
    pub playlists: Option<Page<Playlist>>,
}

fn merge_page<T>(into: &mut Option<Page<T>>, from: Option<Page<T>>) {
    match (into.as_mut(), from) {
        (Some(a), Some(b)) => {
            a.items.extend(b.items);
            a.next = b.next;
            a.total = b.total;
        }
        (None, Some(b)) => *into = Some(b),
        (_, None) => {}
    }
}

impl SearchResults {
    pub fn merge(&mut self, other: SearchResults) {
        merge_page(&mut self.tracks, other.tracks);
        merge_page(&mut self.albums, other.albums);
        merge_page(&mut self.artists, other.artists);
        merge_page(&mut self.playlists, other.playlists);
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Device {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub is_private_session: bool,
    #[serde(default)]
    pub is_restricted: bool,
    #[serde(default)]
    pub volume_percent: Option<u8>,
    #[serde(default)]
    pub supports_volume: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct DeviceList {
    #[serde(default, deserialize_with = "null_as_default")]
    pub devices: Vec<Device>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    #[default]
    Off,
    Track,
    Context,
}

impl RepeatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::Track => "track",
            RepeatMode::Context => "context",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlayContext {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Actions {
    #[serde(default, deserialize_with = "null_as_default")]
    pub disallows: BTreeMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlaybackState {
    #[serde(default)]
    pub device: Option<Device>,
    #[serde(default)]
    pub repeat_state: RepeatMode,
    #[serde(default)]
    pub shuffle_state: bool,
    #[serde(default)]
    pub smart_shuffle: bool,
    #[serde(default)]
    pub context: Option<PlayContext>,
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default)]
    pub progress_ms: Option<u64>,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub item: Option<Playable>,
    #[serde(default)]
    pub currently_playing_type: Option<String>,
    #[serde(default)]
    pub actions: Option<Actions>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Queue {
    #[serde(default)]
    pub currently_playing: Option<Playable>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub queue: Vec<Playable>,
}

/// Body of `PUT /me/player/play`. All fields optional: an empty request resumes.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PlayRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uris: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<PlayOffset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayOffset {
    Position(u32),
    Uri(String),
}

impl SearchResults {
    /// True if this page of `t` was non-empty and Spotify offered a `next` page.
    pub fn has_more(&self, t: SearchType) -> bool {
        fn more<T>(p: &Option<Page<T>>) -> bool {
            p.as_ref()
                .is_some_and(|p| p.next.is_some() && !p.items.is_empty())
        }
        match t {
            SearchType::Track => more(&self.tracks),
            SearchType::Album => more(&self.albums),
            SearchType::Artist => more(&self.artists),
            SearchType::Playlist => more(&self.playlists),
        }
    }
}
