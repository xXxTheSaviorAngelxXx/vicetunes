//! The console dialogue: plain sentences, numbered choices, nothing assumed. Everything reads from
//! a `BufRead` and writes to a `Write`, so the whole conversation is tested with scripted input.

use crate::cli::{Command, Options};
use crate::discover::{self, family_label};
use crate::doctor;
use crate::envstore::EnvStore;
use crate::fsutil::{norm, same_path};
use crate::install::{
    self, Ctx, EnvAction, FileAction, InstallRequest, Level, Mode, Payload, Plan, Report,
    UninstallRequest, VERSION,
};
use crate::locations::Locations;
use crate::manifest::Manifest;
use crate::mask::Masker;
use crate::procs::ProcessProbe;
use crate::runner::{PhoneSupport, Runner};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Everything the dialogue needs from the outside world.
pub struct App<'a> {
    pub loc: Locations,
    pub procs: &'a dyn ProcessProbe,
    pub env: &'a mut dyn EnvStore,
    /// Where the downloaded files are (`ViceTunes.asi`, `app\`, ...).
    pub payload_dir: PathBuf,
    /// The shared-memory names `doctor` looks at.
    pub names: vphone_proto::Names,
    /// Environment variables of this process worth reporting (`VICETUNES_HOME`, `LARP_NO_MODS`).
    pub process_env: Vec<(String, String)>,
    /// Opens a folder picker (the "Browse..." choice); absent in tests.
    pub browse: Option<fn() -> Option<PathBuf>>,
}

pub struct Io<'a> {
    pub input: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
}

impl Io<'_> {
    fn say(&mut self, text: &str) {
        let _ = writeln!(self.out, "{text}");
    }

    fn ask(&mut self, prompt: &str) -> Option<String> {
        let _ = write!(self.out, "{prompt}");
        let _ = self.out.flush();
        let mut line = String::new();
        match self.input.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim().trim_matches('"').to_string()),
        }
    }

    /// Yes/no. Enter takes `default`. Running out of input counts as "no".
    fn confirm(&mut self, prompt: &str, default: bool) -> bool {
        let hint = if default { "[Y/n]" } else { "[y/N]" };
        loop {
            match self.ask(&format!("{prompt} {hint} ")) {
                None => {
                    self.say("(no answer, so I stopped; nothing was changed)");
                    return false;
                }
                Some(a) if a.is_empty() => return default,
                Some(a) => match a.to_ascii_lowercase().as_str() {
                    "y" | "yes" | "j" | "ja" | "e" | "evet" => return true,
                    "n" | "no" | "nein" | "h" | "hayir" => return false,
                    _ => self.say("Please answer y or n."),
                },
            }
        }
    }

    fn report(&mut self, r: &Report) {
        for l in &r.lines {
            let tag = match l.level {
                Level::Done => "[done]",
                Level::Note => "[ -- ]",
                Level::Warn => "[note]",
                Level::Problem => "[STOP]",
            };
            let _ = writeln!(self.out, "  {tag} {}", l.text);
        }
    }
}

fn support_label(s: Option<PhoneSupport>) -> &'static str {
    match s {
        None => "phone support: could not check",
        Some(s) if s.shm && s.launcher => "phone support: yes, with home-screen icon",
        Some(s) if s.shm => "phone support: yes, without home-screen icon",
        Some(_) => "phone support: NOT in this version yet",
    }
}

fn manifest_or_none(loc: &Locations) -> Option<Manifest> {
    install::load_manifest(loc).ok().flatten()
}

fn discovered(app: &App<'_>, manifest: Option<&Manifest>) -> Vec<Runner> {
    discover::discover(&app.loc, app.procs, manifest)
}

fn print_runner_line(io: &mut Io<'_>, n: usize, r: &Runner, installed: bool) {
    let _ = writeln!(
        io.out,
        "  {n}) {}  ({})\n       {}\n       {}; {}{}",
        r.title(),
        family_label(r.family),
        r.dir.display(),
        support_label(r.phone_support()),
        r.found_by,
        if installed {
            "; ViceTunes is set up here"
        } else {
            ""
        }
    );
}

