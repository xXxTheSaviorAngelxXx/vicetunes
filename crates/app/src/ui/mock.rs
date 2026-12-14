//! A fake backend with realistic data (invented artists and titles; no real Spotify assets) used by
//! `--ui-demo`, `--ui-shots` and the tests. [`MockBackend::design_fixture`] reproduces exactly the
//! data the six design mockups show.

use super::art;
use super::backend::UiBackend;
use super::covers::{CoverImage, CoverSize};
use super::model::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const NEON: Art = Art::new(0x7A1E6A, 0xFF4FA3, 1);
const OCEAN: Art = Art::new(0x0E5E73, 0x2EE6F2, 2);
const AMBER: Art = Art::new(0x3A1450, 0xFFB547, 3);
const INDIGO: Art = Art::new(0x4B2BD6, 0x2EE6F2, 4);
const SUNSET: Art = Art::new(0xFF4F7B, 0xFFD36E, 5);
const PLUM: Art = Art::new(0x2A1036, 0xFF4FA3, 6);
const LIKED: Art = Art::new(0x4B2BD6, 0x2EE6F2, 7);

fn track(id: &str, title: &str, artist: &str, album: &str, secs: u32, art: Art) -> Track {
    Track {
        id: id.into(),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        duration_ms: secs * 1000,
        art,
        cover: None,
    }
}

fn catalog() -> Vec<Track> {
    vec![
        track(
            "t-neon",
            "Neon Causeway",
            "The Palm Static",
            "Night Drive",
            234,
            NEON,
        ),
        track(
            "t-ocean",
            "Ocean Lights",
            "Miami Signal",
            "Coastline",
            201,
            OCEAN,
        ),
        track(
            "t-pastel",
            "Pastel Highway",
            "The Palm Static",
            "Night Drive",
            218,
            NEON,
        ),
        track(
            "t-causeway",
            "Causeway Lights",
            "Miami Signal",
            "Coastline",
            187,
            AMBER,
        ),
        track(
            "t-after",
            "After Hours",
            "Coral Tape",
            "Low Tide",
            246,
            INDIGO,
        ),
        track(
            "t-velvet",
            "Velvet Overpass",
            "Night Driver",
            "Overpass",
            262,
            OCEAN,
        ),
        track(
            "t-1986",
            "Ocean Drive 1986",
            "The Palm Static",
            "Sunset Strip",
            229,
            SUNSET,
        ),
        track("t-rain", "Neon Rain", "Coral Tape", "Low Tide", 193, PLUM),
        track(
            "t-marquee",
            "Midnight Marquee",
            "Night Driver",
            "Overpass",
            275,
            AMBER,
        ),
        track(
            "t-strip",
            "Sunset Strip",
            "The Palm Static",
            "Sunset Strip",
            208,
            SUNSET,
        ),
        track(
            "t-glass",
            "Glass Skyline",
            "Miami Signal",
            "Coastline",
            224,
            INDIGO,
        ),
        track(
            "t-tape",
            "Coral Tape Theme",
            "Coral Tape",
            "Low Tide",
            156,
            PLUM,
        ),
        track(
            "t-drift",
            "Drift Mode",
            "Night Driver",
            "Overpass",
            241,
            OCEAN,
        ),
        track(
            "t-chase",
            "Late Night Chase",
            "The Palm Static",
            "Night Drive",
            252,
            AMBER,
        ),
    ]
}

fn this_device() -> Device {
    Device {
        id: "dev-game".into(),
        name: "ViceTunes (GTA VI)".into(),
        kind: DeviceKind::Computer,
        is_this: true,
        is_active: false,
        note: "This game".into(),
    }
}

fn other_devices() -> Vec<Device> {
    let d = |id: &str, name: &str, kind| Device {
        id: id.into(),
        name: name.into(),
        kind,
        is_this: false,
        is_active: false,
        note: String::new(),
    };
    vec![
        d("dev-iphone", "iPhone", DeviceKind::Phone),
        d("dev-speaker", "Living Room Speaker", DeviceKind::Speaker),
        d("dev-buds", "Headphones", DeviceKind::Headphones),
    ]
}

fn entry(kind: ItemKind, id: &str, title: &str, sub: &str, art: Art) -> Entry {
    Entry {
        item: ItemRef {
            kind,
            id: id.into(),
        },
        title: title.into(),
        subtitle: sub.into(),
        art,
        cover: None,
    }
}

