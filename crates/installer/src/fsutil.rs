//! Small file helpers: path comparison, hashing and copying through a temporary name.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// A path as a comparison key: lower case, backslashes, no trailing separator. Windows paths are
/// case-insensitive, and the installer never trusts `canonicalize` (UNC prefixes, junctions).
pub fn norm(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('/', "\\").to_lowercase();
    if let Some(rest) = s.strip_prefix("\\\\?\\") {
        s = rest.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

/// Whether `path` is `dir` or inside it.
pub fn is_within(path: &Path, dir: &Path) -> bool {
    let (p, d) = (norm(path), norm(dir));
    p == d || p.starts_with(&format!("{}\\", d.trim_end_matches('\\')))
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Copies `src` to `dst` by writing `dst` + `.vt-new` first and renaming it over `dst`, so a
/// failure never leaves half a file under the real name. Creates the parent folder.
pub fn copy_replace(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp_name = dst.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".vt-new");
    let tmp: PathBuf = dst.with_file_name(tmp_name);
    let result = std::fs::copy(src, &tmp).and_then(|_| std::fs::rename(&tmp, dst));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_ignores_case_separators_and_trailing_slash() {
        assert_eq!(norm(Path::new("C:/Games/Vodka/")), "c:\\games\\vodka");
        assert_eq!(norm(Path::new("c:\\GAMES\\vodka")), "c:\\games\\vodka");
        assert_eq!(norm(Path::new("\\\\?\\C:\\x")), "c:\\x");
        assert_eq!(norm(Path::new("C:\\")), "c:\\");
        assert!(same_path(Path::new("C:/A/B"), Path::new("c:\\a\\b\\")));
    }

    #[test]
    fn within_is_a_whole_component_match() {
        assert!(is_within(
            Path::new("C:\\a\\b\\c.exe"),
            Path::new("c:\\A\\B")
        ));
        assert!(is_within(Path::new("C:\\a\\b"), Path::new("C:\\a\\b")));
        assert!(!is_within(
            Path::new("C:\\a\\bb\\c.exe"),
            Path::new("C:\\a\\b")
        ));
    }

    #[test]
    fn sha256_known_value() {
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(sha256_file(&f).unwrap(), sha256_bytes(b"abc"));
    }

    #[test]
    fn copy_replace_replaces_and_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("sub").join("b"));
        std::fs::write(&a, b"one").unwrap();
        copy_replace(&a, &b).unwrap();
        std::fs::write(&a, b"two").unwrap();
        copy_replace(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
        assert!(!d.path().join("sub").join("b.vt-new").exists());
        // A missing source leaves the destination alone.
        assert!(copy_replace(&d.path().join("nope"), &b).is_err());
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
    }
}
