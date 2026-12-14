//! The focus model: what can be focused, and 2-D movement over a per-screen grid of cells.
//!
//! One focus for keyboard, gamepad and mouse. A screen describes its focusable things as rows of
//! cells (each with a horizontal centre); [`Grid::step`] moves between them. Movement never wraps and
//! never leaves focus on something that is not there, and every screen ends with the tab bar so there
//! is always a way out (see the `no_traps` test in `controller.rs`).

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Playing,
    Search,
    Library,
    Devices,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Playing, Tab::Search, Tab::Library, Tab::Devices];
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn from_index(i: usize) -> Tab {
        Tab::ALL[i % 4]
    }
    pub fn next(self) -> Tab {
        Tab::from_index(self.index() + 1)
    }
    pub fn prev(self) -> Tab {
        Tab::from_index(self.index() + 3)
    }
    pub fn label(self) -> &'static str {
        match self {
            Tab::Playing => "Playing",
            Tab::Search => "Search",
            Tab::Library => "Library",
            Tab::Devices => "Devices",
        }
    }
}

/// Everything that can hold the focus ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusId {
    /// "This phone" chip in the Now Playing header.
    DeviceChip,
    Volume,
    Shuffle,
    Prev,
    Play,
    Next,
    Repeat,
    UpNext,
    /// Round back button of Queue, Detail and About.
    Back,
    SearchBox,
    ClearAll,
    /// "Play here" of the mini-player.
    MiniPlay,
    /// "Play here instead" of the Devices card.
    PlayHere,
    About,
    /// "Open Spotify's page" of the Devices screen (the fallback page view).
    OpenPage,
    /// Library filter chip.
    Filter(u8),
    /// A list row (queue entry, library row, result, recent search, device) by index.
    Row(u16),
    /// The x of a recent search row.
    Action(u16),
    /// On-screen keyboard key: row, column.
    Key(u8, u8),
}

impl FocusId {
    /// The integer the .slint file knows (`global F`). Checked by the `slint_codes_match` test.
    pub fn code(self) -> i32 {
        match self {
            FocusId::DeviceChip => 10,
            FocusId::Volume => 17,
            FocusId::Shuffle => 11,
            FocusId::Prev => 12,
            FocusId::Play => 13,
            FocusId::Next => 14,
            FocusId::Repeat => 15,
            FocusId::UpNext => 16,
            FocusId::Back => 20,
            FocusId::SearchBox => 26,
            FocusId::ClearAll => 21,
            FocusId::MiniPlay => 22,
            FocusId::PlayHere => 23,
            FocusId::About => 24,
            FocusId::OpenPage => 25,
            FocusId::Filter(i) => 30 + i as i32,
            FocusId::Row(i) => 1000 + i as i32,
            FocusId::Action(i) => 2000 + i as i32,
            FocusId::Key(r, c) => 3000 + r as i32 * 16 + c as i32,
        }
    }

    pub fn from_code(code: i32) -> Option<FocusId> {
        Some(match code {
            10 => FocusId::DeviceChip,
            17 => FocusId::Volume,
            11 => FocusId::Shuffle,
            12 => FocusId::Prev,
            13 => FocusId::Play,
            14 => FocusId::Next,
            15 => FocusId::Repeat,
            16 => FocusId::UpNext,
            20 => FocusId::Back,
            26 => FocusId::SearchBox,
            21 => FocusId::ClearAll,
            22 => FocusId::MiniPlay,
            23 => FocusId::PlayHere,
            24 => FocusId::About,
            25 => FocusId::OpenPage,
            30..=39 => FocusId::Filter((code - 30) as u8),
            1000..=1999 => FocusId::Row((code - 1000) as u16),
            2000..=2999 => FocusId::Action((code - 2000) as u16),
            3000..=3255 => {
                let n = code - 3000;
                FocusId::Key((n / 16) as u8, (n % 16) as u8)
            }
            _ => return None,
        })
    }

    pub fn is_key(self) -> bool {
        matches!(self, FocusId::Key(..))
    }
}