pub struct MockBackend {
    rev: u64,
    now: Instant,
    /// Frozen clocks keep screenshots deterministic.
    frozen: bool,
    all: Vec<Track>,
    current: Option<Track>,
    playing: bool,
    pos_base_ms: u32,
    pos_since: Instant,
    shuffle: bool,
    repeat: RepeatMode,
    volume: u8,
    context: String,
    user_queue: Vec<Track>,
    upcoming: Vec<Track>,
    history: Vec<Track>,
    devices: Vec<Device>,
    active_device: String,
    playlists: Vec<Entry>,
    albums: Vec<Entry>,
    liked: Vec<Entry>,
    recents: VecDeque<String>,
    results: Vec<Entry>,
    /// What the banner shows (screenshots and tests set it).
    notice: Option<Notice>,
    /// Backends without a device list hide the Devices tab.
    no_devices: bool,
    /// A library tab / search that is not ready (screenshots).
    lib_state: LoadState,
    search_state: LoadState,
    /// Detail screens open as `Loading` or `Failed` (screenshots).
    coll_state: LoadState,
    local_ok: bool,
    can_remove: bool,
    /// Fake "downloaded" covers (drawn from the placeholder scene), for screenshots.
    covers: RefCell<HashMap<(Cover, CoverSize), CoverImage>>,
    /// Log of the actions received, for tests.
    pub log: Vec<String>,
}

