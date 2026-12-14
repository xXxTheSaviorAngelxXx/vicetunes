//! `Install-ViceTunes.exe doctor`: looks at the whole chain (app, plugin, runner, switches, shared
//! memory, logs) and says in plain words what is fine and what to do about what is not.
//!
//! The output may be pasted into a bug report: the only personal data in it is folder paths, and
//! the Windows user name is hidden in those.

use crate::envstore::EnvStore;
use crate::fsutil::sha256_file;
use crate::install::{self, ENV_FLAGS};
use crate::locations::Locations;
use crate::manifest::Manifest;
use crate::mask::Masker;
use crate::procs::ProcessProbe;
use crate::runner::{self, Runner};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Info,
    Warn,
    Fail,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub verdict: Verdict,
    pub title: String,
    pub detail: String,
    pub fix: Option<String>,
}

fn check(verdict: Verdict, title: &str, detail: impl Into<String>, fix: Option<&str>) -> Check {
    Check {
        verdict,
        title: title.to_string(),
        detail: detail.into(),
        fix: fix.map(str::to_string),
    }
}

pub struct DoctorInput<'a> {
    pub loc: &'a Locations,
    pub procs: &'a dyn ProcessProbe,
    pub env: &'a dyn EnvStore,
    /// The shared-memory names to inspect (`--instance` changes them, for tests).
    pub names: vphone_proto::Names,
    /// Environment variables of this process that matter (`VICETUNES_HOME`, `LARP_NO_MODS`, ...).
    pub process_env: Vec<(String, String)>,
}

fn human_size(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", n.div_ceil(1024))
    }
}

pub fn run(input: &DoctorInput<'_>) -> Vec<Check> {
    let mut out = Vec::new();
    let loc = input.loc;
    let manifest = match install::load_manifest(loc) {
        Ok(m) => m,
        Err(e) => {
            out.push(check(
                Verdict::Fail,
                "Install record",
                e.to_string(),
                Some("Run Install-ViceTunes.exe again and choose Repair (or Uninstall, then Install)."),
            ));
            None
        }
    };

    // Install record and app
    match &manifest {
        Some(m) => out.push(check(
            Verdict::Ok,
            "Install record",
            format!(
                "installed by installer {}, last changed {}; {} game folder(s) set up",
                m.installer_version,
                m.updated_at,
                m.runners.len()
            ),
            None,
        )),
        None if out.is_empty() => out.push(check(
            Verdict::Fail,
            "Install record",
            "ViceTunes has not been installed with this installer (no install record).",
            Some("Run Install-ViceTunes.exe and choose Install."),
        )),
        None => {}
    }
    let app = loc.app_home().join(install::APP_EXE);
    if app.is_file() {
        let size = std::fs::metadata(&app).map(|m| m.len()).unwrap_or(0);
        let recorded = manifest.as_ref().and_then(|m| m.file(&app));
        match (recorded, sha256_file(&app)) {
            (Some(r), Ok(h)) if r.sha256 != h => out.push(check(
                Verdict::Warn,
                "ViceTunes app",
                format!("{} was changed after it was installed", app.display()),
                Some("Run Install-ViceTunes.exe and choose Repair."),
            )),
            _ => out.push(check(
                Verdict::Ok,
                "ViceTunes app",
                format!("{} ({})", app.display(), human_size(size)),
                None,
            )),
        }
    } else {
        out.push(check(
            Verdict::Fail,
            "ViceTunes app",
            format!(
                "{} is missing; the plugin has nothing to start",
                app.display()
            ),
            Some("Run Install-ViceTunes.exe and choose Repair."),
        ));
    }

    // Runners
    let mut any_phone_support = false;
    let mut want_flags = (false, false);
    if let Some(m) = &manifest {
        for dir in m.runner_dirs() {
            runner_checks(&dir, m, &mut out, &mut any_phone_support, &mut want_flags);
        }
        if m.runners.is_empty() {
            out.push(check(
                Verdict::Warn,
                "Game folders",
                "ViceTunes is installed but not set up for any game folder",
                Some("Run Install-ViceTunes.exe, choose Install and pick your game folder."),
            ));
        }
    }

    // Switches
    for (name, value) in ENV_FLAGS {
        let needed = if name == "LARP_PHONE_SHM" {
            want_flags.0
        } else {
            want_flags.1
        };
        match input.env.get(name) {
            Ok(Some(v)) if v == value => out.push(check(
                Verdict::Ok,
                &format!("Setting {name}"),
                format!("{name}={v} is on for your Windows account"),
                None,
            )),
            Ok(Some(v)) => out.push(check(
                Verdict::Warn,
                &format!("Setting {name}"),
                format!("{name} is \"{v}\" on your account, not \"{value}\""),
                Some("Remove or change it in Windows (Settings > System > About > Advanced system settings > Environment Variables), or start the game with it set to 1."),
            )),
            Ok(None) if needed => out.push(check(
                Verdict::Warn,
                &format!("Setting {name}"),
                format!("{name} is not set, so the runner will not show ViceTunes on the phone"),
                Some("Run Install-ViceTunes.exe and choose Repair. Then close the game launcher and open it again."),
            )),
            Ok(None) => out.push(check(
                Verdict::Info,
                &format!("Setting {name}"),
                format!("{name} is not set (your runner does not use it)"),
                None,
            )),
            Err(e) => out.push(check(Verdict::Warn, &format!("Setting {name}"), e, None)),
        }
    }
    for (k, v) in &input.process_env {
        match (k.as_str(), v.as_str()) {
            ("LARP_NO_MODS", "1") => out.push(check(
                Verdict::Fail,
                "Mods switched off",
                "LARP_NO_MODS=1 is set, so the runner loads no plugins at all",
                Some("Remove the LARP_NO_MODS setting and start the game again."),
            )),
            ("VICETUNES_HOME", _) => out.push(check(
                Verdict::Info,
                "VICETUNES_HOME",
                format!("set to {v}: the plugin looks for the app there, not in %LOCALAPPDATA%\\ViceTunes"),
                None,
            )),
            _ => {}
        }
    }

    // What is running now
    let procs = input.procs.list();
    let app_running: Vec<u32> = procs
        .iter()
        .filter(|p| {
            p.path
                .as_deref()
                .is_some_and(|x| crate::fsutil::same_path(x, &app))
        })
        .map(|p| p.pid)
        .collect();
    let game_running = procs.iter().any(|p| runner::is_runner_exe_name(&p.name));
    out.push(check(
        Verdict::Info,
        "Running now",
        format!(
            "game runner: {}; ViceTunes app: {}",
            if game_running { "yes" } else { "no" },
            if app_running.is_empty() {
                "no".to_string()
            } else {
                format!("yes (process {})", app_running[0])
            }
        ),
        None,
    ));
    if game_running && app_running.is_empty() && any_phone_support {
        out.push(check(
            Verdict::Warn,
            "App not running during the game",
            "a game runner is running but the ViceTunes app is not",
            Some("Look at shim.log (path below): it says why the plugin did not start the app."),
        ));
    }

    shared_memory_checks(input, &mut out);
    log_checks(loc, &mut out);

    let data = loc.user_data();
    out.push(check(
        Verdict::Info,
        "Your ViceTunes data",
        format!(
            "{} ({}); kept when you uninstall unless you ask for it to be removed",
            data.display(),
            if data.is_dir() {
                "exists"
            } else {
                "not created yet"
            }
        ),
        None,
    ));
    out
}

