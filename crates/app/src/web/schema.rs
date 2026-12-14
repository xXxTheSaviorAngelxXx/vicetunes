//! Messages from the page script (schema v1), treated as untrusted input: parsed strictly,
//! every string cleaned and bounded, every address checked, every list capped. Anything that does
//! not fit is dropped (never repaired into something the UI would trust).

use serde::Deserialize;
use webhost::policy::cover_url_allowed;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_ITEMS: usize = 600;
const MAX_TEXT: usize = 200;
/// A device name is short; anything longer is cut (the banner and the list rows are one line).
pub const MAX_DEVICE_NAME: usize = 60;
/// More devices than this in the picker are not read.
pub const MAX_DEVICES: usize = 24;

/// Plain text for the UI: control characters out, white space collapsed, at most `MAX_TEXT` chars.
pub fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_TEXT * 4));
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
        if out.chars().count() >= MAX_TEXT {
            break;
        }
    }
    out
}

/// `spotify:<kind>:<id>` with a known kind and a plain id, or `None`.
pub fn clean_uri(s: &str) -> Option<String> {
    let mut p = s.split(':');
    if p.next()? != "spotify" {
        return None;
    }
    let kind = p.next()?;
    let id = p.next()?;
    if p.next().is_some() {
        return None;
    }
    let kind_ok = matches!(
        kind,
        "track" | "album" | "artist" | "playlist" | "show" | "episode" | "collection"
    );
    let id_ok = !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_alphanumeric());
    (kind_ok && id_ok).then(|| s.to_string())
}

/// A device name: plain text, at most `MAX_DEVICE_NAME` characters.
pub fn clean_name(s: &str) -> String {
    clean_text(s)
        .chars()
        .take(MAX_DEVICE_NAME)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// A device key from the picker (an element id of the page): plain characters only, or nothing.
fn clean_key(s: &str) -> String {
    let ok = !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        s.to_string()
    } else {
        String::new()
    }
}

