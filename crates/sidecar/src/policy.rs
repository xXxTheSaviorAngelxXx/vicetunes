//! The decisions of the sidecar that need no operating system: which processes it acts in, where
//! the app is, when to restart it and when to rotate the log. Unit-tested.

use alloc::string::String;
use alloc::vec::Vec;

/// File name of the app.
pub const APP_EXE: &str = "vicetunes.exe";
/// Most restarts after crashes within one game session (the counter resets after a healthy run).
pub const MAX_RESTARTS: u32 = 3;
/// An app that ran this long counts as healthy: earlier crashes are forgotten.
pub const HEALTHY_RUN_MS: u64 = 120_000;
/// Delay before the first restart; it doubles for each further one, capped at one minute.
pub const DEFAULT_RESTART_BASE_MS: u32 = 2_000;
/// `shim.log` and `app.log` are replaced by a fresh file when they reach this size; one older
/// generation is kept (`.1`), so each log needs at most twice this much disk.
pub const LOG_MAX_BYTES: i64 = 128 * 1024;
/// Exit code of the app when another phone app owns the phone (`docs/protocol.md` section 7).
pub const EXIT_PHONE_IN_USE: u32 = 3;
/// Pseudo exit code for "the process could not be started".
pub const EXIT_SPAWN_FAILED: u32 = 0xFFFF_FFFE;

/// Name parts of the processes that load mods: the LarpCity family of runners, the VIctory
/// family and the game itself.
const RUNNER_NAMES: &[&str] = &[
    "vodka",
    "larp",
    "gimzzy",
    "cnf",
    "victory",
    "darner",
    "minixs",
    "foxhound",
    "oceandrive",
    "vesper",
    "leila",
    "game_",
    "gta",
];

/// Name parts of programs that are never a game: launchers, installers, updaters.
const NOT_A_GAME: &[&str] = &[
    "launcher",
    "setup",
    "install",
    "update",
    "uninstall",
    "crash",
    "helper",
];

/// Whether a process with this executable file name is a game runner, where the sidecar may start
/// the app. `extra` is the `VICETUNES_SHIM_HOSTS` list (`;` separated exact names, any case),
/// which allows other names for tests and unusual setups.
pub fn is_runner_process(file_name: &str, extra: &str) -> bool {
    let name = lower(file_name);
    if extra
        .split(';')
        .map(|n| lower(n.trim()))
        .any(|n| !n.is_empty() && n == name)
    {
        return true;
    }
    if !name.ends_with(".exe") {
        return false;
    }
    if NOT_A_GAME.iter().any(|w| name.contains(w)) {
        return false;
    }
    RUNNER_NAMES.iter().any(|w| name.contains(w))
}

fn lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// The last component of a path (either separator).
pub fn file_name_of(path: &[u16]) -> String {
    let start = path
        .iter()
        .rposition(|&c| c == u16::from(b'\\') || c == u16::from(b'/'))
        .map_or(0, |i| i + 1);
    String::from_utf16_lossy(&path[start..])
}

/// The directory the app lives in: `%VICETUNES_HOME%`, else `%LOCALAPPDATA%\ViceTunes`.
pub fn app_dir(home: Option<&[u16]>, local_app_data: Option<&[u16]>) -> Option<Vec<u16>> {
    if let Some(h) = home.filter(|h| !h.is_empty()) {
        return Some(trim_trailing_separators(h).to_vec());
    }
    let base = local_app_data.filter(|b| !b.is_empty())?;
    Some(join(trim_trailing_separators(base), "ViceTunes"))
}

fn trim_trailing_separators(p: &[u16]) -> &[u16] {
    let mut end = p.len();
    while end > 3 && (p[end - 1] == u16::from(b'\\') || p[end - 1] == u16::from(b'/')) {
        end -= 1;
    }
    &p[..end]
}

/// `dir` + `\` + `name`, as UTF-16 without a terminator.
pub fn join(dir: &[u16], name: &str) -> Vec<u16> {
    let mut out = dir.to_vec();
    if !out.ends_with(&[u16::from(b'\\')]) {
        out.push(u16::from(b'\\'));
    }
    out.extend(name.encode_utf16());
    out
}

/// What to do after the app ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Stop(&'static str),
    Restart { delay_ms: u32 },
}

/// Limited restart after a crash: a normal exit or "phone in use" is final, a crash is retried a
/// few times with growing delays.
pub struct RestartPolicy {
    crashes: u32,
    base_ms: u32,
}

impl RestartPolicy {
    pub fn new(base_ms: u32) -> RestartPolicy {
        RestartPolicy {
            crashes: 0,
            base_ms: base_ms.max(1),
        }
    }

    pub fn on_exit(&mut self, exit_code: u32, lived_ms: u64) -> Decision {
        match exit_code {
            0 => return Decision::Stop("the app exited normally"),
            EXIT_PHONE_IN_USE => return Decision::Stop("another phone app owns the phone"),
            _ => {}
        }
        if lived_ms >= HEALTHY_RUN_MS {
            self.crashes = 0;
        }
        self.crashes += 1;
        if self.crashes > MAX_RESTARTS {
            return Decision::Stop("the app keeps failing; giving up until the game restarts");
        }
        let shift = (self.crashes - 1).min(16);
        Decision::Restart {
            delay_ms: self.base_ms.saturating_mul(1 << shift).min(60_000),
        }
    }
}

