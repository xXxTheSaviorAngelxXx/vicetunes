//! Which characters the phone UI can draw.
//!
//! Slint embeds glyphs at build time, one set for the whole UI, and only for the characters listed
//! in `ui/app.slint` (see the comment above the two hidden `Text` elements in `PhoneWindow`). A
//! character outside that set would be drawn as nothing at all, which looks like a bug, so every
//! string goes through [`clean`] on its way to the screen: unsupported characters become `?`
//! (a run of them becomes a single `?`) and control characters become spaces.
//!
//! Supported: ASCII, Latin-1 and Latin Extended-A (U+00A0-U+017F: Turkish, Polish, Czech, Hungarian,
//! Nordic, Baltic, Romanian, ...), Romanian comma-below letters, Greek, Cyrillic and common
//! punctuation. Not supported: Vietnamese stacked accents, CJK, Korean, Arabic, Hebrew, Thai,
//! Devanagari and emoji. A title written only in those scripts shows as `?`.

use std::borrow::Cow;

/// Inclusive ranges that are embedded. Keep in step with `app.slint` (a test checks it).
pub const EMBEDDED: &[(u32, u32)] = &[
    (0x20, 0x7E),
    (0xA0, 0xAC),
    (0xAE, 0x17F),
    (0x218, 0x21B),
    (0x386, 0x386),
    (0x388, 0x38A),
    (0x38C, 0x38C),
    (0x38E, 0x3CE),
    (0x400, 0x45F),
    (0x490, 0x491),
];

/// Single punctuation and symbols that are embedded in addition to [`EMBEDDED`].
pub const EMBEDDED_EXTRA: &str = "‐‑‒–—―‘’‚“”„†‡•…‰′″‹›€₺₽№™←→×÷";

pub fn is_drawable(c: char) -> bool {
    let u = c as u32;
    EMBEDDED.iter().any(|&(a, b)| (a..=b).contains(&u)) || EMBEDDED_EXTRA.contains(c)
}

/// `s` with every undrawable character replaced (runs collapse into one `?`). Returns the input
/// untouched (no allocation) when it is already fine, which is nearly always.
pub fn clean(s: &str) -> Cow<'_, str> {
    if s.chars().all(is_drawable) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut in_bad_run = false;
    for c in s.chars() {
        if is_drawable(c) {
            out.push(c);
            in_bad_run = false;
        } else if c.is_control() || c == '\u{ad}' || ('\u{200b}'..='\u{200f}').contains(&c) {
            // tabs, newlines, soft hyphens and zero-width marks: spacing, not a missing letter
            if c.is_control() && !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            // a lone combining accent etc. falls through to `?` below
        } else if !in_bad_run {
            out.push('?');
            in_bad_run = true;
        }
    }
    Cow::Owned(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_text_is_not_touched() {
        for s in [
            "Işıl Işıl Gönül Çağrısı",
            "ŞĞİÜÖÇ şğıüöç",
            "Zażółć gęślą jaźń",
            "Příliš žluťoučký kůň",
            "Árvíztűrő tükörfúrógép",
            "Ș ș Ț ț",
            "Группа крови",
            "Καλημέρα κόσμε",
            "AC/DC – Back in Black “live” … 2€ №1",
        ] {
            assert!(matches!(clean(s), Cow::Borrowed(_)), "{s}");
        }
    }

    #[test]
    fn other_scripts_become_a_question_mark_not_blanks() {
        assert_eq!(clean("夜に駆ける"), "?");
        assert_eq!(clean("YOASOBI 夜に駆ける"), "YOASOBI ?");
        assert_eq!(clean("사랑해 Dynamite"), "? Dynamite");
        assert_eq!(clean("مرحبا"), "?");
        assert_eq!(clean("Mix 🎵🔥 emoji"), "Mix ? emoji");
        assert_eq!(clean("a\tb\nc"), "a b c");
        assert_eq!(clean("trailing\n"), "trailing");
        assert_eq!(clean("Zero\u{200b}width"), "Zerowidth");
    }

    /// The characters in `app.slint` and the ranges here must be the same set, otherwise either
    /// real letters turn into `?` or invisible ones slip through.
    #[test]
    fn the_font_charset_in_app_slint_matches() {
        let slint =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/app.slint")).unwrap();
        let line = slint
            .lines()
            .find(|l| l.trim_start().starts_with("text: \"") && l.contains("ÀÁÂ"))
            .expect("charset line");
        let set: std::collections::BTreeSet<char> = line.chars().collect();
        for &(a, b) in EMBEDDED {
            for u in a..=b {
                let c = char::from_u32(u).unwrap();
                if c.is_ascii() {
                    continue; // Slint always embeds ASCII
                }
                assert!(set.contains(&c), "U+{u:04X} {c} is not listed in app.slint");
            }
        }
        for c in EMBEDDED_EXTRA.chars() {
            assert!(set.contains(&c), "{c} is not listed in app.slint");
        }
        for c in set
            .iter()
            .filter(|c| !c.is_ascii() && **c != '"' && !c.is_whitespace())
        {
            if !line.trim_start().starts_with("text:") {
                continue;
            }
            assert!(
                is_drawable(*c),
                "app.slint lists {c} (U+{:04X}) but text.rs says it is not drawable",
                *c as u32
            );
        }
    }
}