fn clean_cover(s: Option<String>) -> Option<String> {
    s.filter(|u| cover_url_allowed(u))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can {
    pub play: bool,
    pub next: bool,
    pub prev: bool,
    pub seek: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Np {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<String>,
    pub ad: bool,
    pub playing: bool,
    pub has_track: bool,
    pub pos_ms: u32,
    pub dur_ms: u32,
    pub volume: Option<u8>,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Another device has the playback ("Playing on ..." is shown), by the page's own structure.
    pub remote: bool,
    /// Its name when the page said it in English, else empty.
    pub device: String,
    pub can: Can,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Health {
    pub logged_out: bool,
    /// Names of the page features whose selectors found nothing.
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub uri: String,
    pub title: String,
    pub sub: String,
    pub cover: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackItem {
    /// May be empty (the queue does not show track links).
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub dur_ms: u32,
    pub cover: Option<String>,
}

/// One row of the device picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceItem {
    /// The picker's own id for the row; empty for the current device and when it is not plain.
    pub key: String,
    pub name: String,
    /// Position among the rows (only to tell apart two devices with the same name).
    pub index: u8,
    /// The device that has the playback now.
    pub current: bool,
    /// This web player ("This web browser").
    pub this: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PageMsg {
    Np(Np),
    Health(Health),
    Lib {
        id: u64,
        tab: String,
        items: Vec<Item>,
        end: bool,
        liked: Option<String>,
    },
    Coll {
        id: u64,
        uri: String,
        title: String,
        sub: String,
        cover: Option<String>,
        tracks: Vec<TrackItem>,
        end: bool,
    },
    Search {
        id: u64,
        query: String,
        items: Vec<Item>,
    },
    Queue {
        id: u64,
        context: String,
        user: Vec<TrackItem>,
        up: Vec<TrackItem>,
    },
    Devices {
        id: u64,
        items: Vec<DeviceItem>,
    },
    Ack {
        id: u64,
        ok: bool,
        why: String,
    },
    Err {
        id: u64,
        why: String,
    },
    /// A text field of the page got or lost the focus (nothing about what is typed).
    Focus {
        editable: bool,
    },
}

// ---- raw shapes (what the script sends) ---------------------------------------------------------

#[derive(Deserialize)]
struct RawEnvelope {
    v: u32,
    t: String,
    #[serde(default)]
    id: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawCan {
    #[serde(default)]
    play: bool,
    #[serde(default)]
    next: bool,
    #[serde(default)]
    prev: bool,
    #[serde(default)]
    seek: bool,
}

#[derive(Deserialize)]
struct RawNp {
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    ad: bool,
    #[serde(default)]
    playing: bool,
    #[serde(default, rename = "hasTrack")]
    has_track: bool,
    #[serde(default)]
    pos: f64,
    #[serde(default)]
    dur: f64,
    #[serde(default)]
    volume: Option<f64>,
    #[serde(default)]
    shuffle: bool,
    #[serde(default)]
    repeat: String,
    #[serde(default)]
    remote: bool,
    #[serde(default)]
    dev: String,
    #[serde(default)]
    can: RawCan,
}

#[derive(Deserialize)]
struct RawNpMsg {
    np: RawNp,
}

#[derive(Deserialize)]
struct RawHealthMsg {
    health: RawHealth,
}
#[derive(Deserialize)]
struct RawHealth {
    #[serde(default)]
    features: std::collections::BTreeMap<String, bool>,
    #[serde(default, rename = "loggedOut")]
    logged_out: bool,
}

#[derive(Deserialize)]
struct RawItem {
    #[serde(default)]
    u: String,
    #[serde(default)]
    t: String,
    #[serde(default)]
    s: String,
    #[serde(default)]
    c: Option<String>,
}

#[derive(Deserialize)]
struct RawTrack {
    #[serde(default)]
    u: String,
    #[serde(default)]
    t: String,
    #[serde(default)]
    a: String,
    #[serde(default)]
    al: String,
    #[serde(default)]
    d: f64,
    #[serde(default)]
    c: Option<String>,
}

#[derive(Deserialize)]
struct RawLib {
    #[serde(default)]
    tab: String,
    #[serde(default)]
    items: Vec<RawItem>,
    #[serde(default)]
    end: bool,
    #[serde(default)]
    liked: Option<String>,
}

#[derive(Deserialize)]
struct RawColl {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    sub: String,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    tracks: Vec<RawTrack>,
    #[serde(default)]
    end: bool,
}

#[derive(Deserialize)]
struct RawSearch {
    #[serde(default)]
    q: String,
    #[serde(default)]
    items: Vec<RawItem>,
}

#[derive(Deserialize)]
struct RawQueue {
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    user: Vec<RawTrack>,
    #[serde(default)]
    up: Vec<RawTrack>,
}

#[derive(Deserialize)]
struct RawDevice {
    #[serde(default)]
    k: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    i: f64,
    #[serde(default)]
    cur: bool,
    #[serde(default)]
    me: bool,
}

#[derive(Deserialize)]
struct RawDevices {
    #[serde(default)]
    items: Vec<RawDevice>,
}

#[derive(Deserialize)]
struct RawAck {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    why: Option<String>,
}

#[derive(Deserialize)]
struct RawErr {
    #[serde(default)]
    why: Option<String>,
}

fn ms(v: f64) -> u32 {
    if v.is_finite() && v > 0.0 {
        // A day is more than any track; anything larger is a page bug.
        (v.min(86_400_000.0)) as u32
    } else {
        0
    }
}

fn item(r: RawItem) -> Option<Item> {
    let uri = clean_uri(&r.u)?;
    let title = clean_text(&r.t);
    if title.is_empty() {
        return None;
    }
    Some(Item {
        uri,
        title,
        sub: clean_text(&r.s),
        cover: clean_cover(r.c),
    })
}

fn track(r: RawTrack) -> Option<TrackItem> {
    let title = clean_text(&r.t);
    if title.is_empty() {
        return None;
    }
    let uri = if r.u.is_empty() {
        String::new()
    } else {
        clean_uri(&r.u)?
    };
    Some(TrackItem {
        uri,
        title,
        artist: clean_text(&r.a),
        album: clean_text(&r.al),
        dur_ms: ms(r.d),
        cover: clean_cover(r.c),
    })
}

/// Parse one message. `None` for anything malformed, of another schema version, or too large.
pub fn parse(text: &str) -> Option<PageMsg> {
    if text.len() > webhost::MAX_MESSAGE {
        return None;
    }
    let env: RawEnvelope = serde_json::from_str(text).ok()?;
    if env.v != SCHEMA_VERSION {
        return None;
    }
    let id = env.id.unwrap_or(0);
    Some(match env.t.as_str() {
        "np" => {
            let m: RawNpMsg = serde_json::from_str(text).ok()?;
            let n = m.np;
            PageMsg::Np(Np {
                title: clean_text(&n.title),
                artist: clean_text(&n.artist),
                album: clean_text(&n.album),
                cover: clean_cover(n.cover),
                ad: n.ad,
                playing: n.playing,
                has_track: n.has_track,
                pos_ms: ms(n.pos),
                dur_ms: ms(n.dur),
                volume: n
                    .volume
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 100.0) as u8),
                shuffle: n.shuffle,
                repeat: match n.repeat.as_str() {
                    "all" => Repeat::All,
                    "one" => Repeat::One,
                    _ => Repeat::Off,
                },
                remote: n.remote,
                // A name only means something together with the flag.
                device: if n.remote {
                    clean_name(&n.dev)
                } else {
                    String::new()
                },
                can: Can {
                    play: n.can.play,
                    next: n.can.next,
                    prev: n.can.prev,
                    seek: n.can.seek,
                },
            })
        }
        "health" => {
            let m: RawHealthMsg = serde_json::from_str(text).ok()?;
            let missing = m
                .health
                .features
                .iter()
                .filter(|(k, v)| !**v && k.len() <= 32)
                .map(|(k, _)| clean_text(k))
                .take(16)
                .collect();
            PageMsg::Health(Health {
                logged_out: m.health.logged_out,
                missing,
            })
        }
        "lib" => {
            let m: RawLib = serde_json::from_str(text).ok()?;
            if !matches!(m.tab.as_str(), "playlists" | "albums") {
                return None;
            }
            PageMsg::Lib {
                id,
                tab: m.tab,
                items: m
                    .items
                    .into_iter()
                    .take(MAX_ITEMS)
                    .filter_map(item)
                    .collect(),
                end: m.end,
                liked: m.liked.map(|s| clean_text(&s)),
            }
        }
        "coll" => {
            let m: RawColl = serde_json::from_str(text).ok()?;
            PageMsg::Coll {
                id,
                uri: clean_uri(&m.uri)?,
                title: clean_text(&m.title),
                sub: clean_text(&m.sub),
                cover: clean_cover(m.cover),
                tracks: m
                    .tracks
                    .into_iter()
                    .take(MAX_ITEMS)
                    .filter_map(track)
                    .collect(),
                end: m.end,
            }
        }
        "search" => {
            let m: RawSearch = serde_json::from_str(text).ok()?;
            PageMsg::Search {
                id,
                query: clean_text(&m.q),
                items: m.items.into_iter().take(60).filter_map(item).collect(),
            }
        }
        "queue" => {
            let m: RawQueue = serde_json::from_str(text).ok()?;
            PageMsg::Queue {
                id,
                context: clean_text(&m.ctx),
                user: m.user.into_iter().take(60).filter_map(track).collect(),
                up: m.up.into_iter().take(60).filter_map(track).collect(),
            }
        }
        "devices" => {
            let m: RawDevices = serde_json::from_str(text).ok()?;
            let mut items: Vec<DeviceItem> = Vec::new();
            for d in m.items.into_iter().take(MAX_DEVICES) {
                let name = clean_name(&d.n);
                if name.is_empty() {
                    continue;
                }
                // One current device and one "this" row at most: a second claim is a page bug.
                let current = d.cur && !items.iter().any(|x| x.current);
                let this = d.me && !items.iter().any(|x| x.this);
                items.push(DeviceItem {
                    key: if current {
                        String::new()
                    } else {
                        clean_key(&d.k)
                    },
                    name,
                    index: if d.i.is_finite() {
                        d.i.clamp(0.0, 255.0) as u8
                    } else {
                        0
                    },
                    current,
                    this,
                });
            }
            PageMsg::Devices { id, items }
        }
        "ack" => {
            let m: RawAck = serde_json::from_str(text).ok()?;
            PageMsg::Ack {
                id,
                ok: m.ok,
                why: clean_text(&m.why.unwrap_or_default()),
            }
        }
        "focus" => {
            #[derive(Deserialize)]
            struct F {
                #[serde(default)]
                editable: bool,
            }
            let m: F = serde_json::from_str(text).ok()?;
            PageMsg::Focus {
                editable: m.editable,
            }
        }
        "err" => {
            let m: RawErr = serde_json::from_str(text).ok()?;
            PageMsg::Err {
                id,
                why: clean_text(&m.why.unwrap_or_default()),
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_playing_roundtrip() {
        let m = parse(
            r#"{"v":1,"t":"np","np":{"title":"  Creep \n","artist":"Radiohead","album":"Pablo Honey",
            "cover":"https://i.scdn.co/image/ab67616d0000b273","ad":false,"playing":true,"hasTrack":true,
            "pos":18000,"dur":147190,"volume":55.4,"shuffle":true,"repeat":"one",
            "can":{"play":true,"next":true,"prev":false,"seek":true}}}"#,
        )
        .unwrap();
        let PageMsg::Np(n) = m else { panic!() };
        assert_eq!(n.title, "Creep");
        assert_eq!(n.pos_ms, 18000);
        assert_eq!(n.volume, Some(55));
        assert_eq!(n.repeat, Repeat::One);
        assert!(n.can.next && !n.can.prev);
        assert_eq!(
            n.cover.as_deref(),
            Some("https://i.scdn.co/image/ab67616d0000b273")
        );
    }

    #[test]
    fn hostile_covers_are_dropped() {
        for bad in [
            "http://i.scdn.co/image/a",
            "https://evil.example/a.png",
            "data:image/png;base64,AAAA",
            "https://i.scdn.co@evil.example/a",
            "file:///C:/x.png",
            "javascript:alert(1)",
        ] {
            let json = format!(
                r#"{{"v":1,"t":"np","np":{{"title":"x","cover":{}}}}}"#,
                serde_json::to_string(bad).unwrap()
            );
            let PageMsg::Np(n) = parse(&json).unwrap() else {
                panic!()
            };
            assert_eq!(n.cover, None, "{bad}");
        }
    }

    #[test]
    fn wrong_version_or_garbage_is_ignored() {
        assert!(parse(r#"{"v":2,"t":"np","np":{}}"#).is_none());
        assert!(parse(r#"{"t":"np","np":{}}"#).is_none());
        assert!(parse("not json").is_none());
        assert!(parse(r#"{"v":1,"t":"unknown"}"#).is_none());
        assert!(parse(r#"{"v":1,"t":"np","np":"x"}"#).is_none());
        assert!(parse(&"x".repeat(webhost::MAX_MESSAGE + 1)).is_none());
    }

    #[test]
    fn numbers_are_bounded() {
        let PageMsg::Np(n) =
            parse(r#"{"v":1,"t":"np","np":{"title":"x","pos":-5,"dur":1e30,"volume":900}}"#)
                .unwrap()
        else {
            panic!()
        };
        assert_eq!(n.pos_ms, 0);
        assert_eq!(n.dur_ms, 86_400_000);
        assert_eq!(n.volume, Some(100));
    }

    #[test]
    fn text_is_cleaned_and_capped() {
        assert_eq!(clean_text("a\u{0}b\tc\n d"), "ab c d");
        assert_eq!(clean_text("   "), "");
        assert_eq!(clean_text(&"é".repeat(500)).chars().count(), 200);
    }

    #[test]
    fn uris_are_checked() {
        assert!(clean_uri("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M").is_some());
        assert!(clean_uri("spotify:collection:tracks").is_some());
        assert!(clean_uri("spotify:user:abc").is_none());
        assert!(clean_uri("spotify:track:a/b").is_none());
        assert!(clean_uri("spotify:track:").is_none());
        assert!(clean_uri("spotify:track:abc:def").is_none());
        assert!(clean_uri("http://x").is_none());
    }

    #[test]
    fn lists_drop_bad_entries_and_cap() {
        let mut items = String::new();
        for i in 0..1000 {
            items.push_str(&format!(
                r#"{{"u":"spotify:track:id{i}","t":"T{i}","s":"s"}},"#
            ));
        }
        items.push_str(r#"{"u":"bad","t":"x"},{"u":"spotify:album:ok","t":""}"#);
        let json = format!(r#"{{"v":1,"id":7,"t":"search","q":"q","items":[{items}]}}"#);
        let PageMsg::Search { id, items, .. } = parse(&json).unwrap() else {
            panic!()
        };
        assert_eq!(id, 7);
        assert_eq!(items.len(), 60);
        let json = r#"{"v":1,"id":2,"t":"lib","tab":"nope","items":[]}"#;
        assert!(parse(json).is_none(), "unknown tab");
    }

    #[test]
    fn the_remote_flag_and_name_are_bounded() {
        let PageMsg::Np(n) = parse(
            r#"{"v":1,"t":"np","np":{"title":"x","remote":true,"dev":"  Anna's \n Laptop  "}}"#,
        )
        .unwrap() else {
            panic!()
        };
        assert!(n.remote);
        assert_eq!(n.device, "Anna's Laptop");
        let long = "L".repeat(500);
        let PageMsg::Np(n) = parse(&format!(
            r#"{{"v":1,"t":"np","np":{{"title":"x","remote":true,"dev":"{long}"}}}}"#
        ))
        .unwrap() else {
            panic!()
        };
        assert_eq!(n.device.chars().count(), MAX_DEVICE_NAME);
        // A name without the flag means nothing; a message without both is a normal local one.
        let PageMsg::Np(n) =
            parse(r#"{"v":1,"t":"np","np":{"title":"x","remote":false,"dev":"Laptop"}}"#).unwrap()
        else {
            panic!()
        };
        assert!(!n.remote && n.device.is_empty());
        let PageMsg::Np(n) = parse(r#"{"v":1,"t":"np","np":{"title":"x"}}"#).unwrap() else {
            panic!()
        };
        assert!(!n.remote && n.device.is_empty());
        // Not a boolean: the whole message is dropped, never repaired.
        assert!(parse(r#"{"v":1,"t":"np","np":{"title":"x","remote":"yes"}}"#).is_none());
    }

    #[test]
    fn the_device_list_is_cleaned_capped_and_has_one_current_and_one_this() {
        let PageMsg::Devices { id, items } = parse(
            r#"{"v":1,"id":4,"t":"devices","items":[
            {"i":0,"k":"","n":"Laptop","cur":true,"me":false},
            {"i":1,"k":"dev12-ab_C","n":"This web browser","cur":false,"me":true},
            {"i":2,"k":"bad key!","n":"  Speaker\u0000 ","cur":true,"me":true},
            {"i":3,"k":"x","n":"   ","cur":false,"me":false},
            {"i":999,"k":"k","n":"Phone","cur":false,"me":false}]}"#,
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(id, 4);
        let names: Vec<&str> = items.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Laptop", "This web browser", "Speaker", "Phone"]);
        assert!(items[0].current && items[0].key.is_empty());
        assert!(items[1].this && items[1].key == "dev12-ab_C");
        assert!(
            !items[2].current && !items[2].this,
            "a second claim is dropped"
        );
        assert_eq!(items[2].key, "", "a key with odd characters is not kept");
        assert_eq!(items[3].index, 255);
        // Too many rows: only the first ones are read; a long name is cut.
        let mut rows = String::new();
        for i in 0..100 {
            rows.push_str(&format!(
                r#"{{"i":{i},"k":"k{i}","n":"{}"}},"#,
                "N".repeat(300)
            ));
        }
        let json = format!(r#"{{"v":1,"id":1,"t":"devices","items":[{rows}{{"n":"last"}}]}}"#);
        let PageMsg::Devices { items, .. } = parse(&json).unwrap() else {
            panic!()
        };
        assert_eq!(items.len(), MAX_DEVICES);
        assert!(items
            .iter()
            .all(|d| d.name.chars().count() <= MAX_DEVICE_NAME));
        // Garbage in the list shape drops the whole message.
        assert!(parse(r#"{"v":1,"id":1,"t":"devices","items":"x"}"#).is_none());
        assert!(parse(r#"{"v":1,"id":1,"t":"devices","items":[{"n":5}]}"#).is_none());
        assert!(
            matches!(parse(r#"{"v":1,"id":1,"t":"devices"}"#), Some(PageMsg::Devices { items, .. }) if items.is_empty())
        );
    }

    #[test]
    fn health_lists_missing_features() {
        let PageMsg::Health(h) = parse(
            r#"{"v":1,"t":"health","health":{"features":{"playpause":true,"volume":false},"loggedOut":true}}"#,
        )
        .unwrap() else {
            panic!()
        };
        assert!(h.logged_out);
        assert_eq!(h.missing, ["volume"]);
    }
}