/// Whether a log of this size is replaced by a fresh one before the next line.
pub fn needs_rotation(size: i64) -> bool {
    size >= LOG_MAX_BYTES
}

/// `YYYY-MM-DD HH:MM:SS.mmm`
pub fn format_stamp(y: u16, mo: u16, d: u16, h: u16, mi: u16, s: u16, ms: u16) -> String {
    alloc::format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{ms:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn runners_are_accepted() {
        for n in [
            "vodka.exe",
            "Vodka.EXE",
            "larp.exe",
            "larp-amd.exe",
            "GIMZZY.exe",
            "victory.exe",
            "darner.exe",
            "game_scarlett_master.exe",
            "cnf-larp.exe",
        ] {
            assert!(is_runner_process(n, ""), "{n}");
        }
    }

    #[test]
    fn launchers_and_others_are_refused() {
        for n in [
            "vodka-launcher.exe",
            "VODKA-Launcher.exe",
            "AmericasLauncher.exe",
            "ViceLauncher.exe",
            "Install-ViceTunes.exe",
            "VODKA-Setup.exe",
            "explorer.exe",
            "notepad.exe",
            "rundll32.exe",
            "vicetunes.exe",
            "larp-updater.exe",
            "vodka.dll",
            "vodka",
        ] {
            assert!(!is_runner_process(n, ""), "{n}");
        }
    }

    #[test]
    fn extra_hosts_allow_exact_names_only() {
        assert!(is_runner_process("Fancy.exe", "other.exe; fancy.EXE"));
        assert!(!is_runner_process("fancy2.exe", "other.exe; fancy.exe"));
        // The list can allow what the built-in rule refuses (tests rely on this).
        assert!(is_runner_process("my-launcher.exe", "my-launcher.exe"));
        assert!(!is_runner_process("fancy.exe", ";;"));
    }

    #[test]
    fn app_dir_prefers_home_then_local_app_data() {
        let home = w("D:\\vt\\");
        let local = w("C:\\Users\\x\\AppData\\Local");
        assert_eq!(app_dir(Some(&home), Some(&local)), Some(w("D:\\vt")));
        assert_eq!(
            app_dir(Some(&[]), Some(&local)),
            Some(w("C:\\Users\\x\\AppData\\Local\\ViceTunes"))
        );
        assert_eq!(
            app_dir(None, Some(&local)),
            Some(w("C:\\Users\\x\\AppData\\Local\\ViceTunes"))
        );
        assert_eq!(app_dir(None, None), None);
        assert_eq!(app_dir(None, Some(&[])), None);
        // A drive root keeps its backslash.
        assert_eq!(app_dir(Some(&w("C:\\")), None), Some(w("C:\\")));
    }

    #[test]
    fn join_and_file_name() {
        assert_eq!(join(&w("C:\\a"), "b.exe"), w("C:\\a\\b.exe"));
        assert_eq!(join(&w("C:\\"), "b.exe"), w("C:\\b.exe"));
        assert_eq!(file_name_of(&w("C:\\Games\\Vodka\\vodka.exe")), "vodka.exe");
        assert_eq!(file_name_of(&w("vodka.exe")), "vodka.exe");
        assert_eq!(file_name_of(&w("C:/x/larp.exe")), "larp.exe");
    }

    #[test]
    fn normal_exit_and_phone_in_use_are_final() {
        let mut p = RestartPolicy::new(100);
        assert!(matches!(p.on_exit(0, 10), Decision::Stop(_)));
        assert!(matches!(
            p.on_exit(EXIT_PHONE_IN_USE, 10),
            Decision::Stop(_)
        ));
    }

    #[test]
    fn crashes_restart_with_growing_delays_then_give_up() {
        let mut p = RestartPolicy::new(100);
        assert_eq!(
            p.on_exit(0xC000_0005, 500),
            Decision::Restart { delay_ms: 100 }
        );
        assert_eq!(p.on_exit(1, 500), Decision::Restart { delay_ms: 200 });
        assert_eq!(
            p.on_exit(EXIT_SPAWN_FAILED, 0),
            Decision::Restart { delay_ms: 400 }
        );
        assert!(matches!(p.on_exit(1, 500), Decision::Stop(_)));
    }

    #[test]
    fn a_healthy_run_forgets_old_crashes() {
        let mut p = RestartPolicy::new(100);
        p.on_exit(1, 10);
        p.on_exit(1, 10);
        p.on_exit(1, 10);
        assert_eq!(
            p.on_exit(1, HEALTHY_RUN_MS),
            Decision::Restart { delay_ms: 100 }
        );
    }

    #[test]
    fn delay_is_capped() {
        let mut p = RestartPolicy::new(40_000);
        assert_eq!(p.on_exit(1, 0), Decision::Restart { delay_ms: 40_000 });
        assert_eq!(p.on_exit(1, 0), Decision::Restart { delay_ms: 60_000 });
    }

    #[test]
    fn log_rotation_threshold() {
        assert!(!needs_rotation(0));
        assert!(!needs_rotation(LOG_MAX_BYTES - 1));
        assert!(needs_rotation(LOG_MAX_BYTES));
    }

    #[test]
    fn stamp_format() {
        assert_eq!(
            format_stamp(2026, 12, 3, 4, 5, 6, 7),
            "2026-12-03 04:05:06.007"
        );
    }
}
