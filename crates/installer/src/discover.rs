//! Finding runner folders. Reads folder listings, running programs and one launcher setting;
//! never writes anything and never opens a file other than the Vodka launcher's settings file
//! (for one path) and AmericasLauncher's (for folder paths).

use crate::fsutil::{norm, same_path};
use crate::locations::Locations;
use crate::manifest::Manifest;
use crate::procs::ProcessProbe;
use crate::runner::{self, Family, Runner};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Folders never searched: build output, source trees and data a runner keeps around itself.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".cargo",
    ".github",
    "node_modules",
    "deps",
    "build",
    ".fingerprint",
    "incremental",
    "examples",
    "shaders",
    "shader-replace",
    "crates",
    "apps",
    "docs",
    "launcher",
    "third-party",
    "tools",
    "logs",
    "cache",
    "data",
    "webview",
    "dlss",
    "dlss-int8",
    "fsr",
    "xess",
    "streamline",
    "mfg",
    "d3d12",
    "mods",
    "licenses",
];

/// Most folders listed in one search, so a huge Downloads folder cannot make start-up slow.
const MAX_DIRS_PER_SEARCH: usize = 3000;

struct Collector {
    seen: HashSet<String>,
    list: Vec<Runner>,
}

impl Collector {
    fn add(&mut self, dir: &Path, how: &str) {
        if !dir.is_dir() || !self.seen.insert(norm(dir)) {
            return;
        }
        self.list.push(Runner::from_dir(dir, how));
    }

    /// Adds `dir` only if a runner program is in it.
    fn add_if_runner(&mut self, dir: &Path, how: &str) {
        if runner::find_runner_exe(dir).is_some() {
            self.add(dir, how);
        }
    }
}

/// Folders below `root` (at most `depth` levels down) that directly contain a runner program.
pub fn find_runner_dirs(root: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut budget = MAX_DIRS_PER_SEARCH;
    walk(root, depth, &mut budget, &mut found);
    found
}

fn walk(dir: &Path, depth: usize, budget: &mut usize, found: &mut Vec<PathBuf>) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if runner::find_runner_exe(dir).is_some() {
        // A runner folder: its subfolders are its own business.
        found.push(dir.to_path_buf());
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            !SKIP_DIRS.contains(&n.as_str())
        })
        .map(|e| e.path())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        walk(&sub, depth - 1, budget, found);
    }
}

/// The program path in the Vodka launcher's settings (`paths.larpExe`), if it has one.
fn vodka_launcher_runner_dir(loc: &Locations) -> Option<PathBuf> {
    let file = loc
        .appdata
        .join("app.skuza.vodka")
        .join("launcher-config.json");
    let text = std::fs::read_to_string(file).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let exe = v.get("paths")?.get("larpExe")?.as_str()?;
    Path::new(exe).parent().map(Path::to_path_buf)
}

/// Folder paths named in AmericasLauncher's settings file (any text value that is a folder).
fn americas_launcher_folders(root: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(root.join("config.json")) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text)
    else {
        return Vec::new();
    };
    map.values()
        .filter_map(|v| v.as_str())
        .filter(|s| s.len() > 3 && s.as_bytes().get(1) == Some(&b':'))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect()
}

/// Everything that looks like a runner folder, best sources first: running programs, the Vodka
/// launcher's setting, AmericasLauncher's folders, runners already set up here, per-user mods
/// folders of the VIctory family, then common places where a runner gets unpacked.
pub fn discover(
    loc: &Locations,
    procs: &dyn ProcessProbe,
    manifest: Option<&Manifest>,
) -> Vec<Runner> {
    let mut c = Collector {
        seen: HashSet::new(),
        list: Vec::new(),
    };

    for p in procs.list() {
        let Some(dir) = p.path.as_deref().and_then(Path::parent) else {
            continue;
        };
        if runner::is_runner_exe_name(&p.name) {
            c.add(dir, "running now");
        } else if runner::is_launcher_exe_name(&p.name) {
            c.add_if_runner(dir, "next to a running launcher");
        }
    }

    if let Some(dir) = vodka_launcher_runner_dir(loc) {
        c.add_if_runner(&dir, "Vodka launcher settings");
    }

    let americas = loc.local_appdata.join("AmericasLauncher");
    if americas.is_dir() {
        for d in find_runner_dirs(&americas.join("sources"), 4) {
            c.add(&d, "AmericasLauncher");
        }
        for folder in americas_launcher_folders(&americas) {
            for d in find_runner_dirs(&folder, 3) {
                c.add(&d, "AmericasLauncher");
            }
        }
    }

    if let Some(m) = manifest {
        for d in m.runner_dirs() {
            c.add(&d, "set up before");
        }
    }

    for (name, how) in [
        ("larp", "per-user mods folder"),
        ("victory", "per-user mods folder"),
        ("darner", "per-user mods folder"),
    ] {
        let dir = loc.local_appdata.join(name);
        let victory = runner::VICTORY_FAMILY_EXES
            .iter()
            .any(|e| e.starts_with(name));
        if dir.join("mods").is_dir() || (victory && dir.is_dir()) {
            c.add(&dir, how);
        }
    }

    let places = [
        (loc.userprofile.join("Downloads"), 2),
        (loc.userprofile.join("Desktop"), 2),
        (loc.userprofile.join("Documents"), 2),
        (loc.local_appdata.join("Programs"), 2),
    ];
    for (root, depth) in places {
        for d in find_runner_dirs(&root, depth) {
            c.add(&d, "found in a common folder");
        }
    }
    c.list
}

