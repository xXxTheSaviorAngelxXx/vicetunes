//! Install, upgrade, repair and uninstall.
//!
//! Rules that never bend:
//!
//! * A file is touched only if the install record (`install-manifest.json`) lists it and its
//!   content still matches the recorded hash, or the player asked for a repair of a file we
//!   recorded. A file with our name that we did not install is left alone and reported.
//! * Nothing is changed while the game, a runner of the chosen folder, or the app is running.
//! * Every step is planned first (`plan_install`); `install` applies exactly what was planned.
//! * Players' own data (`%APPDATA%\ViceTunes`) is removed only on an explicit request.

use crate::envstore::EnvStore;
use crate::fsutil::{copy_replace, is_within, norm, same_path, sha256_file};
use crate::locations::Locations;
use crate::manifest::{EnvRecord, FileKind, FileRecord, Manifest, ManifestError};
use crate::procs::ProcessProbe;
use crate::runner::{self, PhoneSupport, Runner};
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The phone feature's two switches, and what each one needs from the runner.
pub const ENV_FLAGS: [(&str, &str); 2] = [("LARP_PHONE_SHM", "1"), ("LARP_PHONE_LAUNCHER", "1")];

pub const PLUGIN_ASI: &str = "ViceTunes.asi";
pub const PLUGIN_DLL: &str = "ViceTunes.dll";
pub const APP_EXE: &str = "vicetunes.exe";

/// Files shipped under `app\` that the installer never copies: player settings are the app's own.
const NEVER_COPIED: &[&str] = &["config.toml"];

/// Log files the sidecar and the app write into the app folder; removed on a full uninstall.
const LOG_FILES: &[&str] = &[
    "shim.log",
    "shim.log.1",
    "app.log",
    "app.log.1",
    "m0-input.log",
];

// ---------------------------------------------------------------------------------------------
// Report

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Done,
    Note,
    Warn,
    Problem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub level: Level,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub lines: Vec<Line>,
    /// Something was written or removed.
    pub changed: bool,
    /// The whole job was done (nothing refused, nothing failed).
    pub ok: bool,
}

impl Report {
    fn new() -> Report {
        Report {
            ok: true,
            ..Default::default()
        }
    }
    fn add(&mut self, level: Level, text: impl Into<String>) {
        if level == Level::Problem {
            self.ok = false;
        }
        self.lines.push(Line {
            level,
            text: text.into(),
        });
    }
    fn done(&mut self, text: impl Into<String>) {
        self.changed = true;
        self.add(Level::Done, text);
    }
    fn note(&mut self, text: impl Into<String>) {
        self.add(Level::Note, text);
    }
    fn warn(&mut self, text: impl Into<String>) {
        self.add(Level::Warn, text);
    }
    fn problem(&mut self, text: impl Into<String>) {
        self.add(Level::Problem, text);
    }
}

// ---------------------------------------------------------------------------------------------
// The shipped files

/// The files that come with the installer.
#[derive(Clone, Debug)]
pub struct Payload {
    pub asi: PathBuf,
    pub dll: PathBuf,
    /// (source, path below the app folder)
    pub app_files: Vec<(PathBuf, PathBuf)>,
    pub plugin_sha256: String,
}

