//! Spotify data -> the UI's own types. Pure functions, no I/O.

use crate::api;
use crate::state::{DeviceInfo, QueueItem, TrackInfo};
use crate::ui::model::*;

/// Width list thumbnails are fetched at: the smallest image of at least this many pixels (300).
pub const LIST_ART_PX: u32 = 160;

pub fn cover_of(images: &[api::Image]) -> Option<Cover> {
    api::pick_image(images, LIST_ART_PX).map(|i| Cover::from(i.url.as_str()))
}

// ---- ids and URIs -------------------------------------------------------------------------

/// `spotify:track:ID` -> `ID`; `spotify:episode:ID` -> `episode:ID`; anything else -> `None`.
pub fn id_from_uri(uri: &str) -> Option<String> {
    let mut p = uri.split(':');
    if p.next()? != "spotify" {
        return None;
    }
    let kind = p.next()?;
    let id = p.next()?;
    if id.is_empty() || p.next().is_some() {
        return None;
    }
    match kind {
        "track" => Some(id.to_string()),
        "episode" => Some(format!("episode:{id}")),
        _ => None,
    }
}

/// Inverse of [`id_from_uri`] for the ids the UI holds in `Track::id`.
pub fn track_uri(id: &str) -> String {
    match id.strip_prefix("episode:") {
        Some(e) => format!("spotify:episode:{e}"),
        None => format!("spotify:track:{id}"),
    }
}

pub fn item_uri(item: &ItemRef) -> Option<String> {
    Some(match item.kind {
        ItemKind::Track => track_uri(&item.id),
        ItemKind::Playlist => format!("spotify:playlist:{}", item.id),
        ItemKind::Album => format!("spotify:album:{}", item.id),
        ItemKind::Artist => format!("spotify:artist:{}", item.id),
        ItemKind::Liked => return None,
    })
}

pub const LIKED_ID: &str = "liked";

pub fn liked_ref() -> ItemRef {
    ItemRef {
        kind: ItemKind::Liked,
        id: LIKED_ID.into(),
    }
}

// ---- tracks -------------------------------------------------------------------------------

fn ms32(ms: u64) -> u32 {
    ms.min(u64::from(u32::MAX)) as u32
}