fn runner_checks(
    dir: &Path,
    m: &Manifest,
    out: &mut Vec<Check>,
    any_phone_support: &mut bool,
    want_flags: &mut (bool, bool),
) {
    let r = Runner::from_dir(dir, "recorded");
    let label = format!("Game folder {}", dir.display());
    if !dir.is_dir() {
        out.push(check(
            Verdict::Fail,
            &label,
            "the folder no longer exists",
            Some("If you moved the game, run Install-ViceTunes.exe and install into the new folder; uninstall the old entry."),
        ));
        return;
    }
    let files = m.plugin_files(dir);
    if files.is_empty() {
        out.push(check(
            Verdict::Fail,
            &label,
            "no plugin is recorded for this folder",
            Some("Choose Repair."),
        ));
    }
    for f in files {
        let p = Path::new(&f.path);
        match sha256_file(p) {
            Ok(h) if h == f.sha256 => out.push(check(Verdict::Ok, &label, format!("plugin {} is in place", p.file_name().unwrap_or_default().to_string_lossy()), None)),
            Ok(_) => out.push(check(
                Verdict::Warn,
                &label,
                format!("plugin {} was changed after it was installed", p.display()),
                Some("Choose Repair to restore it."),
            )),
            Err(_) => out.push(check(
                Verdict::Fail,
                &label,
                format!("plugin {} is missing (a runner update or antivirus may have removed it)", p.display()),
                Some("Choose Repair to put it back. If it disappears again, add an exception for the folder in your antivirus."),
            )),
        }
    }
    let (level, text) = install::support_text(&r, r.phone_support());
    let verdict = match level {
        install::Level::Done => Verdict::Ok,
        install::Level::Note => Verdict::Info,
        _ => Verdict::Warn,
    };
    if let Some(s) = r.phone_support() {
        *any_phone_support |= s.any();
        want_flags.0 |= s.shm;
        want_flags.1 |= s.launcher;
    }
    out.push(check(
        verdict,
        "Runner phone support",
        text,
        (verdict == Verdict::Warn).then_some("Update the runner to a build with phone support, then run the installer again and choose Repair."),
    ));
}

#[cfg(windows)]
fn named_object_exists(kind: &str, name: &str) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let _ = kind;
    // SAFETY: opens a named mutex for the check only and closes it.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(not(windows))]
fn named_object_exists(_kind: &str, _name: &str) -> bool {
    false
}

