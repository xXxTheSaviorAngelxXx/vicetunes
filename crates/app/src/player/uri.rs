//! Spotify URIs: parsing (`spotify:track:ID`, `https://open.spotify.com/track/ID?si=...`) and
//! turning a `play(uri, ctx)` request into what a backend needs.

use super::PlayerError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Track,
    Episode,
    Album,
    Playlist,
    Artist,
    Show,
    /// `spotify:user:NAME:collection` (Liked Songs) or the legacy `spotify:user:NAME:playlist:ID`.
    User,
}

impl Kind {
    fn is_item(self) -> bool {
        matches!(self, Kind::Track | Kind::Episode)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyRef {
    pub kind: Kind,
    /// Canonical `spotify:...` form.
    pub uri: String,
}

fn bad(s: &str) -> PlayerError {
    PlayerError::Invalid(format!(
        "not a Spotify URI: {s:?} (expected spotify:track:ID, spotify:album:ID, spotify:playlist:ID ... or an open.spotify.com link)"
    ))
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn kind_of(s: &str) -> Option<Kind> {
    Some(match s {
        "track" => Kind::Track,
        "episode" => Kind::Episode,
        "album" => Kind::Album,
        "playlist" => Kind::Playlist,
        "artist" => Kind::Artist,
        "show" => Kind::Show,
        _ => return None,
    })
}

pub fn parse(input: &str) -> Result<SpotifyRef, PlayerError> {
    let s = input.trim();
    if let Some(rest) = s.strip_prefix("spotify:") {
        let parts: Vec<&str> = rest.split(':').collect();
        match parts.as_slice() {
            [k, id] if kind_of(k).is_some() && is_id(id) => Ok(SpotifyRef {
                kind: kind_of(k).expect("checked"),
                uri: format!("spotify:{k}:{id}"),
            }),
            ["user", name, "collection"] if !name.is_empty() => Ok(SpotifyRef {
                kind: Kind::User,
                uri: s.to_string(),
            }),
            ["user", name, "playlist", id] if !name.is_empty() && is_id(id) => Ok(SpotifyRef {
                kind: Kind::Playlist,
                uri: format!("spotify:playlist:{id}"),
            }),
            _ => Err(bad(input)),
        }
    } else if let Some(rest) = s
        .strip_prefix("https://open.spotify.com/")
        .or_else(|| s.strip_prefix("http://open.spotify.com/"))
    {
        let path = rest.split(['?', '#']).next().unwrap_or("");
        let mut segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        // Optional locale prefix: /intl-de/track/ID
        if segs.first().is_some_and(|f| f.starts_with("intl-")) {
            segs.remove(0);
        }
        match segs.as_slice() {
            [k, id] if kind_of(k).is_some() && is_id(id) => Ok(SpotifyRef {
                kind: kind_of(k).expect("checked"),
                uri: format!("spotify:{k}:{id}"),
            }),
            _ => Err(bad(input)),
        }
    } else {
        Err(bad(input))
    }
}

/// What to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayTarget {
    /// A context, optionally starting at one of its tracks.
    Context {
        uri: String,
        start_at: Option<String>,
    },
    /// A loose list of tracks.
    Tracks(Vec<String>),
}

/// `play(uri, ctx)`: a track or episode with a context starts inside that context; without one it
/// plays alone; an album, playlist, artist or show plays as a context (`ctx` is then ignored).
pub fn resolve_play(uri: &str, ctx: Option<&str>) -> Result<PlayTarget, PlayerError> {
    let item = parse(uri)?;
    if !item.kind.is_item() {
        return Ok(PlayTarget::Context {
            uri: item.uri,
            start_at: None,
        });
    }
    match ctx {
        Some(c) => {
            let c = parse(c)?;
            if c.kind.is_item() {
                return Err(PlayerError::Invalid(format!(
                    "context must be an album, playlist, artist or show, got {}",
                    c.uri
                )));
            }
            Ok(PlayTarget::Context {
                uri: c.uri,
                start_at: Some(item.uri),
            })
        }
        None => Ok(PlayTarget::Tracks(vec![item.uri])),
    }
}

/// Most uris one `play_tracks` call may carry (the Web API takes 100).
pub const MAX_TRACK_LIST: usize = 100;

/// A loose list of tracks or episodes, validated.
pub fn resolve_tracks(uris: &[String]) -> Result<PlayTarget, PlayerError> {
    if uris.is_empty() || uris.len() > MAX_TRACK_LIST {
        return Err(PlayerError::Invalid(format!(
            "a track list needs 1 to {MAX_TRACK_LIST} tracks, got {}",
            uris.len()
        )));
    }
    let mut out = Vec::with_capacity(uris.len());
    for u in uris {
        out.push(queueable(u)?);
    }
    Ok(PlayTarget::Tracks(out))
}

/// Only tracks and episodes can be queued.
pub fn queueable(uri: &str) -> Result<String, PlayerError> {
    let r = parse(uri)?;
    if r.kind.is_item() {
        Ok(r.uri)
    } else {
        Err(PlayerError::Invalid(format!(
            "only a track or episode can be added to the queue, got {}",
            r.uri
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uris_and_links() {
        assert_eq!(
            parse("spotify:track:4uLU6hMCjMI75M1A2tKUQC").unwrap().kind,
            Kind::Track
        );
        let r =
            parse("https://open.spotify.com/intl-de/album/1DFixLWuPkv3KT3TnV35m3?si=abc").unwrap();
        assert_eq!(r.uri, "spotify:album:1DFixLWuPkv3KT3TnV35m3");
        assert_eq!(
            parse("spotify:user:me:collection").unwrap().kind,
            Kind::User
        );
        assert_eq!(
            parse("spotify:user:me:playlist:37i9dQZF1DX").unwrap().uri,
            "spotify:playlist:37i9dQZF1DX"
        );
        for bad in [
            "",
            "spotify:",
            "spotify:track:",
            "spotify:track:a/b",
            "spotify:foo:abc",
            "https://evil.example/track/abc",
            "hello",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn play_targets() {
        assert_eq!(
            resolve_play("spotify:track:abc", None).unwrap(),
            PlayTarget::Tracks(vec!["spotify:track:abc".into()])
        );
        assert_eq!(
            resolve_play("spotify:track:abc", Some("spotify:playlist:pl1")).unwrap(),
            PlayTarget::Context {
                uri: "spotify:playlist:pl1".into(),
                start_at: Some("spotify:track:abc".into())
            }
        );
        assert_eq!(
            resolve_play("spotify:album:al1", Some("spotify:playlist:ignored")).unwrap(),
            PlayTarget::Context {
                uri: "spotify:album:al1".into(),
                start_at: None
            }
        );
        assert!(resolve_play("spotify:track:abc", Some("spotify:track:def")).is_err());
        assert!(queueable("spotify:album:x").is_err());
        assert_eq!(
            queueable("spotify:episode:e1").unwrap(),
            "spotify:episode:e1"
        );
    }

    #[test]
    fn track_lists_are_validated() {
        let ok = vec![
            "spotify:track:a".to_string(),
            "spotify:episode:b".to_string(),
        ];
        assert_eq!(resolve_tracks(&ok).unwrap(), PlayTarget::Tracks(ok.clone()));
        assert!(resolve_tracks(&[]).is_err());
        assert!(resolve_tracks(&["spotify:album:x".to_string()]).is_err());
        let too_many: Vec<String> = (0..=MAX_TRACK_LIST)
            .map(|i| format!("spotify:track:t{i}"))
            .collect();
        assert!(resolve_tracks(&too_many).is_err());
    }
}
