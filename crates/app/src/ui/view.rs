//! Turns the controller state into a plain [`View`]: exactly what the .slint file shows, as data.
//! Pure functions, unit-testable without a window. `host.rs` copies the changed parts of a `View`
//! into the Slint properties.

use super::controller::{Screen, Ui};
use super::covers::{CoverImage, CoverSize};
use super::input::InputMode;
use super::model::*;
use super::nav::{FocusId, Tab};
use super::osk;

/// Space above the first and below the last row of a scrolling list so focus rings are not clipped.
pub const PAD: f32 = 10.0;
const HINT_TOP: f32 = 880.0;
const MINI_TOP: f32 = 777.0;
/// The banner (login, network and player problems) sits just above the hint bar.
pub const BANNER_TOP: f32 = 800.0;
/// Space the banner reserves: lists end above it.
const BANNER_LIST_BOTTOM: f32 = 790.0;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct RowV {
    pub id: i32,
    pub y: f32,
    pub h: f32,
    /// Screen specific: queue 0 header / 1 track; devices 1 device / 2 about.
    pub kind: i32,
    pub num: String,
    pub title: String,
    pub sub: String,
    pub extra: String,
    pub c1: u32,
    pub c2: u32,
    pub circle: bool,
    pub icon: i32,
    pub active: bool,
    /// Where the cover comes from, and the cover itself once it is in memory (only asked for rows
    /// that are on screen or just off it).
    pub cover_url: Option<Cover>,
    pub cover: Option<CoverImage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HintV {
    pub glyph: String,
    pub round: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyV {
    pub id: i32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub label: String,
    pub kind: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiniV {
    pub title: String,
    pub device: String,
    pub c1: u32,
    pub c2: u32,
    pub cover: Option<CoverImage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BannerV {
    pub title: String,
    pub detail: String,
    /// Pink (something is wrong) or cyan (for your information).
    pub problem: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToastV {
    pub text: String,
    pub value: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub screen: i32,
    pub tab: i32,
    pub tab_count: i32,
    pub devices_simple: bool,
    pub focus: i32,
    pub hints: Vec<HintV>,
    pub hint_gap: f32,
    pub mini: Option<MiniV>,
    pub banner: Option<BannerV>,
    pub toast: Option<ToastV>,
    // Now Playing
    pub title: String,
    pub artist: String,
    pub art: Art,
    /// The real 340 px cover, once downloaded.
    pub art_cover: Option<CoverImage>,
    pub progress: f32,
    pub pos_text: String,
    pub dur_text: String,
    pub playing: bool,
    pub shuffle: bool,
    pub volume: u8,
    pub repeat: i32,
    pub device_name: String,
    pub has_next: bool,
    pub next_title: String,
    pub next_sub: String,
    pub next_art: Art,
    pub next_cover: Option<CoverImage>,
    // lists
    pub head_title: String,
    pub head_sub: String,
    pub head_sub_b: String,
    pub rows: Vec<RowV>,
    pub recents: Vec<RowV>,
    pub chips: Vec<RowV>,
    pub empty_text: String,
    pub list_y: f32,
    pub list_h: f32,
    pub scroll: f32,
    pub content_h: f32,
    // search
    pub query: String,
    pub results_mode: bool,
    pub keys: Vec<KeyV>,
    pub osk_y: f32,
    // devices
    pub dev_name: String,
    pub dev_sub: String,
    pub dev_icon: i32,
    pub dev_remote: bool,
}

/// The focusable thing at a vertical span of a scrolling list (content coordinates).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRect {
    pub id: FocusId,
    pub y: f32,
    pub h: f32,
    /// Extra height above that should come into view with it (a section label).
    pub lead: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Geometry {
    pub list_y: f32,
    pub list_h: f32,
    pub content_h: f32,
    pub rects: Vec<ItemRect>,
    pub rows: Vec<RowV>,
    pub recents: Vec<RowV>,
}

const IDLE_ART: Art = Art::new(0x2A1036, 0x1E1A33, 0);

fn row_from_entry(i: usize, y: f32, e: &Entry) -> RowV {
    RowV {
        id: FocusId::Row(i as u16).code(),
        y,
        h: 96.0,
        kind: 1,
        title: e.title.clone(),
        sub: e.subtitle.clone(),
        c1: e.art.c1,
        c2: e.art.c2,
        circle: e.round(),
        cover_url: e.cover.clone(),
        ..RowV::default()
    }
}

fn track_row(i: usize, y: f32, t: &Track) -> RowV {
    RowV {
        id: FocusId::Row(i as u16).code(),
        y,
        h: 76.0,
        kind: 1,
        num: (i + 1).to_string(),
        title: t.title.clone(),
        sub: t.artist.clone(),
        extra: "Play now".into(),
        c1: t.art.c1,
        c2: t.art.c2,
        cover_url: t.cover.clone(),
        ..RowV::default()
    }
}

impl Ui {
    fn search_bottom(&self) -> f32 {
        self.list_bottom() - if self.keyboard_open { 264.0 } else { 0.0 }
    }

    fn list_bottom(&self) -> f32 {
        if self.banner_visible() {
            BANNER_LIST_BOTTOM
        } else if self.mini_visible() {
            MINI_TOP
        } else {
            HINT_TOP
        }
    }

    /// Geometry of the scrolling list of the current screen: row positions, the viewport, and the
    /// rectangles focus movement scrolls to.
    pub(super) fn list_geometry(&self) -> Geometry {
        let mut g = Geometry::default();
        let mut y = PAD;
        match self.screen() {
            Screen::Queue => {
                g.list_y = 116.0 - PAD;
                g.list_h = self.list_bottom() - g.list_y;
                let un = self.queue.user_queue.len();
                let header = |y: f32, text: String| RowV {
                    id: -1,
                    y,
                    h: 26.0,
                    kind: 0,
                    title: text,
                    ..RowV::default()
                };
                if un > 0 {
                    g.rows.push(header(y, "NEXT IN QUEUE".into()));
                    y += 26.0 + 13.0;
                    for (i, t) in self.queue.user_queue.iter().enumerate() {
                        let mut r = track_row(i, y, t);
                        r.sub = format!("{} \u{b7} added by you", t.artist);
                        g.rows.push(r);
                        g.rects.push(ItemRect {
                            id: FocusId::Row(i as u16),
                            y,
                            h: 76.0,
                            lead: if i == 0 { 39.0 } else { 0.0 },
                        });
                        y += 80.0;
                    }
                    if !self.queue.upcoming.is_empty() {
                        y += 15.0; // section gap
                    }
                }
                if !self.queue.upcoming.is_empty() {
                    g.rows.push(header(
                        y,
                        format!("NEXT FROM {}", self.queue.context_name.to_uppercase()),
                    ));
                    y += 26.0 + 13.0;
                    for (j, t) in self.queue.upcoming.iter().enumerate() {
                        let i = un + j;
                        g.rows.push(track_row(i, y, t));
                        g.rects.push(ItemRect {
                            id: FocusId::Row(i as u16),
                            y,
                            h: 76.0,
                            lead: if j == 0 { 39.0 } else { 0.0 },
                        });
                        y += 80.0;
                    }
                }
                g.content_h = y - 4.0 + PAD;
            }
            Screen::Detail => {
                g.list_y = 116.0 - PAD;
                g.list_h = self.list_bottom() - g.list_y;
                if let Some(c) = &self.coll {
                    for (i, t) in c.tracks.iter().enumerate() {
                        let mut r = track_row(i, y, t);
                        r.extra = "Play".into();
                        g.rows.push(r);
                        g.rects.push(ItemRect {
                            id: FocusId::Row(i as u16),
                            y,
                            h: 76.0,
                            lead: 0.0,
                        });
                        y += 80.0;
                    }
                    if c.loading_more() {
                        g.rows.push(RowV {
                            id: -1,
                            y: y + 4.0,
                            h: 26.0,
                            kind: 0,
                            title: "LOADING MORE ...".into(),
                            ..RowV::default()
                        });
                        y += 40.0;
                    }
                }
                g.content_h = y - 4.0 + PAD;
            }
            Screen::Library => {
                g.list_y = 176.0 - PAD;
                g.list_h = self.list_bottom() - g.list_y;
                for (i, e) in self.lib.iter().enumerate() {
                    g.rows.push(row_from_entry(i, y, e));
                    g.rects.push(ItemRect {
                        id: FocusId::Row(i as u16),
                        y,
                        h: 96.0,
                        lead: 0.0,
                    });
                    y += 104.0;
                }
                g.content_h = y - 8.0 + PAD;
            }
            Screen::Devices => {
                g.list_y = 455.0 - PAD;
                g.list_h = self.list_bottom() - g.list_y;
                for (i, d) in self.other_devices().into_iter().enumerate() {
                    g.rows.push(RowV {
                        id: FocusId::Row(i as u16).code(),
                        y,
                        h: 96.0,
                        kind: 1,
                        title: d.name.clone(),
                        sub: d.sub().to_string(),
                        icon: d.kind.icon(),
                        active: d.is_this,
                        ..RowV::default()
                    });
                    g.rects.push(ItemRect {
                        id: FocusId::Row(i as u16),
                        y,
                        h: 96.0,
                        lead: 0.0,
                    });
                    y += 104.0;
                }
                if self.backend.page_view_supported() {
                    g.rows.push(RowV {
                        id: FocusId::OpenPage.code(),
                        y,
                        h: 64.0,
                        kind: 2,
                        title: "Open Spotify's page".into(),
                        ..RowV::default()
                    });
                    g.rects.push(ItemRect {
                        id: FocusId::OpenPage,
                        y,
                        h: 64.0,
                        lead: 0.0,
                    });
                    y += 72.0;
                }
                g.rows.push(RowV {
                    id: FocusId::About.code(),
                    y,
                    h: 64.0,
                    kind: 2,
                    title: "About ViceTunes".into(),
                    ..RowV::default()
                });
                g.rects.push(ItemRect {
                    id: FocusId::About,
                    y,
                    h: 64.0,
                    lead: 0.0,
                });
                g.content_h = y + 64.0 + PAD;
            }
            Screen::Search => {
                if self.results_mode() {
                    g.list_y = 152.0 - PAD;
                    g.list_h = self.search_bottom() - g.list_y;
                    for (i, e) in self.results.iter().enumerate() {
                        g.rows.push(row_from_entry(i, y, e));
                        g.rects.push(ItemRect {
                            id: FocusId::Row(i as u16),
                            y,
                            h: 96.0,
                            lead: 0.0,
                        });
                        y += 104.0;
                    }
                    g.content_h = y - 8.0 + PAD;
                } else {
                    g.list_y = 168.0 - PAD;
                    g.list_h = self.search_bottom() - g.list_y;
                    for (i, q) in self.recents.iter().enumerate() {
                        g.recents.push(RowV {
                            id: FocusId::Row(i as u16).code(),
                            y,
                            h: 72.0,
                            title: q.clone(),
                            ..RowV::default()
                        });
                        for id in [FocusId::Row(i as u16), FocusId::Action(i as u16)] {
                            g.rects.push(ItemRect {
                                id,
                                y,
                                h: 72.0,
                                lead: 0.0,
                            });
                        }
                        y += 76.0;
                    }
                    g.content_h = y - 4.0 + PAD;
                }
            }
            Screen::Playing | Screen::About => {}
        }
        g
    }

    fn hints(&self) -> (Vec<HintV>, f32) {
        let pad = self.mode == InputMode::Pad;
        let h = |p: &str, k: &str, text: &str| -> HintV {
            let glyph = if pad { p } else { k };
            HintV {
                glyph: glyph.to_string(),
                round: glyph.chars().count() == 1 || (pad && glyph == "LT"),
                text: text.to_string(),
            }
        };
        let focus = self.focus;
        let tabs = h("LB RB", "Tab", "Tabs");
        let back = h("B", "Esc", "Back");
        let mut gap = 22.0;
        let list = match self.screen() {
            Screen::Playing if focus == FocusId::Volume => {
                vec![h("Left / Right", "Left / Right", "Volume"), tabs]
            }
            Screen::Playing => {
                let a = match focus {
                    FocusId::Play => {
                        if self.pb.playing {
                            "Pause"
                        } else {
                            "Play"
                        }
                    }
                    FocusId::Shuffle => "Shuffle",
                    FocusId::Repeat => "Repeat",
                    FocusId::Prev => "Previous",
                    FocusId::Next => "Next",
                    FocusId::UpNext => "Queue",
                    FocusId::DeviceChip => "Devices",
                    _ => "Open",
                };
                vec![h("A", "Enter", a), h("View", "Q", "Queue"), tabs]
            }
            Screen::Queue => {
                gap = 20.0;
                if matches!(focus, FocusId::Row(_)) && self.backend.can_remove_from_queue() {
                    vec![h("A", "Enter", "Play now"), h("X", "Del", "Remove"), back]
                } else if matches!(focus, FocusId::Row(_)) {
                    vec![h("A", "Enter", "Play now"), back, tabs]
                } else {
                    vec![h("A", "Enter", "Open"), back, tabs]
                }
            }
            Screen::Detail => {
                if matches!(focus, FocusId::Row(_)) {
                    vec![h("A", "Enter", "Play"), back, tabs]
                } else {
                    vec![h("A", "Enter", "Open"), back, tabs]
                }
            }
            Screen::Search => {
                if focus.is_key() {
                    vec![h("A", "Enter", "Type"), h("X", "Del", "Delete"), back]
                } else if focus == FocusId::SearchBox {
                    vec![h("A", "Enter", "Open"), h("Y", "/", "Search"), tabs]
                } else if self.results_mode() {
                    vec![
                        h("A", "Enter", "Open"),
                        h("X", "P", "Play"),
                        h("Y", "/", "Keyboard"),
                    ]
                } else {
                    vec![
                        h("A", "Enter", "Search"),
                        h("X", "Del", "Remove"),
                        h("Y", "/", "Keyboard"),
                    ]
                }
            }
            Screen::Library => {
                if matches!(focus, FocusId::Row(_)) {
                    vec![h("A", "Enter", "Open"), h("X", "P", "Play"), back]
                } else {
                    vec![h("A", "Enter", "Select"), back, tabs]
                }
            }
            Screen::Devices => vec![
                h(
                    "A",
                    "Enter",
                    if self.backend.devices_supported() {
                        "Switch"
                    } else {
                        "Select"
                    },
                ),
                back,
            ],
            Screen::About => vec![back, tabs],
        };
        let list = list
            .into_iter()
            .filter(|hint| pad || !matches!(hint.glyph.as_str(), "Q" | "P" | "/"))
            .collect();
        (list, gap)
    }

    /// What a list screen says when it has no rows: still loading, failed, or really empty.
    fn empty_text(&self, screen: Screen) -> String {
        let state_text = |state: &LoadState, nothing: &str| -> String {
            match state {
                LoadState::Idle | LoadState::Loading => "Loading ...".to_string(),
                LoadState::Failed(why) => why.clone(),
                LoadState::Ready => nothing.to_string(),
            }
        };
        match screen {
            Screen::Queue => "Nothing queued. Start a playlist from Library.".into(),
            Screen::Detail => match &self.coll {
                Some(c) => state_text(&c.state, "This is empty."),
                None => "This is empty.".into(),
            },
            Screen::Library => state_text(
                &self.lib_state,
                match self.lib_filter {
                    LibraryTab::Playlists => "No playlists yet.",
                    LibraryTab::Albums => "No saved albums yet.",
                    LibraryTab::Liked => "No liked songs yet.",
                },
            ),
            Screen::Search => match &self.search_state {
                LoadState::Idle | LoadState::Loading => "Searching ...".into(),
                other => state_text(other, "No results. Try another search."),
            },
            Screen::Devices => "No other devices found.".into(),
            _ => String::new(),
        }
    }

    /// Fill in the covers of the rows that are on screen or just off it (and only those: asking for
    /// a cover starts a download, so a list of 400 rows must not ask for 400).
    fn with_covers(&self, mut rows: Vec<RowV>, list_h: f32) -> Vec<RowV> {
        let top = self.scroll() - 2.0 * 104.0;
        let bottom = self.scroll() + list_h + 2.0 * 104.0;
        for r in rows.iter_mut() {
            if r.y + r.h < top || r.y > bottom {
                continue;
            }
            if let Some(u) = &r.cover_url {
                r.cover = self.backend.cover(u, CoverSize::Small);
            }
        }
        rows
    }

    pub fn view(&self) -> View {
        let geo = self.list_geometry();
        let pb = &self.pb;
        let (hints, hint_gap) = self.hints();
        let screen = self.screen();
        let track = pb.track.as_ref();
        let dur = track.map_or(0, |t| t.duration_ms);
        let device = pb.device.as_ref();
        let next = self.queue.next();

        let (head_title, head_sub, head_sub_b) = match screen {
            Screen::Queue => (
                "Queue".to_string(),
                "Playing from".to_string(),
                self.queue.context_name.clone(),
            ),
            Screen::Detail => {
                let c = self.coll.as_ref();
                (
                    c.map_or(String::new(), |c| c.title.clone()),
                    c.map_or(String::new(), |c| c.subtitle.clone()),
                    String::new(),
                )
            }
            _ => Default::default(),
        };
        let empty_text = self.empty_text(screen);

        let mini = if self.mini_visible() {
            let t = track;
            let cover = t
                .and_then(|t| t.cover.as_ref())
                .and_then(|u| self.backend.cover(u, CoverSize::Small));
            Some(MiniV {
                title: t.map_or("Nothing playing".into(), |t| t.title.clone()),
                device: format!(
                    "Playing on {}",
                    device.map_or("another device", |d| d.name.as_str())
                ),
                c1: t.map_or(IDLE_ART.c1, |t| t.art.c1),
                c2: t.map_or(IDLE_ART.c2, |t| t.art.c2),
                cover,
            })
        } else {
            None
        };

        let chips: Vec<RowV> = if screen == Screen::Library {
            LibraryTab::ALL
                .iter()
                .enumerate()
                .map(|(i, t)| RowV {
                    id: FocusId::Filter(i as u8).code(),
                    title: t.label().into(),
                    active: *t == self.lib_filter,
                    ..RowV::default()
                })
                .collect()
        } else {
            Vec::new()
        };

        let keys: Vec<KeyV> = if screen == Screen::Search && self.keyboard_open {
            osk::layout(self.osk_numbers)
                .into_iter()
                .flatten()
                .map(|k| KeyV {
                    id: k.id().code(),
                    x: k.x,
                    y: k.row as f32 * (osk::KEY_H + osk::ROW_GAP),
                    w: k.w,
                    kind: k.style(),
                    label: if k.action == osk::KeyAction::Backspace {
                        String::new()
                    } else {
                        k.label
                    },
                })
                .collect()
        } else {
            Vec::new()
        };

        let rows = self.with_covers(geo.rows, geo.list_h);
        let art_cover = if screen == Screen::Playing {
            track
                .and_then(|t| t.cover.as_ref())
                .and_then(|u| self.backend.cover(u, CoverSize::Large))
        } else {
            None
        };
        let next_cover = if screen == Screen::Playing {
            next.and_then(|t| t.cover.as_ref())
                .and_then(|u| self.backend.cover(u, CoverSize::Small))
        } else {
            None
        };
        let banner = self.notice.as_ref().map(|n| BannerV {
            title: n.title.clone(),
            detail: n.detail.clone(),
            problem: n.severity == Severity::Problem,
        });
        let this_dev = device;
        View {
            screen: screen.slint_id(),
            tab: self.tab.index() as i32,
            tab_count: self.tab_count() as i32,
            devices_simple: !self.backend.devices_supported(),
            focus: self.focus.code(),
            hints,
            hint_gap,
            mini,
            banner,
            toast: self.toast.as_ref().map(|t| ToastV {
                text: t.text.clone(),
                value: t.value,
            }),
            title: track.map_or("Nothing playing".into(), |t| t.title.clone()),
            artist: track.map_or("Pick something in Library".into(), |t| t.artist.clone()),
            art: track.map_or(IDLE_ART, |t| t.art),
            art_cover,
            progress: if dur > 0 {
                (pb.position_ms as f32 / dur as f32).clamp(0.0, 1.0)
            } else {
                0.0
            },
            pos_text: fmt_time(pb.position_ms),
            dur_text: fmt_time(dur),
            playing: pb.playing,
            shuffle: pb.shuffle,
            volume: pb.volume,
            repeat: pb.repeat as i32,
            device_name: match device {
                Some(d) if !d.is_this => d.name.clone(),
                _ => "This phone".into(),
            },
            has_next: next.is_some() && !self.banner_visible() && !self.mini_visible(),
            next_title: next.map_or(String::new(), |t| {
                format!("{} \u{b7} {}", t.title, t.artist)
            }),
            next_sub: next.map_or(String::new(), |t| t.artist.clone()),
            next_art: next.map_or(IDLE_ART, |t| t.art),
            next_cover,
            head_title,
            head_sub,
            head_sub_b,
            rows,
            recents: geo.recents,
            chips,
            empty_text,
            list_y: geo.list_y,
            list_h: geo.list_h,
            scroll: self.scroll(),
            content_h: geo.content_h,
            query: self.query.clone(),
            results_mode: self.results_mode(),
            keys,
            osk_y: self.search_bottom(),
            dev_name: this_dev.map_or("ViceTunes (GTA VI)".into(), |d| d.name.clone()),
            dev_sub: match (this_dev, track) {
                (_, Some(t)) => format!("{} \u{b7} {}", t.title, t.artist),
                (Some(d), None) => d.sub().to_string(),
                _ => String::new(),
            },
            dev_icon: this_dev.map_or(1, |d| d.kind.icon()),
            dev_remote: pb.can_play_here(),
        }
    }
}

/// True if this tab is the one shown highlighted for a screen (Queue and Detail belong to a tab).
pub fn tab_of(screen: Screen, fallback: Tab) -> Tab {
    match screen {
        Screen::Playing | Screen::Queue => Tab::Playing,
        Screen::Search => Tab::Search,
        Screen::Library => Tab::Library,
        Screen::Devices | Screen::About => Tab::Devices,
        Screen::Detail => fallback,
    }
}