impl fmt::Display for FocusId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub id: FocusId,
    /// Horizontal centre in phone pixels; used to pick the neighbour when moving up or down.
    pub cx: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    pub rows: Vec<Vec<Cell>>,
}

impl Grid {
    pub fn new() -> Grid {
        Grid::default()
    }

    /// Append a row (empty rows are skipped).
    pub fn row(&mut self, cells: Vec<Cell>) {
        if !cells.is_empty() {
            self.rows.push(cells);
        }
    }

    pub fn row_of(&mut self, cells: &[(FocusId, f32)]) {
        self.row(cells.iter().map(|&(id, cx)| Cell { id, cx }).collect());
    }

    pub fn single(&mut self, id: FocusId, cx: f32) {
        self.row(vec![Cell { id, cx }]);
    }

    pub fn find(&self, id: FocusId) -> Option<(usize, usize)> {
        self.rows
            .iter()
            .enumerate()
            .find_map(|(r, row)| row.iter().position(|c| c.id == id).map(|c| (r, c)))
    }

    pub fn contains(&self, id: FocusId) -> bool {
        self.find(id).is_some()
    }

    pub fn cx_of(&self, id: FocusId) -> Option<f32> {
        self.find(id).map(|(r, c)| self.rows[r][c].cx)
    }

    pub fn first(&self) -> Option<FocusId> {
        self.rows.first().and_then(|r| r.first()).map(|c| c.id)
    }