/// The player picks game folders. Returns folders (possibly empty if they gave up).
fn choose_runners(
    io: &mut Io<'_>,
    app: &App<'_>,
    manifest: Option<&Manifest>,
    verb: &str,
) -> Vec<PathBuf> {
    let mut list = discovered(app, manifest);
    loop {
        if list.is_empty() {
            io.say("I could not find a game folder by myself.");
        } else {
            io.say(&format!(
                "I found these game folders. Which one(s) do you want to {verb} ViceTunes for?\n"
            ));
            for (i, r) in list.iter().enumerate() {
                let installed = manifest.is_some_and(|m| m.has_runner(&r.dir));
                print_runner_line(io, i + 1, r, installed);
            }
            io.say("");
        }
        let mut options = String::new();
        if !list.is_empty() {
            options.push_str("number(s) like 1 or 1,2  |  ");
        }
        options.push_str("B = browse for a folder  |  P = type a folder path  |  Q = quit");
        io.say(&options);
        let Some(answer) = io.ask("Your choice: ") else {
            return Vec::new();
        };
        match answer.to_ascii_lowercase().as_str() {
            "q" | "quit" | "exit" => return Vec::new(),
            "b" | "browse" => {
                let picked = app.browse.and_then(|f| f());
                match picked {
                    Some(dir) => {
                        if let Some(r) = add_chosen(io, &mut list, &dir) {
                            return vec![r];
                        }
                    }
                    None if app.browse.is_none() => {
                        io.say("Browsing is not available here; use P and type the path.")
                    }
                    None => {}
                }
            }
            "p" | "path" => {
                let Some(text) = io.ask("Folder path: ") else {
                    return Vec::new();
                };
                if !text.is_empty() {
                    if let Some(r) = add_chosen(io, &mut list, Path::new(&text)) {
                        return vec![r];
                    }
                }
            }
            "a" | "all" if !list.is_empty() => return list.iter().map(|r| r.dir.clone()).collect(),
            numbers => {
                let picked: Vec<usize> = numbers
                    .split([',', ' '])
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<usize>().ok())
                    .filter(|n| *n >= 1 && *n <= list.len())
                    .collect();
                if picked.is_empty() {
                    io.say("I did not understand that.\n");
                } else {
                    let mut out: Vec<PathBuf> = Vec::new();
                    for n in picked {
                        let d = list[n - 1].dir.clone();
                        if !out.iter().any(|x| same_path(x, &d)) {
                            out.push(d);
                        }
                    }
                    return out;
                }
            }
        }
    }
}

/// A folder the player named. Returns its path if it can be used.
fn add_chosen(io: &mut Io<'_>, list: &mut Vec<Runner>, dir: &Path) -> Option<PathBuf> {
    let Some(r) = discover::resolve_chosen_folder(dir) else {
        io.say(&format!("{} is not a folder.\n", dir.display()));
        return None;
    };
    if r.exe.is_none() {
        io.say(&format!(
            "I could not find a game runner program (vodka.exe, larp.exe, ...) in {}.",
            r.dir.display()
        ));
        if !io.confirm("Use this folder anyway?", false) {
            return None;
        }
    }
    if !list.iter().any(|x| norm(&x.dir) == norm(&r.dir)) {
        list.push(r.clone());
    }
    Some(r.dir)
}