impl MockBackend {
    fn base(now: Instant) -> MockBackend {
        let all = catalog();
        let mut devices = vec![this_device()];
        devices.extend(other_devices());
        let mut m = MockBackend {
            rev: 1,
            now,
            frozen: false,
            current: Some(all[0].clone()),
            all,
            playing: true,
            pos_base_ms: 98_000,
            pos_since: now,
            shuffle: false,
            repeat: RepeatMode::Off,
            volume: 60,
            context: "Night Drive".into(),
            user_queue: Vec::new(),
            upcoming: Vec::new(),
            history: Vec::new(),
            active_device: "dev-game".into(),
            devices,
            playlists: Vec::new(),
            albums: Vec::new(),
            liked: Vec::new(),
            recents: VecDeque::new(),
            results: Vec::new(),
            notice: None,
            no_devices: false,
            lib_state: LoadState::Ready,
            search_state: LoadState::Ready,
            coll_state: LoadState::Ready,
            local_ok: true,
            can_remove: true,
            covers: RefCell::new(HashMap::new()),
            log: Vec::new(),
        };
        m.recents = [
            "night drive",
            "the palm static",
            "synthwave 80s",
            "miami signal",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        m
    }

    /// Exactly the data of the six design mockups (frozen clock).
    pub fn design_fixture() -> MockBackend {
        let mut m = MockBackend::base(Instant::now());
        m.frozen = true;
        m.user_queue = vec![m.all[1].clone()];
        m.upcoming = m.all[2..8].to_vec();
        m.playlists = vec![
            entry(ItemKind::Liked, "liked", "Liked Songs", "412 songs", LIKED),
            entry(
                ItemKind::Playlist,
                "pl-night",
                "Night Drive",
                "Playlist · 58 songs",
                NEON,
            ),
            entry(
                ItemKind::Playlist,
                "pl-ocean",
                "Ocean Drive Mix",
                "Playlist · 34 songs",
                OCEAN,
            ),
            entry(
                ItemKind::Playlist,
                "pl-chase",
                "Late Night Chase",
                "Playlist · 21 songs",
                AMBER,
            ),
            entry(
                ItemKind::Album,
                "al-strip",
                "Sunset Strip",
                "Album · The Palm Static",
                SUNSET,
            ),
        ];
        m.albums = vec![entry(
            ItemKind::Album,
            "al-strip",
            "Sunset Strip",
            "Album · The Palm Static",
            SUNSET,
        )];
        m.liked = m.all.iter().take(8).map(track_entry).collect();
        m
    }

    /// A bigger library for `--ui-demo`.
    pub fn demo() -> MockBackend {
        let mut m = MockBackend::design_fixture();
        m.frozen = false;
        m.upcoming = m.all[2..].to_vec();
        m.upcoming.extend(m.all[2..8].iter().cloned());
        m.playlists.extend([
            entry(
                ItemKind::Playlist,
                "pl-chill",
                "Chill Hours",
                "Playlist · 87 songs",
                INDIGO,
            ),
            entry(
                ItemKind::Playlist,
                "pl-gym",
                "Gym Run",
                "Playlist · 45 songs",
                SUNSET,
            ),
            entry(
                ItemKind::Playlist,
                "pl-road",
                "Road Trip 2026",
                "Playlist · 112 songs",
                OCEAN,
            ),
            entry(
                ItemKind::Playlist,
                "pl-focus",
                "Deep Focus",
                "Playlist · 64 songs",
                PLUM,
            ),
        ]);
        m.albums = vec![
            entry(
                ItemKind::Album,
                "al-strip",
                "Sunset Strip",
                "Album · The Palm Static",
                SUNSET,
            ),
            entry(
                ItemKind::Album,
                "al-night",
                "Night Drive",
                "Album · The Palm Static",
                NEON,
            ),
            entry(
                ItemKind::Album,
                "al-coast",
                "Coastline",
                "Album · Miami Signal",
                OCEAN,
            ),
            entry(
                ItemKind::Album,
                "al-tide",
                "Low Tide",
                "Album · Coral Tape",
                INDIGO,
            ),
            entry(
                ItemKind::Album,
                "al-over",
                "Overpass",
                "Album · Night Driver",
                AMBER,
            ),
        ];
        m.liked = m.all.iter().map(track_entry).collect();
        m.pos_since = Instant::now();
        m.now = Instant::now();
        m
    }

    /// Start with playback on the iPhone instead of this game (the "Playing on iPhone" states).
    pub fn playing_on_iphone(mut self) -> MockBackend {
        self.active_device = "dev-iphone".into();
        self
    }

    /// Like a backend that has no device list: the Devices tab is hidden.
    pub fn without_devices(mut self) -> MockBackend {
        self.no_devices = true;
        self
    }

    /// Show this banner message.
    pub fn with_notice(mut self, n: Notice) -> MockBackend {
        self.notice = Some(n);
        self
    }

    /// The library and search come up empty with this state (Loading, Failed ...).
    pub fn with_load_state(mut self, s: LoadState) -> MockBackend {
        self.lib_state = s.clone();
        self.search_state = s.clone();
        self.coll_state = s;
        self
    }

    fn for_each_track(&mut self, mut f: impl FnMut(&mut Track)) {
        for t in self
            .all
            .iter_mut()
            .chain(self.user_queue.iter_mut())
            .chain(self.upcoming.iter_mut())
            .chain(self.history.iter_mut())
            .chain(self.current.iter_mut())
        {
            f(t);
        }
    }

    /// Replace titles and artists by `(id, title, artist, album)` rows (Turkish, accented and other
    /// scripts for the font checks).
    pub fn with_titles(mut self, rows: &[(&str, &str, &str, &str)]) -> MockBackend {
        self.for_each_track(|t| {
            if let Some((_, title, artist, album)) = rows.iter().find(|r| r.0 == t.id) {
                t.title = (*title).into();
                t.artist = (*artist).into();
                t.album = (*album).into();
            }
        });
        self
    }

    /// Like Spotify: queue items cannot be removed.
    pub fn without_queue_removal(mut self) -> MockBackend {
        self.can_remove = false;
        self
    }

    /// Every track and entry has a (fake, instantly available) cover image.
    pub fn with_covers(mut self) -> MockBackend {
        fn url(a: Art) -> Cover {
            format!("mock:{}:{}:{}", a.c1, a.c2, a.seed).into()
        }
        self.for_each_track(|t| t.cover = Some(url(t.art)));
        for e in self
            .playlists
            .iter_mut()
            .chain(self.albums.iter_mut())
            .chain(self.liked.iter_mut())
        {
            e.cover = Some(url(e.art));
        }
        self
    }

    /// The built-in player cannot play: "Play here" is not offered.
    pub fn with_player_broken(mut self) -> MockBackend {
        self.local_ok = false;
        self
    }

    pub fn set_position(&mut self, ms: u32) {
        self.pos_base_ms = ms;
        self.pos_since = self.now;
    }

    pub fn volume(&self) -> u8 {
        self.volume
    }

    fn bump(&mut self) {
        self.rev += 1;
    }

    fn position(&self) -> u32 {
        let el = if self.playing {
            self.now
                .saturating_duration_since(self.pos_since)
                .as_millis() as u32
        } else {
            0
        };
        let dur = self.current.as_ref().map_or(0, |t| t.duration_ms);
        (self.pos_base_ms + el).min(dur)
    }

    fn freeze_position(&mut self) {
        self.pos_base_ms = self.position();
        self.pos_since = self.now;
    }

    fn start(&mut self, t: Track) {
        if let Some(cur) = self.current.take() {
            self.history.push(cur);
        }
        self.current = Some(t);
        self.pos_base_ms = 0;
        self.pos_since = self.now;
        self.playing = true;
    }

    fn advance_track(&mut self) {
        let next = if !self.user_queue.is_empty() {
            Some(self.user_queue.remove(0))
        } else if !self.upcoming.is_empty() {
            Some(self.upcoming.remove(0))
        } else {
            None
        };
        match next {
            Some(t) => self.start(t),
            None => {
                self.pos_base_ms = 0;
                self.pos_since = self.now;
                self.playing = false;
            }
        }
    }

    pub fn poll_at(&mut self, now: Instant) {
        if self.frozen {
            return;
        }
        self.now = now;
        let dur = self.current.as_ref().map_or(0, |t| t.duration_ms);
        if self.playing && dur > 0 && self.position() >= dur {
            if self.repeat == RepeatMode::One {
                self.pos_base_ms = 0;
                self.pos_since = now;
            } else {
                self.advance_track();
            }
            self.bump();
        }
    }

    /// Test hook: move the clock by `d` while keeping everything else.
    pub fn advance(&mut self, d: Duration) {
        self.frozen = false;
        let t = self.now + d;
        self.poll_at(t);
    }
}

fn track_entry(t: &Track) -> Entry {
    Entry {
        item: ItemRef {
            kind: ItemKind::Track,
            id: t.id.clone(),
        },
        title: t.title.clone(),
        subtitle: format!("{} · {}", t.artist, t.album),
        art: t.art,
        cover: None,
    }
}

impl UiBackend for MockBackend {
    fn poll(&mut self) {
        self.poll_at(Instant::now());
    }