fn artists_line(artists: &[api::Artist]) -> String {
    artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A track from a list. `fallback_album` names the album and supplies the cover when the track has
/// none of its own (album track listings carry no album object). Local files and unplayable
/// entries give `None`.
pub fn track_from_api(
    t: &api::Track,
    fallback_album: Option<(&str, Option<&Cover>)>,
) -> Option<Track> {
    if t.is_local {
        return None;
    }
    let id = t.id.clone()?;
    let (album, cover) = match (&t.album, fallback_album) {
        (Some(a), _) => (a.name.clone(), cover_of(&a.images)),
        (None, Some((name, c))) => (name.to_string(), c.cloned()),
        (None, None) => (String::new(), None),
    };
    Some(Track {
        art: Art::from_key(&id),
        id,
        title: t.name.clone(),
        artist: artists_line(&t.artists),
        album,
        duration_ms: ms32(t.duration_ms),
        cover,
    })
}

pub fn track_from_playable(
    p: &api::Playable,
    fallback_album: Option<(&str, Option<&Cover>)>,
) -> Option<Track> {
    match p {
        api::Playable::Track(t) => track_from_api(t, fallback_album),
        api::Playable::Episode(e) => {
            let id = format!("episode:{}", e.id.as_deref()?);
            Some(Track {
                art: Art::from_key(&id),
                id,
                title: e.name.clone(),
                artist: String::new(),
                album: String::new(),
                duration_ms: ms32(e.duration_ms),
                cover: cover_of(&e.images),
            })
        }
        api::Playable::Unknown => None,
    }
}

/// The track in the player state (cover = the large image the Now Playing screen wants).
pub fn track_from_info(t: &TrackInfo) -> Track {
    let id = id_from_uri(&t.uri).unwrap_or_else(|| t.uri.clone());
    Track {
        art: Art::from_key(&id),
        id,
        title: if t.name.is_empty() {
            "Loading ...".into()
        } else {
            t.name.clone()
        },
        artist: t.artist_line(),
        album: t.album.clone(),
        duration_ms: ms32(t.duration_ms),
        cover: t.art_url.as_deref().map(Cover::from),
    }
}

pub fn track_from_queue(q: &QueueItem) -> Track {
    let id = id_from_uri(&q.uri).unwrap_or_else(|| q.uri.clone());
    Track {
        art: Art::from_key(&id),
        id,
        title: q.name.clone().unwrap_or_else(|| "Loading ...".into()),
        artist: q.artists.join(", "),
        album: String::new(),
        duration_ms: 0,
        cover: q.art_url.as_deref().map(Cover::from),
    }
}

// ---- library and search entries ---------------------------------------------------------------

pub fn track_entry(t: &Track) -> Entry {
    Entry {
        item: ItemRef {
            kind: ItemKind::Track,
            id: t.id.clone(),
        },
        title: t.title.clone(),
        subtitle: if t.album.is_empty() {
            t.artist.clone()
        } else {
            format!("{} · {}", t.artist, t.album)
        },
        art: t.art,
        cover: t.cover.clone(),
    }
}

fn plural_songs(n: u64) -> String {
    if n == 1 {
        "1 song".into()
    } else {
        format!("{n} songs")
    }
}

pub fn playlist_entry(p: &api::Playlist) -> Entry {
    let sub = match p.track_count() {
        Some(n) => format!("Playlist · {}", plural_songs(n)),
        None => "Playlist".into(),
    };
    Entry {
        item: ItemRef {
            kind: ItemKind::Playlist,
            id: p.id.clone(),
        },
        title: p.name.clone(),
        subtitle: sub,
        art: Art::from_key(&p.id),
        cover: cover_of(&p.images),
    }
}

pub fn album_entry(a: &api::Album) -> Option<Entry> {
    let id = a.id.clone()?;
    let by = artists_line(&a.artists);
    Some(Entry {
        art: Art::from_key(&id),
        item: ItemRef {
            kind: ItemKind::Album,
            id,
        },
        title: a.name.clone(),
        subtitle: if by.is_empty() {
            "Album".into()
        } else {
            format!("Album · {by}")
        },
        cover: cover_of(&a.images),
    })
}

pub fn artist_entry(a: &api::Artist) -> Option<Entry> {
    let id = a.id.clone()?;
    Some(Entry {
        art: Art::from_key(&id),
        item: ItemRef {
            kind: ItemKind::Artist,
            id,
        },
        title: a.name.clone(),
        subtitle: "Artist".into(),
        cover: cover_of(&a.images),
    })
}

/// The "Liked Songs" row at the top of Playlists.
pub fn liked_entry(total: Option<u64>) -> Entry {
    Entry {
        item: liked_ref(),
        title: "Liked Songs".into(),
        subtitle: match total {
            Some(n) => plural_songs(n),
            None => "Your liked songs".into(),
        },
        art: Art::new(0x4B2BD6, 0x2EE6F2, 7),
        cover: None,
    }
}

/// How many of each kind a search shows (the Web API gives ten of each in Development Mode).
pub const SEARCH_TRACKS: usize = 5;
pub const SEARCH_ARTISTS: usize = 2;
pub const SEARCH_ALBUMS: usize = 3;
pub const SEARCH_PLAYLISTS: usize = 2;

pub fn search_entries(r: &api::SearchResults) -> Vec<Entry> {
    fn take<T>(p: &Option<api::Page<T>>, n: usize) -> Vec<&T> {
        p.as_ref()
            .map_or(Vec::new(), |p| p.present().take(n).collect())
    }
    let mut out = Vec::new();
    for t in take(&r.tracks, SEARCH_TRACKS) {
        if let Some(t) = track_from_api(t, None) {
            out.push(track_entry(&t));
        }
    }
    out.extend(
        take(&r.artists, SEARCH_ARTISTS)
            .into_iter()
            .filter_map(artist_entry),
    );
    out.extend(
        take(&r.albums, SEARCH_ALBUMS)
            .into_iter()
            .filter_map(album_entry),
    );
    out.extend(
        take(&r.playlists, SEARCH_PLAYLISTS)
            .into_iter()
            .map(playlist_entry),
    );
    out
}

// ---- devices --------------------------------------------------------------------------------

pub fn device_kind(spotify_type: &str) -> DeviceKind {
    match spotify_type.to_ascii_lowercase().as_str() {
        "smartphone" | "tablet" => DeviceKind::Phone,
        "computer" | "gameconsole" => DeviceKind::Computer,
        _ => DeviceKind::Speaker,
    }
}

pub fn device_from_info(d: &DeviceInfo, active: bool) -> Device {
    Device {
        id: d.id.clone().unwrap_or_default(),
        name: d.name.clone(),
        kind: device_kind(&d.kind),
        is_this: d.is_us,
        is_active: active,
        note: String::new(),
    }
}

// ---- messages ---------------------------------------------------------------------------------

/// Cap a long server-provided name for the device line.
pub fn short_name(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests;