    pub fn ids(&self) -> impl Iterator<Item = FocusId> + '_ {
        self.rows.iter().flatten().map(|c| c.id)
    }

    /// Where focus goes when moving `dir` from `from`. `desired_cx` is the column the user is
    /// "aiming at" (kept while moving up and down). Moving past an edge stays put. If `from` is not in
    /// the grid, the first cell is returned.
    pub fn step(&self, from: FocusId, dir: Dir, desired_cx: f32) -> Option<FocusId> {
        let Some((r, c)) = self.find(from) else {
            return self.first();
        };
        match dir {
            Dir::Left => Some(self.rows[r][c.saturating_sub(1)].id),
            Dir::Right => Some(self.rows[r][(c + 1).min(self.rows[r].len() - 1)].id),
            Dir::Up | Dir::Down => {
                let nr = if dir == Dir::Up {
                    match r.checked_sub(1) {
                        Some(n) => n,
                        None => return Some(from),
                    }
                } else if r + 1 < self.rows.len() {
                    r + 1
                } else {
                    return Some(from);
                };
                self.rows[nr]
                    .iter()
                    .min_by(|a, b| {
                        (a.cx - desired_cx)
                            .abs()
                            .total_cmp(&(b.cx - desired_cx).abs())
                    })
                    .map(|c| c.id)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_roundtrip() {
        let all = [
            FocusId::DeviceChip,
            FocusId::Volume,
            FocusId::Shuffle,
            FocusId::Prev,
            FocusId::Play,
            FocusId::Next,
            FocusId::Repeat,
            FocusId::UpNext,
            FocusId::Back,
            FocusId::ClearAll,
            FocusId::MiniPlay,
            FocusId::PlayHere,
            FocusId::About,
            FocusId::OpenPage,
            FocusId::Filter(2),
            FocusId::Row(0),
            FocusId::Row(99),
            FocusId::Action(3),
            FocusId::Key(3, 2),
        ];
        for id in all {
            assert_eq!(FocusId::from_code(id.code()), Some(id), "{id}");
        }
        let mut codes: Vec<i32> = all.iter().map(|i| i.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len(), "codes are unique");
        assert_eq!(FocusId::from_code(0), None);
        assert_eq!(FocusId::from_code(-1), None);
    }

    #[test]
    fn slint_codes_match() {
        // The .slint file repeats the fixed codes in `global F`; they must agree with `code()`.
        let src = include_str!("../../ui/app.slint");
        let f = src
            .split("export global F {")
            .nth(1)
            .unwrap()
            .split('}')
            .next()
            .unwrap();
        let get = |name: &str| -> i32 {
            let line = f
                .lines()
                .find(|l| l.contains(&format!("property <int> {name}:")))
                .unwrap();
            line.split(':')
                .nth(1)
                .unwrap()
                .trim()
                .trim_end_matches(';')
                .parse()
                .unwrap()
        };
        assert_eq!(get("volume"), FocusId::Volume.code());
        assert_eq!(get("chip"), FocusId::DeviceChip.code());
        assert_eq!(get("shuffle"), FocusId::Shuffle.code());
        assert_eq!(get("prev"), FocusId::Prev.code());
        assert_eq!(get("play"), FocusId::Play.code());
        assert_eq!(get("next"), FocusId::Next.code());
        assert_eq!(get("repeat"), FocusId::Repeat.code());
        assert_eq!(get("upnext"), FocusId::UpNext.code());
        assert_eq!(get("back"), FocusId::Back.code());
        assert_eq!(get("search-box"), FocusId::SearchBox.code());
        assert_eq!(get("clear-all"), FocusId::ClearAll.code());
        assert_eq!(get("mini-play"), FocusId::MiniPlay.code());
        assert_eq!(get("play-here"), FocusId::PlayHere.code());
        assert_eq!(get("about"), FocusId::About.code());
        assert_eq!(get("open-page"), FocusId::OpenPage.code());
        assert_eq!(get("filter0"), FocusId::Filter(0).code());
        assert_eq!(get("row0"), FocusId::Row(0).code());
        assert_eq!(get("action0"), FocusId::Action(0).code());
        assert_eq!(get("key0"), FocusId::Key(0, 0).code());
        // recents: the x button of row i has code row(i) + 1000 = action(i)
        assert_eq!(FocusId::Row(7).code() + 1000, FocusId::Action(7).code());
    }

    fn sample() -> Grid {
        let mut g = Grid::new();
        g.row_of(&[
            (FocusId::Shuffle, 72.0),
            (FocusId::Play, 256.0),
            (FocusId::Repeat, 440.0),
        ]);
        g.single(FocusId::UpNext, 256.0);
        g.row_of(&[(FocusId::Filter(0), 64.0), (FocusId::Filter(1), 192.0)]);
        g
    }

    #[test]
    fn left_right_stay_in_row_and_stop_at_edges() {
        let g = sample();
        assert_eq!(
            g.step(FocusId::Play, Dir::Right, 256.0),
            Some(FocusId::Repeat)
        );
        assert_eq!(
            g.step(FocusId::Repeat, Dir::Right, 440.0),
            Some(FocusId::Repeat)
        );
        assert_eq!(
            g.step(FocusId::Shuffle, Dir::Left, 72.0),
            Some(FocusId::Shuffle)
        );
    }

    #[test]
    fn up_down_pick_nearest_column() {
        let g = sample();
        assert_eq!(
            g.step(FocusId::Shuffle, Dir::Down, 72.0),
            Some(FocusId::UpNext)
        );
        assert_eq!(
            g.step(FocusId::UpNext, Dir::Down, 72.0),
            Some(FocusId::Filter(0))
        );
        assert_eq!(
            g.step(FocusId::UpNext, Dir::Down, 256.0),
            Some(FocusId::Filter(1))
        );
        // up from the first row and down from the last row stay put
        assert_eq!(g.step(FocusId::Play, Dir::Up, 256.0), Some(FocusId::Play));
        assert_eq!(
            g.step(FocusId::Filter(1), Dir::Down, 192.0),
            Some(FocusId::Filter(1))
        );
    }

    #[test]
    fn unknown_focus_falls_back_to_first_cell() {
        let g = sample();
        assert_eq!(
            g.step(FocusId::Row(5), Dir::Down, 0.0),
            Some(FocusId::Shuffle)
        );
    }

    #[test]
    fn tab_cycle() {
        assert_eq!(Tab::Devices.next(), Tab::Playing);
        assert_eq!(Tab::Playing.prev(), Tab::Devices);
    }
}
