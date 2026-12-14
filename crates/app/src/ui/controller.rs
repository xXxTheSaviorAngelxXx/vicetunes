//! The UI state machine: tabs with their own screen stacks, one focus, the search box and the
//! actions sent to the [`UiBackend`]. It knows nothing about Slint or the shared memory; `view.rs`
//! turns its state into a [`View`](super::view::View) and `host.rs` draws that.

use super::backend::UiBackend;
use super::input::{Cmd, InputMode};
use super::model::*;
use super::nav::{Dir, FocusId, Grid, Tab};
use super::osk::{self, KeyAction, OskEffect};
use std::collections::HashMap;

/// Seek step of LT / RT.
pub const SEEK_STEP_MS: u32 = 10_000;
const TOAST_MS: u64 = 1500;
/// Wait this long after the last typed letter before searching.
const SEARCH_DEBOUNCE_MS: u64 = 250;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Screen {
    Playing,
    Queue,
    Search,
    Library,
    /// An opened playlist, album or artist (under Library or Search).
    Detail,
    Devices,
    About,
}

impl Screen {
    /// Number the .slint `S.screen` property uses.
    pub fn slint_id(self) -> i32 {
        match self {
            Screen::Playing => 0,
            Screen::Queue => 1,
            Screen::Search => 2,
            Screen::Library => 3,
            Screen::Detail => 4,
            Screen::Devices => 5,
            Screen::About => 6,
        }
    }
    pub fn root_of(tab: Tab) -> Screen {
        match tab {
            Tab::Playing => Screen::Playing,
            Tab::Search => Screen::Search,
            Tab::Library => Screen::Library,
            Tab::Devices => Screen::Devices,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub text: String,
    /// Some for the volume pill (0 to 1).
    pub value: Option<f32>,
    pub until_ms: u64,
}

pub struct Ui {
    pub(super) backend: Box<dyn UiBackend>,
    // snapshots of the backend
    pub(super) pb: Playback,
    pub(super) queue: QueueView,
    pub(super) devices: Vec<Device>,
    pub(super) lib: Vec<Entry>,
    pub(super) recents: Vec<String>,
    pub(super) results: Vec<Entry>,
    pub(super) coll: Option<Collection>,
    pub(super) notice: Option<Notice>,
    pub(super) lib_state: LoadState,
    pub(super) search_state: LoadState,
    rev: u64,
    cover_rev: u64,
    last_pos_refresh_ms: u64,
    // navigation
    pub(super) tab: Tab,
    stacks: [Vec<Screen>; 4],
    pub(super) focus: FocusId,
    desired_cx: f32,
    mem: HashMap<(Tab, Screen), FocusId>,
    pub(super) scrolls: HashMap<(Tab, Screen), f32>,
    pub(super) lib_filter: LibraryTab,
    pub(super) query: String,
    pub(super) keyboard_open: bool,
    pub(super) osk_numbers: bool,
    pub(super) mode: InputMode,
    pub(super) toast: Option<Toast>,
    search_due_ms: Option<u64>,
    now_ms: u64,
}

impl Ui {
    pub fn new(backend: Box<dyn UiBackend>) -> Ui {
        let mut ui = Ui {
            pb: Playback::idle(),
            queue: QueueView::default(),
            devices: Vec::new(),
            lib: Vec::new(),
            recents: Vec::new(),
            results: Vec::new(),
            coll: None,
            notice: None,
            lib_state: LoadState::Ready,
            search_state: LoadState::Ready,
            rev: 0,
            cover_rev: 0,
            last_pos_refresh_ms: 0,
            tab: Tab::Playing,
            stacks: [
                vec![Screen::Playing],
                vec![Screen::Search],
                vec![Screen::Library],
                vec![Screen::Devices],
            ],
            focus: FocusId::Play,
            desired_cx: 256.0,
            mem: HashMap::new(),
            scrolls: HashMap::new(),
            lib_filter: LibraryTab::Playlists,
            query: String::new(),
            keyboard_open: false,
            osk_numbers: false,
            mode: InputMode::Keys,
            toast: None,
            search_due_ms: None,
            now_ms: 0,
            backend,
        };
        ui.refresh_all();
        ui.focus = ui.default_focus();
        ui
    }

    // ---- state queries -----------------------------------------------------------------------
    pub fn screen(&self) -> Screen {
        *self.stack().last().expect("stack is never empty")
    }
    fn stack(&self) -> &Vec<Screen> {
        &self.stacks[self.tab.index()]
    }
    pub fn tab(&self) -> Tab {
        self.tab
    }
    pub fn focus(&self) -> FocusId {
        self.focus
    }
    pub fn mode(&self) -> InputMode {
        self.mode
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn results_mode(&self) -> bool {
        !self.query.is_empty()
    }
    pub fn playback(&self) -> &Playback {
        &self.pb
    }
    pub fn lib_filter(&self) -> LibraryTab {
        self.lib_filter
    }
    pub fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }
    pub fn scroll(&self) -> f32 {
        self.scrolls
            .get(&(self.tab, self.screen()))
            .copied()
            .unwrap_or(0.0)
    }

    /// Nothing to go back to: the phone's back inputs may also close the phone in game. Drives
    /// `APP_AT_TOP_LEVEL` (protocol 4.2). On Search the keyboard counts as a level of its own while
    /// it has focus or a query is typed, so Backspace edits the text instead of closing the phone.
    /// The fallback page view of the backend, if it has one.
    pub fn page_view(&mut self) -> Option<&mut dyn super::backend::PageView> {
        self.backend.page_view()
    }

    pub fn at_top_level(&self) -> bool {
        if self.stack().len() > 1 {
            return false;
        }
        if self.screen() == Screen::Search {
            return self.query.is_empty() && !self.keyboard_open;
        }
        true
    }

    /// Mini-player ("Playing on [device]" + Play here) shows on these screens while another device
    /// has playback.
    pub fn mini_visible(&self) -> bool {
        self.pb.can_play_here()
            && !self.banner_visible()
            && matches!(
                self.screen(),
                Screen::Playing | Screen::Queue | Screen::Library | Screen::Detail
            )
    }

    /// A notice (login, network, player problem, failed action) takes the strip above the hint bar.
    /// It is only drawn: it has no focus cell and no click target, so it never gets in the way.
    pub fn banner_visible(&self) -> bool {
        self.notice.is_some()
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    fn typing_ctx(&self) -> bool {
        self.screen() == Screen::Search && (!self.query.is_empty() || self.focus.is_key())
    }

    // ---- data --------------------------------------------------------------------------------
    pub(super) fn refresh_all(&mut self) {
        self.rev = self.backend.revision();
        self.pb = self.backend.playback();
        self.queue = self.backend.queue();
        self.devices = self.backend.devices();
        self.lib = self.backend.library(self.lib_filter);
        self.recents = self.backend.recent_searches();
        self.results = self.backend.search_results();
        self.notice = self.backend.notice();
        self.lib_state = self.backend.library_state(self.lib_filter);
        self.search_state = self.backend.search_state();
        self.cover_rev = self.backend.cover_revision();
        if let Some(c) = &self.coll {
            self.coll = self.backend.collection(&c.item).or(self.coll.take());
        }
        self.revalidate_focus();
    }

    /// Housekeeping call, a few times a second: backend events, the 1 s progress tick, the toast
    /// timeout and the search debounce. Returns true if something visible may have changed.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        self.now_ms = now_ms;
        let before_toast = self.toast.is_some();
        self.backend.poll();
        let mut changed = false;
        if self.backend.revision() != self.rev {
            self.refresh_all();
            self.last_pos_refresh_ms = now_ms;
            changed = true;
        } else if self.backend.cover_revision() != self.cover_rev {
            // A cover arrived: only the pictures change, nothing needs reloading.
            self.cover_rev = self.backend.cover_revision();
            changed = true;
        } else if self.pb.playing && now_ms >= self.last_pos_refresh_ms + 1000 {
            self.last_pos_refresh_ms = now_ms;
            self.pb = self.backend.playback();
            changed = true;
        }
        if let Some(t) = &self.toast {
            if now_ms >= t.until_ms {
                self.toast = None;
            }
        }
        if let Some(due) = self.search_due_ms {
            if now_ms >= due {
                self.search_due_ms = None;
                self.backend.search(&self.query.clone());
                self.refresh_all();
                changed = true;
            }
        }
        changed || before_toast != self.toast.is_some()
    }

    /// Milliseconds until [`tick`](Self::tick) has anything to do (for the idle sleep).
    pub fn next_deadline_ms(&self, now_ms: u64) -> Option<u64> {
        let mut next: Option<u64> = None;
        let mut want = |t: u64| next = Some(next.map_or(t, |n| n.min(t)));
        if self.pb.playing {
            want(self.last_pos_refresh_ms + 1000);
        }
        if let Some(t) = &self.toast {
            want(t.until_ms);
        }
        if let Some(d) = self.search_due_ms {
            want(d);
        }
        next.map(|t| t.saturating_sub(now_ms))
    }

    pub fn set_mode(&mut self, mode: InputMode) {
        self.mode = mode;
    }

    /// The phone UI was shown or hidden. Playback does not care; the backend only polls less while
    /// hidden, and everything is read again when the UI comes back.
    pub fn set_visible(&mut self, visible: bool, now_ms: u64) {
        self.backend.set_visible(visible);
        if visible {
            self.now_ms = now_ms;
            self.last_pos_refresh_ms = now_ms;
            self.refresh_all();
        }
    }

    fn toast_text(&mut self, text: impl Into<String>, value: Option<f32>) {
        self.toast = Some(Toast {
            text: text.into(),
            value,
            until_ms: self.now_ms + TOAST_MS,
        });
    }

    // ---- focus grid --------------------------------------------------------------------------
    /// How many tabs the bar has (the Devices tab goes when the backend has no devices).
    pub fn tab_count(&self) -> usize {
        if self.backend.devices_supported() {
            4
        } else {
            3
        }
    }

    pub fn grid(&self) -> Grid {
        let mut g = Grid::new();
        let screen = self.screen();
        match screen {
            Screen::Playing => {
                g.single(FocusId::DeviceChip, 410.0);
                g.single(FocusId::Volume, 256.0);
                g.row_of(&[
                    (FocusId::Shuffle, 72.0),
                    (FocusId::Prev, 152.0),
                    (FocusId::Play, 256.0),
                    (FocusId::Next, 360.0),
                    (FocusId::Repeat, 440.0),
                ]);
                // While another device plays, its strip with "Play here" takes the place of "Up next".
                if self.queue.next().is_some() && !self.mini_visible() {
                    g.single(FocusId::UpNext, 256.0);
                }
            }
            Screen::Queue => {
                g.single(FocusId::Back, 58.0);
                for i in 0..self.queue.len() {
                    g.single(FocusId::Row(i as u16), 256.0);
                }
            }
            Screen::Detail => {
                g.single(FocusId::Back, 58.0);
                for i in 0..self.coll.as_ref().map_or(0, |c| c.tracks.len()) {
                    g.single(FocusId::Row(i as u16), 256.0);
                }
            }
            Screen::Search => {
                g.single(FocusId::SearchBox, 256.0);
                if self.results_mode() {
                    for i in 0..self.results.len() {
                        g.single(FocusId::Row(i as u16), 256.0);
                    }
                } else {
                    if !self.recents.is_empty() {
                        g.single(FocusId::ClearAll, 420.0);
                    }
                    for i in 0..self.recents.len() {
                        g.row_of(&[
                            (FocusId::Row(i as u16), 224.0),
                            (FocusId::Action(i as u16), 452.0),
                        ]);
                    }
                }
                if self.keyboard_open {
                    osk::add_to_grid(&mut g, self.osk_numbers);
                }
            }
            Screen::Library => {
                g.row_of(&[
                    (FocusId::Filter(0), 103.0),
                    (FocusId::Filter(1), 246.0),
                    (FocusId::Filter(2), 365.0),
                ]);
                for i in 0..self.lib.len() {
                    g.single(FocusId::Row(i as u16), 256.0);
                }
            }
            Screen::Devices => {
                if self.pb.can_play_here() {
                    g.single(FocusId::PlayHere, 256.0);
                }
                for i in 0..self.other_devices().len() {
                    g.single(FocusId::Row(i as u16), 256.0);
                }
                if self.backend.page_view_supported() {
                    g.single(FocusId::OpenPage, 256.0);
                }
                g.single(FocusId::About, 256.0);
            }
            Screen::About => g.single(FocusId::Back, 58.0),
        }
        if self.mini_visible() {
            g.single(FocusId::MiniPlay, 400.0);
        }
        g
    }

    /// Devices other than the one playing (the "Other devices" list).
    pub(super) fn other_devices(&self) -> Vec<&Device> {
        let active = self.pb.device.as_ref().map(|d| d.id.as_str());
        self.devices
            .iter()
            .filter(|d| Some(d.id.as_str()) != active)
            .collect()
    }

    fn default_focus(&self) -> FocusId {
        let first_row = |n: usize| if n > 0 { Some(FocusId::Row(0)) } else { None };
        match self.screen() {
            Screen::Playing => FocusId::Play,
            Screen::Queue => first_row(self.queue.len()).unwrap_or(FocusId::Back),
            Screen::Detail => {
                first_row(self.coll.as_ref().map_or(0, |c| c.tracks.len())).unwrap_or(FocusId::Back)
            }
            Screen::Search => {
                if self.results_mode() {
                    first_row(self.results.len()).unwrap_or(FocusId::SearchBox)
                } else {
                    first_row(self.recents.len()).unwrap_or(FocusId::SearchBox)
                }
            }
            Screen::Library => {
                first_row(self.lib.len()).unwrap_or(FocusId::Filter(self.lib_filter_index()))
            }
            Screen::Devices => {
                if self.pb.can_play_here() {
                    FocusId::PlayHere
                } else {
                    first_row(self.other_devices().len()).unwrap_or(
                        if self.backend.page_view_supported() {
                            FocusId::OpenPage
                        } else {
                            FocusId::About
                        },
                    )
                }
            }
            Screen::About => FocusId::Back,
        }
    }

    fn lib_filter_index(&self) -> u8 {
        LibraryTab::ALL
            .iter()
            .position(|&t| t == self.lib_filter)
            .unwrap_or(0) as u8
    }

    /// Keep the focus on something that exists after the data or the screen changed.
    fn revalidate_focus(&mut self) {
        let grid = self.grid();
        if grid.contains(self.focus) {
            return;
        }
        let new = match self.focus {
            FocusId::Row(i) => (0..=i)
                .rev()
                .map(FocusId::Row)
                .find(|id| grid.contains(*id))
                .or_else(|| Some(self.default_focus()).filter(|id| grid.contains(*id))),
            FocusId::Action(i) => (0..=i)
                .rev()
                .map(FocusId::Action)
                .find(|id| grid.contains(*id)),
            _ => None,
        };
        let new = new
            .or_else(|| Some(self.default_focus()).filter(|id| grid.contains(*id)))
            .or_else(|| grid.first())
            .expect("every screen has a focusable control");
        self.set_focus_in(&grid, new);
    }

    fn set_focus_in(&mut self, grid: &Grid, id: FocusId) {
        self.focus = id;
        if let Some(cx) = grid.cx_of(id) {
            self.desired_cx = cx;
        }
        self.ensure_visible();
        self.maybe_load_more();
    }

    /// Focus came near the end of a list that has more pages: ask for the next one.
    fn maybe_load_more(&mut self) {
        const AHEAD: usize = 10;
        let FocusId::Row(i) = self.focus else { return };
        let i = i as usize;
        match self.screen() {
            Screen::Library if i + AHEAD >= self.lib.len() => {
                self.backend.want(Want::MoreLibrary(self.lib_filter));
            }
            Screen::Detail => {
                if let Some(c) = &self.coll {
                    if !c.complete && i + AHEAD >= c.tracks.len() {
                        let item = c.item.clone();
                        self.backend.want(Want::MoreCollection(item));
                    }
                }
            }
            _ => {}
        }
    }

    pub fn set_focus(&mut self, id: FocusId) {
        let grid = self.grid();
        if grid.contains(id) {
            self.set_focus_in(&grid, id);
        }
    }

    // ---- scrolling ---------------------------------------------------------------------------
    fn ensure_visible(&mut self) {
        let geo = self.list_geometry();
        let key = (self.tab, self.screen());
        let cur = self.scrolls.get(&key).copied().unwrap_or(0.0);
        let max = (geo.content_h - geo.list_h).max(0.0);
        let mut s = cur.min(max);
        if let Some(r) = geo.rects.iter().find(|r| r.id == self.focus) {
            let top = r.y - r.lead;
            let bottom = r.y + r.h;
            if geo.rects.first().is_some_and(|f| f.id == r.id) {
                s = 0.0;
            } else if geo.rects.last().is_some_and(|l| l.id == r.id) {
                s = max;
            } else {
                if top - super::view::PAD < s {
                    s = top - super::view::PAD;
                }
                if bottom + super::view::PAD > s + geo.list_h {
                    s = bottom + super::view::PAD - geo.list_h;
                }
            }
        }
        let s = s.clamp(0.0, max);
        if s != cur {
            self.scrolls.insert(key, s);
        }
    }

    // ---- commands ----------------------------------------------------------------------------
    pub fn cmd(&mut self, c: Cmd, now_ms: u64) {
        self.now_ms = now_ms;
        match c {
            Cmd::Move(d) => self.move_focus(d),
            Cmd::Select => self.activate(self.focus),
            Cmd::Back => self.back(),
            Cmd::PadX => self.context_x(),
            Cmd::Delete => self.delete_key(),
            Cmd::Backspace => {
                if self.typing_ctx() {
                    self.osk_press(KeyAction::Backspace);
                } else {
                    self.back();
                }
            }
            Cmd::Search => self.open_search_keyboard(),
            Cmd::TabPrev => self.switch_tab(Tab::from_index(
                (self.tab.index() + self.tab_count() - 1) % self.tab_count(),
            )),
            Cmd::TabNext => {
                self.switch_tab(Tab::from_index((self.tab.index() + 1) % self.tab_count()))
            }
            Cmd::PrevTrack => {
                self.backend.previous();
                self.refresh_all();
            }
            Cmd::NextTrack => {
                self.backend.next();
                self.refresh_all();
            }
            Cmd::TriggerL => {
                if self.screen() == Screen::Search {
                    self.focus_keyboard();
                } else {
                    self.seek_by(-(SEEK_STEP_MS as i64));
                }
            }
            Cmd::TriggerR => self.seek_by(SEEK_STEP_MS as i64),
            Cmd::OpenQueue => self.open_queue(),
        }
    }

    fn move_focus(&mut self, d: Dir) {
        if self.focus == FocusId::Volume && matches!(d, Dir::Left | Dir::Right) {
            self.change_volume(if d == Dir::Left { -5 } else { 5 });
            return;
        }
        let grid = self.grid();
        if let Some(new) = grid.step(self.focus, d, self.desired_cx) {
            let keep_x = matches!(d, Dir::Up | Dir::Down);
            let keep = self.desired_cx;
            self.set_focus_in(&grid, new);
            if keep_x {
                self.desired_cx = keep;
            }
        }
    }

    fn play_pause(&mut self) {
        self.backend.play_pause();
        self.refresh_all();
    }

    fn seek_by(&mut self, delta_ms: i64) {
        let Some(t) = &self.pb.track else { return };
        let pos = self.backend.playback().position_ms as i64;
        let new = (pos + delta_ms).clamp(0, t.duration_ms as i64) as u32;
        self.backend.seek(new);
        self.refresh_all();
    }

    /// Drag on the progress bar released at `frac` (0 to 1).
    pub fn seek_commit(&mut self, frac: f32) {
        let Some(t) = &self.pb.track else { return };
        let ms = (frac.clamp(0.0, 1.0) * t.duration_ms as f32) as u32;
        self.backend.seek(ms);
        self.refresh_all();
    }

    /// Left/Right on the volume pill. The pill itself shows the percentage, so there is no toast.
    fn change_volume(&mut self, delta: i32) {
        let v = (self.pb.volume as i32 + delta).clamp(0, 100) as u8;
        if v != self.pb.volume {
            self.backend.set_volume(v);
            self.refresh_all();
            self.pb.volume = v;
        }
    }

    // ---- tabs and screens --------------------------------------------------------------------
    pub fn switch_tab(&mut self, tab: Tab) {
        let key = (self.tab, self.screen());
        self.mem.insert(key, self.focus);
        if tab == self.tab {
            // choosing the current tab again goes back to its top
            let st = &mut self.stacks[tab.index()];
            if st.len() > 1 {
                st.truncate(1);
            } else {
                return;
            }
        }
        self.tab = tab;
        self.enter_screen();
    }

    /// Set the focus for the screen that just became current: remembered, else default.
    fn enter_screen(&mut self) {
        let key = (self.tab, self.screen());
        let grid = self.grid();
        let id = self
            .mem
            .get(&key)
            .copied()
            .filter(|id| grid.contains(*id))
            .unwrap_or_else(|| self.default_focus());
        let id = if grid.contains(id) {
            id
        } else {
            grid.first().unwrap_or(id)
        };
        self.set_focus_in(&grid, id);
        self.on_enter();
    }

    /// A screen became current: ask the backend for what it shows (it fetches in the background and
    /// does nothing when the data is fresh).
    fn on_enter(&mut self) {
        match self.screen() {
            Screen::Library => self.backend.want(Want::Library(self.lib_filter)),
            Screen::Devices => self.backend.want(Want::Devices),
            _ => {}
        }
    }

    fn push_screen(&mut self, s: Screen) {
        let key = (self.tab, self.screen());
        self.mem.insert(key, self.focus);
        self.stacks[self.tab.index()].push(s);
        // a pushed screen always starts at its top
        self.scrolls.remove(&(self.tab, s));
        self.mem.remove(&(self.tab, s));
        self.enter_screen();
    }

    fn pop_screen(&mut self) -> bool {
        let st = &mut self.stacks[self.tab.index()];
        if st.len() <= 1 {
            return false;
        }
        let gone = st.pop().expect("checked");
        self.mem.remove(&(self.tab, gone));
        if gone == Screen::Detail {
            self.coll = None;
        }
        self.enter_screen();
        true
    }

    pub fn open_queue(&mut self) {
        if self.tab != Tab::Playing {
            self.switch_tab(Tab::Playing);
        }
        if self.screen() != Screen::Queue {
            // From a deeper Playing screen there is only Queue, so push on the root.
            self.push_screen(Screen::Queue);
        }
        self.backend.want(Want::Queue);
    }

    fn open_collection(&mut self, item: &ItemRef) {
        // The backend starts loading and answers at once, with a placeholder that says `Loading`.
        self.backend.open_collection(item);
        match self.backend.collection(item) {
            Some(c) => {
                self.coll = Some(c);
                self.push_screen(Screen::Detail);
            }
            None => self.toast_text("Could not open that", None),
        }
    }

    fn focus_keyboard(&mut self) {
        self.keyboard_open = true;
        let grid = self.grid();
        let id = if self.focus.is_key() {
            self.focus
        } else {
            FocusId::Key(0, 0)
        };
        self.set_focus_in(&grid, id);
    }

    fn open_search_keyboard(&mut self) {
        if self.tab != Tab::Search {
            self.switch_tab(Tab::Search);
        }
        while self.screen() != Screen::Search {
            self.pop_screen();
        }
        self.focus_keyboard();
    }

    /// B / Esc: one level back. At the top level nothing happens here (the runner passes the same
    /// input to the game, which closes the phone).
    pub fn back(&mut self) {
        if self.screen() == Screen::Search && self.stack().len() == 1 {
            self.search_back();
            return;
        }
        self.pop_screen();
    }

    fn search_back(&mut self) {
        if self.keyboard_open {
            self.keyboard_open = false;
            let grid = self.grid();
            let target = grid
                .ids()
                .find(|id| matches!(id, FocusId::Row(_)))
                .unwrap_or(FocusId::SearchBox);
            self.set_focus_in(&grid, target);
        } else if !self.query.is_empty() {
            self.query.clear();
            self.search_due_ms = None;
            self.backend.search("");
            self.refresh_all();
            self.enter_screen_focus_reset();
        }
    }

    fn enter_screen_focus_reset(&mut self) {
        let grid = self.grid();
        let id = self.default_focus();
        let id = if grid.contains(id) {
            id
        } else {
            grid.first().unwrap_or(id)
        };
        self.set_focus_in(&grid, id);
    }

    // ---- selection ---------------------------------------------------------------------------
    /// Hover from the mouse: move the focus there.
    pub fn hover_code(&mut self, code: i32) {
        if let Some(id) = FocusId::from_code(code) {
            self.set_focus(id);
        }
    }

    /// Click / tap on the element with this code.
    pub fn activate_code(&mut self, code: i32) {
        if let Some(id) = FocusId::from_code(code) {
            if self.grid().contains(id) {
                self.set_focus(id);
                self.activate(id);
            }
        }
    }

    pub fn activate(&mut self, id: FocusId) {
        match id {
            FocusId::SearchBox => self.open_search_keyboard(),
            // A / Enter on the volume pill: nothing. Left/Right change it, the pill shows the value.
            FocusId::Volume => {}
            FocusId::DeviceChip => {
                if self.backend.devices_supported() {
                    self.switch_tab(Tab::Devices);
                } else {
                    // No Devices tab: the chip opens the same screen on top of Now Playing.
                    self.push_screen(Screen::Devices);
                }
            }
            FocusId::Shuffle => {
                let on = !self.pb.shuffle;
                self.backend.set_shuffle(on);
                self.refresh_all();
            }
            FocusId::Repeat => {
                let m = self.pb.repeat.cycle();
                self.backend.set_repeat(m);
                self.refresh_all();
            }
            FocusId::Prev => {
                self.backend.previous();
                self.refresh_all();
            }
            FocusId::Next => {
                self.backend.next();
                self.refresh_all();
            }
            FocusId::Play => self.play_pause(),
            FocusId::UpNext => self.open_queue(),
            FocusId::Back => self.back(),
            FocusId::MiniPlay | FocusId::PlayHere => self.play_here(),
            FocusId::About => self.push_screen(Screen::About),
            FocusId::OpenPage => {
                if let Some(p) = self.backend.page_view() {
                    p.open();
                }
            }
            FocusId::ClearAll => {
                self.backend.clear_recent();
                self.refresh_all();
                self.enter_screen_focus_reset();
            }
            FocusId::Filter(i) => {
                if let Some(&t) = LibraryTab::ALL.get(i as usize) {
                    self.lib_filter = t;
                    self.scrolls.remove(&(Tab::Library, Screen::Library));
                    self.backend.want(Want::Library(t));
                    self.refresh_all();
                }
            }
            FocusId::Action(i) => self.remove_recent(i as usize),
            FocusId::Row(i) => self.activate_row(i as usize),
            FocusId::Key(r, c) => {
                if let Some(k) = osk::key_at(self.osk_numbers, FocusId::Key(r, c)) {
                    self.osk_press(k.action);
                }
            }
        }
    }

    fn play_here(&mut self) {
        self.backend.play_here();
        self.refresh_all();
    }

    fn activate_row(&mut self, i: usize) {
        match self.screen() {
            Screen::Queue => {
                self.backend.play_queue_item(i);
                self.refresh_all();
            }
            Screen::Detail => self.play_detail_track(i),
            Screen::Library => {
                if let Some(e) = self.lib.get(i).cloned() {
                    if e.item.kind == ItemKind::Track {
                        self.play_entry(&e);
                    } else {
                        self.open_collection(&e.item);
                    }
                }
            }
            Screen::Search => {
                if self.results_mode() {
                    if let Some(e) = self.results.get(i).cloned() {
                        if e.item.kind == ItemKind::Track {
                            self.backend.commit_search(&self.query.clone());
                            self.play_entry(&e);
                        } else {
                            self.backend.commit_search(&self.query.clone());
                            self.open_collection(&e.item);
                        }
                    }
                } else if let Some(q) = self.recents.get(i).cloned() {
                    self.query = q;
                    self.run_search_now(true);
                }
            }
            Screen::Devices => {
                let id = self
                    .other_devices()
                    .get(i)
                    .map(|d| (d.id.clone(), d.name.clone()));
                if let Some((id, name)) = id {
                    self.backend.transfer_to(&id);
                    self.refresh_all();
                    self.toast_text(format!("Switching to {name}"), None);
                }
            }
            Screen::Playing | Screen::About => {}
        }
    }

    fn play_entry(&mut self, e: &Entry) {
        self.backend.play_item(&e.item);
        self.refresh_all();
        self.toast_text(format!("Starting {}", e.title), None);
    }

    fn play_detail_track(&mut self, i: usize) {
        let Some(c) = self.coll.clone() else { return };
        self.backend.play_track_in(&c.item, i);
        self.refresh_all();
        if let Some(t) = c.tracks.get(i) {
            self.toast_text(format!("Starting {}", t.title), None);
        }
    }

    /// Gamepad X, by screen.
    fn context_x(&mut self) {
        match (self.screen(), self.focus) {
            (Screen::Queue, FocusId::Row(i)) => self.remove_queue_item(i as usize),
            (Screen::Search, f) if f.is_key() => self.osk_press(KeyAction::Backspace),
            (Screen::Search, FocusId::Row(i) | FocusId::Action(i)) if !self.results_mode() => {
                self.remove_recent(i as usize)
            }
            (Screen::Search, FocusId::Row(_)) => self.context_x_play(),
            (Screen::Library | Screen::Detail, FocusId::Row(_)) => self.context_x_play(),
            _ => self.play_pause(),
        }
    }

    /// Play whatever the focused row is (Library X, Detail X, `p`).
    fn context_x_play(&mut self) {
        let FocusId::Row(i) = self.focus else { return };
        let i = i as usize;
        match self.screen() {
            Screen::Library => {
                if let Some(e) = self.lib.get(i).cloned() {
                    self.play_entry(&e);
                }
            }
            Screen::Search if self.results_mode() => {
                if let Some(e) = self.results.get(i).cloned() {
                    self.play_entry(&e);
                }
            }
            Screen::Detail => self.play_detail_track(i),
            Screen::Queue => self.activate_row(i),
            _ => {}
        }
    }

    fn delete_key(&mut self) {
        match (self.screen(), self.focus) {
            (Screen::Queue, FocusId::Row(i)) => self.remove_queue_item(i as usize),
            (Screen::Search, FocusId::Row(i) | FocusId::Action(i)) if !self.results_mode() => {
                self.remove_recent(i as usize)
            }
            (Screen::Search, _) if self.typing_ctx() => self.osk_press(KeyAction::Backspace),
            _ => {}
        }
    }

    fn remove_queue_item(&mut self, i: usize) {
        if !self.backend.can_remove_from_queue() {
            // Spotify's Web API can add to the queue but never remove from it: say so.
            self.toast_text("Spotify can't remove queue items", None);
            return;
        }
        if i < self.queue.len() {
            self.backend.remove_queue_item(i);
            self.refresh_all();
        }
    }

    fn remove_recent(&mut self, i: usize) {
        if i < self.recents.len() {
            self.backend.remove_recent(i);
            self.refresh_all();
            // stay on the row that slid into the place; if the list is empty go to the keyboard
            if self.recents.is_empty() {
                self.focus_keyboard();
            }
        }
    }

    // ---- search box and keyboard -------------------------------------------------------------
    fn osk_press(&mut self, action: KeyAction) {
        let mut q = std::mem::take(&mut self.query);
        let eff = osk::press(&mut q, action);
        self.query = q;
        match eff {
            OskEffect::None => {}
            OskEffect::Changed => self.query_changed(),
            OskEffect::TogglePage => {
                self.osk_numbers = !self.osk_numbers;
                self.revalidate_focus();
            }
            OskEffect::Submit => {
                if !self.query.is_empty() {
                    self.run_search_now(false);
                }
            }
        }
    }

    /// Drive the on-screen keyboard for screenshots and tests.
    pub(super) fn demo_key(&mut self, c: char) {
        self.keyboard_open = true;
        if c == ' ' {
            self.osk_press(KeyAction::Space);
        } else if let Some((numbers, key)) = osk::find_char(c) {
            self.osk_numbers = numbers;
            self.set_focus(key.id());
            self.osk_press(key.action);
        }
    }

    fn query_changed(&mut self) {
        self.scrolls.remove(&(Tab::Search, Screen::Search));
        if self.query.is_empty() {
            self.search_due_ms = None;
            self.backend.search("");
            self.refresh_all();
        } else {
            self.search_due_ms = Some(self.now_ms + SEARCH_DEBOUNCE_MS);
        }
        self.revalidate_focus();
    }

    /// Search now, remember the query, and put the focus on the first result.
    fn run_search_now(&mut self, from_recent: bool) {
        self.keyboard_open = false;
        self.search_due_ms = None;
        let q = self.query.clone();
        self.backend.search(&q);
        self.backend.commit_search(&q);
        self.refresh_all();
        self.scrolls.remove(&(Tab::Search, Screen::Search));
        let target = if self.results.is_empty() {
            FocusId::SearchBox
        } else {
            FocusId::Row(0)
        };
        let grid = self.grid();
        if grid.contains(target) {
            self.set_focus_in(&grid, target);
        }
        let _ = from_recent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::mock::MockBackend;
    use std::collections::{HashSet, VecDeque};

    fn ui() -> Ui {
        Ui::new(Box::new(MockBackend::demo()))
    }
    fn fixture() -> Ui {
        Ui::new(Box::new(MockBackend::design_fixture()))
    }
    fn remote() -> Ui {
        Ui::new(Box::new(MockBackend::design_fixture().playing_on_iphone()))
    }
    fn mv(ui: &mut Ui, d: Dir) {
        ui.cmd(Cmd::Move(d), 0);
    }
    fn type_str(ui: &mut Ui, s: &str) {
        for c in s.chars() {
            ui.demo_key(c);
        }
    }

    /// Every screen the app can show, for the grid checks. Each builder leaves the UI there.
    fn screens() -> Vec<(&'static str, Ui)> {
        let mut v: Vec<(&'static str, Ui)> = Vec::new();
        for (name, remote_playing) in [("local", false), ("remote", true)] {
            let mk = || if remote_playing { remote() } else { ui() };
            v.push((name, mk()));
            let mut u = mk();
            u.open_queue();
            v.push(("queue", u));
            let mut u = mk();
            u.switch_tab(Tab::Search);
            v.push(("search recent", u));
            let mut u = mk();
            u.switch_tab(Tab::Search);
            type_str(&mut u, "night");
            u.tick(10_000);
            v.push(("search results", u));
            let mut u = mk();
            u.switch_tab(Tab::Search);
            u.focus_keyboard();
            u.set_focus(FocusId::Key(3, 0));
            u.cmd(Cmd::Select, 0); // 123
            v.push(("search numbers", u));
            for (i, f) in [LibraryTab::Playlists, LibraryTab::Albums, LibraryTab::Liked]
                .iter()
                .enumerate()
            {
                let mut u = mk();
                u.switch_tab(Tab::Library);
                u.set_focus(FocusId::Filter(i as u8));
                u.cmd(Cmd::Select, 0);
                assert_eq!(u.lib_filter(), *f);
                v.push(("library", u));
            }
            let mut u = mk();
            u.switch_tab(Tab::Library);
            u.set_focus(FocusId::Row(1));
            u.cmd(Cmd::Select, 0);
            assert_eq!(u.screen(), Screen::Detail);
            v.push(("detail", u));
            let mut u = mk();
            u.switch_tab(Tab::Devices);
            v.push(("devices", u));
            let mut u = mk();
            u.switch_tab(Tab::Devices);
            u.set_focus(FocusId::About);
            u.cmd(Cmd::Select, 0);
            assert_eq!(u.screen(), Screen::About);
            v.push(("about", u));
        }
        v
    }

    #[test]
    fn no_traps() {
        for (name, ui) in screens() {
            let grid = ui.grid();
            let cells: Vec<FocusId> = grid.ids().collect();
            assert!(!cells.is_empty(), "{name}: empty grid");
            assert!(cells.iter().all(|id| !(1..=4).contains(&id.code())));
            assert!(
                grid.contains(ui.focus()),
                "{name}: focus {:?} is not in the grid",
                ui.focus()
            );
            for &start in &cells {
                let mut seen = HashSet::from([start]);
                let mut q = VecDeque::from([start]);
                while let Some(cur) = q.pop_front() {
                    let cx = grid.cx_of(cur).unwrap();
                    for d in [Dir::Up, Dir::Down, Dir::Left, Dir::Right] {
                        let n = grid
                            .step(cur, d, cx)
                            .expect("a move always lands somewhere");
                        assert!(
                            grid.contains(n),
                            "{name}: {cur:?} {d:?} -> {n:?} is not a cell"
                        );
                        if seen.insert(n) {
                            q.push_back(n);
                        }
                    }
                }
                assert_eq!(
                    seen.len(),
                    cells.len(),
                    "{name}: from {start:?} only {} of {} cells reachable",
                    seen.len(),
                    cells.len()
                );
            }
        }
    }

    #[test]
    fn focus_is_always_a_real_cell_after_any_command() {
        let cmds = [
            Cmd::Move(Dir::Down),
            Cmd::Move(Dir::Up),
            Cmd::Move(Dir::Left),
            Cmd::Move(Dir::Right),
            Cmd::Select,
            Cmd::Back,
            Cmd::PadX,
            Cmd::Delete,
            Cmd::Backspace,
            Cmd::Search,
            Cmd::TabNext,
            Cmd::TabPrev,
            Cmd::OpenQueue,
            Cmd::TriggerL,
            Cmd::TriggerR,
        ];
        // a deterministic pseudo-random walk
        let mut seed = 0x1234_5678u32;
        let mut u = ui();
        for step in 0..3000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            u.cmd(cmds[(seed >> 16) as usize % cmds.len()], step * 40);
            u.tick(step * 40 + 20);
            assert!(
                u.grid().contains(u.focus()),
                "step {step}: {:?} on {:?}",
                u.focus(),
                u.screen()
            );
        }
    }

    #[test]
    fn dpad_moves_in_two_dimensions_on_now_playing() {
        let mut u = fixture();
        assert_eq!(u.focus(), FocusId::Play);
        mv(&mut u, Dir::Right);
        assert_eq!(u.focus(), FocusId::Next);
        mv(&mut u, Dir::Left);
        mv(&mut u, Dir::Left);
        assert_eq!(u.focus(), FocusId::Prev);
        mv(&mut u, Dir::Up);
        assert_eq!(u.focus(), FocusId::Volume);
        let before = u.playback().volume;
        mv(&mut u, Dir::Left);
        assert_eq!(u.view().volume, before.saturating_sub(5));
        mv(&mut u, Dir::Right);
        assert_eq!(u.focus(), FocusId::Volume);
        mv(&mut u, Dir::Up);
        assert_eq!(u.focus(), FocusId::DeviceChip);
        mv(&mut u, Dir::Down);
        mv(&mut u, Dir::Down);
        mv(&mut u, Dir::Down);
        assert_eq!(u.focus(), FocusId::UpNext);
        mv(&mut u, Dir::Down);
        assert_eq!(u.focus(), FocusId::UpNext);
    }

    #[test]
    fn focus_is_remembered_per_tab() {
        let mut u = ui();
        u.switch_tab(Tab::Library);
        mv(&mut u, Dir::Down);
        mv(&mut u, Dir::Down);
        let lib_focus = u.focus();
        assert!(matches!(lib_focus, FocusId::Row(_)));
        u.switch_tab(Tab::Devices);
        mv(&mut u, Dir::Down);
        let dev_focus = u.focus();
        u.switch_tab(Tab::Library);
        assert_eq!(u.focus(), lib_focus);
        u.switch_tab(Tab::Devices);
        assert_eq!(u.focus(), dev_focus);
        // opening a playlist and coming back keeps the row too
        u.switch_tab(Tab::Library);
        u.cmd(Cmd::Select, 0);
        assert_eq!(u.screen(), Screen::Detail);
        u.cmd(Cmd::Back, 0);
        assert_eq!(u.screen(), Screen::Library);
        assert_eq!(u.focus(), lib_focus);
    }

    #[test]
    fn scroll_is_remembered_per_screen() {
        let mut u = ui();
        u.switch_tab(Tab::Library);
        for _ in 0..8 {
            mv(&mut u, Dir::Down);
        }
        let s = u.scroll();
        assert!(s > 0.0, "scrolled to keep the focus in view");
        u.switch_tab(Tab::Devices);
        assert_eq!(u.scroll(), 0.0);
        u.switch_tab(Tab::Library);
        assert_eq!(u.scroll(), s);
    }

    #[test]
    fn tab_bar_cycles_with_lb_rb_and_keeps_the_screen_stacks() {
        let mut u = ui();
        u.cmd(Cmd::TabNext, 0);
        assert_eq!(u.tab(), Tab::Search);
        u.cmd(Cmd::TabPrev, 0);
        u.cmd(Cmd::TabPrev, 0);
        assert_eq!(
            u.tab(),
            Tab::Devices,
            "wraps from the first to the last tab"
        );
        u.cmd(Cmd::TabNext, 0);
        assert_eq!(u.tab(), Tab::Playing);
    }

    #[test]
    fn the_devices_tab_goes_when_the_backend_has_no_devices() {
        let mut u = Ui::new(Box::new(MockBackend::design_fixture().without_devices()));
        assert_eq!(u.tab_count(), 3);
        assert!(
            u.grid().contains(FocusId::DeviceChip),
            "the chip stays: it opens the Devices screen on top of Now Playing"
        );
        u.switch_tab(Tab::Library);
        u.cmd(Cmd::TabNext, 0);
        assert_eq!(u.tab(), Tab::Playing, "wraps after the third tab");
        u.cmd(Cmd::TabPrev, 0);
        assert_eq!(u.tab(), Tab::Library);
        assert_eq!(u.view().tab_count, 3);
        assert_eq!(fixture().view().tab_count, 4);
    }

    #[test]
    fn back_rule_at_top_level() {
        let mut u = ui();
        for t in Tab::ALL {
            u.switch_tab(t);
            assert!(u.at_top_level(), "{t:?} root has nothing to go back to");
        }
        u.switch_tab(Tab::Playing);
        u.open_queue();
        assert_eq!(u.screen(), Screen::Queue);
        assert!(!u.at_top_level(), "the queue has Back");
        u.cmd(Cmd::Back, 0);
        assert_eq!(u.screen(), Screen::Playing);
        assert!(u.at_top_level());
        // B on a top tab does nothing: the game closes the phone
        u.cmd(Cmd::Back, 0);
        assert_eq!(u.screen(), Screen::Playing);
        // library -> detail -> back
        u.switch_tab(Tab::Library);
        u.cmd(Cmd::Select, 0);
        assert_eq!(u.screen(), Screen::Detail);
        assert!(!u.at_top_level());
        u.cmd(Cmd::Back, 0);
        assert!(u.at_top_level());
        // devices -> about
        u.switch_tab(Tab::Devices);
        u.set_focus(FocusId::About);
        u.cmd(Cmd::Select, 0);
        assert!(!u.at_top_level());
        u.cmd(Cmd::Back, 0);
        assert!(u.at_top_level());
    }

    #[test]
    fn submitting_search_reclaims_keyboard_space_and_allows_reopening() {
        let mut u = ui();
        u.cmd(Cmd::Search, 0);
        u.osk_press(KeyAction::Char('a'));
        let editing_height = u.view().list_h;
        u.osk_press(KeyAction::Go);
        assert!(u.view().keys.is_empty());
        assert!(u.view().list_h >= editing_height + 264.0);
        assert!(!u.grid().contains(FocusId::Key(0, 0)));
        u.activate(FocusId::SearchBox);
        assert!(u.focus().is_key());
        u.back();
        u.cmd(Cmd::Search, 0);
        assert!(u.focus().is_key());
        assert_eq!(u.query(), "a");
    }

    #[test]
    fn back_rule_on_search() {
        let mut u = ui();
        u.switch_tab(Tab::Search);
        assert!(u.at_top_level());
        // the keyboard is a level of its own
        u.cmd(Cmd::Search, 0);
        assert!(u.focus().is_key());
        assert!(!u.at_top_level());
        type_str(&mut u, "ab");
        assert_eq!(u.query(), "ab");
        // Backspace edits while typing instead of leaving
        u.cmd(Cmd::Backspace, 0);
        assert_eq!(u.query(), "a");
        // B leaves the keyboard, then clears the query, then reaches the top
        u.cmd(Cmd::Back, 0);
        assert!(!u.focus().is_key());
        assert!(
            !u.at_top_level(),
            "a typed query is still something to go back from"
        );
        u.cmd(Cmd::Back, 0);
        assert_eq!(u.query(), "");
        assert!(u.at_top_level());
    }

    #[test]
    fn typing_moves_focus_to_the_matching_key_and_searches() {
        let mut u = ui();
        u.switch_tab(Tab::Search);
        type_str(&mut u, "night dr");
        assert_eq!(u.query(), "night dr");
        assert!(u.results_mode() || u.tick(10_000) || u.results_mode());
        u.tick(10_000);
        assert!(u.results_mode());
        assert!(matches!(u.focus(), FocusId::Key(..)), "{:?}", u.focus());
    }

    #[test]
    fn osk_is_fully_usable_by_pad() {
        let mut u = ui();
        u.switch_tab(Tab::Search);
        u.cmd(Cmd::TriggerL, 0); // LT jumps to the keyboard
        assert_eq!(u.focus(), FocusId::Key(0, 0));
        // type "ab" with the D-pad and A: q -> ... walk to 'a' (row 1) then 'b' (row 2)
        mv(&mut u, Dir::Down);
        u.cmd(Cmd::Select, 0);
        assert_eq!(u.query(), "a");
        mv(&mut u, Dir::Down);
        u.cmd(Cmd::Select, 0);
        assert_eq!(u.query().chars().count(), 2);
        u.cmd(Cmd::PadX, 0); // X deletes
        assert_eq!(u.query().chars().count(), 1);
        // 123 and back
        u.set_focus(FocusId::Key(3, 0));
        u.cmd(Cmd::Select, 0);
        assert!(u.osk_numbers);
        let grid = u.grid();
        for key in osk::layout(true).into_iter().flatten() {
            assert!(grid.contains(key.id()));
        }
        u.cmd(Cmd::Select, 0);
        assert!(!u.osk_numbers);
    }

    #[test]
    fn bottom_bar_ignores_pointer_events() {
        let mut u = fixture();
        let initial = u.focus();
        for code in 1..=4 {
            u.hover_code(code);
            u.activate_code(code);
            assert_eq!(u.focus(), initial);
            assert_eq!(u.tab(), Tab::Playing);
        }
    }

    #[test]
    fn remove_from_queue_keeps_focus_valid() {
        let mut u = fixture();
        u.open_queue();
        let n = u.queue.len();
        u.set_focus(FocusId::Row((n - 1) as u16));
        u.cmd(Cmd::PadX, 0); // remove the last one
        assert_eq!(u.queue.len(), n - 1);
        assert!(u.grid().contains(u.focus()), "{:?}", u.focus());
        // remove everything: the grid still has a way out
        for _ in 0..n {
            if let FocusId::Row(_) = u.focus() {
                u.cmd(Cmd::PadX, 0);
            } else {
                mv(&mut u, Dir::Up);
            }
        }
        assert!(u.grid().contains(u.focus()));
    }

    #[test]
    fn play_pause_seek_and_volume_reach_the_backend() {
        let mut u = fixture();
        assert!(u.playback().playing);
        u.cmd(Cmd::PadX, 0);
        assert!(!u.playback().playing);
        let p = u.playback().position_ms;
        u.cmd(Cmd::TriggerR, 0);
        assert_eq!(u.playback().position_ms, p + SEEK_STEP_MS);
        u.cmd(Cmd::TriggerL, 0);
        assert_eq!(u.playback().position_ms, p);
        let v = u.playback().volume;
        u.set_focus(FocusId::Volume);
        mv(&mut u, Dir::Right);
        assert_eq!(u.playback().volume, v + 5);
    }

    /// Feed one raw event through the real input mapping into the controller.
    fn press(u: &mut Ui, input: &mut crate::ui::input::Input, ev: vphone_proto::InputEvent) {
        let mut out = Vec::new();
        input.event(ev, 0, &mut out);
        for c in out {
            u.cmd(c, 0);
        }
    }

    #[test]
    fn a_and_enter_on_volume_do_nothing_and_show_no_toast() {
        use crate::ui::input::Input;
        use vphone_proto::pad::PadButton;
        use vphone_proto::InputEvent as E;
        let mut u = fixture();
        let mut input = Input::new();
        u.set_focus(FocusId::Volume);
        let v = u.playback().volume;
        let hints = u.view().hints;
        assert!(
            !hints.iter().any(|h| h.glyph == "A" || h.glyph == "Enter"),
            "the hint bar must not promise an action for A on Volume: {hints:?}"
        );
        // Enter (HID 0x28) and keypad Enter (0x58), then gamepad A.
        for hid in [0x28, 0x58] {
            press(&mut u, &mut input, E::KeyDown { hid });
            press(&mut u, &mut input, E::KeyUp { hid });
        }
        let a = PadButton::A.bit();
        press(&mut u, &mut input, E::PadButtonDown { bit: a });
        press(&mut u, &mut input, E::PadButtonUp { bit: a });
        // A mouse or touch click on the pill is the same activation.
        u.activate_code(FocusId::Volume.code());
        assert_eq!(u.focus(), FocusId::Volume);
        assert_eq!(u.playback().volume, v, "A must not change the volume");
        assert!(u.toast().is_none(), "no second volume display");
        assert!(u.view().toast.is_none());
    }

    #[test]
    fn left_right_on_volume_steps_by_five_and_shows_no_toast() {
        let mut u = fixture();
        u.set_focus(FocusId::Volume);
        let v = u.playback().volume;
        mv(&mut u, Dir::Right);
        assert_eq!(u.playback().volume, v + 5);
        mv(&mut u, Dir::Left);
        mv(&mut u, Dir::Left);
        assert_eq!(u.playback().volume, v - 5);
        assert!(u.toast().is_none(), "the pill already shows the percentage");
        for _ in 0..30 {
            mv(&mut u, Dir::Left);
        }
        assert_eq!(u.playback().volume, 0);
        assert!(u.toast().is_none());
    }

    #[test]
    fn mini_player_only_when_another_device_plays() {
        let mut u = remote();
        assert!(
            u.mini_visible(),
            "Now Playing says who plays and offers Play here"
        );
        assert!(u.grid().contains(FocusId::MiniPlay));
        assert!(
            !u.grid().contains(FocusId::UpNext),
            "the strip takes the place of Up next"
        );
        assert!(!u.view().has_next);
        let mini = u.view().mini.expect("the strip is drawn");
        assert!(mini.device.starts_with("Playing on "));
        u.switch_tab(Tab::Library);
        assert!(u.mini_visible());
        assert!(u.grid().contains(FocusId::MiniPlay));
        u.switch_tab(Tab::Devices);
        assert!(!u.mini_visible());
        let mut l = fixture();
        l.switch_tab(Tab::Library);
        assert!(!l.mini_visible());
    }

    fn with_notice(b: MockBackend) -> Ui {
        Ui::new(Box::new(b.with_notice(crate::ui::notices::offline())))
    }

    #[test]
    fn the_banner_takes_a_strip_but_never_focus_or_the_back_rule() {
        let plain = fixture();
        for tab in Tab::ALL {
            let mut u = with_notice(MockBackend::design_fixture().playing_on_iphone());
            u.switch_tab(tab);
            assert!(u.view().banner.is_some(), "{tab:?}");
            assert!(
                u.at_top_level(),
                "a banner is not a screen: {tab:?} is still a root"
            );
            assert!(!u.mini_visible(), "the strip is the banner's");
            // walk around: focus always lands on a real control, never on the banner
            for _ in 0..12 {
                for d in [Dir::Down, Dir::Right, Dir::Up, Dir::Left] {
                    mv(&mut u, d);
                    assert!(u.grid().contains(u.focus()), "{tab:?}: {:?}", u.focus());
                }
            }
        }
        // sub-screens still clear the top-level flag, and lists end above the banner
        let mut u = with_notice(MockBackend::demo());
        u.open_queue();
        assert!(!u.at_top_level());
        let with = u.view().list_h;
        let mut p = Ui::new(Box::new(MockBackend::demo()));
        p.open_queue();
        assert!(with < p.view().list_h, "{with} vs {}", p.view().list_h);
        u.cmd(Cmd::Back, 0);
        assert!(u.at_top_level());
        assert!(plain.view().banner.is_none());
        // Now Playing: the up-next strip makes room for it
        assert!(!with_notice(MockBackend::design_fixture()).view().has_next);
        assert!(plain.view().has_next);
    }

    #[test]
    fn banner_text_is_what_the_backend_says() {
        let u = Ui::new(Box::new(
            MockBackend::design_fixture()
                .with_notice(crate::ui::notices::player_degraded(Some("Living Room"))),
        ));
        let b = u.view().banner.unwrap();
        assert!(b.problem);
        assert!(b.title.contains("won't stream"));
        assert!(b.detail.contains("Living Room"));
    }

    #[test]
    fn lists_say_loading_or_what_failed_instead_of_staying_blank() {
        let mut u = Ui::new(Box::new(
            MockBackend::design_fixture().with_load_state(LoadState::Loading),
        ));
        u.switch_tab(Tab::Library);
        let v = u.view();
        assert!(v.rows.is_empty());
        assert_eq!(v.empty_text, "Loading ...");
        let mut u = Ui::new(Box::new(MockBackend::design_fixture().with_load_state(
            LoadState::Failed("Couldn't load. Check the connection.".into()),
        )));
        u.switch_tab(Tab::Library);
        assert_eq!(u.view().empty_text, "Couldn't load. Check the connection.");
        // an opened collection that is still loading says so too, and keeps the back rule
        let mut u = Ui::new(Box::new(
            MockBackend::design_fixture().with_load_state(LoadState::Loading),
        ));
        u.switch_tab(Tab::Library);
        let item = ItemRef {
            kind: ItemKind::Playlist,
            id: "pl-night".into(),
        };
        u.open_collection(&item);
        assert_eq!(u.screen(), Screen::Detail);
        assert_eq!(u.view().empty_text, "Loading ...");
        assert!(!u.at_top_level());
        u.cmd(Cmd::Back, 0);
        assert!(u.at_top_level());
        // and a list that is really empty says so
        let mut u = fixture();
        u.switch_tab(Tab::Search);
        assert_eq!(u.view().empty_text, "No results. Try another search.");
    }

    #[test]
    fn queue_removal_is_only_offered_when_it_works() {
        let mut can = Ui::new(Box::new(MockBackend::demo()));
        can.open_queue();
        can.set_focus(FocusId::Row(2));
        assert!(can.view().hints.iter().any(|h| h.text == "Remove"));
        let mut cannot = Ui::new(Box::new(MockBackend::demo().without_queue_removal()));
        cannot.open_queue();
        cannot.set_focus(FocusId::Row(2));
        assert!(!cannot.view().hints.iter().any(|h| h.text == "Remove"));
        let len = cannot.queue.len();
        cannot.cmd(Cmd::PadX, 0);
        assert_eq!(cannot.queue.len(), len, "nothing was removed");
        assert!(
            cannot
                .view()
                .toast
                .is_some_and(|t| t.text.contains("remove")),
            "and the player is told why"
        );
    }

    #[test]
    fn a_broken_player_offers_no_play_here() {
        let mut u = Ui::new(Box::new(
            MockBackend::design_fixture()
                .playing_on_iphone()
                .with_player_broken(),
        ));
        u.switch_tab(Tab::Library);
        assert!(!u.mini_visible());
        u.switch_tab(Tab::Devices);
        assert!(!u.grid().contains(FocusId::PlayHere));
        assert!(!u.view().dev_remote);
        let mut ok = remote();
        ok.switch_tab(Tab::Devices);
        assert!(ok.grid().contains(FocusId::PlayHere));
    }

    #[test]
    fn only_rows_near_the_screen_ask_for_covers() {
        let mut u = Ui::new(Box::new(MockBackend::demo().with_covers()));
        u.open_queue();
        let v = u.view();
        let with: usize = v.rows.iter().filter(|r| r.cover.is_some()).count();
        assert!(with > 5, "visible rows have their covers: {with}");
        assert!(
            with < v.rows.len(),
            "{with} of {}: far-away rows do not",
            v.rows.len()
        );
    }

    #[test]
    fn play_here_on_now_playing_is_reachable_and_transfers() {
        let mut u = remote();
        assert_eq!(u.focus(), FocusId::Play);
        mv(&mut u, Dir::Down);
        assert_eq!(
            u.focus(),
            FocusId::MiniPlay,
            "one step down from the transport row"
        );
        u.cmd(Cmd::Select, 0);
        assert!(!u.playback().is_remote());
        assert!(!u.mini_visible());
        assert!(u.grid().contains(FocusId::UpNext), "Up next is back");
    }

    #[test]
    fn play_here_transfers_playback() {
        let mut u = remote();
        assert!(u.playback().is_remote());
        u.switch_tab(Tab::Library);
        u.set_focus(FocusId::MiniPlay);
        u.cmd(Cmd::Select, 0);
        assert!(!u.playback().is_remote());
    }
}