    fn revision(&self) -> u64 {
        self.rev
    }

    fn playback(&self) -> Playback {
        Playback {
            track: self.current.clone(),
            playing: self.playing,
            position_ms: self.position(),
            shuffle: self.shuffle,
            repeat: self.repeat,
            volume: self.volume,
            device: self.devices().into_iter().find(|d| d.is_active),
            context_name: Some(self.context.clone()),
            local_ok: self.local_ok,
        }
    }

    fn queue(&self) -> QueueView {
        QueueView {
            context_name: self.context.clone(),
            user_queue: self.user_queue.clone(),
            upcoming: self.upcoming.clone(),
        }
    }

    fn devices(&self) -> Vec<Device> {
        self.devices
            .iter()
            .map(|d| Device {
                is_active: d.id == self.active_device,
                ..d.clone()
            })
            .collect()
    }

    fn library(&self, tab: LibraryTab) -> Vec<Entry> {
        if self.lib_state != LoadState::Ready {
            return Vec::new();
        }
        match tab {
            LibraryTab::Playlists => self.playlists.clone(),
            LibraryTab::Albums => self.albums.clone(),
            LibraryTab::Liked => self.liked.clone(),
        }
    }

    fn collection(&self, item: &ItemRef) -> Option<Collection> {
        let from = |list: &Vec<Entry>| list.iter().find(|e| e.item == *item).cloned();
        let e = from(&self.playlists)
            .or_else(|| from(&self.albums))
            .or_else(|| from(&self.search_results()))?;
        // A stable, different slice of the catalogue per collection.
        let n = self.all.len();
        let start = item.id.bytes().map(usize::from).sum::<usize>() % n;
        let tracks: Vec<Track> = (0..n.min(9))
            .map(|i| self.all[(start + i) % n].clone())
            .collect();
        let mut c = Collection::ready(item.clone(), e.title, e.subtitle, tracks);
        if self.coll_state != LoadState::Ready {
            c.tracks.clear();
            c.complete = false;
            c.state = self.coll_state.clone();
        }
        Some(c)
    }

    fn cover(&self, url: &str, size: CoverSize) -> Option<CoverImage> {
        let mut it = url.strip_prefix("mock:")?.split(':');
        let art = Art::new(
            it.next()?.parse().ok()?,
            it.next()?.parse().ok()?,
            it.next()?.parse().ok()?,
        );
        let key: (Cover, CoverSize) = (url.into(), size);
        let mut cache = self.covers.borrow_mut();
        let img = cache.entry(key).or_insert_with(|| {
            let px = size.px() as usize;
            let rgba = art::scene(art, px);
            let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(px as u32, px as u32);
            buf.make_mut_bytes().copy_from_slice(&rgba);
            CoverImage { buf }
        });
        Some(img.clone())
    }