fn print_plan(io: &mut Io<'_>, app: &App<'_>, plan: &Plan) {
    let verb = match (&plan.previous_version, plan.mode) {
        (_, Mode::Repair) => "Repair".to_string(),
        (Some(v), _) if v != VERSION => format!("Update (from {v} to {VERSION})"),
        (Some(_), _) => "Install again (same version)".to_string(),
        (None, _) => "Install".to_string(),
    };
    io.say(&format!("{verb}. Here is what will happen:\n"));
    let action = |a: &FileAction| match a {
        FileAction::Create => "new".to_string(),
        FileAction::Update => "replace the older ViceTunes copy".to_string(),
        FileAction::Unchanged => "already up to date".to_string(),
        FileAction::Adopt => "already there (same file)".to_string(),
        FileAction::Conflict(why) => format!("LEAVE ALONE: {why}"),
    };
    io.say(&format!(
        "  The ViceTunes app, into {}",
        app.loc.app_home().display()
    ));
    for f in &plan.app_files {
        let rel = f
            .target
            .strip_prefix(app.loc.app_home())
            .unwrap_or(&f.target);
        io.say(&format!(
            "      {:<28} {}",
            rel.display(),
            action(&f.action)
        ));
    }
    for rp in &plan.runners {
        io.say(&format!(
            "  The plugin, into the game folder {}",
            rp.runner.dir.display()
        ));
        for f in &rp.files {
            let name = f
                .target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            io.say(&format!("      mods\\{:<23} {}", name, action(&f.action)));
        }
        io.say(&format!("      {}", support_label(rp.support)));
    }
    if !plan.env.is_empty() {
        io.say("  Two settings for your Windows account, so the game starts the phone feature:");
        for e in &plan.env {
            let what = match &e.action {
                EnvAction::Set => "will be set".to_string(),
                EnvAction::AlreadySet => "already set".to_string(),
                EnvAction::Foreign(v) => format!("you have \"{v}\" there; left alone"),
            };
            io.say(&format!(
                "      {}={:<2}               {what}",
                e.name, e.value
            ));
        }
    }
    io.say("\n  No other file is touched. A file named like ours that ViceTunes did not install is never replaced.");
    io.say("  Uninstall removes exactly what is listed here (and turns the settings off again).\n");
}

fn load_payload(io: &mut Io<'_>, app: &App<'_>) -> Result<Payload, i32> {
    Payload::locate(&app.payload_dir).map_err(|e| {
        io.say(&format!("I cannot install yet.\n{e}"));
        2
    })
}

/// Which folders a command acts on.
fn pick_folders(
    io: &mut Io<'_>,
    app: &App<'_>,
    opts: &Options,
    manifest: Option<&Manifest>,
    verb: &str,
    default_to_recorded: bool,
) -> Result<Vec<PathBuf>, i32> {
    if !opts.folders.is_empty() {
        let mut out = Vec::new();
        for f in &opts.folders {
            match discover::resolve_chosen_folder(f) {
                Some(r) => {
                    if r.exe.is_none() {
                        io.say(&format!(
                            "Note: no game runner program found in {}; using it as you said.",
                            r.dir.display()
                        ));
                    }
                    out.push(r.dir);
                }
                None => {
                    io.say(&format!("{} is not a folder.", f.display()));
                    return Err(1);
                }
            }
        }
        return Ok(out);
    }
    if default_to_recorded {
        if let Some(m) = manifest.filter(|m| !m.runners.is_empty()) {
            return Ok(m.runner_dirs());
        }
    }
    if opts.all {
        let list = discovered(app, manifest);
        if list.is_empty() {
            io.say("I found no game folder. Give one on the command line.");
            return Err(1);
        }
        return Ok(list.into_iter().map(|r| r.dir).collect());
    }
    if opts.command == Command::Interactive {
        let chosen = choose_runners(io, app, manifest, verb);
        if chosen.is_empty() {
            io.say("No game folder chosen. Nothing was changed.");
            return Err(1);
        }
        return Ok(chosen);
    }
    io.say("Tell me which game folder, for example:  Install-ViceTunes.exe install \"D:\\Games\\Vodka\"  (or use --all).");
    Err(1)
}

