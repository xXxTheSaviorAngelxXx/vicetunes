//! Hides the Windows user name in text that a player may paste into a bug report.

/// Replaces the user name inside `...\Users\<name>\...` and any other whole-word occurrence of the
/// player's name with `<user>`.
pub struct Masker {
    user: String,
}

impl Masker {
    pub fn new(user_name: &str) -> Masker {
        Masker {
            user: user_name.to_string(),
        }
    }

    pub fn mask(&self, text: &str) -> String {
        // The known name first (it may contain spaces), then any other `\Users\<name>` folder.
        let step1 = replace_word_ci(text, &self.user, "<user>");
        mask_users_segment(&step1)
    }
}

/// `C:\Users\Anna\x` -> `C:\Users\<user>\x` (also with `/`). Leaves `Public`, `Default` and
/// `All Users` alone: they say nothing about the player.
fn mask_users_segment(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &lower[i..];
        let hit = ["\\users\\", "/users/"]
            .iter()
            .find(|p| rest.starts_with(**p));
        if let Some(p) = hit {
            let seg_start = i + p.len();
            out.push_str(&text[i..seg_start]);
            let seg_end = text[seg_start..]
                .find(['\\', '/', '"', '\'', ' ', '\r', '\n', ',', ';'])
                .map_or(text.len(), |n| seg_start + n);
            let seg = &text[seg_start..seg_end];
            let keep = ["public", "default", "default user", "all users"];
            if seg.is_empty()
                || keep.contains(&seg.to_ascii_lowercase().as_str())
                || seg == "<user>"
            {
                out.push_str(seg);
            } else {
                out.push_str("<user>");
            }
            i = seg_end;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn replace_word_ci(text: &str, word: &str, with: &str) -> String {
    // Short names ("a", "me") would mangle ordinary words.
    if word.chars().count() < 3 {
        return text.to_string();
    }
    let lower = text.to_lowercase();
    let w = word.to_lowercase();
    if lower.len() != text.len() {
        return text.to_string(); // case folding changed byte lengths; do not risk misaligned slices
    }
    let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if lower[i..].starts_with(&w) {
            let before = text[..i].chars().next_back();
            let after = text[i + w.len()..].chars().next();
            if !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char) {
                out.push_str(with);
                i += w.len();
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_folders_are_masked() {
        let m = Masker::new("Anna");
        assert_eq!(
            m.mask(r"C:\Users\Anna\AppData\Local\ViceTunes\shim.log"),
            r"C:\Users\<user>\AppData\Local\ViceTunes\shim.log"
        );
        assert_eq!(m.mask("D:/Users/Bob Smith/x"), "D:/Users/<user> Smith/x");
        assert_eq!(
            m.mask(r"C:\Users\Public\Desktop"),
            r"C:\Users\Public\Desktop"
        );
        assert_eq!(m.mask(r"c:\USERS\anna"), r"c:\USERS\<user>");
    }

    #[test]
    fn the_name_is_masked_elsewhere_but_only_as_a_word() {
        let m = Masker::new("Anna");
        assert_eq!(
            m.mask("owner ANNA, session of anna."),
            "owner <user>, session of <user>."
        );
        assert_eq!(
            m.mask("Annabelle and Joanna stay"),
            "Annabelle and Joanna stay"
        );
        assert_eq!(Masker::new("Al").mask("Al is a name"), "Al is a name");
        assert_eq!(Masker::new("").mask("nothing"), "nothing");
    }

    #[test]
    fn non_ascii_text_survives() {
        let m = Masker::new("Zoë");
        assert_eq!(m.mask(r"C:\Users\Zoë\Müzik\x"), r"C:\Users\<user>\Müzik\x");
        assert_eq!(m.mask("héllo wörld"), "héllo wörld");
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    #[test]
    fn a_name_with_a_space_is_hidden_completely() {
        let m = Masker::new("Annabel Quinn");
        assert_eq!(
            m.mask(r"C:\Users\Annabel Quinn\AppData\Local\x and Annabel Quinn's folder"),
            r"C:\Users\<user>\AppData\Local\x and <user>'s folder"
        );
        // Another account's folder is hidden too.
        assert_eq!(
            m.mask(r"C:\Users\Other One\Desktop"),
            r"C:\Users\<user> One\Desktop"
        );
    }
}