/// A folder the player pointed at: itself or, failing that, a runner folder a little way below it.
pub fn resolve_chosen_folder(dir: &Path) -> Option<Runner> {
    if !dir.is_dir() {
        return None;
    }
    if let Some(inside) = find_runner_dirs(dir, 2).into_iter().next() {
        if !same_path(&inside, dir) {
            return Some(Runner::from_dir(&inside, "chosen by you"));
        }
    }
    Some(Runner::from_dir(dir, "chosen by you"))
}

/// A short label for the family, for the list.
pub fn family_label(f: Family) -> &'static str {
    match f {
        Family::Larp => "LarpCity family",
        Family::Victory => "VIctory family",
        Family::Unknown => "unknown runner",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::{ProcInfo, StaticProcesses};

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"MZ").unwrap();
    }

    fn names(list: &[Runner]) -> Vec<String> {
        list.iter().map(|r| norm(&r.dir)).collect()
    }

    #[test]
    fn finds_americas_launcher_source_builds_but_not_their_build_junk() {
        let d = tempfile::tempdir().unwrap();
        let loc = Locations::below(d.path());
        let rel = loc
            .local_appdata
            .join("AmericasLauncher/sources/vodka/target/release");
        touch(&rel.join("vodka.exe"));
        touch(&rel.join("deps/vodka.exe")); // build junk: never listed
        touch(
            &loc.local_appdata
                .join("AmericasLauncher/sources/custom/target/release/larp.exe"),
        );
        touch(
            &loc.local_appdata
                .join("AmericasLauncher/sources/vodka/crates/x/vodka.exe"),
        );
        let found = discover(&loc, &crate::procs::NoProcesses, None);
        assert_eq!(found.len(), 2, "{:?}", names(&found));
        assert!(found.iter().all(|r| r.found_by == "AmericasLauncher"));
        assert!(found
            .iter()
            .any(|r| r.exe.as_ref().unwrap().ends_with("vodka.exe")));
    }

    #[test]
    fn americas_launcher_settings_can_name_other_folders() {
        let d = tempfile::tempdir().unwrap();
        let loc = Locations::below(d.path());
        let elsewhere = d.path().join("Games/Runners/gimzzy-4.5");
        touch(&elsewhere.join("gimzzy.exe"));
        let al = loc.local_appdata.join("AmericasLauncher");
        std::fs::create_dir_all(&al).unwrap();
        std::fs::write(
            al.join("config.json"),
            format!(
                "{{\"CnfFolder\":{},\"Language\":\"en\",\"AutoUpdate\":true,\"GameFolder\":\"Z:\\\\no\\\\such\"}}",
                serde_json::to_string(&elsewhere.parent().unwrap().to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        let found = discover(&loc, &crate::procs::NoProcesses, None);
        assert_eq!(names(&found), vec![norm(&elsewhere)]);
    }

    #[test]
    fn running_programs_and_launchers_point_at_their_folders() {
        let d = tempfile::tempdir().unwrap();
        let loc = Locations::below(d.path());
        let a = d.path().join("A");
        let b = d.path().join("B");
        let c = d.path().join("C"); // a launcher with no runner beside it
        touch(&a.join("vodka.exe"));
        touch(&b.join("vodka.exe"));
        touch(&c.join("some-launcher.exe"));
        let procs = StaticProcesses(vec![
            ProcInfo {
                pid: 1,
                name: "vodka.exe".into(),
                path: Some(a.join("vodka.exe")),
            },
            ProcInfo {
                pid: 2,
                name: "vodka-launcher.exe".into(),
                path: Some(b.join("vodka-launcher.exe")),
            },
            ProcInfo {
                pid: 3,
                name: "some-launcher.exe".into(),
                path: Some(c.join("some-launcher.exe")),
            },
            ProcInfo {
                pid: 4,
                name: "notepad.exe".into(),
                path: Some(d.path().join("notepad.exe")),
            },
            ProcInfo {
                pid: 5,
                name: "vodka.exe".into(),
                path: None,
            },
        ]);
        let found = discover(&loc, &procs, None);
        assert_eq!(names(&found), vec![norm(&a), norm(&b)]);
        assert_eq!(found[0].found_by, "running now");
        assert_eq!(found[1].found_by, "next to a running launcher");
    }

    #[test]
    fn the_vodka_launcher_setting_is_followed() {
        let d = tempfile::tempdir().unwrap();
        let loc = Locations::below(d.path());
        let home = d.path().join("elsewhere/vodka-win64");
        touch(&home.join("vodka.exe"));
        let cfg = loc.appdata.join("app.skuza.vodka/launcher-config.json");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        let exe = serde_json::to_string(&home.join("vodka.exe").to_string_lossy()).unwrap();
        std::fs::write(
            &cfg,
            format!("{{\"paths\":{{\"larpExe\":{exe},\"gameDir\":\"x\"}}}}"),
        )
        .unwrap();
        let found = discover(&loc, &crate::procs::NoProcesses, None);
        assert_eq!(names(&found), vec![norm(&home)]);
        assert_eq!(found[0].found_by, "Vodka launcher settings");
    }

    #[test]
    fn common_places_are_searched_two_levels_deep_and_deduplicated() {
        let d = tempfile::tempdir().unwrap();
        let loc = Locations::below(d.path());
        touch(&loc.userprofile.join("Downloads/vodka-win64/vodka.exe"));
        touch(
            &loc.userprofile
                .join("Downloads/zip-name/vodka-win64/larp.exe"),
        );
        touch(&loc.userprofile.join("Downloads/a/b/c/vodka.exe")); // too deep
        touch(&loc.userprofile.join("Desktop/other/readme.txt"));
        let found = discover(&loc, &crate::procs::NoProcesses, None);
        assert_eq!(found.len(), 2, "{:?}", names(&found));
    }

    #[test]
    fn per_user_mods_folders_and_earlier_installs() {
        let d = tempfile::tempdir().unwrap();
        let loc = Locations::below(d.path());
        std::fs::create_dir_all(loc.local_appdata.join("larp/data")).unwrap(); // data only: no mods folder
        std::fs::create_dir_all(loc.local_appdata.join("darner/mods")).unwrap();
        std::fs::create_dir_all(loc.local_appdata.join("victory")).unwrap();
        let before = d.path().join("old/vodka");
        touch(&before.join("vodka.exe"));
        let mut m = Manifest::new("0.1.0", "t");
        m.add_runner(&before, "t");
        m.add_runner(&d.path().join("gone"), "t"); // deleted since: not listed
        let found = discover(&loc, &crate::procs::NoProcesses, Some(&m));
        let n = names(&found);
        assert_eq!(n.len(), 3, "{n:?}");
        assert!(n.contains(&norm(&before)));
        assert!(n.contains(&norm(&loc.local_appdata.join("darner"))));
        assert!(n.contains(&norm(&loc.local_appdata.join("victory"))));
        assert!(found.iter().any(|r| r.family == Family::Victory));
    }

    #[test]
    fn a_chosen_folder_may_be_the_unpack_folder_one_level_above() {
        let d = tempfile::tempdir().unwrap();
        let inner = d.path().join("zipname/vodka-win64");
        touch(&inner.join("vodka.exe"));
        let r = resolve_chosen_folder(&d.path().join("zipname")).unwrap();
        assert!(same_path(&r.dir, &inner));
        let r = resolve_chosen_folder(&inner).unwrap();
        assert!(same_path(&r.dir, &inner));
        // A folder with no runner program is accepted as it is.
        let empty = d.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let r = resolve_chosen_folder(&empty).unwrap();
        assert!(same_path(&r.dir, &empty) && r.exe.is_none());
        assert!(resolve_chosen_folder(&d.path().join("nope")).is_none());
    }

    #[test]
    fn a_big_folder_does_not_run_away() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..50 {
            std::fs::create_dir_all(d.path().join(format!("dir{i:03}/sub"))).unwrap();
        }
        touch(&d.path().join("dir049/sub/vodka.exe"));
        assert_eq!(find_runner_dirs(d.path(), 3).len(), 1);
    }
}