/// An optional final step. A cancelled login never rolls back a good install.
fn finish_login(io: &mut Io<'_>, loc: &Locations, mut run: impl FnMut(&Path, &str) -> bool) {
    let exe = loc.app_home().join(install::APP_EXE);
    if loc.web_profile().join("EBWebView").is_dir() && run(&exe, "--web-login-check") {
        io.say("Spotify is already signed in.");
        return;
    }
    io.say("Sign in to Spotify now or skip this step and sign in later.");
    let yes = loop {
        match io.ask("Open Spotify sign-in now? [Y/n] ") {
            None => break false,
            Some(s) => match s.to_ascii_lowercase().as_str() {
                "" | "y" | "yes" => break true,
                "n" | "no" => break false,
                _ => io.say("Please answer y or n."),
            },
        }
    };
    if yes && run(&exe, "--web-login") {
        io.say("Spotify is signed in.");
        return;
    }
    if yes {
        io.say("Sign-in did not finish. ViceTunes is still installed.");
    }
    io.say(&format!(
        r#"To sign in later, run "{}" --web-login"#,
        exe.display()
    ));
}

/// Runs the installed app with one flag (`--web-login`, `--web-login-check`) and waits for it. True when
/// it ended successfully. `no_window`: the caller has no console to share, so the app gets none
/// either (a console window would flash up next to the sign-in window).
pub fn run_app_flag(loc: &Locations, flag: &str, no_window: bool) -> bool {
    let exe = loc.app_home().join(install::APP_EXE);
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(flag)
        .current_dir(loc.app_home())
        .env("LOCALAPPDATA", &loc.local_appdata)
        .env("APPDATA", &loc.appdata)
        .stdin(std::process::Stdio::null());
    if no_window {
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
    }
    cmd.status().is_ok_and(|status| status.success())
}

fn do_install(io: &mut Io<'_>, app: &mut App<'_>, opts: &Options, mode: Mode) -> i32 {
    let payload = match load_payload(io, app) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let manifest = manifest_or_none(&app.loc);
    let verb = if mode == Mode::Repair {
        "repair"
    } else {
        "set up"
    };
    let folders = match pick_folders(io, app, opts, manifest.as_ref(), verb, mode == Mode::Repair) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let req = InstallRequest {
        runners: folders,
        mode,
        set_env: !opts.no_env,
    };
    let plan = {
        let ctx = Ctx {
            loc: &app.loc,
            procs: app.procs,
            env: &mut *app.env,
        };
        match install::plan_install(&ctx, &payload, &req) {
            Ok(p) => p,
            Err(e) => {
                io.say(&e);
                return 1;
            }
        }
    };
    print_plan(io, app, &plan);
    for b in plan.blockers.iter().chain(&plan.problems) {
        io.say(&format!("  [STOP] {b}"));
    }
    if !plan.blockers.is_empty() || !plan.problems.is_empty() {
        io.say("\nNothing was changed.");
        return 1;
    }
    if plan.changes_something() && !opts.yes && !io.confirm("Go ahead?", true) {
        io.say("Nothing was changed.");
        return 1;
    }
    let mut report = Report {
        ok: true,
        ..Default::default()
    };
    {
        let mut ctx = Ctx {
            loc: &app.loc,
            procs: app.procs,
            env: &mut *app.env,
        };
        install::apply_plan(&mut ctx, &plan, &mut report);
    }
    io.say("");
    io.report(&report);
    if report.ok {
        if mode == Mode::Install && !opts.yes {
            finish_login(io, &app.loc, |_exe, flag| {
                run_app_flag(&app.loc, flag, false)
            });
        }
        io.say("\nAll done. Start your game the way you always do.");
        0
    } else {
        io.say("\nSome things need attention (see [STOP] above). The rest was done.");
        1
    }
}

