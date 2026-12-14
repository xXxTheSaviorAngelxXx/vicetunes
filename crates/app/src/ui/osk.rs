//! The on-screen US QWERTY keyboard: layout (from design/Search.dc.html) and text editing.
//!
//! Rows: `qwertyuiop` / `asdfghjkl` / `zxcvbnm` + backspace / `123`, space, Search. The `123` key
//! switches to numbers and symbols (`ABC` brings the letters back).

use super::nav::{Cell, FocusId, Grid};

pub const KEY_H: f32 = 60.0;
pub const ROW_GAP: f32 = 8.0;
pub const KEY_GAP: f32 = 6.0;
pub const LETTER_W: f32 = 39.0;
pub const WIDE_W: f32 = 84.0;
pub const GO_W: f32 = 110.0;
/// Left edge and width of the keyboard container on the phone.
pub const LEFT: f32 = 32.0;
pub const WIDTH: f32 = 448.0;
pub const HEIGHT: f32 = 4.0 * KEY_H + 3.0 * ROW_GAP;
/// Longest query the box takes.
pub const MAX_LEN: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Char(char),
    Backspace,
    Space,
    /// Switch between the letter and the number page.
    Page,
    /// Submit the search.
    Go,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OskKey {
    pub label: String,
    pub action: KeyAction,
    /// Relative to the keyboard container.
    pub x: f32,
    pub w: f32,
    pub row: u8,
    pub col: u8,
}

impl OskKey {
    pub fn id(&self) -> FocusId {
        FocusId::Key(self.row, self.col)
    }
    /// Centre on the phone.
    pub fn cx(&self) -> f32 {
        LEFT + self.x + self.w / 2.0
    }
    /// 0 letter, 1 go, 2 small label, 3 backspace icon (the numbers drive the .slint file).
    pub fn style(&self) -> i32 {
        match self.action {
            KeyAction::Char(_) => 0,
            KeyAction::Go => 1,
            KeyAction::Backspace => 3,
            KeyAction::Space | KeyAction::Page => 2,
        }
    }
}

fn chars_row(row: u8, chars: &str, extra: Option<(&str, KeyAction)>) -> Vec<OskKey> {
    let mut specs: Vec<(String, KeyAction, f32)> = chars
        .chars()
        .map(|c| (c.to_string(), KeyAction::Char(c), LETTER_W))
        .collect();
    if let Some((label, action)) = extra {
        specs.push((label.to_string(), action, WIDE_W));
    }
    let total: f32 = specs.iter().map(|s| s.2).sum::<f32>() + KEY_GAP * (specs.len() as f32 - 1.0);
    let mut x = (WIDTH - total) / 2.0;
    specs
        .into_iter()
        .enumerate()
        .map(|(col, (label, action, w))| {
            let k = OskKey {
                label,
                action,
                x,
                w,
                row,
                col: col as u8,
            };
            x += w + KEY_GAP;
            k
        })
        .collect()
}

/// All keys of a page, row by row.
pub fn layout(numbers: bool) -> Vec<Vec<OskKey>> {
    let (r0, r1, r2) = if numbers {
        ("1234567890", "-/:;()$&@\"", ".,?!'")
    } else {
        ("qwertyuiop", "asdfghjkl", "zxcvbnm")
    };
    let mut rows = vec![
        chars_row(0, r0, None),
        chars_row(1, r1, None),
        chars_row(2, r2, Some(("\u{232B}", KeyAction::Backspace))),
    ];
    let space_w = WIDTH - WIDE_W - GO_W - 2.0 * KEY_GAP;
    rows.push(vec![
        OskKey {
            label: if numbers { "ABC" } else { "123" }.into(),
            action: KeyAction::Page,
            x: 0.0,
            w: WIDE_W,
            row: 3,
            col: 0,
        },
        OskKey {
            label: "space".into(),
            action: KeyAction::Space,
            x: WIDE_W + KEY_GAP,
            w: space_w,
            row: 3,
            col: 1,
        },
        OskKey {
            label: "Search".into(),
            action: KeyAction::Go,
            x: WIDTH - GO_W,
            w: GO_W,
            row: 3,
            col: 2,
        },
    ]);
    rows
}

/// Add the keyboard rows to a focus grid.
pub fn add_to_grid(grid: &mut Grid, numbers: bool) {
    for row in layout(numbers) {
        grid.row(
            row.iter()
                .map(|k| Cell {
                    id: k.id(),
                    cx: k.cx(),
                })
                .collect(),
        );
    }
}

/// Find the key that types `c` on either page: `(numbers_page, key)`.
pub fn find_char(c: char) -> Option<(bool, OskKey)> {
    for numbers in [false, true] {
        for row in layout(numbers) {
            if let Some(k) = row.into_iter().find(|k| k.action == KeyAction::Char(c)) {
                return Some((numbers, k));
            }
        }
    }
    None
}

pub fn key_at(numbers: bool, id: FocusId) -> Option<OskKey> {
    let FocusId::Key(r, c) = id else { return None };
    layout(numbers)
        .into_iter()
        .flatten()
        .find(|k| k.row == r && k.col == c)
}

