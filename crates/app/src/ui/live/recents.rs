//! The last ten searches, kept in `recent-searches.json` in the app directory so they survive a
//! restart. A damaged or missing file just means an empty list; saving never blocks the UI (the
//! caller does it on a background thread) and never leaves a half-written file behind.

use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE: &str = "recent-searches.json";
pub const MAX: usize = 10;
/// A search longer than this is not worth remembering.
const MAX_LEN: usize = 100;

fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// Normalise one entry: trimmed, whitespace collapsed, bounded. `None` if nothing is left.
pub fn clean(q: &str) -> Option<String> {
    let s = q.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() || s.chars().count() > MAX_LEN {
        None
    } else {
        Some(s)
    }
}

/// Newest first; a repeat (ignoring case) moves to the top instead of being listed twice.
pub fn push(list: &mut Vec<String>, q: &str) {
    let Some(q) = clean(q) else { return };
    list.retain(|x| x.to_lowercase() != q.to_lowercase());
    list.insert(0, q);
    list.truncate(MAX);
}

pub fn load(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path(dir)) else {
        return Vec::new();
    };
    let Ok(raw) = serde_json::from_str::<Vec<String>>(&text) else {
        log::warn!("{FILE} is damaged; starting with no recent searches");
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for q in raw {
        if let Some(q) = clean(&q) {
            if !out.iter().any(|x| x.to_lowercase() == q.to_lowercase()) {
                out.push(q);
            }
        }
        if out.len() == MAX {
            break;
        }
    }
    out
}

/// Write to a temporary file in the same directory, then rename over the old one.
pub fn save(dir: &Path, list: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(
            serde_json::to_string(list)
                .unwrap_or_else(|_| "[]".into())
                .as_bytes(),
        )?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_deduplicated_and_capped_at_ten() {
        let mut l = Vec::new();
        for i in 0..14 {
            push(&mut l, &format!("query {i}"));
        }
        assert_eq!(l.len(), MAX);
        assert_eq!(l[0], "query 13");
        push(&mut l, "  QUERY   8 ");
        assert_eq!(
            l[0], "QUERY 8",
            "a repeat moves to the top (case-insensitive, spaces collapsed)"
        );
        assert_eq!(
            l.iter().filter(|x| x.to_lowercase() == "query 8").count(),
            1
        );
        assert_eq!(l.len(), MAX);
        push(&mut l, "   ");
        push(&mut l, &"x".repeat(500));
        assert_eq!(l[0], "QUERY 8", "blank and absurd entries are ignored");
    }

    #[test]
    fn survives_a_restart_and_tolerates_junk() {
        let d = tempfile::tempdir().unwrap();
        assert!(load(d.path()).is_empty(), "no file yet");
        let mut l = Vec::new();
        for q in ["işıl", "Zażółć", "night drive"] {
            push(&mut l, q);
        }
        save(d.path(), &l).unwrap();
        assert_eq!(load(d.path()), l);
        assert!(
            !d.path().join(format!("{FILE}.tmp")).exists(),
            "no temp file left behind"
        );

        std::fs::write(d.path().join(FILE), "{not json").unwrap();
        assert!(load(d.path()).is_empty());
        std::fs::write(d.path().join(FILE), r#"["a","A","  b  ","",12,"c"]"#).unwrap();
        assert!(
            load(d.path()).is_empty(),
            "wrong element type: ignore the whole file"
        );
        std::fs::write(d.path().join(FILE), r#"["a","A","  b  ","","c"]"#).unwrap();
        assert_eq!(load(d.path()), ["a", "b", "c"]);
        let many: Vec<String> = (0..30).map(|i| format!("q{i}")).collect();
        std::fs::write(d.path().join(FILE), serde_json::to_string(&many).unwrap()).unwrap();
        assert_eq!(load(d.path()).len(), MAX);
    }
}
