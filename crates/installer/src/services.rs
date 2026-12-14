//! What the installer window asks the machine to do. Each [`Effect`] of the wizard is carried out
//! here by the same code the command line uses (`discover`, `install::plan_install`,
//! `install::apply_plan`, `install::uninstall`, `doctor`); this file only turns the answers into
//! [`Event`]s. Nothing here draws anything, and nothing here is called from the window's thread.

use crate::discover;
use crate::doctor;
use crate::envstore::EnvStore;
use crate::fsutil::norm;
use crate::install::{
    self, Ctx, InstallRequest, Mode, Payload, Report, UninstallRequest, APP_EXE, VERSION,
};
use crate::locations::Locations;
use crate::manifest::Manifest;
use crate::mask::Masker;
use crate::procs::ProcessProbe;
use crate::runner::{self, PhoneSupport, Runner};
use crate::wizard::{
    family_words, friendly_name, how_found, Applied, Candidate, DoctorView, Effect, Event,
    PlanView, StatusInfo, Support, UninstallView,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Runs `vicetunes.exe --web-login` and friends. Behind a trait so tests never open a real
/// Spotify window.
pub trait LoginRunner: Send + Sync {
    /// Runs the app with one flag and waits for it. True when it ended successfully.
    fn run(&self, loc: &Locations, flag: &str) -> bool;
}

/// The real one: the installed copy of the app, with no console window.
pub struct SystemLogin;

impl LoginRunner for SystemLogin {
    fn run(&self, loc: &Locations, flag: &str) -> bool {
        crate::ui::run_app_flag(loc, flag, true)
    }
}

pub struct Services {
    pub loc: Locations,
    pub procs: Box<dyn ProcessProbe + Send + Sync>,
    pub env: Mutex<Box<dyn EnvStore + Send>>,
    pub payload_dir: PathBuf,
    pub names: vphone_proto::Names,
    pub process_env: Vec<(String, String)>,
    /// `--no-env` turns this off.
    pub set_env: bool,
    pub login: Box<dyn LoginRunner>,
    /// Opens the folder picker below the given window handle (0: none). Absent in tests.
    pub pick_folder: Option<fn(isize) -> Option<PathBuf>>,
    pub copy_text: Option<fn(&str) -> bool>,
    pub owner_window: std::sync::atomic::AtomicIsize,
}

impl Services {
    pub fn from_setup(setup: crate::cliapp::Setup, set_env: bool) -> Services {
        Services {
            loc: setup.loc,
            procs: setup.procs,
            env: Mutex::new(setup.env),
            payload_dir: setup.payload_dir,
            names: setup.names,
            process_env: setup.process_env,
            set_env,
            login: Box::new(SystemLogin),
            pick_folder: Some(crate::winutil::pick_folder),
            copy_text: Some(crate::winutil::set_clipboard_text),
            owner_window: std::sync::atomic::AtomicIsize::new(0),
        }
    }

    fn manifest(&self) -> Option<Manifest> {
        install::load_manifest(&self.loc).ok().flatten()
    }

    /// Carries out one effect and says what came of it. `Quit` has no answer.
    pub fn execute(&self, effect: Effect) -> Option<Event> {
        Some(match effect {
            Effect::LoadStatus => Event::StatusLoaded(self.status()),
            Effect::Discover(extra) => Event::Discovered(self.discover(&extra)),
            Effect::Browse => {
                let owner = self.owner_window.load(std::sync::atomic::Ordering::Relaxed);
                Event::Browsed(self.pick_folder.and_then(|f| f(owner)))
            }
            Effect::Resolve(p) => Event::Resolved(self.resolve(&p)),
            Effect::Plan { mode, folders } => Event::Planned(self.plan(mode, &folders)),
            Effect::Apply { mode, folders } => Event::Applied(self.apply(mode, &folders)),
            Effect::PrepareUninstall => Event::UninstallPrepared(self.prepare_uninstall()),
            Effect::Uninstall { remove_data } => Event::Uninstalled(self.uninstall(remove_data)),
            Effect::CheckLogin => Event::LoginChecked(self.login_check()),
            Effect::RunLogin => Event::LoginFinished(self.login.run(&self.loc, "--web-login")),
            Effect::Doctor => Event::DoctorDone(self.doctor()),
            Effect::CopyText(t) => {
                if let Some(f) = self.copy_text {
                    f(&t);
                }
                return None;
            }
            Effect::Quit => return None,
        })
    }

    pub fn status(&self) -> StatusInfo {
        let st = install::status(&self.loc);
        StatusInfo {
            installed_version: st.installed_version,
            runners: st.runners,
            record_error: st.record_error,
        }
    }

    fn candidate(&self, r: &Runner, manifest: Option<&Manifest>) -> Candidate {
        let support = match r.phone_support() {
            None => Support::Unknown,
            Some(PhoneSupport {
                shm: true,
                launcher: true,
            }) => Support::Works,
            Some(PhoneSupport { shm: true, .. }) => Support::WorksNoIcon,
            Some(_) => Support::NotYet,
        };
        Candidate {
            dir: r.dir.clone(),
            name: friendly_name(&r.title()),
            family: family_words(r.family).to_string(),
            how: how_found(&r.found_by),
            support,
            installed_here: manifest.is_some_and(|m| m.has_runner(&r.dir)),
        }
    }

    fn discover(&self, extra: &[PathBuf]) -> Vec<Candidate> {
        let manifest = self.manifest();
        let mut list = discover::discover(&self.loc, self.procs.as_ref(), manifest.as_ref());
        for p in extra {
            if let Some(r) = resolve_dir(p) {
                if !list.iter().any(|x| norm(&x.dir) == norm(&r.dir)) {
                    list.insert(0, r);
                }
            }
        }
        list.iter()
            .map(|r| self.candidate(r, manifest.as_ref()))
            .collect()
    }

    fn resolve(&self, path: &Path) -> Result<Candidate, String> {
        let r = resolve_dir(path).ok_or_else(|| {
            format!(
                "{} is not a folder. Choose the folder your game runs from.",
                path.display()
            )
        })?;
        Ok(self.candidate(&r, self.manifest().as_ref()))
    }

    fn payload(&self) -> Result<Payload, String> {
        Payload::locate(&self.payload_dir)
    }

    fn plan_for(&self, mode: Mode, folders: &[PathBuf]) -> Result<install::Plan, String> {
        let payload = self.payload()?;
        let mut env = self.env.lock().map_err(|_| "internal error".to_string())?;
        let ctx = Ctx {
            loc: &self.loc,
            procs: self.procs.as_ref(),
            env: env.as_mut(),
        };
        install::plan_install(
            &ctx,
            &payload,
            &InstallRequest {
                runners: folders.to_vec(),
                mode,
                set_env: self.set_env,
            },
        )
    }

    pub fn plan(&self, mode: Mode, folders: &[PathBuf]) -> Result<PlanView, String> {
        Ok(PlanView::from_plan(
            &self.plan_for(mode, folders)?,
            &self.loc,
        ))
    }

    /// Plans again right now (the disk or the running programs may have changed since the
    /// review), then applies exactly that plan.
    pub fn apply(&self, mode: Mode, folders: &[PathBuf]) -> Applied {
        let plan = match self.plan_for(mode, folders) {
            Ok(p) => p,
            Err(e) => return Applied::Failed(e),
        };
        if !plan.blockers.is_empty() {
            return Applied::Blocked(plan.blockers);
        }
        let mut report = Report {
            ok: true,
            ..Default::default()
        };
        let Ok(mut env) = self.env.lock() else {
            return Applied::Failed("internal error".into());
        };
        let mut ctx = Ctx {
            loc: &self.loc,
            procs: self.procs.as_ref(),
            env: env.as_mut(),
        };
        install::apply_plan(&mut ctx, &plan, &mut report);
        Applied::Done {
            ok: report.ok,
            lines: report.lines,
        }
    }

    pub fn prepare_uninstall(&self) -> UninstallView {
        let mut removes = Vec::new();
        if let Some(m) = self.manifest() {
            for dir in m.runner_dirs() {
                for f in m.plugin_files(&dir) {
                    removes.push(f.path.clone());
                }
            }
            for f in m.app_files() {
                removes.push(f.path.clone());
            }
            for e in &m.env {
                removes.push(format!("The Windows setting {}", e.name));
            }
        }
        UninstallView {
            removes,
            data_paths: self
                .loc
                .existing_data()
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
        }
    }

    pub fn uninstall(&self, remove_data: bool) -> Applied {
        let runner_dirs = self.manifest().map(|m| m.runner_dirs()).unwrap_or_default();
        let blockers = install::blockers(&self.loc, self.procs.as_ref(), &runner_dirs);
        if !blockers.is_empty() {
            return Applied::Blocked(blockers);
        }
        let Ok(mut env) = self.env.lock() else {
            return Applied::Failed("internal error".into());
        };
        let mut ctx = Ctx {
            loc: &self.loc,
            procs: self.procs.as_ref(),
            env: env.as_mut(),
        };
        let report = install::uninstall(
            &mut ctx,
            &UninstallRequest {
                runners: vec![],
                remove_data,
            },
        );
        Applied::Done {
            ok: report.ok,
            lines: report.lines,
        }
    }

    fn login_check(&self) -> bool {
        self.loc.web_profile().join("EBWebView").is_dir()
            && self.login.run(&self.loc, "--web-login-check")
    }

    pub fn doctor(&self) -> DoctorView {
        let Ok(env) = self.env.lock() else {
            return DoctorView::from_checks(&[], &Masker::new(""), String::new());
        };
        let input = doctor::DoctorInput {
            loc: &self.loc,
            procs: self.procs.as_ref(),
            env: &**env,
            names: self.names.clone(),
            process_env: self.process_env.clone(),
        };
        let checks = doctor::run(&input);
        let masker = Masker::new(&self.loc.user_name());
        let report = doctor::render(&checks, &masker, VERSION);
        DoctorView::from_checks(&checks, &masker, report)
    }

    /// The path of the installed app, as the sign-in step runs it.
    pub fn app_exe(&self) -> PathBuf {
        self.loc.app_home().join(APP_EXE)
    }
}

/// A folder, or a runner program in one, as the player pointed at it.
fn resolve_dir(path: &Path) -> Option<Runner> {
    if path.is_file() {
        let name = path.file_name()?.to_string_lossy().into_owned();
        if runner::is_runner_exe_name(&name) {
            return discover::resolve_chosen_folder(path.parent()?);
        }
        return None;
    }
    discover::resolve_chosen_folder(path)
}

/// What to tell the window when a job died unexpectedly, so it never waits for an answer that will
/// not come.
pub fn failure_event(effect: &Effect) -> Option<Event> {
    let msg = "Something unexpected went wrong. Nothing else was changed. Please report this.";
    Some(match effect {
        Effect::LoadStatus => Event::StatusLoaded(StatusInfo {
            record_error: Some(msg.into()),
            ..Default::default()
        }),
        Effect::Discover(_) => Event::Discovered(vec![]),
        Effect::Browse => Event::Browsed(None),
        Effect::Resolve(_) => Event::Resolved(Err(msg.into())),
        Effect::Plan { .. } => Event::Planned(Err(msg.into())),
        Effect::Apply { .. } => Event::Applied(Applied::Failed(msg.into())),
        Effect::PrepareUninstall => Event::UninstallPrepared(UninstallView {
            removes: vec![],
            data_paths: vec![],
        }),
        Effect::Uninstall { .. } => Event::Uninstalled(Applied::Failed(msg.into())),
        Effect::CheckLogin => Event::LoginChecked(false),
        Effect::RunLogin => Event::LoginFinished(false),
        Effect::Doctor => Event::DoctorDone(DoctorView {
            items: vec![],
            headline: msg.into(),
            all_fine: false,
            report: String::new(),
        }),
        Effect::CopyText(_) | Effect::Quit => return None,
    })
}