    fn library_state(&self, _tab: LibraryTab) -> LoadState {
        self.lib_state.clone()
    }

    fn search_state(&self) -> LoadState {
        self.search_state.clone()
    }

    fn notice(&self) -> Option<Notice> {
        self.notice.clone()
    }

    fn devices_supported(&self) -> bool {
        !self.no_devices
    }

    fn can_remove_from_queue(&self) -> bool {
        self.can_remove
    }

    fn recent_searches(&self) -> Vec<String> {
        self.recents.iter().cloned().collect()
    }

    fn search_results(&self) -> Vec<Entry> {
        self.results.clone()
    }

    fn play_pause(&mut self) {
        self.log.push("play_pause".into());
        self.freeze_position();
        self.playing = !self.playing;
        self.pos_since = self.now;
        self.bump();
    }

    fn next(&mut self) {
        self.log.push("next".into());
        self.advance_track();
        self.bump();
    }

    fn previous(&mut self) {
        self.log.push("previous".into());
        if self.position() > 3000 || self.history.is_empty() {
            self.pos_base_ms = 0;
            self.pos_since = self.now;
        } else if let Some(prev) = self.history.pop() {
            if let Some(cur) = self.current.take() {
                self.upcoming.insert(0, cur);
            }
            self.current = Some(prev);
            self.pos_base_ms = 0;
            self.pos_since = self.now;
        }
        self.bump();
    }

    fn seek(&mut self, position_ms: u32) {
        self.log.push(format!("seek {position_ms}"));
        let dur = self.current.as_ref().map_or(0, |t| t.duration_ms);
        self.pos_base_ms = position_ms.min(dur);
        self.pos_since = self.now;
        self.bump();
    }

    fn set_volume(&mut self, percent: u8) {
        self.log.push(format!("volume {percent}"));
        self.volume = percent.min(100);
        self.bump();
    }

    fn set_shuffle(&mut self, on: bool) {
        self.log.push(format!("shuffle {on}"));
        self.shuffle = on;
        self.bump();
    }

    fn set_repeat(&mut self, mode: RepeatMode) {
        self.log.push(format!("repeat {mode:?}"));
        self.repeat = mode;
        self.bump();
    }

    fn play_item(&mut self, item: &ItemRef) {
        self.log
            .push(format!("play_item {:?} {}", item.kind, item.id));
        if item.kind == ItemKind::Track {
            if let Some(t) = self.all.iter().find(|t| t.id == item.id).cloned() {
                self.start(t);
            }
        } else if let Some(c) = self.collection(item) {
            self.context = c.title.clone();
            let mut it = c.tracks.into_iter();
            if let Some(first) = it.next() {
                self.start(first);
            }
            self.upcoming = it.collect();
        }
        self.bump();
    }

    fn play_track_in(&mut self, collection: &ItemRef, index: usize) {
        self.log
            .push(format!("play_track_in {} {index}", collection.id));
        if let Some(c) = self.collection(collection) {
            self.context = c.title.clone();
            if let Some(t) = c.tracks.get(index).cloned() {
                self.upcoming = c.tracks[index + 1..].to_vec();
                self.start(t);
            }
        }
        self.bump();
    }

    fn play_queue_item(&mut self, index: usize) {
        self.log.push(format!("play_queue_item {index}"));
        let un = self.user_queue.len();
        let t = if index < un {
            self.user_queue.drain(..=index).next_back()
        } else if index - un < self.upcoming.len() {
            // skip the user queue entries and the tracks before it
            self.user_queue.clear();
            self.upcoming.drain(..=(index - un)).next_back()
        } else {
            None
        };
        if let Some(t) = t {
            self.start(t);
        }
        self.bump();
    }

    fn remove_queue_item(&mut self, index: usize) {
        self.log.push(format!("remove_queue_item {index}"));
        let un = self.user_queue.len();
        if index < un {
            self.user_queue.remove(index);
        } else if index - un < self.upcoming.len() {
            self.upcoming.remove(index - un);
        }
        self.bump();
    }

    fn transfer_to(&mut self, device_id: &str) {
        self.log.push(format!("transfer_to {device_id}"));
        if self.devices.iter().any(|d| d.id == device_id) {
            self.active_device = device_id.to_string();
            self.bump();
        }
    }