impl Payload {
    /// Checks that `dir` holds a complete download: `ViceTunes.asi`, `ViceTunes.dll` (identical)
    /// and `app\vicetunes.exe` (plus whatever else is below `app\`).
    pub fn locate(dir: &Path) -> Result<Payload, String> {
        let asi = dir.join(PLUGIN_ASI);
        let dll = dir.join(PLUGIN_DLL);
        let app = dir.join("app");
        let mut missing = Vec::new();
        for (p, label) in [
            (&asi, PLUGIN_ASI.to_string()),
            (&dll, PLUGIN_DLL.to_string()),
            (&app.join(APP_EXE), format!("app\\{APP_EXE}")),
        ] {
            if !p.is_file() {
                missing.push(label);
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "These files should be next to the installer but are missing: {}.\n\
                 Extract the whole zip into a folder first (do not run the installer from inside the zip).",
                missing.join(", ")
            ));
        }
        let io = |e: std::io::Error| format!("cannot read the download: {e}");
        let h_asi = sha256_file(&asi).map_err(io)?;
        let h_dll = sha256_file(&dll).map_err(io)?;
        if h_asi != h_dll {
            return Err(format!(
                "{PLUGIN_ASI} and {PLUGIN_DLL} are different files, so this download is damaged. \
                 Download it again and check its SHA-256."
            ));
        }
        let mut app_files = Vec::new();
        collect_files(&app, &app, &mut app_files).map_err(io)?;
        app_files.sort();
        Ok(Payload {
            asi,
            dll,
            app_files,
            plugin_sha256: h_asi,
        })
    }

    fn plugin_source(&self, name: &str) -> &Path {
        if name.eq_ignore_ascii_case(PLUGIN_DLL) {
            &self.dll
        } else {
            &self.asi
        }
    }
}