/// What a key press did to the query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OskEffect {
    None,
    Changed,
    TogglePage,
    Submit,
}

/// Apply a key to the query text.
pub fn press(query: &mut String, action: KeyAction) -> OskEffect {
    match action {
        KeyAction::Char(c) => type_char(query, c),
        KeyAction::Space => type_char(query, ' '),
        KeyAction::Backspace => {
            if query.pop().is_some() {
                OskEffect::Changed
            } else {
                OskEffect::None
            }
        }
        KeyAction::Page => OskEffect::TogglePage,
        KeyAction::Go => OskEffect::Submit,
    }
}

/// Append a character: no leading space, no double space, bounded length.
pub fn type_char(query: &mut String, c: char) -> OskEffect {
    if c == ' ' && (query.is_empty() || query.ends_with(' ')) {
        return OskEffect::None;
    }
    if query.chars().count() >= MAX_LEN || c.is_control() {
        return OskEffect::None;
    }
    query.push(c);
    OskEffect::Changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letter_page_matches_the_design() {
        let rows = layout(false);
        let labels: Vec<String> = rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|k| k.label.clone())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect();
        assert_eq!(labels[0], "q,w,e,r,t,y,u,i,o,p");
        assert_eq!(labels[1], "a,s,d,f,g,h,j,k,l");
        assert_eq!(labels[2], "z,x,c,v,b,n,m,\u{232B}");
        assert_eq!(labels[3], "123,space,Search");
        // design widths: letters 39, backspace and 123 84, Search 110, space takes the rest (242)
        assert_eq!(rows[0][0].w, 39.0);
        assert_eq!(rows[2][7].w, 84.0);
        assert_eq!(rows[3][2].w, 110.0);
        assert_eq!(rows[3][1].w, 242.0);
        // centred rows: ten keys leave 2 px on each side, nine and eight keys 24.5
        assert_eq!(rows[0][0].x, 2.0);
        assert_eq!(rows[1][0].x, 24.5);
        assert_eq!(rows[2][0].x, 24.5);
        // every row ends at the container's right edge minus the same margin it started with
        for r in &rows[..3] {
            let last = r.last().unwrap();
            assert!((last.x + last.w - (WIDTH - r[0].x)).abs() < 0.01);
        }
        assert_eq!(rows[3][2].x + rows[3][2].w, WIDTH);
    }

    #[test]
    fn number_page_has_its_own_keys() {
        let rows = layout(true);
        assert_eq!(rows[0].len(), 10);
        assert_eq!(rows[3][0].label, "ABC");
        assert!(find_char('7').is_some_and(|(numbers, _)| numbers));
        assert!(find_char('k').is_some_and(|(numbers, _)| !numbers));
        assert!(find_char('\u{1F600}').is_none());
    }

    #[test]
    fn typing_and_deleting() {
        let mut q = String::new();
        assert_eq!(
            press(&mut q, KeyAction::Space),
            OskEffect::None,
            "no leading space"
        );
        for c in "night dr".chars() {
            press(
                &mut q,
                if c == ' ' {
                    KeyAction::Space
                } else {
                    KeyAction::Char(c)
                },
            );
        }
        assert_eq!(q, "night dr");
        assert_eq!(press(&mut q, KeyAction::Space), OskEffect::Changed);
        assert_eq!(
            press(&mut q, KeyAction::Space),
            OskEffect::None,
            "no double space"
        );
        assert_eq!(press(&mut q, KeyAction::Backspace), OskEffect::Changed);
        assert_eq!(q, "night dr");
        assert_eq!(press(&mut q, KeyAction::Page), OskEffect::TogglePage);
        assert_eq!(press(&mut q, KeyAction::Go), OskEffect::Submit);
        for _ in 0..20 {
            press(&mut q, KeyAction::Backspace);
        }
        assert_eq!(q, "");
        assert_eq!(press(&mut q, KeyAction::Backspace), OskEffect::None);
    }

    #[test]
    fn length_is_bounded() {
        let mut q = "a".repeat(MAX_LEN);
        assert_eq!(type_char(&mut q, 'b'), OskEffect::None);
        assert_eq!(q.chars().count(), MAX_LEN);
    }

    #[test]
    fn grid_rows_follow_the_keyboard() {
        let mut g = Grid::new();
        add_to_grid(&mut g, false);
        assert_eq!(g.rows.len(), 4);
        assert_eq!(g.rows[0].len(), 10);
        assert_eq!(g.rows[3].len(), 3);
        // the home row is indented half a key, so down from "i" (row 0, col 7) lands on "j" or "k"
        let cx = g.cx_of(FocusId::Key(0, 7)).unwrap();
        let to = g.step(FocusId::Key(0, 7), super::super::nav::Dir::Down, cx);
        assert!(matches!(to, Some(FocusId::Key(1, 6 | 7))), "{to:?}");
    }

    #[test]
    fn styles_for_slint() {
        let rows = layout(false);
        assert_eq!(rows[0][0].style(), 0);
        assert_eq!(rows[2][7].style(), 3);
        assert_eq!(rows[3][0].style(), 2);
        assert_eq!(rows[3][2].style(), 1);
    }
}