fn do_uninstall(io: &mut Io<'_>, app: &mut App<'_>, opts: &Options) -> i32 {
    let manifest = match install::load_manifest(&app.loc) {
        Ok(m) => m,
        Err(e) => {
            io.say(&e.to_string());
            return 1;
        }
    };
    let Some(manifest) = manifest else {
        io.say("ViceTunes was not installed by this installer, so there is nothing to remove.");
        if opts.remove_data && opts.yes {
            let mut ctx = Ctx {
                loc: &app.loc,
                procs: app.procs,
                env: &mut *app.env,
            };
            let r = install::uninstall(
                &mut ctx,
                &UninstallRequest {
                    runners: vec![],
                    remove_data: true,
                },
            );
            io.report(&r);
            return i32::from(!r.ok);
        }
        return 0;
    };
    let mut remove_data = opts.remove_data;
    let mut runners: Vec<PathBuf> = opts.folders.clone();
    if runners.is_empty() && opts.command == Command::Interactive && manifest.runners.len() > 1 {
        io.say("ViceTunes is set up for these game folders:\n");
        for (i, r) in manifest.runners.iter().enumerate() {
            io.say(&format!("  {}) {}", i + 1, r.dir));
        }
        let a = io
            .ask("\nRemove from which? Numbers like 1,2, or Enter for all: ")
            .unwrap_or_default();
        let picked: Vec<usize> = a
            .split([',', ' '])
            .filter_map(|s| s.parse::<usize>().ok())
            .filter(|n| *n >= 1 && *n <= manifest.runners.len())
            .collect();
        if !picked.is_empty() {
            runners = picked
                .iter()
                .map(|n| PathBuf::from(&manifest.runners[n - 1].dir))
                .collect();
        }
    }
    let everything = runners.is_empty() || runners.len() >= manifest.runners.len();
    io.say("Uninstall. This will remove:\n");
    let targets: Vec<PathBuf> = if runners.is_empty() {
        manifest.runner_dirs()
    } else {
        runners.clone()
    };
    for dir in &targets {
        for f in manifest.plugin_files(dir) {
            io.say(&format!("  {}", f.path));
        }
    }
    if everything {
        for f in manifest.app_files() {
            io.say(&format!("  {}", f.path));
        }
        for e in &manifest.env {
            io.say(&format!("  the Windows account setting {}", e.name));
        }
    }
    io.say("\nFiles that were changed since ViceTunes installed them, and files it did not install, stay where they are.");
    if everything && opts.command == Command::Interactive && !remove_data {
        let data = app.loc.existing_data();
        if !data.is_empty() {
            remove_data = io.confirm(
                &format!(
                    "\nAlso delete your ViceTunes data (your login and settings) in {}?",
                    data.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(" and ")
                ),
                false,
            );
        }
    }
    if !opts.yes && !io.confirm("Go ahead?", true) {
        io.say("Nothing was changed.");
        return 1;
    }
    let mut ctx = Ctx {
        loc: &app.loc,
        procs: app.procs,
        env: &mut *app.env,
    };
    let report = install::uninstall(
        &mut ctx,
        &UninstallRequest {
            runners,
            remove_data,
        },
    );
    io.say("");
    io.report(&report);
    i32::from(!report.ok)
}

fn do_doctor(io: &mut Io<'_>, app: &App<'_>) -> i32 {
    let input = doctor::DoctorInput {
        loc: &app.loc,
        procs: app.procs,
        env: &*app.env,
        names: app.names.clone(),
        process_env: app.process_env.clone(),
    };
    let checks = doctor::run(&input);
    let text = doctor::render(&checks, &Masker::new(&app.loc.user_name()), VERSION);
    io.say(&text);
    i32::from(!doctor::healthy(&checks))
}

fn do_list(io: &mut Io<'_>, app: &App<'_>) -> i32 {
    let manifest = manifest_or_none(&app.loc);
    let list = discovered(app, manifest.as_ref());
    if list.is_empty() {
        io.say("No game folders found.");
        return 0;
    }
    for (i, r) in list.iter().enumerate() {
        let installed = manifest.as_ref().is_some_and(|m| m.has_runner(&r.dir));
        print_runner_line(io, i + 1, r, installed);
    }
    0
}