    fn search(&mut self, query: &str) {
        self.log.push(format!("search {query}"));
        let q = query.trim().to_lowercase();
        self.results.clear();
        if !q.is_empty() {
            let mut hits: Vec<Entry> = Vec::new();
            let push_matching = |list: &[Entry], hits: &mut Vec<Entry>| {
                for e in list {
                    if e.title.to_lowercase().contains(&q) && !hits.iter().any(|h| h.item == e.item)
                    {
                        hits.push(e.clone());
                    }
                }
            };
            push_matching(&self.playlists, &mut hits);
            push_matching(&self.albums, &mut hits);
            // artists
            let mut artists: Vec<&str> = self.all.iter().map(|t| t.artist.as_str()).collect();
            artists.sort_unstable();
            artists.dedup();
            for a in artists {
                if a.to_lowercase().contains(&q) {
                    let art = self
                        .all
                        .iter()
                        .find(|t| t.artist == a)
                        .map_or(OCEAN, |t| t.art);
                    hits.push(entry(
                        ItemKind::Artist,
                        &format!("ar-{a}"),
                        a,
                        "Artist",
                        art,
                    ));
                }
            }
            for t in &self.all {
                if t.title.to_lowercase().contains(&q) || t.artist.to_lowercase().contains(&q) {
                    hits.push(track_entry(t));
                }
            }
            hits.truncate(10);
            self.results = hits;
        }
        self.bump();
    }

    fn commit_search(&mut self, query: &str) {
        self.log.push(format!("commit_search {query}"));
        let q = query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.recents.retain(|r| *r != q);
        self.recents.push_front(q);
        self.recents.truncate(10);
        self.bump();
    }

    fn remove_recent(&mut self, index: usize) {
        self.log.push(format!("remove_recent {index}"));
        if index < self.recents.len() {
            self.recents.remove(index);
            self.bump();
        }
    }

    fn clear_recent(&mut self) {
        self.log.push("clear_recent".into());
        self.recents.clear();
        self.bump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_matches_design_data() {
        let m = MockBackend::design_fixture();
        let p = m.playback();
        assert_eq!(p.track.unwrap().title, "Neon Causeway");
        assert_eq!(p.position_ms, 98_000);
        let q = m.queue();
        assert_eq!(q.user_queue[0].title, "Ocean Lights");
        assert_eq!(q.upcoming.len(), 6);
        assert_eq!(q.upcoming[4].title, "Ocean Drive 1986");
        assert_eq!(m.library(LibraryTab::Playlists).len(), 5);
        assert_eq!(m.devices().len(), 4);
    }

    #[test]
    fn search_finds_playlist_and_artist_first() {
        let mut m = MockBackend::design_fixture();
        m.search("night dr");
        let r = m.search_results();
        assert_eq!(r[0].title, "Night Drive");
        assert_eq!(r[0].item.kind, ItemKind::Playlist);
        assert_eq!(r[1].title, "Night Driver");
        assert!(r[1].round());
    }

    #[test]
    fn queue_actions() {
        let mut m = MockBackend::design_fixture();
        m.play_queue_item(5); // "Ocean Drive 1986" is entry 5 of the flat queue
        assert_eq!(m.playback().track.unwrap().title, "Ocean Drive 1986");
        assert_eq!(
            m.queue().user_queue.len(),
            0,
            "skipping past the user queue drops it"
        );
        let mut m = MockBackend::design_fixture();
        m.remove_queue_item(0);
        assert!(m.queue().user_queue.is_empty());
    }

    #[test]
    fn clock_advances_and_tracks_end() {
        let mut m = MockBackend::demo();
        m.advance(Duration::from_secs(10));
        assert!(m.playback().position_ms >= 98_000 + 9_000);
        let rev = m.revision();
        m.advance(Duration::from_secs(400));
        assert!(m.revision() > rev);
        assert_ne!(m.playback().track.unwrap().title, "Neon Causeway");
    }

    #[test]
    fn recents_are_deduped_and_capped() {
        let mut m = MockBackend::design_fixture();
        m.commit_search("miami signal");
        assert_eq!(m.recent_searches()[0], "miami signal");
        assert_eq!(m.recent_searches().len(), 4);
        for i in 0..20 {
            m.commit_search(&format!("q{i}"));
        }
        assert_eq!(m.recent_searches().len(), 10);
    }
}