fn collect_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(PathBuf, PathBuf)>,
) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        if e.file_type()?.is_dir() {
            collect_files(root, &p, out)?;
        } else {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_path_buf();
            let name = rel.to_string_lossy().to_ascii_lowercase();
            if !NEVER_COPIED.contains(&name.as_str()) {
                out.push((p, rel));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Deciding what happens to one file

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileAction {
    /// Not there: copy it.
    Create,
    /// Ours, from an older install (or damaged and the player asked for a repair): replace it.
    Update,
    /// Already exactly what we would copy (and recorded).
    Unchanged,
    /// Already exactly what we would copy but not recorded (a manual copy): record it as ours.
    Adopt,
    /// Not ours (or changed since): leave it and say why.
    Conflict(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Install,
    Repair,
}

/// What to do with `target` when the shipped file has hash `new_hash`.
pub fn decide(target: &Path, new_hash: &str, manifest: &Manifest, mode: Mode) -> FileAction {
    if !target.exists() {
        return FileAction::Create;
    }
    if !target.is_file() {
        return FileAction::Conflict("it is a folder, not a file".into());
    }
    let current = match sha256_file(target) {
        Ok(h) => h,
        Err(e) => return FileAction::Conflict(format!("cannot read it ({e})")),
    };
    let recorded = manifest.file(target);
    if current == new_hash {
        return if recorded.is_some() {
            FileAction::Unchanged
        } else {
            FileAction::Adopt
        };
    }
    match recorded {
        Some(r) if r.sha256 == current => FileAction::Update,
        Some(_) if mode == Mode::Repair => FileAction::Update,
        Some(_) => FileAction::Conflict(
            "it was changed after ViceTunes installed it; choose Repair to restore it".into(),
        ),
        None => FileAction::Conflict("it was not installed by ViceTunes".into()),
    }
}

// ---------------------------------------------------------------------------------------------
// Context and the running-program check

pub struct Ctx<'a> {
    pub loc: &'a Locations,
    pub procs: &'a dyn ProcessProbe,
    pub env: &'a mut dyn EnvStore,
}

/// Reasons not to change anything right now.
pub fn blockers(loc: &Locations, procs: &dyn ProcessProbe, runner_dirs: &[PathBuf]) -> Vec<String> {
    let app_exe = loc.app_home().join(APP_EXE);
    let mut out = Vec::new();
    for p in procs.list() {
        let Some(path) = p.path.as_deref() else {
            continue;
        };
        if same_path(path, &app_exe) {
            out.push(format!(
                "ViceTunes is running (process {}). Close the game first; ViceTunes closes with it.",
                p.pid
            ));
        } else if runner::is_runner_exe_name(&p.name)
            && runner_dirs.iter().any(|d| is_within(path, d))
        {
            out.push(format!(
                "The game is running ({} from {}). Close it completely, then try again.",
                p.name,
                path.parent().unwrap_or(path).display()
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Planning

#[derive(Clone, Debug)]
pub struct PlannedFile {
    pub target: PathBuf,
    pub source: PathBuf,
    pub sha256: String,
    pub kind: FileKind,
    pub runner: Option<PathBuf>,
    pub action: FileAction,
}

#[derive(Clone, Debug)]
pub struct RunnerPlan {
    pub runner: Runner,
    pub support: Option<PhoneSupport>,
    pub files: Vec<PlannedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvAction {
    /// Not set: set it for this Windows account.
    Set,
    /// Already set to the right value (by someone else, or earlier by us).
    AlreadySet,
    /// Set to something else: left alone.
    Foreign(String),
}

#[derive(Clone, Debug)]
pub struct EnvPlan {
    pub name: &'static str,
    pub value: &'static str,
    pub action: EnvAction,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub mode: Mode,
    /// Version recorded by the install being upgraded, if any.
    pub previous_version: Option<String>,
    pub app_files: Vec<PlannedFile>,
    pub runners: Vec<RunnerPlan>,
    pub env: Vec<EnvPlan>,
    pub blockers: Vec<String>,
    pub problems: Vec<String>,
}

impl Plan {
    /// Whether the plan changes anything at all.
    pub fn changes_something(&self) -> bool {
        let file_change = |f: &PlannedFile| {
            matches!(
                f.action,
                FileAction::Create | FileAction::Update | FileAction::Adopt
            )
        };
        self.app_files.iter().any(file_change)
            || self.runners.iter().any(|r| r.files.iter().any(file_change))
            || self.env.iter().any(|e| e.action == EnvAction::Set)
    }
}

pub struct InstallRequest {
    pub runners: Vec<PathBuf>,
    pub mode: Mode,
    pub set_env: bool,
}

pub fn load_manifest(loc: &Locations) -> Result<Option<Manifest>, ManifestError> {
    Manifest::load(&loc.manifest_path())
}

fn plan_file(
    source: &Path,
    target: PathBuf,
    kind: FileKind,
    runner: Option<&Path>,
    manifest: &Manifest,
    mode: Mode,
) -> Result<PlannedFile, String> {
    let sha256 =
        sha256_file(source).map_err(|e| format!("cannot read {}: {e}", source.display()))?;
    let action = decide(&target, &sha256, manifest, mode);
    Ok(PlannedFile {
        target,
        source: source.to_path_buf(),
        sha256,
        kind,
        runner: runner.map(Path::to_path_buf),
        action,
    })
}

/// What an install would do. Reads the disk; writes nothing.
pub fn plan_install(
    ctx: &Ctx<'_>,
    payload: &Payload,
    req: &InstallRequest,
) -> Result<Plan, String> {
    let manifest = load_manifest(ctx.loc).map_err(|e| e.to_string())?;
    let previous_version = manifest.as_ref().map(|m| m.installer_version.clone());
    let manifest = manifest.unwrap_or_else(|| Manifest::new(VERSION, ""));
    let runner_dirs: Vec<PathBuf> = req.runners.clone();
    let mut plan = Plan {
        mode: req.mode,
        previous_version,
        app_files: Vec::new(),
        runners: Vec::new(),
        env: Vec::new(),
        blockers: blockers(ctx.loc, ctx.procs, &runner_dirs),
        problems: Vec::new(),
    };
    if runner_dirs.is_empty() {
        plan.problems.push("No game folder was chosen.".into());
    }
    let home = ctx.loc.app_home();
    for (src, rel) in &payload.app_files {
        plan.app_files.push(plan_file(
            src,
            home.join(rel),
            FileKind::App,
            None,
            &manifest,
            req.mode,
        )?);
    }
    let mut support_all = PhoneSupport::default();
    let mut any_support = false;
    for dir in &runner_dirs {
        if !dir.is_dir() {
            plan.problems
                .push(format!("The folder {} does not exist.", dir.display()));
            continue;
        }
        let runner = Runner::from_dir(dir, "chosen");
        let name = runner.plugin_file_name();
        let target = runner.mods_dir().join(name);
        let file = plan_file(
            payload.plugin_source(name),
            target,
            FileKind::Plugin,
            Some(dir),
            &manifest,
            req.mode,
        )?;
        let support = runner.phone_support();
        if let Some(s) = support {
            support_all.shm |= s.shm;
            support_all.launcher |= s.launcher;
            any_support = true;
        }
        plan.runners.push(RunnerPlan {
            runner,
            support,
            files: vec![file],
        });
    }
    if req.set_env && any_support {
        for (name, value) in ENV_FLAGS {
            let needed = if name == "LARP_PHONE_SHM" {
                support_all.shm
            } else {
                support_all.launcher
            };
            if !needed {
                continue;
            }
            let action = match ctx.env.get(name) {
                Ok(None) => EnvAction::Set,
                Ok(Some(v)) if v == value => EnvAction::AlreadySet,
                Ok(Some(v)) => EnvAction::Foreign(v),
                Err(e) => {
                    plan.problems.push(e);
                    continue;
                }
            };
            plan.env.push(EnvPlan {
                name,
                value,
                action,
            });
        }
    }
    Ok(plan)
}

// ---------------------------------------------------------------------------------------------
// Applying

fn now() -> String {
    vphone_proto::local_timestamp()
}

fn short(p: &Path) -> String {
    p.display().to_string()
}

/// What to tell the player when Windows refuses a file because something has it open (the game, the
/// app, or security software that is scanning a new program).
fn in_use_hint(e: &std::io::Error) -> &'static str {
    // 5 access denied, 32 sharing violation, 33 lock violation
    match e.raw_os_error() {
        Some(5 | 32 | 33) => {
            " Another program is probably using it (the game, ViceTunes or your security software). Close it, wait a minute and run this again."
        }
        _ => "",
    }
}

/// Copies one planned file and records it. Returns false if it failed.
fn apply_file(f: &PlannedFile, manifest: &mut Manifest, report: &mut Report, label: &str) -> bool {
    match &f.action {
        FileAction::Create | FileAction::Update => {
            if let Err(e) = copy_replace(&f.source, &f.target) {
                report.problem(format!(
                    "Could not write {}: {e}{}",
                    short(&f.target),
                    in_use_hint(&e)
                ));
                return false;
            }
            match sha256_file(&f.target) {
                Ok(h) if h == f.sha256 => {}
                _ => {
                    report.problem(format!(
                        "{} was written but does not match the download; run Repair.",
                        short(&f.target)
                    ));
                    return false;
                }
            }
            let size = std::fs::metadata(&f.target).map(|m| m.len()).unwrap_or(0);
            manifest.record_file(FileRecord {
                path: f.target.to_string_lossy().into_owned(),
                sha256: f.sha256.clone(),
                size,
                kind: f.kind,
                runner: f.runner.as_ref().map(|r| r.to_string_lossy().into_owned()),
            });
            let verb = if f.action == FileAction::Create {
                "Added"
            } else {
                "Updated"
            };
            report.done(format!("{verb} {label}: {}", short(&f.target)));
            true
        }
        FileAction::Adopt => {
            let size = std::fs::metadata(&f.target).map(|m| m.len()).unwrap_or(0);
            manifest.record_file(FileRecord {
                path: f.target.to_string_lossy().into_owned(),
                sha256: f.sha256.clone(),
                size,
                kind: f.kind,
                runner: f.runner.as_ref().map(|r| r.to_string_lossy().into_owned()),
            });
            report.done(format!(
                "{label} was already in place (same file); it is now managed by this installer: {}",
                short(&f.target)
            ));
            true
        }
        FileAction::Unchanged => {
            report.note(format!("{label} is up to date: {}", short(&f.target)));
            true
        }
        FileAction::Conflict(why) => {
            report.problem(format!(
                "Left {} alone: {why}. Remove or rename it yourself if you want ViceTunes there.",
                short(&f.target)
            ));
            false
        }
    }
}

/// The phone-support sentence for one runner, in plain words.
pub fn support_text(runner: &Runner, support: Option<PhoneSupport>) -> (Level, String) {
    let name = runner.title();
    match support {
        None => (
            Level::Note,
            format!(
                "Could not check whether {name} has the phone feature (no runner program found in the folder)."
            ),
        ),
        Some(s) if s.shm && s.launcher => (
            Level::Done,
            format!("{name} supports ViceTunes on the phone, with an icon on the phone's home screen."),
        ),
        Some(s) if s.shm => (
            Level::Warn,
            format!(
                "{name} can show ViceTunes on the phone, but this version has no home-screen icon: \
                 ViceTunes would replace the phone screen while it runs."
            ),
        ),
        Some(_) => (
            Level::Warn,
            format!(
                "Your version of {name} does not support the ViceTunes phone yet. ViceTunes is set up and \
                 harmless, but nothing will show on the phone until you update to a build that has \
                 phone support. After updating, run this installer again and choose Repair."
            ),
        ),
    }
}

pub fn install(ctx: &mut Ctx<'_>, payload: &Payload, req: &InstallRequest) -> Report {
    let mut report = Report::new();
    let plan = match plan_install(ctx, payload, req) {
        Ok(p) => p,
        Err(e) => {
            report.problem(e);
            return report;
        }
    };
    apply_plan(ctx, &plan, &mut report);
    report
}

pub fn apply_plan(ctx: &mut Ctx<'_>, plan: &Plan, report: &mut Report) {
    for p in &plan.problems {
        report.problem(p.clone());
    }
    for b in &plan.blockers {
        report.problem(b.clone());
    }
    if !plan.blockers.is_empty() || !plan.problems.is_empty() {
        report.note("Nothing was changed.");
        return;
    }
    // A foreign file where the app belongs makes the whole install pointless: stop before writing.
    if let Some(c) = plan
        .app_files
        .iter()
        .find(|f| matches!(f.action, FileAction::Conflict(_)))
    {
        if let FileAction::Conflict(why) = &c.action {
            report.problem(format!(
                "{} is not ours ({why}). I will not replace it. Nothing was changed.",
                short(&c.target)
            ));
        }
        return;
    }
    let mut manifest = match load_manifest(ctx.loc) {
        Ok(m) => m.unwrap_or_else(|| Manifest::new(VERSION, &now())),
        Err(e) => {
            report.problem(e.to_string());
            return;
        }
    };
    let manifest_path = ctx.loc.manifest_path();
    let mut ok = true;
    for f in &plan.app_files {
        ok &= apply_file(f, &mut manifest, report, "app file");
    }
    if !ok {
        // Without the app there is nothing for a plugin to start.
        save(&mut manifest, &manifest_path, report);
        return;
    }
    for rp in &plan.runners {
        let mut runner_ok = true;
        for f in &rp.files {
            runner_ok &= apply_file(f, &mut manifest, report, "plugin");
        }
        if runner_ok {
            manifest.add_runner(&rp.runner.dir, &now());
        }
        let (level, text) = support_text(&rp.runner, rp.support);
        report.add(level, text);
    }
    apply_env(ctx, &plan.env, &mut manifest, report);
    save(&mut manifest, &manifest_path, report);
}

fn save(manifest: &mut Manifest, path: &Path, report: &mut Report) {
    manifest.installer_version = VERSION.to_string();
    manifest.updated_at = now();
    if let Err(e) = manifest.save(path) {
        report.problem(format!(
            "Could not write the install record {}: {e}",
            short(path)
        ));
    }
}

fn apply_env(ctx: &mut Ctx<'_>, plan: &[EnvPlan], manifest: &mut Manifest, report: &mut Report) {
    let mut changed = false;
    for e in plan {
        match &e.action {
            EnvAction::Set => match ctx.env.set(e.name, e.value) {
                Ok(()) => {
                    manifest.env.retain(|r| r.name != e.name);
                    manifest.env.push(EnvRecord {
                        name: e.name.into(),
                        value: e.value.into(),
                    });
                    report.done(format!("Turned on {}={} for your Windows account.", e.name, e.value));
                    changed = true;
                }
                Err(err) => report.warn(format!(
                    "Could not set {}: {err}. The phone feature will not start by itself.",
                    e.name
                )),
            },
            EnvAction::AlreadySet => report.note(format!("{}={} is already set.", e.name, e.value)),
            EnvAction::Foreign(v) => report.warn(format!(
                "{} is set to \"{v}\" on your account; I left it alone, so the phone feature may stay off.",
                e.name
            )),
        }
    }
    if changed {
        ctx.env.announce_change();
        report.note(
            "Close the game launcher completely and open it again: Windows only gives new settings \
             to programs that start afterwards.",
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Uninstall

pub struct UninstallRequest {
    /// Runner folders to remove ViceTunes from; empty means all of them.
    pub runners: Vec<PathBuf>,
    /// Also delete the player's own data (Spotify login, settings, search history).
    pub remove_data: bool,
}

pub fn uninstall(ctx: &mut Ctx<'_>, req: &UninstallRequest) -> Report {
    let mut report = Report::new();
    let mut manifest = match load_manifest(ctx.loc) {
        Ok(Some(m)) => m,
        Ok(None) => {
            report
                .note("ViceTunes was not installed by this installer; there is nothing to remove.");
            if req.remove_data {
                remove_user_data(ctx.loc, &mut report);
            }
            return report;
        }
        Err(e) => {
            report.problem(e.to_string());
            return report;
        }
    };
    let targets: Vec<PathBuf> = if req.runners.is_empty() {
        manifest.runner_dirs()
    } else {
        req.runners.clone()
    };
    let mut blocked_dirs = targets.clone();
    blocked_dirs.extend(manifest.runner_dirs());
    let blocks = blockers(ctx.loc, ctx.procs, &blocked_dirs);
    if !blocks.is_empty() {
        for b in blocks {
            report.problem(b);
        }
        report.note("Nothing was changed.");
        return report;
    }
    let manifest_path = ctx.loc.manifest_path();

    for dir in &targets {
        for rec in manifest
            .plugin_files(dir)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
        {
            remove_recorded(&rec, &mut manifest, &mut report, "plugin");
        }
        manifest.forget_runner(dir);
    }

    let everything = manifest.runners.is_empty();
    if everything {
        for rec in manifest
            .app_files()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
        {
            remove_recorded(&rec, &mut manifest, &mut report, "app file");
        }
        remove_env(ctx, &mut manifest, &mut report);
    } else {
        report.note(format!(
            "ViceTunes stays installed for {} other game folder(s), so the app was kept.",
            manifest.runners.len()
        ));
    }

    // Before the empty-folder clean-up: the web player's profile lies in the app folder.
    if req.remove_data {
        remove_user_data(ctx.loc, &mut report);
    }

    if everything && manifest.files.is_empty() {
        let _ = std::fs::remove_file(&manifest_path);
        report.changed = true;
        let home = ctx.loc.app_home();
        for name in LOG_FILES {
            let _ = std::fs::remove_file(home.join(name));
        }
        // Folders only if empty: anything else in there is not ours to delete.
        // The web player's profile is skipped: a kept login stays exactly as it was.
        let profile = ctx.loc.web_profile();
        for e in std::fs::read_dir(&home).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) && !same_path(&e.path(), &profile) {
                remove_empty_dirs(&e.path());
            }
        }
        let _ = std::fs::remove_dir(&home);
        // The kept login is mentioned below, so only other leftovers count here.
        let leftovers = std::fs::read_dir(&home)
            .is_ok_and(|d| d.flatten().any(|e| !same_path(&e.path(), &profile)));
        if leftovers {
            report.note(format!(
                "{} still holds files that are not ViceTunes's; left as they are.",
                short(&home)
            ));
        }
    } else {
        save(&mut manifest, &manifest_path, &mut report);
    }

    if !req.remove_data && everything {
        let kept = ctx.loc.existing_data();
        if !kept.is_empty() {
            let list: Vec<String> = kept.iter().map(|p| short(p)).collect();
            report.note(format!(
                "Your Spotify login and settings were kept in {}. Uninstall again with \"also remove my data\" to delete them.",
                list.join(" and ")
            ));
        }
    }
    report
}

fn remove_recorded(rec: &FileRecord, manifest: &mut Manifest, report: &mut Report, label: &str) {
    let path = PathBuf::from(&rec.path);
    if !path.exists() {
        manifest.forget_file(&path);
        report.note(format!("{label} was already gone: {}", short(&path)));
        return;
    }
    match sha256_file(&path) {
        Ok(h) if h == rec.sha256 => match std::fs::remove_file(&path) {
            Ok(()) => {
                manifest.forget_file(&path);
                report.done(format!("Removed {label}: {}", short(&path)));
            }
            Err(e) => report.problem(format!(
                "Could not remove {}: {e}{}",
                short(&path),
                in_use_hint(&e)
            )),
        },
        Ok(_) => {
            // Changed since we installed it: it is no longer ours to delete.
            manifest.forget_file(&path);
            report.warn(format!(
                "{} was changed after ViceTunes installed it, so I left it in place.",
                short(&path)
            ));
        }
        Err(e) => report.problem(format!("Could not read {}: {e}", short(&path))),
    }
}

fn remove_env(ctx: &mut Ctx<'_>, manifest: &mut Manifest, report: &mut Report) {
    let mut changed = false;
    for rec in std::mem::take(&mut manifest.env) {
        match ctx.env.get(&rec.name) {
            Ok(Some(v)) if v == rec.value => match ctx.env.remove(&rec.name) {
                Ok(()) => {
                    report.done(format!(
                        "Turned off {} (the setting ViceTunes added).",
                        rec.name
                    ));
                    changed = true;
                }
                Err(e) => {
                    report.warn(format!("Could not remove {}: {e}", rec.name));
                    manifest.env.push(rec);
                }
            },
            Ok(Some(v)) => report.note(format!(
                "{} was changed to \"{v}\" after ViceTunes set it; left as it is.",
                rec.name
            )),
            Ok(None) => {}
            Err(e) => {
                report.warn(format!("Could not read {}: {e}", rec.name));
                manifest.env.push(rec);
            }
        }
    }
    if changed {
        ctx.env.announce_change();
    }
}

fn remove_empty_dirs(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                remove_empty_dirs(&e.path());
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

fn remove_user_data(loc: &Locations, report: &mut Report) {
    // Only these two exact folders: "ViceTunes" directly below the roaming folder, and "web" in
    // the app folder (the hidden web player's profile, which holds the Spotify login).
    let data = loc.user_data();
    let looks_right = data
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("ViceTunes"))
        && data.parent().is_some_and(|p| same_path(p, &loc.appdata));
    if !looks_right {
        report.problem("Refusing to delete an unexpected folder.");
        return;
    }
    let existing = loc.existing_data();
    if existing.is_empty() {
        report.note("There was no ViceTunes data to remove.");
    }
    for dir in existing {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => report.done(format!(
                "Removed your ViceTunes data (Spotify login, settings, search history): {}",
                short(&dir)
            )),
            Err(e) => report.problem(format!("Could not remove {}: {e}", short(&dir))),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Status

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub installed_version: Option<String>,
    pub runners: Vec<PathBuf>,
    pub record_error: Option<String>,
}

pub fn status(loc: &Locations) -> Status {
    match load_manifest(loc) {
        Ok(Some(m)) => Status {
            installed_version: Some(m.installer_version.clone()),
            runners: m.runner_dirs(),
            record_error: None,
        },
        Ok(None) => Status::default(),
        Err(e) => Status {
            record_error: Some(e.to_string()),
            ..Default::default()
        },
    }
}

/// Whether a path (from a manifest) is one of the given dirs.
pub fn contains_dir(dirs: &[PathBuf], dir: &Path) -> bool {
    dirs.iter().any(|d| norm(d) == norm(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_files_get_a_plain_hint_and_other_errors_do_not() {
        for code in [5, 32, 33] {
            let e = std::io::Error::from_raw_os_error(code);
            assert!(in_use_hint(&e).contains("Another program"), "{code}");
        }
        let e = std::io::Error::from_raw_os_error(2);
        assert_eq!(in_use_hint(&e), "");
        assert_eq!(in_use_hint(&std::io::Error::other("x")), "");
    }
}