fn menu(io: &mut Io<'_>, app: &mut App<'_>, opts: &Options) -> i32 {
    io.say(&format!("ViceTunes setup {VERSION}\n"));
    let st = install::status(&app.loc);
    match (&st.installed_version, &st.record_error) {
        (_, Some(e)) => io.say(&format!("Problem: {e}\n")),
        (Some(v), _) => io.say(&format!(
            "ViceTunes {v} is set up for {} game folder(s).\n",
            st.runners.len()
        )),
        _ => io.say("ViceTunes is not installed yet.\n"),
    }
    io.say("What do you want to do?\n");
    io.say("  1) Install or update ViceTunes");
    io.say("  2) Repair ViceTunes (put back missing or damaged files)");
    io.say("  3) Uninstall ViceTunes");
    io.say("  4) Check my setup (finds what is wrong and says how to fix it)");
    io.say("  5) Exit\n");
    let default = if st.installed_version.is_some() {
        "4"
    } else {
        "1"
    };
    let Some(a) = io.ask(&format!("Your choice [{default}]: ")) else {
        return 1;
    };
    let a = if a.is_empty() { default.to_string() } else { a };
    io.say("");
    match a.as_str() {
        "1" => do_install(io, app, opts, Mode::Install),
        "2" => do_install(io, app, opts, Mode::Repair),
        "3" => do_uninstall(io, app, opts),
        "4" => do_doctor(io, app),
        _ => 0,
    }
}

/// Runs the command. The return value is the process exit code.
pub fn run(opts: &Options, app: &mut App<'_>, io: &mut Io<'_>) -> i32 {
    match opts.command {
        Command::Help => {
            io.say(crate::cli::USAGE);
            0
        }
        Command::Interactive => menu(io, app, opts),
        Command::Install => do_install(io, app, opts, Mode::Install),
        Command::Repair => do_install(io, app, opts, Mode::Repair),
        Command::Uninstall => do_uninstall(io, app, opts),
        Command::Doctor => do_doctor(io, app),
        Command::List => do_list(io, app),
    }
}

/// The folder picker ("Browse...").
#[cfg(windows)]
pub fn browse_for_folder() -> Option<PathBuf> {
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };
    let title: Vec<u16> = "Choose your game folder (the one with vodka.exe in it)\0"
        .encode_utf16()
        .collect();
    // SAFETY: standard shell folder picker; every buffer outlives the calls; the item list is freed.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let info = BROWSEINFOW {
            lpszTitle: windows::core::PCWSTR(title.as_ptr()),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..Default::default()
        };
        let pidl = SHBrowseForFolderW(&info);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        CoTaskMemFree(Some(pidl as *const _));
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

#[cfg(test)]
mod login_tests {
    use super::*;

    #[test]
    fn login_is_optional_and_uses_the_installed_copy() {
        let root = tempfile::tempdir().unwrap();
        let loc = Locations::below(root.path());
        for (answer, profile, signed_in, expected) in [
            ("n\n", false, false, vec![]),
            ("", false, false, vec![]),
            ("y\n", false, false, vec!["--web-login"]),
            ("y\n", true, false, vec!["--web-login-check", "--web-login"]),
            ("y\n", true, true, vec!["--web-login-check"]),
        ] {
            if profile {
                std::fs::create_dir_all(loc.web_profile().join("EBWebView")).unwrap();
            }
            let mut calls = Vec::new();
            let mut out = Vec::new();
            let mut input = answer.as_bytes();
            finish_login(
                &mut Io {
                    input: &mut input,
                    out: &mut out,
                },
                &loc,
                |exe, arg| {
                    assert_eq!(exe, loc.app_home().join(install::APP_EXE));
                    calls.push(arg.to_owned());
                    signed_in
                },
            );
            assert_eq!(calls, expected);
            let text = String::from_utf8(out).unwrap();
            assert_eq!(text.contains("Open Spotify"), !signed_in);
            assert_eq!(text.contains("To sign in later"), !signed_in);
        }
    }
}