fn shared_memory_checks(input: &DoctorInput<'_>, out: &mut Vec<Check>) {
    use vphone_proto::layout::{app_flags, host_flags};
    let names = &input.names;
    let shim_alive = named_object_exists("mutex", "Local\\ViceTunes_Shim");
    out.push(check(
        Verdict::Info,
        "Plugin inside a game",
        if shim_alive {
            "the plugin is loaded in a running game right now"
        } else {
            "the plugin is not loaded in any game right now (normal when no game is running)"
        },
        None,
    ));
    let owner = named_object_exists("mutex", &names.owner);
    match vphone_proto::FrameReader::open(names) {
        Err(_) => out.push(check(
            Verdict::Info,
            "Phone screen (shared memory)",
            if owner {
                "a phone app holds the phone but has not published a frame yet"
            } else {
                "no phone frame exists: the app is not running (normal outside the game)"
            },
            None,
        )),
        Ok(reader) => {
            let h = reader.header();
            let alive = reader.writer_alive();
            let active = h.app_flags & app_flags::ACTIVE != 0;
            let detail = format!(
                "frame {}x{}, protocol {}, writer process {} ({}), {}",
                h.width,
                h.height,
                h.proto_version,
                h.writer_pid,
                if alive { "running" } else { "gone" },
                if active {
                    "shown to the game"
                } else {
                    "not asking to be shown"
                }
            );
            let verdict = if h.magic == 0 || !alive {
                Verdict::Warn
            } else {
                Verdict::Ok
            };
            out.push(check(
                verdict,
                "Phone screen (shared memory)",
                detail,
                (verdict == Verdict::Warn).then_some("The app left a stale frame behind. Start the game again; ViceTunes restarts the app by itself."),
            ));
            match vphone_proto::InputWriter::open(names) {
                Ok(w) => {
                    let f = w.host_flags();
                    let detail = if f == 0 {
                        "the game has not connected (it is closed, or its phone is put away, or the runner has no phone support)".to_string()
                    } else {
                        format!(
                            "game connected: phone {}, ViceTunes {}, raw input {}",
                            if f & host_flags::PHONE_UP != 0 {
                                "up"
                            } else {
                                "down"
                            },
                            if f & host_flags::APP_VISIBLE != 0 {
                                "open"
                            } else {
                                "closed"
                            },
                            if f & host_flags::RAW_MODE_ACTIVE != 0 {
                                "on"
                            } else {
                                "off"
                            },
                        )
                    };
                    out.push(check(Verdict::Info, "Game connection", detail, None));
                }
                Err(_) => out.push(check(
                    Verdict::Info,
                    "Game connection",
                    "the input area does not exist yet",
                    None,
                )),
            }
        }
    }
}

fn log_checks(loc: &Locations, out: &mut Vec<Check>) {
    let home = loc.app_home();
    let mut lines = Vec::new();
    for name in ["shim.log", "app.log", "m0-input.log"] {
        let p = home.join(name);
        match std::fs::metadata(&p) {
            Ok(m) => lines.push(format!("{} ({})", p.display(), human_size(m.len()))),
            Err(_) => lines.push(format!("{} (not written yet)", p.display())),
        }
    }
    out.push(check(
        Verdict::Info,
        "Log files",
        format!("shim.log says whether the plugin started the app; app.log is the app's own output:\n    {}", lines.join("\n    ")),
        None,
    ));
    if let Ok(text) = std::fs::read_to_string(home.join("shim.log")) {
        let last: Vec<&str> = text
            .lines()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !last.is_empty() {
            out.push(check(
                Verdict::Info,
                "Latest shim.log lines",
                last.join("\n    "),
                None,
            ));
        }
    }
}

/// Plain-text report, user name hidden.
pub fn render(checks: &[Check], masker: &Masker, installer_version: &str) -> String {
    let mut s = format!("ViceTunes check-up (installer {installer_version})\n\n");
    for c in checks {
        let tag = match c.verdict {
            Verdict::Ok => "[ OK ]",
            Verdict::Info => "[info]",
            Verdict::Warn => "[WARN]",
            Verdict::Fail => "[FAIL]",
        };
        s.push_str(&format!("{tag} {}\n", c.title));
        for (i, line) in c.detail.lines().enumerate() {
            let _ = i;
            s.push_str(&format!("       {line}\n"));
        }
        if let Some(f) = &c.fix {
            s.push_str(&format!("       What to do: {f}\n"));
        }
    }
    let fails = checks.iter().filter(|c| c.verdict == Verdict::Fail).count();
    let warns = checks.iter().filter(|c| c.verdict == Verdict::Warn).count();
    s.push('\n');
    if fails + warns == 0 {
        s.push_str("Everything looks fine.\n");
    } else {
        s.push_str(&format!(
            "{fails} problem(s) and {warns} warning(s) found.\n"
        ));
    }
    s.push_str("This report holds no passwords or account data; your Windows user name is hidden in folder paths.\n");
    masker.mask(&s)
}

/// Whether the report found nothing that needs fixing (exit code 0).
pub fn healthy(checks: &[Check]) -> bool {
    !checks.iter().any(|c| c.verdict == Verdict::Fail)
}
