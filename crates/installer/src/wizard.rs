//! The state of the installer window, with no drawing code and no threads.
//!
//! `Model::update` takes one [`Event`] (the player pressed something, or a background job
//! finished) and returns the [`Effect`]s that should happen next (look for game folders, make a
//! plan, copy files, ...). `Model::view` turns the state into a [`View`]: every word and every
//! button the window shows. The Slint code only draws a `View`; `services` carries out the effects.
//! That split is what makes every page and every transition testable without a window.

use crate::doctor::{Check, Verdict};
use crate::install::{EnvAction, FileAction, Level, Line, Mode, Plan, VERSION};
use crate::locations::Locations;
use crate::mask::Masker;
use crate::runner::Family;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------------
// Small shared types

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Ok,
    Warn,
    Bad,
}

impl Tone {
    pub fn of_level(l: Level) -> Tone {
        match l {
            Level::Done => Tone::Ok,
            Level::Note => Tone::Plain,
            Level::Warn => Tone::Warn,
            Level::Problem => Tone::Bad,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Welcome,
    Folder,
    Review,
    Working,
    Result,
    Login,
    Done,
    Doctor,
    Uninstall,
    About,
}

impl Page {
    pub const ALL: [Page; 10] = [
        Page::Welcome,
        Page::Folder,
        Page::Review,
        Page::Working,
        Page::Result,
        Page::Login,
        Page::Done,
        Page::Doctor,
        Page::Uninstall,
        Page::About,
    ];

    /// The number the Slint side switches on.
    pub fn code(self) -> i32 {
        Page::ALL.iter().position(|p| *p == self).unwrap_or(0) as i32
    }
}

/// What the player is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Install,
    Repair,
    Uninstall,
}

/// What the window can ask for. Buttons carry one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Install,
    CheckSetup,
    Repair,
    Uninstall,
    About,
    Back,
    BackToStart,
    Continue,
    Browse,
    ToggleDetails,
    ConfirmInstall,
    ConfirmUninstall,
    TryAgain,
    SignIn,
    SkipLogin,
    Finish,
    CopyReport,
}

/// How a folder looks to ViceTunes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// The runner has the phone screen feature and the home-screen icon.
    Works,
    /// The phone screen feature without the icon: ViceTunes replaces the phone screen while open.
    WorksNoIcon,
    /// The runner is too old.
    NotYet,
    /// No runner program in the folder, so nothing to look at.
    Unknown,
}

impl Support {
    pub fn supported(self) -> bool {
        matches!(self, Support::Works | Support::WorksNoIcon)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub dir: PathBuf,
    /// "Vodka"
    pub name: String,
    /// "LarpCity family"
    pub family: String,
    /// Where the folder came from, in words ("Running now").
    pub how: String,
    pub support: Support,
    /// ViceTunes is set up in this folder already.
    pub installed_here: bool,
}

/// What `install::status` found, plus whether the player has data to keep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusInfo {
    pub installed_version: Option<String>,
    pub runners: Vec<PathBuf>,
    pub record_error: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Names and words

/// "vodka" -> "Vodka", "gimzzy" -> "GIMZZY". Unknown names keep their own spelling.
pub fn friendly_name(stem: &str) -> String {
    let lower = stem.to_ascii_lowercase();
    let known = match lower.as_str() {
        "vodka" => "Vodka",
        "larp" | "larp-amd" => "LarpCity",
        "gimzzy" => "GIMZZY",
        "cnf" | "cnf-larp" => "CNF",
        "minixs" => "MiniXS",
        "victory" => "VIctory",
        "revictory" => "reVIctory",
        "darner" => "Darner",
        "foxhound" => "Foxhound",
        "oceandrive" => "Ocean Drive",
        "vesper" => "Vesper",
        "leila" => "Leila",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

pub fn family_words(f: Family) -> &'static str {
    match f {
        Family::Larp => "LarpCity family",
        Family::Victory => "VIctory family",
        Family::Unknown => "Game folder",
    }
}

/// How a folder was found, said to a player.
pub fn how_found(found_by: &str) -> String {
    match found_by {
        "running now" => "Running right now".into(),
        "next to a running launcher" => "Next to the launcher you have open".into(),
        "Vodka launcher settings" => "From your Vodka launcher".into(),
        "AmericasLauncher" => "From AmericasLauncher".into(),
        "set up before" => "ViceTunes was set up here before".into(),
        "per-user mods folder" => "Your own mods folder".into(),
        "found in a common folder" => "Found on this PC".into(),
        "chosen by you" => "Chosen by you".into(),
        other => other.to_string(),
    }
}

/// -1, 0 or 1 for dotted version numbers ("0.9.0" < "0.10.0").
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parts = |s: &str| -> Vec<u64> {
        s.split(['.', '-', '+'])
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let o = pa.get(i).unwrap_or(&0).cmp(pb.get(i).unwrap_or(&0));
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// ViceTunes as found on the machine, compared with this installer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installed {
    No,
    Older(String),
    Same,
    Newer(String),
}

pub fn installed_relation(status: &StatusInfo, this_version: &str) -> Installed {
    match &status.installed_version {
        None => Installed::No,
        Some(v) => match compare_versions(v, this_version) {
            Ordering::Less => Installed::Older(v.clone()),
            Ordering::Equal => Installed::Same,
            Ordering::Greater => Installed::Newer(v.clone()),
        },
    }
}

// ---------------------------------------------------------------------------------------------
// What a plan, a check and an uninstall look like to the player

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub tone: Tone,
    pub title: String,
    pub text: String,
    /// "What to do" for a check that found something.
    pub fix: String,
}

impl Item {
    fn new(tone: Tone, title: impl Into<String>, text: impl Into<String>) -> Item {
        Item {
            tone,
            title: title.into(),
            text: text.into(),
            fix: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailRow {
    pub name: String,
    pub place: String,
    pub action: String,
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanKind {
    Install,
    Update,
    Reinstall,
    Repair,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanView {
    pub kind: PlanKind,
    pub summary: Vec<Item>,
    pub details: Vec<DetailRow>,
    /// Things that stop the job until the player acts (the game is running).
    pub blockers: Vec<String>,
    /// Things that make the job impossible (a file that is not ours is in the way).
    pub problems: Vec<String>,
    pub changes_something: bool,
}

fn action_words(a: &FileAction) -> (String, Tone) {
    match a {
        FileAction::Create => ("New".into(), Tone::Plain),
        FileAction::Update => ("Replaces the older ViceTunes copy".into(), Tone::Plain),
        FileAction::Unchanged => ("Already up to date".into(), Tone::Plain),
        FileAction::Adopt => ("Already there, same file".into(), Tone::Plain),
        FileAction::Conflict(why) => (format!("Left alone: {why}"), Tone::Bad),
    }
}

fn support_sentence(name: &str, s: Option<crate::runner::PhoneSupport>) -> Option<Item> {
    match s {
        Some(s) if s.shm && s.launcher => None,
        Some(s) if s.shm => Some(Item::new(
            Tone::Warn,
            format!("{name} has no phone icon yet"),
            "ViceTunes will take over the whole phone screen while it is open.",
        )),
        Some(_) => Some(Item::new(
            Tone::Warn,
            format!("This version of {name} can't show ViceTunes yet"),
            "ViceTunes is installed and does no harm. Nothing shows on the phone until you update the game folder to a build with phone support. Then run this installer again and choose Repair.",
        )),
        None => Some(Item::new(
            Tone::Warn,
            format!("Couldn't check {name}"),
            "No game program was found in that folder, so there is no way to tell whether it supports the ViceTunes phone.",
        )),
    }
}

impl PlanView {
    pub fn from_plan(plan: &Plan, loc: &Locations) -> PlanView {
        let kind = match (&plan.previous_version, plan.mode) {
            (_, Mode::Repair) => PlanKind::Repair,
            (Some(v), _) if compare_versions(v, VERSION) == Ordering::Less => PlanKind::Update,
            (Some(_), _) => PlanKind::Reinstall,
            (None, _) => PlanKind::Install,
        };
        let home = loc.app_home();
        let mut summary = Vec::new();
        let mut details = Vec::new();
        let mut problems: Vec<String> = plan.problems.clone();

        let app_n = plan.app_files.len();
        summary.push(Item::new(
            Tone::Plain,
            "The ViceTunes app",
            format!(
                "{} {} copied to {}",
                app_n,
                if app_n == 1 { "file is" } else { "files are" },
                home.display()
            ),
        ));
        for f in &plan.app_files {
            let rel = f.target.strip_prefix(&home).unwrap_or(&f.target);
            let (action, tone) = action_words(&f.action);
            details.push(DetailRow {
                name: rel.display().to_string(),
                place: f.target.display().to_string(),
                action,
                tone,
            });
            if let FileAction::Conflict(why) = &f.action {
                problems.push(format!(
                    "{} is in the way and was not made by ViceTunes ({why}). ViceTunes will not replace it.",
                    f.target.display()
                ));
            }
        }
        for rp in &plan.runners {
            let name = crate::wizard::friendly_name(&rp.runner.title());
            summary.push(Item::new(
                Tone::Plain,
                format!("The plugin, for {name}"),
                format!(
                    "{} is added to {}",
                    rp.files
                        .first()
                        .and_then(|f| f.target.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "The plugin".into()),
                    rp.runner.mods_dir().display()
                ),
            ));
            for f in &rp.files {
                let (action, tone) = action_words(&f.action);
                details.push(DetailRow {
                    name: f
                        .target
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    place: f.target.display().to_string(),
                    action,
                    tone,
                });
                if let FileAction::Conflict(why) = &f.action {
                    problems.push(format!(
                        "{} is in the way and was not made by ViceTunes ({why}). ViceTunes will not replace it.",
                        f.target.display()
                    ));
                }
            }
            if let Some(item) = support_sentence(&name, rp.support) {
                summary.push(item);
            }
        }
        let setting_names: Vec<&str> = plan
            .env
            .iter()
            .filter(|e| e.action == EnvAction::Set)
            .map(|e| e.name)
            .collect();
        if !setting_names.is_empty() {
            summary.push(Item::new(
                Tone::Plain,
                "Two Windows settings for your account",
                "They tell the game to show ViceTunes on the phone. Uninstall turns them off again.",
            ));
        }
        for e in &plan.env {
            let (action, tone) = match &e.action {
                EnvAction::Set => ("Will be turned on".to_string(), Tone::Plain),
                EnvAction::AlreadySet => ("Already on".to_string(), Tone::Plain),
                EnvAction::Foreign(v) => (
                    format!("You have \"{v}\" there, so it is left alone"),
                    Tone::Warn,
                ),
            };
            details.push(DetailRow {
                name: format!("{} = {}", e.name, e.value),
                place: "Windows setting for your account".into(),
                action,
                tone,
            });
            if let EnvAction::Foreign(v) = &e.action {
                summary.push(Item::new(
                    Tone::Warn,
                    format!("{} is already set to \"{v}\"", e.name),
                    "ViceTunes leaves your value as it is, so the phone feature may stay off.",
                ));
            }
        }
        problems.dedup();
        PlanView {
            kind,
            summary,
            details,
            blockers: plan.blockers.clone(),
            problems,
            changes_something: plan.changes_something(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorView {
    pub items: Vec<Item>,
    pub headline: String,
    pub all_fine: bool,
    /// The same text `doctor` prints, user name hidden: what "Copy report" copies.
    pub report: String,
}

impl DoctorView {
    pub fn from_checks(checks: &[Check], masker: &Masker, report: String) -> DoctorView {
        let items = checks
            .iter()
            .map(|c| Item {
                tone: match c.verdict {
                    Verdict::Ok => Tone::Ok,
                    Verdict::Info => Tone::Plain,
                    Verdict::Warn => Tone::Warn,
                    Verdict::Fail => Tone::Bad,
                },
                title: masker.mask(&c.title),
                text: masker.mask(&c.detail),
                fix: c.fix.as_deref().map(|f| masker.mask(f)).unwrap_or_default(),
            })
            .collect();
        let fails = checks.iter().filter(|c| c.verdict == Verdict::Fail).count();
        let warns = checks.iter().filter(|c| c.verdict == Verdict::Warn).count();
        let headline = if fails + warns == 0 {
            "Everything looks fine.".to_string()
        } else {
            let p = |n: usize, one: &str, many: &str| {
                format!("{n} {}", if n == 1 { one } else { many })
            };
            match (fails, warns) {
                (f, 0) => format!("{} found.", p(f, "problem", "problems")),
                (0, w) => format!("{} found.", p(w, "warning", "warnings")),
                (f, w) => format!(
                    "{} and {} found.",
                    p(f, "problem", "problems"),
                    p(w, "warning", "warnings")
                ),
            }
        };
        DoctorView {
            items,
            headline,
            all_fine: fails + warns == 0,
            report,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UninstallView {
    /// Files and settings that go.
    pub removes: Vec<String>,
    /// Folders with the player's own data (login, settings); empty when there is none.
    pub data_paths: Vec<String>,
}

/// What a finished job says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// The game or the app is running; nothing was changed.
    Blocked(Vec<String>),
    /// The job ran. `ok` is false when some step failed.
    Done { ok: bool, lines: Vec<Line> },
    /// The job could not even start (a damaged download or install record).
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    Checking,
    Idle,
    Waiting,
    SignedIn,
    AlreadySignedIn,
    NotFinished,
}

// ---------------------------------------------------------------------------------------------
// Events and effects

#[derive(Clone, Debug)]
pub enum Event {
    // From the player.
    Press(Action),
    /// A card was clicked or chosen with the keyboard.
    Select(usize),
    /// Arrow keys: -1 up, +1 down.
    Move(i32),
    /// A folder (or a program in it) was dropped on the window.
    Dropped(PathBuf),
    SetRemoveData(bool),
    // From the background jobs.
    StatusLoaded(StatusInfo),
    Discovered(Vec<Candidate>),
    Browsed(Option<PathBuf>),
    Resolved(Result<Candidate, String>),
    Planned(Result<PlanView, String>),
    Applied(Applied),
    LoginChecked(bool),
    LoginFinished(bool),
    DoctorDone(DoctorView),
    UninstallPrepared(UninstallView),
    Uninstalled(Applied),
}

/// What has to happen outside the model. `services` does the work, off the window's thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    LoadStatus,
    /// Look for game folders. The paths are folders the player dropped on the program.
    Discover(Vec<PathBuf>),
    /// Open the folder picker.
    Browse,
    /// Look at one folder (picked, dropped).
    Resolve(PathBuf),
    Plan {
        mode: Mode,
        folders: Vec<PathBuf>,
    },
    Apply {
        mode: Mode,
        folders: Vec<PathBuf>,
    },
    PrepareUninstall,
    Uninstall {
        remove_data: bool,
    },
    CheckLogin,
    RunLogin,
    Doctor,
    CopyText(String),
    Quit,
}

// ---------------------------------------------------------------------------------------------
// The view: everything the window shows

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Quiet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ButtonView {
    pub action: Action,
    pub label: String,
    pub kind: ButtonKind,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardView {
    pub name: String,
    pub path: String,
    pub how: String,
    pub badge: String,
    pub tone: Tone,
    pub installed_here: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub tone: Tone,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckView {
    pub label: String,
    pub checked: bool,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub page: Page,
    pub title: String,
    pub lead: String,
    /// The sidebar's list of steps and which one is current (-1: none).
    pub steps: Vec<String>,
    pub step: i32,
    pub buttons: Vec<ButtonView>,
    /// What Escape does.
    pub escape: Option<Action>,
    /// Show the moving progress bar with this text.
    pub busy_text: String,
    pub notice: Option<Notice>,
    pub cards: Vec<CardView>,
    pub selected: i32,
    pub items: Vec<Item>,
    pub details: Vec<DetailRow>,
    pub details_open: bool,
    pub check: Option<CheckView>,
    pub hint: String,
    /// A big status line (sign-in, done): tone and words.
    pub status: Option<Notice>,
    pub version: String,
}

impl View {
    fn new(page: Page, title: impl Into<String>) -> View {
        View {
            page,
            title: title.into(),
            lead: String::new(),
            steps: Vec::new(),
            step: -1,
            buttons: Vec::new(),
            escape: None,
            busy_text: String::new(),
            notice: None,
            cards: Vec::new(),
            selected: -1,
            items: Vec::new(),
            details: Vec::new(),
            details_open: false,
            check: None,
            hint: String::new(),
            status: None,
            version: VERSION.to_string(),
        }
    }

    /// Every string in the view, for tests that check the wording.
    pub fn all_text(&self) -> Vec<String> {
        let mut v = vec![
            self.title.clone(),
            self.lead.clone(),
            self.busy_text.clone(),
        ];
        v.extend(self.steps.iter().cloned());
        v.extend(self.buttons.iter().map(|b| b.label.clone()));
        for n in self.notice.iter().chain(self.status.iter()) {
            v.push(n.title.clone());
            v.push(n.text.clone());
        }
        for c in &self.cards {
            v.extend([
                c.name.clone(),
                c.path.clone(),
                c.how.clone(),
                c.badge.clone(),
            ]);
        }
        for i in &self.items {
            v.extend([i.title.clone(), i.text.clone(), i.fix.clone()]);
        }
        for d in &self.details {
            v.extend([d.name.clone(), d.place.clone(), d.action.clone()]);
        }
        if let Some(c) = &self.check {
            v.extend([c.label.clone(), c.note.clone()]);
        }
        v.push(self.hint.clone());
        v
    }

    pub fn button(&self, action: Action) -> Option<&ButtonView> {
        self.buttons.iter().find(|b| b.action == action)
    }
}

fn btn(action: Action, label: impl Into<String>, kind: ButtonKind) -> ButtonView {
    ButtonView {
        action,
        label: label.into(),
        kind,
        enabled: true,
    }
}

fn disabled(mut b: ButtonView) -> ButtonView {
    b.enabled = false;
    b
}

// ---------------------------------------------------------------------------------------------
// The model

/// What to run again when the player presses "Try again".
#[derive(Clone, Debug, PartialEq, Eq)]
enum Retry {
    Plan,
    Apply,
    Uninstall,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Blocked(Vec<String>),
    Problem(Vec<Line>),
    Error(String),
}

pub struct Model {
    version: String,
    masker: Masker,
    page: Page,
    flow: Flow,
    status: Option<StatusInfo>,
    /// Folders handed to the program (dropped on its icon), offered first.
    preferred: Vec<PathBuf>,
    scanning: bool,
    candidates: Vec<Candidate>,
    selected: Option<usize>,
    folder_note: Option<String>,
    folders: Vec<PathBuf>,
    plan: Option<PlanView>,
    details_open: bool,
    outcome: Option<Outcome>,
    retry: Retry,
    /// Lines of the finished job, shown on the last page.
    report: Vec<Line>,
    login: LoginState,
    login_skipped: bool,
    doctor: Option<DoctorView>,
    copied: bool,
    uninstall: Option<UninstallView>,
    remove_data: bool,
}

impl Model {
    /// `user_name`: the Windows user name, hidden in anything the player may copy.
    /// `preferred`: folders given on the command line (a folder dropped on the program's icon).
    pub fn new(user_name: &str, preferred: Vec<PathBuf>) -> Model {
        Model {
            version: VERSION.to_string(),
            masker: Masker::new(user_name),
            page: Page::Welcome,
            flow: Flow::Install,
            status: None,
            preferred,
            scanning: false,
            candidates: Vec::new(),
            selected: None,
            folder_note: None,
            folders: Vec::new(),
            plan: None,
            details_open: false,
            outcome: None,
            retry: Retry::Plan,
            report: Vec::new(),
            login: LoginState::Idle,
            login_skipped: false,
            doctor: None,
            copied: false,
            uninstall: None,
            remove_data: false,
        }
    }

    /// Tell the model what `version` this installer is (tests use another one to see upgrades).
    pub fn with_version(mut self, version: &str) -> Model {
        self.version = version.to_string();
        self
    }

    /// Effects to run when the window opens.
    pub fn start(&self) -> Vec<Effect> {
        vec![Effect::LoadStatus]
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub fn flow(&self) -> Flow {
        self.flow
    }

    pub fn selected_folder(&self) -> Option<&Candidate> {
        self.selected.and_then(|i| self.candidates.get(i))
    }

    pub fn login_state(&self) -> LoginState {
        self.login
    }

    /// The window must not be closed now: files are being changed.
    pub fn is_busy(&self) -> bool {
        self.page == Page::Working
    }

    fn installed(&self) -> Installed {
        self.status
            .as_ref()
            .map_or(Installed::No, |s| installed_relation(s, &self.version))
    }

    fn is_installed(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.installed_version.is_some())
    }

    fn mode(&self) -> Mode {
        if self.flow == Flow::Repair {
            Mode::Repair
        } else {
            Mode::Install
        }
    }

    // -----------------------------------------------------------------------------------------
    // Updating

    pub fn update(&mut self, ev: Event) -> Vec<Effect> {
        match ev {
            Event::Press(a) => self.press(a),
            Event::Select(i) => {
                if self.page == Page::Folder && i < self.candidates.len() && !self.scanning {
                    self.selected = Some(i);
                }
                vec![]
            }
            Event::Move(d) => {
                if self.page == Page::Folder && !self.candidates.is_empty() && !self.scanning {
                    let n = self.candidates.len() as i32;
                    let cur = self
                        .selected
                        .map_or(if d > 0 { -1 } else { n }, |i| i as i32);
                    self.selected = Some((cur + d).clamp(0, n - 1) as usize);
                }
                vec![]
            }
            Event::Dropped(p) => match self.page {
                Page::Welcome if self.status.is_some() => {
                    self.preferred = vec![p];
                    self.press(Action::Install)
                }
                Page::Folder if !self.scanning => {
                    self.folder_note = None;
                    vec![Effect::Resolve(p)]
                }
                _ => vec![],
            },
            Event::SetRemoveData(b) => {
                self.remove_data = b;
                vec![]
            }
            Event::StatusLoaded(s) => {
                self.status = Some(s);
                vec![]
            }
            Event::Discovered(list) => {
                if self.page != Page::Folder || !self.scanning {
                    return vec![];
                }
                self.scanning = false;
                // Folders the player added while the search ran stay.
                let mut merged = list;
                for c in std::mem::take(&mut self.candidates) {
                    if !merged.iter().any(|m| same(&m.dir, &c.dir)) {
                        merged.push(c);
                    }
                }
                self.candidates = merged;
                let preferred = self
                    .candidates
                    .iter()
                    .position(|c| self.preferred.iter().any(|p| same(p, &c.dir)));
                let supported: Vec<usize> = self
                    .candidates
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.support.supported())
                    .map(|(i, _)| i)
                    .collect();
                self.selected = match (preferred, supported.as_slice()) {
                    (Some(i), _) => Some(i),
                    (None, [only]) => Some(*only),
                    _ => None,
                };
                vec![]
            }
            Event::Browsed(Some(p)) => {
                if self.page == Page::Folder {
                    self.folder_note = None;
                    vec![Effect::Resolve(p)]
                } else {
                    vec![]
                }
            }
            Event::Browsed(None) => vec![],
            Event::Resolved(r) => {
                if self.page != Page::Folder {
                    return vec![];
                }
                match r {
                    Ok(c) => {
                        self.folder_note = None;
                        let i = match self.candidates.iter().position(|x| same(&x.dir, &c.dir)) {
                            Some(i) => i,
                            None => {
                                self.candidates.push(c);
                                self.candidates.len() - 1
                            }
                        };
                        self.selected = Some(i);
                    }
                    Err(msg) => self.folder_note = Some(msg),
                }
                vec![]
            }
            Event::Planned(r) => {
                if self.page != Page::Review || self.plan.is_some() {
                    return vec![];
                }
                match r {
                    Ok(p) => {
                        self.plan = Some(p);
                        vec![]
                    }
                    Err(e) => {
                        self.outcome = Some(Outcome::Error(e));
                        self.retry = Retry::Plan;
                        self.page = Page::Result;
                        vec![]
                    }
                }
            }
            Event::Applied(a) => {
                if self.page != Page::Working || self.flow == Flow::Uninstall {
                    return vec![];
                }
                self.finished(a)
            }
            Event::Uninstalled(a) => {
                if self.page != Page::Working || self.flow != Flow::Uninstall {
                    return vec![];
                }
                self.finished(a)
            }
            Event::LoginChecked(signed_in) => {
                if self.page == Page::Login && self.login == LoginState::Checking {
                    self.login = if signed_in {
                        LoginState::AlreadySignedIn
                    } else {
                        LoginState::Idle
                    };
                }
                vec![]
            }
            Event::LoginFinished(ok) => {
                if self.page == Page::Login && self.login == LoginState::Waiting {
                    self.login = if ok {
                        LoginState::SignedIn
                    } else {
                        LoginState::NotFinished
                    };
                }
                vec![]
            }
            Event::DoctorDone(d) => {
                if self.page == Page::Doctor {
                    self.doctor = Some(d);
                }
                vec![]
            }
            Event::UninstallPrepared(u) => {
                if self.page == Page::Uninstall {
                    self.uninstall = Some(u);
                }
                vec![]
            }
        }
    }

    /// An install, repair or uninstall came back.
    fn finished(&mut self, a: Applied) -> Vec<Effect> {
        match a {
            Applied::Blocked(b) => {
                self.outcome = Some(Outcome::Blocked(b));
                self.page = Page::Result;
                vec![]
            }
            Applied::Failed(e) => {
                self.outcome = Some(Outcome::Error(e));
                self.page = Page::Result;
                vec![]
            }
            Applied::Done { ok: false, lines } => {
                self.outcome = Some(Outcome::Problem(lines));
                self.page = Page::Result;
                vec![]
            }
            Applied::Done { ok: true, lines } => {
                self.report = lines;
                self.outcome = None;
                if self.flow == Flow::Install {
                    self.page = Page::Login;
                    self.login = LoginState::Checking;
                    self.login_skipped = false;
                    vec![Effect::CheckLogin]
                } else {
                    self.page = Page::Done;
                    vec![]
                }
            }
        }
    }

    fn start_install_flow(&mut self) -> Vec<Effect> {
        self.flow = Flow::Install;
        self.page = Page::Folder;
        self.scanning = true;
        self.candidates.clear();
        self.selected = None;
        self.folder_note = None;
        self.plan = None;
        self.details_open = false;
        vec![Effect::Discover(self.preferred.clone())]
    }

    fn start_plan(&mut self, mode_flow: Flow, folders: Vec<PathBuf>) -> Vec<Effect> {
        self.flow = mode_flow;
        self.folders = folders;
        self.page = Page::Review;
        self.plan = None;
        self.details_open = false;
        self.retry = Retry::Plan;
        vec![Effect::Plan {
            mode: self.mode(),
            folders: self.folders.clone(),
        }]
    }

    fn go_home(&mut self) -> Vec<Effect> {
        self.page = Page::Welcome;
        self.flow = Flow::Install;
        self.outcome = None;
        self.plan = None;
        self.doctor = None;
        self.uninstall = None;
        self.copied = false;
        self.remove_data = false;
        vec![Effect::LoadStatus]
    }

    fn press(&mut self, a: Action) -> Vec<Effect> {
        use Action as A;
        match (self.page, a) {
            // --- Welcome
            (Page::Welcome, A::Install) if self.status.is_some() => self.start_install_flow(),
            (Page::Welcome | Page::Doctor, A::Repair) if self.is_installed() => {
                let recorded = self
                    .status
                    .as_ref()
                    .map(|s| s.runners.clone())
                    .unwrap_or_default();
                self.flow = Flow::Repair;
                if recorded.is_empty() {
                    let fx = self.start_install_flow();
                    self.flow = Flow::Repair;
                    fx
                } else {
                    self.start_plan(Flow::Repair, recorded)
                }
            }
            (Page::Welcome, A::Uninstall) if self.is_installed() => {
                self.flow = Flow::Uninstall;
                self.page = Page::Uninstall;
                self.uninstall = None;
                self.remove_data = false;
                vec![Effect::PrepareUninstall]
            }
            (Page::Welcome, A::CheckSetup) => {
                self.page = Page::Doctor;
                self.doctor = None;
                self.copied = false;
                vec![Effect::Doctor]
            }
            (Page::Welcome, A::About) => {
                self.page = Page::About;
                vec![]
            }
            (Page::About, A::Back) => {
                self.page = Page::Welcome;
                vec![]
            }

            // --- Folder
            (Page::Folder, A::Browse) if !self.scanning => vec![Effect::Browse],
            (Page::Folder, A::Back) => {
                self.page = Page::Welcome;
                self.scanning = false;
                vec![]
            }
            (Page::Folder, A::Continue) => match self.selected_folder().map(|c| c.dir.clone()) {
                Some(dir) => self.start_plan(self.flow, vec![dir]),
                None => vec![],
            },

            // --- Review
            (Page::Review, A::ToggleDetails) => {
                self.details_open = !self.details_open;
                vec![]
            }
            (Page::Review, A::Back) => {
                if self.flow == Flow::Repair
                    && self.status.as_ref().is_some_and(|s| !s.runners.is_empty())
                {
                    self.go_home()
                } else {
                    self.page = Page::Folder;
                    vec![]
                }
            }
            (Page::Review, A::TryAgain) => {
                self.plan = None;
                vec![Effect::Plan {
                    mode: self.mode(),
                    folders: self.folders.clone(),
                }]
            }
            (Page::Review, A::ConfirmInstall) => {
                let ok = self
                    .plan
                    .as_ref()
                    .is_some_and(|p| p.blockers.is_empty() && p.problems.is_empty());
                if !ok {
                    return vec![];
                }
                self.page = Page::Working;
                self.retry = Retry::Apply;
                vec![Effect::Apply {
                    mode: self.mode(),
                    folders: self.folders.clone(),
                }]
            }

            // --- Result (something went wrong)
            (Page::Result, A::TryAgain) => match self.retry {
                Retry::Plan => {
                    self.page = Page::Review;
                    self.plan = None;
                    self.outcome = None;
                    vec![Effect::Plan {
                        mode: self.mode(),
                        folders: self.folders.clone(),
                    }]
                }
                Retry::Apply => {
                    self.page = Page::Working;
                    self.outcome = None;
                    vec![Effect::Apply {
                        mode: self.mode(),
                        folders: self.folders.clone(),
                    }]
                }
                Retry::Uninstall => {
                    self.page = Page::Working;
                    self.outcome = None;
                    vec![Effect::Uninstall {
                        remove_data: self.remove_data,
                    }]
                }
            },
            (Page::Result, A::BackToStart) | (Page::Result, A::Back) => self.go_home(),
            (Page::Result, A::CopyReport) => {
                self.copied = true;
                vec![Effect::CopyText(self.problem_text())]
            }

            // --- Login
            (Page::Login, A::SignIn | A::TryAgain)
                if matches!(self.login, LoginState::Idle | LoginState::NotFinished) =>
            {
                self.login = LoginState::Waiting;
                vec![Effect::RunLogin]
            }
            (Page::Login, A::SkipLogin) => {
                self.login_skipped = true;
                self.page = Page::Done;
                vec![]
            }
            (Page::Login, A::Continue)
                if matches!(
                    self.login,
                    LoginState::SignedIn | LoginState::AlreadySignedIn
                ) =>
            {
                self.page = Page::Done;
                vec![]
            }

            // --- Done
            (Page::Done, A::Finish) => vec![Effect::Quit],

            // --- Doctor
            (Page::Doctor, A::Back) => self.go_home(),
            (Page::Doctor, A::CopyReport) => match &self.doctor {
                Some(d) => {
                    self.copied = true;
                    vec![Effect::CopyText(d.report.clone())]
                }
                None => vec![],
            },

            // --- Uninstall
            (Page::Uninstall, A::Back) => self.go_home(),
            (Page::Uninstall, A::ConfirmUninstall) if self.uninstall.is_some() => {
                self.page = Page::Working;
                self.retry = Retry::Uninstall;
                vec![Effect::Uninstall {
                    remove_data: self.remove_data,
                }]
            }
            _ => vec![],
        }
    }

    /// The plain text of what went wrong, for "Copy details".
    fn problem_text(&self) -> String {
        let mut s = String::from("ViceTunes setup problem\n\n");
        match &self.outcome {
            Some(Outcome::Blocked(b)) => {
                for l in b {
                    s.push_str(l);
                    s.push('\n');
                }
            }
            Some(Outcome::Problem(lines)) => {
                for l in lines {
                    s.push_str(&format!("{}\n", l.text));
                }
            }
            Some(Outcome::Error(e)) => {
                s.push_str(e);
                s.push('\n');
            }
            None => {}
        }
        self.masker.mask(&s)
    }

    // -----------------------------------------------------------------------------------------
    // The view

    pub fn view(&self) -> View {
        match self.page {
            Page::Welcome => self.view_welcome(),
            Page::Folder => self.view_folder(),
            Page::Review => self.view_review(),
            Page::Working => self.view_working(),
            Page::Result => self.view_result(),
            Page::Login => self.view_login(),
            Page::Done => self.view_done(),
            Page::Doctor => self.view_doctor(),
            Page::Uninstall => self.view_uninstall(),
            Page::About => self.view_about(),
        }
    }

    fn steps(&self) -> Vec<String> {
        let list: &[&str] = match self.flow {
            Flow::Install => &["Game folder", "Review", "Install", "Spotify", "Done"],
            Flow::Repair => &["Review", "Repair", "Done"],
            Flow::Uninstall => &["Confirm", "Remove", "Done"],
        };
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Which step the current page is, for the sidebar.
    fn step_of(&self) -> i32 {
        match (self.flow, self.page) {
            (Flow::Install, Page::Folder) => 0,
            (Flow::Install, Page::Review) => 1,
            (Flow::Install, Page::Working) => 2,
            (Flow::Install, Page::Login) => 3,
            (Flow::Install, Page::Done) => 4,
            (Flow::Install, Page::Result) => 2,
            (Flow::Repair, Page::Folder | Page::Review) => 0,
            (Flow::Repair, Page::Working | Page::Result) => 1,
            (Flow::Repair, Page::Done) => 2,
            (Flow::Uninstall, Page::Uninstall) => 0,
            (Flow::Uninstall, Page::Working | Page::Result) => 1,
            (Flow::Uninstall, Page::Done) => 2,
            _ => -1,
        }
    }

    fn base(&self, title: impl Into<String>) -> View {
        let mut v = View::new(self.page, title);
        v.version = self.version.clone();
        v.step = self.step_of();
        if v.step >= 0 {
            v.steps = self.steps();
        }
        v
    }

    fn view_welcome(&self) -> View {
        let mut v = self.base("Welcome to ViceTunes");
        v.lead = "ViceTunes adds a music app to your in-game phone, so your Spotify music plays while you drive.".into();
        let Some(status) = &self.status else {
            v.busy_text = "Checking what is installed...".into();
            v.buttons.push(disabled(btn(
                Action::Install,
                "Install",
                ButtonKind::Primary,
            )));
            return v;
        };
        let rel = self.installed();
        let (label, line) = match &rel {
            Installed::No => ("Install", "ViceTunes is not installed yet.".to_string()),
            Installed::Older(old) => (
                "Update",
                format!(
                    "Version {old} is installed. This installer has version {}.",
                    self.version
                ),
            ),
            Installed::Same => (
                "Install again",
                format!("Version {} is installed and up to date.", self.version),
            ),
            Installed::Newer(new) => (
                "Install",
                format!(
                    "A newer version ({new}) is installed. This installer has version {}.",
                    self.version
                ),
            ),
        };
        v.status = Some(match &status.record_error {
            Some(e) => Notice {
                tone: Tone::Warn,
                title: "ViceTunes's install record can't be read".into(),
                text: e.to_string(),
            },
            None => Notice {
                tone: if rel == Installed::No {
                    Tone::Plain
                } else {
                    Tone::Ok
                },
                title: line,
                text: match status.runners.len() {
                    0 => String::new(),
                    1 => "It is set up for 1 game folder.".into(),
                    n => format!("It is set up for {n} game folders."),
                },
            },
        });
        if rel == Installed::No {
            v.items = vec![
                Item::new(
                    Tone::Plain,
                    "Pick your game",
                    "ViceTunes finds your game folder, or you point to it.",
                ),
                Item::new(
                    Tone::Plain,
                    "Check what will change",
                    "You see every file first. Nothing changes until you say so.",
                ),
                Item::new(
                    Tone::Plain,
                    "Sign in to Spotify",
                    "Once, or later if you prefer.",
                ),
            ];
        }
        v.buttons
            .push(btn(Action::CheckSetup, "Check my setup", ButtonKind::Quiet));
        if self.is_installed() {
            v.buttons
                .push(btn(Action::Repair, "Repair", ButtonKind::Quiet));
            v.buttons
                .push(btn(Action::Uninstall, "Uninstall", ButtonKind::Quiet));
        }
        v.buttons
            .push(btn(Action::About, "About", ButtonKind::Quiet));
        v.buttons
            .push(btn(Action::Install, label, ButtonKind::Primary));
        v.hint = "You can also drop your game folder on this window.".into();
        v
    }

    fn view_folder(&self) -> View {
        let mut v = self.base(if self.flow == Flow::Repair {
            "Which game folder?"
        } else {
            "Choose your game folder"
        });
        v.escape = Some(Action::Back);
        if self.scanning {
            v.lead = "ViceTunes goes into the mods folder of your game.".into();
            v.busy_text = "Looking for your game...".into();
            v.buttons
                .push(btn(Action::Back, "Back", ButtonKind::Secondary));
            v.buttons.push(disabled(btn(
                Action::Continue,
                "Continue",
                ButtonKind::Primary,
            )));
            return v;
        }
        v.lead = if self.candidates.is_empty() {
            "No game folder was found on this PC. Browse for it, or drop the folder on this window."
                .into()
        } else {
            "ViceTunes goes into the mods folder of your game. Pick the one you play with.".into()
        };
        v.cards = self
            .candidates
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (badge, tone) = match c.support {
                    Support::Works | Support::WorksNoIcon => ("Works with ViceTunes", Tone::Ok),
                    Support::NotYet => ("This version can't show ViceTunes yet", Tone::Warn),
                    Support::Unknown => ("Couldn't check", Tone::Plain),
                };
                CardView {
                    name: c.name.clone(),
                    path: c.dir.display().to_string(),
                    how: c.how.clone(),
                    badge: badge.into(),
                    tone,
                    installed_here: c.installed_here,
                    selected: self.selected == Some(i),
                }
            })
            .collect();
        v.selected = self.selected.map_or(-1, |i| i as i32);
        let mut continue_label = "Continue";
        if let Some(c) = self.selected_folder() {
            match c.support {
                Support::Works => {}
                Support::WorksNoIcon => {
                    v.notice = Some(Notice {
                        tone: Tone::Warn,
                        title: format!("{} has no phone icon yet", c.name),
                        text: "ViceTunes will take over the whole phone screen while it is open."
                            .into(),
                    });
                }
                Support::NotYet => {
                    continue_label = "Continue anyway";
                    v.notice = Some(Notice {
                        tone: Tone::Warn,
                        title: format!("This version of {} can't show ViceTunes yet", c.name),
                        text: "You can still install. ViceTunes does no harm, but nothing shows on the phone until you update this game folder to a build with phone support.".into(),
                    });
                }
                Support::Unknown => {
                    continue_label = "Continue anyway";
                    v.notice = Some(Notice {
                        tone: Tone::Warn,
                        title: "Couldn't check this folder".into(),
                        text: "No game program was found in it, so there is no way to tell whether it supports the ViceTunes phone. You can still install.".into(),
                    });
                }
            }
        }
        if let Some(note) = &self.folder_note {
            v.notice = Some(Notice {
                tone: Tone::Bad,
                title: "That folder can't be used".into(),
                text: note.clone(),
            });
        }
        v.hint = "You can also drop a folder on this window.".into();
        v.buttons
            .push(btn(Action::Back, "Back", ButtonKind::Secondary));
        v.buttons
            .push(btn(Action::Browse, "Browse...", ButtonKind::Secondary));
        let cont = btn(Action::Continue, continue_label, ButtonKind::Primary);
        v.buttons.push(if self.selected.is_some() {
            cont
        } else {
            disabled(cont)
        });
        v
    }

    fn view_review(&self) -> View {
        let kind = self.plan.as_ref().map(|p| p.kind);
        let title = match kind {
            Some(PlanKind::Update) => "Ready to update",
            Some(PlanKind::Repair) => "Ready to repair",
            Some(PlanKind::Reinstall) => "Ready to install again",
            _ if self.flow == Flow::Repair => "Ready to repair",
            _ => "Ready to install",
        };
        let mut v = self.base(title);
        v.escape = Some(Action::Back);
        v.buttons
            .push(btn(Action::Back, "Back", ButtonKind::Secondary));
        let Some(plan) = &self.plan else {
            v.busy_text = "Working out what to do...".into();
            v.lead = "Nothing has been changed.".into();
            v.buttons.push(disabled(btn(
                Action::ConfirmInstall,
                "Install",
                ButtonKind::Primary,
            )));
            return v;
        };
        let go = match plan.kind {
            PlanKind::Update => "Update",
            PlanKind::Repair => "Repair",
            _ => "Install",
        };
        v.lead = format!(
            "Nothing has been changed yet. This is what happens when you press {}.",
            if plan.changes_something {
                go
            } else {
                "Continue"
            }
        );
        v.items = plan.summary.clone();
        v.details = plan.details.clone();
        v.details_open = self.details_open;
        if !plan.blockers.is_empty() {
            v.notice = Some(Notice {
                tone: Tone::Bad,
                title: "Close the game first".into(),
                text: blocker_text(&plan.blockers),
            });
        } else if !plan.problems.is_empty() {
            v.notice = Some(Notice {
                tone: Tone::Bad,
                title: "This can't be done yet".into(),
                text: plan.problems.join("\n"),
            });
        }
        v.buttons.push(btn(
            Action::ToggleDetails,
            if self.details_open {
                "Hide details"
            } else {
                "Show details"
            },
            ButtonKind::Quiet,
        ));
        if !plan.blockers.is_empty() {
            v.buttons
                .push(btn(Action::TryAgain, "Try again", ButtonKind::Primary));
        } else {
            let label = if plan.changes_something {
                go
            } else {
                "Continue"
            };
            let b = btn(Action::ConfirmInstall, label, ButtonKind::Primary);
            v.buttons.push(if plan.problems.is_empty() {
                b
            } else {
                disabled(b)
            });
        }
        v
    }

    fn view_working(&self) -> View {
        let (title, text) = match self.flow {
            Flow::Install => ("Installing ViceTunes", "Copying files..."),
            Flow::Repair => ("Repairing ViceTunes", "Putting files back..."),
            Flow::Uninstall => ("Removing ViceTunes", "Removing files..."),
        };
        let mut v = self.base(title);
        v.lead = "This only takes a moment. Please don't close this window.".into();
        v.busy_text = text.into();
        v
    }

    fn view_result(&self) -> View {
        let mut v = self.base("Something needs your attention");
        v.escape = Some(Action::BackToStart);
        match &self.outcome {
            Some(Outcome::Blocked(b)) => {
                v.title = "Close the game first".into();
                v.lead = "ViceTunes can't be changed while the game or ViceTunes is running. Nothing was changed.".into();
                v.items = b
                    .iter()
                    .map(|t| Item::new(Tone::Bad, t.clone(), ""))
                    .collect();
                v.hint = "Close it completely, then press Try again.".into();
            }
            Some(Outcome::Problem(lines)) => {
                v.lead = "Not everything could be done. Here is what happened.".into();
                v.items = lines
                    .iter()
                    .map(|l| Item::new(Tone::of_level(l.level), l.text.clone(), ""))
                    .collect();
            }
            Some(Outcome::Error(e)) => {
                v.title = "ViceTunes can't continue".into();
                v.lead = e.clone();
            }
            None => {}
        }
        v.buttons.push(btn(
            Action::BackToStart,
            "Back to start",
            ButtonKind::Secondary,
        ));
        if !matches!(self.outcome, Some(Outcome::Blocked(_))) {
            v.buttons.push(btn(
                Action::CopyReport,
                if self.copied {
                    "Copied"
                } else {
                    "Copy details"
                },
                ButtonKind::Secondary,
            ));
        }
        v.buttons
            .push(btn(Action::TryAgain, "Try again", ButtonKind::Primary));
        v
    }

    fn view_login(&self) -> View {
        let mut v = self.base("Sign in to Spotify");
        v.lead = "ViceTunes plays music from your Spotify account. You only need to sign in once. You can also skip this and do it later.".into();
        match self.login {
            LoginState::Checking => {
                v.busy_text = "Checking if you are already signed in...".into();
                v.buttons.push(btn(
                    Action::SkipLogin,
                    "Skip for now",
                    ButtonKind::Secondary,
                ));
            }
            LoginState::Idle => {
                v.status = Some(Notice {
                    tone: Tone::Plain,
                    title: "You sign in on Spotify's own page".into(),
                    text:
                        "A sign-in window opens. Sign in there the way you normally do on Spotify."
                            .into(),
                });
                v.buttons.push(btn(
                    Action::SkipLogin,
                    "Skip for now",
                    ButtonKind::Secondary,
                ));
                v.buttons.push(btn(
                    Action::SignIn,
                    "Sign in to Spotify",
                    ButtonKind::Primary,
                ));
            }
            LoginState::Waiting => {
                v.status = Some(Notice {
                    tone: Tone::Plain,
                    title: "Waiting for you to sign in".into(),
                    text: "A Spotify sign-in window is open. Finish signing in there. If you can't see it, look for it on the taskbar.".into(),
                });
                v.busy_text = "Waiting...".into();
                v.buttons.push(btn(
                    Action::SkipLogin,
                    "Skip for now",
                    ButtonKind::Secondary,
                ));
            }
            LoginState::SignedIn | LoginState::AlreadySignedIn => {
                v.status = Some(Notice {
                    tone: Tone::Ok,
                    title: if self.login == LoginState::SignedIn {
                        "You are signed in to Spotify".into()
                    } else {
                        "You are already signed in to Spotify".into()
                    },
                    text: "Nothing more to do here.".into(),
                });
                v.buttons
                    .push(btn(Action::Continue, "Continue", ButtonKind::Primary));
            }
            LoginState::NotFinished => {
                v.status = Some(Notice {
                    tone: Tone::Warn,
                    title: "Sign-in did not finish".into(),
                    text:
                        "ViceTunes is still installed. Try again, or skip this and sign in later."
                            .into(),
                });
                v.buttons.push(btn(
                    Action::SkipLogin,
                    "Skip for now",
                    ButtonKind::Secondary,
                ));
                v.buttons
                    .push(btn(Action::TryAgain, "Try again", ButtonKind::Primary));
            }
        }
        v
    }

    fn view_done(&self) -> View {
        let (title, lead) = match self.flow {
            Flow::Install => (
                "All done",
                "Close and reopen your game launcher, then start the game.",
            ),
            Flow::Repair => (
                "ViceTunes is repaired",
                "Close and reopen your game launcher, then start the game.",
            ),
            Flow::Uninstall => (
                "ViceTunes was removed",
                "Close and reopen your game launcher so it forgets the ViceTunes settings.",
            ),
        };
        let mut v = self.base(title);
        v.lead = lead.into();
        v.status = Some(Notice {
            tone: Tone::Ok,
            title: match self.flow {
                Flow::Install => "ViceTunes is installed",
                Flow::Repair => "Everything is back in place",
                Flow::Uninstall => "ViceTunes is gone from your game",
            }
            .into(),
            text: String::new(),
        });
        // Anything the player should know: left alone, not supported, kept data.
        v.items = self
            .report
            .iter()
            .filter(|l| matches!(l.level, Level::Warn) || is_aside(l))
            .map(|l| Item::new(Tone::of_level(l.level), l.text.clone(), ""))
            .collect();
        if self.flow == Flow::Install && self.login_skipped {
            v.items.push(Item::new(
                Tone::Plain,
                "You skipped the Spotify sign-in.",
                "ViceTunes asks you the first time it starts. You can also open the Windows Run box (Windows key + R) and run %LOCALAPPDATA%\\ViceTunes\\vicetunes.exe --web-login",
            ));
        }
        v.buttons
            .push(btn(Action::Finish, "Finish", ButtonKind::Primary));
        v
    }

    fn view_doctor(&self) -> View {
        let mut v = self.base("Check my setup");
        v.escape = Some(Action::Back);
        v.buttons
            .push(btn(Action::Back, "Back", ButtonKind::Secondary));
        let Some(d) = &self.doctor else {
            v.busy_text = "Checking your setup...".into();
            return v;
        };
        v.lead = d.headline.clone();
        v.items = d.items.clone();
        v.buttons.push(btn(
            Action::CopyReport,
            if self.copied { "Copied" } else { "Copy report" },
            ButtonKind::Secondary,
        ));
        v.hint = "The report hides your Windows user name and holds no passwords.".into();
        if !d.all_fine && self.is_installed() {
            v.buttons
                .push(btn(Action::Repair, "Repair", ButtonKind::Primary));
        }
        v
    }

    fn view_uninstall(&self) -> View {
        let mut v = self.base("Remove ViceTunes?");
        v.escape = Some(Action::Back);
        v.lead = "This removes the files ViceTunes added and turns its Windows settings off again. Files that ViceTunes did not install stay where they are.".into();
        v.buttons
            .push(btn(Action::Back, "Cancel", ButtonKind::Secondary));
        let Some(u) = &self.uninstall else {
            v.busy_text = "Looking at what is installed...".into();
            return v;
        };
        v.items = u
            .removes
            .iter()
            .map(|t| Item::new(Tone::Plain, t.clone(), ""))
            .collect();
        if !u.data_paths.is_empty() {
            v.check = Some(CheckView {
                label: "Also remove my login and settings".into(),
                checked: self.remove_data,
                note: format!(
                    "Your Spotify login and ViceTunes settings stay unless you tick this.\n{}",
                    u.data_paths.join("\n")
                ),
            });
        }
        v.buttons.push(btn(
            Action::ConfirmUninstall,
            "Uninstall",
            ButtonKind::Primary,
        ));
        v
    }

    fn view_about(&self) -> View {
        let mut v = self.base("About ViceTunes Setup");
        v.escape = Some(Action::Back);
        v.lead = format!(
            "Version {}. ViceTunes is free to use, change and share with credit. This window is drawn with Slint.",
            self.version
        );
        v.buttons
            .push(btn(Action::Back, "Back", ButtonKind::Primary));
        v
    }
}

/// Report notes the last page should repeat (they matter after the job: kept data, a launcher that
/// must be restarted is already in the page's lead, so it is not repeated).
fn is_aside(l: &Line) -> bool {
    l.level == Level::Note
        && (l.text.contains("were kept in") || l.text.contains("still holds files"))
}

fn blocker_text(b: &[String]) -> String {
    b.join("\n")
}

fn same(a: &Path, b: &Path) -> bool {
    crate::fsutil::same_path(a, b)
}

// ---------------------------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(dir: &str, support: Support) -> Candidate {
        Candidate {
            dir: PathBuf::from(dir),
            name: friendly_name(
                Path::new(dir)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(""),
            ),
            family: "LarpCity family".into(),
            how: "Found on this PC".into(),
            support,
            installed_here: false,
        }
    }

    fn status(version: Option<&str>, runners: &[&str]) -> StatusInfo {
        StatusInfo {
            installed_version: version.map(Into::into),
            runners: runners.iter().map(PathBuf::from).collect(),
            record_error: None,
        }
    }

    fn start(status: StatusInfo) -> Model {
        let mut m = Model::new("Alex", vec![]);
        assert_eq!(m.start(), vec![Effect::LoadStatus]);
        m.update(Event::StatusLoaded(status));
        m
    }

    fn plan_ok() -> PlanView {
        PlanView {
            kind: PlanKind::Install,
            summary: vec![Item::new(Tone::Plain, "The ViceTunes app", "2 files")],
            details: vec![DetailRow {
                name: "vicetunes.exe".into(),
                place: "C:\\x\\vicetunes.exe".into(),
                action: "New".into(),
                tone: Tone::Plain,
            }],
            blockers: vec![],
            problems: vec![],
            changes_something: true,
        }
    }

    fn done_lines() -> Vec<Line> {
        vec![Line {
            level: Level::Done,
            text: "Added app file".into(),
        }]
    }

    #[test]
    fn welcome_offers_install_only_when_nothing_is_installed() {
        let m = start(status(None, &[]));
        let v = m.view();
        let labels: Vec<_> = v.buttons.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["Check my setup", "About", "Install"]);
        assert_eq!(v.buttons.last().unwrap().kind, ButtonKind::Primary);
        assert!(v.buttons.iter().all(|b| b.enabled));
    }

    #[test]
    fn welcome_waits_for_the_status_before_it_lets_you_install() {
        let m = Model::new("Alex", vec![]);
        let v = m.view();
        assert!(!v.button(Action::Install).unwrap().enabled);
        assert!(!v.busy_text.is_empty());
    }

    #[test]
    fn an_older_install_says_update_and_a_current_one_says_install_again() {
        let m = start(status(Some("0.0.1"), &["D:\\Games\\Vodka"])).with_version("0.1.0");
        let v = m.view();
        assert_eq!(v.button(Action::Install).unwrap().label, "Update");
        assert!(v.button(Action::Repair).is_some() && v.button(Action::Uninstall).is_some());
        assert!(v.status.as_ref().unwrap().title.contains("0.0.1"));
        let m = start(status(Some("0.1.0"), &["D:\\Games\\Vodka"])).with_version("0.1.0");
        assert_eq!(
            m.view().button(Action::Install).unwrap().label,
            "Install again"
        );
        let m = start(status(Some("0.2.0"), &["D:\\Games\\Vodka"])).with_version("0.1.0");
        assert_eq!(m.view().button(Action::Install).unwrap().label, "Install");
        assert!(m.view().status.unwrap().title.contains("newer"));
    }

    #[test]
    fn version_compare_is_numeric() {
        assert_eq!(compare_versions("0.9.0", "0.10.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("2.0.0", "1.9.9"), Ordering::Greater);
    }

    #[test]
    fn installing_walks_through_every_page() {
        let mut m = start(status(None, &[]));
        // Welcome -> Folder
        assert_eq!(
            m.update(Event::Press(Action::Install)),
            vec![Effect::Discover(vec![])]
        );
        assert_eq!(m.page(), Page::Folder);
        assert!(!m.view().busy_text.is_empty());
        assert!(!m.view().button(Action::Continue).unwrap().enabled);
        // Search done: one supported folder is preselected.
        m.update(Event::Discovered(vec![
            cand("D:\\Games\\Vodka", Support::Works),
            cand("D:\\Old\\Larp", Support::NotYet),
        ]));
        let v = m.view();
        assert_eq!(v.cards.len(), 2);
        assert_eq!(v.selected, 0);
        assert_eq!(v.cards[0].badge, "Works with ViceTunes");
        assert_eq!(v.cards[1].badge, "This version can't show ViceTunes yet");
        assert!(v.notice.is_none());
        // Continue -> Review (plan requested)
        let fx = m.update(Event::Press(Action::Continue));
        assert_eq!(
            fx,
            vec![Effect::Plan {
                mode: Mode::Install,
                folders: vec![PathBuf::from("D:\\Games\\Vodka")]
            }]
        );
        assert_eq!(m.page(), Page::Review);
        assert!(!m.view().busy_text.is_empty());
        m.update(Event::Planned(Ok(plan_ok())));
        let v = m.view();
        assert_eq!(v.title, "Ready to install");
        assert!(v.button(Action::ConfirmInstall).unwrap().enabled);
        assert!(!v.details_open);
        m.update(Event::Press(Action::ToggleDetails));
        assert!(m.view().details_open);
        assert_eq!(
            m.view().button(Action::ToggleDetails).unwrap().label,
            "Hide details"
        );
        // Install -> Working -> Login -> Done
        let fx = m.update(Event::Press(Action::ConfirmInstall));
        assert!(matches!(fx.as_slice(), [Effect::Apply { .. }]));
        assert_eq!(m.page(), Page::Working);
        assert!(m.is_busy());
        let fx = m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: done_lines(),
        }));
        assert_eq!(fx, vec![Effect::CheckLogin]);
        assert_eq!(m.page(), Page::Login);
        assert!(!m.is_busy());
        m.update(Event::LoginChecked(false));
        assert_eq!(m.login_state(), LoginState::Idle);
        assert!(m.view().button(Action::SignIn).is_some());
        assert_eq!(
            m.update(Event::Press(Action::SignIn)),
            vec![Effect::RunLogin]
        );
        assert_eq!(m.login_state(), LoginState::Waiting);
        m.update(Event::LoginFinished(true));
        assert_eq!(m.login_state(), LoginState::SignedIn);
        m.update(Event::Press(Action::Continue));
        assert_eq!(m.page(), Page::Done);
        let v = m.view();
        assert!(v.lead.contains("Close and reopen your game launcher"));
        assert_eq!(m.update(Event::Press(Action::Finish)), vec![Effect::Quit]);
    }

    #[test]
    fn nothing_is_preselected_unless_exactly_one_folder_is_supported() {
        for (list, expect) in [
            (vec![], -1),
            (vec![cand("D:\\A\\Vodka", Support::NotYet)], -1),
            (vec![cand("D:\\A\\Vodka", Support::Unknown)], -1),
            (
                vec![
                    cand("D:\\A\\Vodka", Support::Works),
                    cand("D:\\B\\Larp", Support::WorksNoIcon),
                ],
                -1,
            ),
            (
                vec![
                    cand("D:\\A\\Vodka", Support::NotYet),
                    cand("D:\\B\\Larp", Support::WorksNoIcon),
                ],
                1,
            ),
        ] {
            let mut m = start(status(None, &[]));
            m.update(Event::Press(Action::Install));
            m.update(Event::Discovered(list));
            assert_eq!(m.view().selected, expect);
            assert_eq!(
                m.view().button(Action::Continue).unwrap().enabled,
                expect >= 0
            );
        }
    }

    #[test]
    fn a_folder_dropped_on_the_program_is_preselected() {
        let mut m = Model::new("Alex", vec![PathBuf::from("D:\\B\\Larp")]);
        m.update(Event::StatusLoaded(status(None, &[])));
        let fx = m.update(Event::Press(Action::Install));
        assert_eq!(
            fx,
            vec![Effect::Discover(vec![PathBuf::from("D:\\B\\Larp")])]
        );
        m.update(Event::Discovered(vec![
            cand("D:\\A\\Vodka", Support::Works),
            cand("D:\\B\\Larp", Support::NotYet),
        ]));
        assert_eq!(m.view().selected, 1);
    }

    #[test]
    fn an_unsupported_runner_gets_a_plain_warning_but_can_still_be_chosen() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Old\\Vodka",
            Support::NotYet,
        )]));
        m.update(Event::Select(0));
        let v = m.view();
        let n = v.notice.expect("warning");
        assert_eq!(n.tone, Tone::Warn);
        assert!(n.title.contains("can't show ViceTunes yet"));
        let go = v
            .buttons
            .iter()
            .find(|b| b.action == Action::Continue)
            .unwrap();
        assert_eq!(go.label, "Continue anyway");
        assert!(go.enabled);
        assert!(matches!(
            m.update(Event::Press(Action::Continue)).as_slice(),
            [Effect::Plan { .. }]
        ));
        m.update(Event::Planned(Ok(plan_ok())));
        assert!(m.view().button(Action::ConfirmInstall).unwrap().enabled);
    }

    #[test]
    fn a_folder_that_could_not_be_checked_is_labelled_so() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Mystery",
            Support::Unknown,
        )]));
        m.update(Event::Select(0));
        let v = m.view();
        assert_eq!(v.cards[0].badge, "Couldn't check");
        assert_eq!(v.notice.unwrap().title, "Couldn't check this folder");
    }

    #[test]
    fn browse_and_drop_add_a_card_and_select_it() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![]));
        assert!(m.view().lead.contains("Browse"));
        assert_eq!(m.update(Event::Press(Action::Browse)), vec![Effect::Browse]);
        let fx = m.update(Event::Browsed(Some(PathBuf::from("E:\\Mine"))));
        assert_eq!(fx, vec![Effect::Resolve(PathBuf::from("E:\\Mine"))]);
        m.update(Event::Resolved(Ok(cand("E:\\Mine\\Vodka", Support::Works))));
        assert_eq!(m.view().cards.len(), 1);
        assert_eq!(m.view().selected, 0);
        // The same folder again selects the existing card.
        m.update(Event::Resolved(Ok(cand(
            "e:\\mine\\vodka\\",
            Support::Works,
        ))));
        assert_eq!(m.view().cards.len(), 1);
        // A drop starts a lookup too; a bad one is explained.
        let fx = m.update(Event::Dropped(PathBuf::from("C:\\nothing.txt")));
        assert_eq!(fx, vec![Effect::Resolve(PathBuf::from("C:\\nothing.txt"))]);
        m.update(Event::Resolved(Err("That is a file.".into())));
        assert_eq!(m.view().notice.unwrap().text, "That is a file.");
        // Cancelling the picker does nothing.
        assert!(m.update(Event::Browsed(None)).is_empty());
    }

    #[test]
    fn dropping_a_folder_on_the_welcome_page_starts_the_install_with_it() {
        let mut m = start(status(None, &[]));
        let fx = m.update(Event::Dropped(PathBuf::from("D:\\Games\\Vodka")));
        assert_eq!(
            fx,
            vec![Effect::Discover(vec![PathBuf::from("D:\\Games\\Vodka")])]
        );
        assert_eq!(m.page(), Page::Folder);
    }

    #[test]
    fn arrow_keys_move_the_choice_and_stay_inside_the_list() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![
            cand("D:\\A\\Vodka", Support::NotYet),
            cand("D:\\B\\Larp", Support::NotYet),
        ]));
        assert_eq!(m.view().selected, -1);
        m.update(Event::Move(1));
        assert_eq!(m.view().selected, 0);
        m.update(Event::Move(1));
        m.update(Event::Move(1));
        assert_eq!(m.view().selected, 1);
        m.update(Event::Move(-1));
        m.update(Event::Move(-1));
        assert_eq!(m.view().selected, 0);
    }

    #[test]
    fn a_running_game_stops_the_review_and_the_install_with_a_try_again() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Press(Action::Continue));
        let mut blocked = plan_ok();
        blocked.blockers = vec!["The game is running (vodka.exe).".into()];
        m.update(Event::Planned(Ok(blocked)));
        let v = m.view();
        assert_eq!(v.notice.as_ref().unwrap().title, "Close the game first");
        assert!(v.button(Action::ConfirmInstall).is_none());
        assert!(v.button(Action::TryAgain).unwrap().enabled);
        // Try again plans again; now it is clear.
        assert!(matches!(
            m.update(Event::Press(Action::TryAgain)).as_slice(),
            [Effect::Plan { .. }]
        ));
        m.update(Event::Planned(Ok(plan_ok())));
        assert!(m.view().notice.is_none());
        // The game starts between the review and the click.
        m.update(Event::Press(Action::ConfirmInstall));
        m.update(Event::Applied(Applied::Blocked(vec![
            "The game is running (vodka.exe).".into(),
        ])));
        assert_eq!(m.page(), Page::Result);
        let v = m.view();
        assert_eq!(v.title, "Close the game first");
        assert!(v.hint.contains("Try again"));
        assert!(v.button(Action::TryAgain).is_some());
        // Try again applies again, and this time it works.
        assert!(matches!(
            m.update(Event::Press(Action::TryAgain)).as_slice(),
            [Effect::Apply { .. }]
        ));
        assert_eq!(m.page(), Page::Working);
        m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: done_lines(),
        }));
        assert_eq!(m.page(), Page::Login);
    }

    #[test]
    fn a_job_that_half_fails_says_so_and_can_be_copied_without_the_user_name() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Press(Action::Continue));
        m.update(Event::Planned(Ok(plan_ok())));
        m.update(Event::Press(Action::ConfirmInstall));
        m.update(Event::Applied(Applied::Done {
            ok: false,
            lines: vec![Line {
                level: Level::Problem,
                text: "Could not write C:\\Users\\Alex\\AppData\\Local\\ViceTunes\\vicetunes.exe"
                    .into(),
            }],
        }));
        assert_eq!(m.page(), Page::Result);
        let fx = m.update(Event::Press(Action::CopyReport));
        match fx.as_slice() {
            [Effect::CopyText(t)] => {
                assert!(t.contains("<user>") && !t.contains("Alex"), "{t}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(m.view().button(Action::CopyReport).unwrap().label, "Copied");
        // Back to start reloads the status.
        assert_eq!(
            m.update(Event::Press(Action::BackToStart)),
            vec![Effect::LoadStatus]
        );
        assert_eq!(m.page(), Page::Welcome);
    }

    #[test]
    fn a_plan_that_cannot_be_made_is_an_error_page_with_a_retry() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Press(Action::Continue));
        m.update(Event::Planned(Err(
            "These files should be next to the installer".into(),
        )));
        let v = m.view();
        assert_eq!(m.page(), Page::Result);
        assert!(v.lead.contains("next to the installer"));
        assert!(matches!(
            m.update(Event::Press(Action::TryAgain)).as_slice(),
            [Effect::Plan { .. }]
        ));
        assert_eq!(m.page(), Page::Review);
    }

    #[test]
    fn plan_problems_disable_install() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Press(Action::Continue));
        let mut p = plan_ok();
        p.problems = vec!["C:\\x\\vicetunes.exe is in the way".into()];
        m.update(Event::Planned(Ok(p)));
        let v = m.view();
        assert!(!v.button(Action::ConfirmInstall).unwrap().enabled);
        assert_eq!(v.notice.unwrap().title, "This can't be done yet");
        assert!(m.update(Event::Press(Action::ConfirmInstall)).is_empty());
        assert_eq!(m.page(), Page::Review);
    }

    #[test]
    fn login_can_be_skipped_cancelled_and_retried() {
        let mut m = at_login();
        // Skipping goes to Done and says how to sign in later.
        m.update(Event::Press(Action::SkipLogin));
        assert_eq!(m.page(), Page::Done);
        assert!(m.view().items.iter().any(|i| i.title.contains("skipped")));

        // The sign-in window is closed without signing in.
        let mut m = at_login();
        m.update(Event::Press(Action::SignIn));
        m.update(Event::LoginFinished(false));
        assert_eq!(m.login_state(), LoginState::NotFinished);
        let v = m.view();
        assert_eq!(v.status.as_ref().unwrap().title, "Sign-in did not finish");
        assert!(v.button(Action::TryAgain).is_some() && v.button(Action::SkipLogin).is_some());
        assert_eq!(
            m.update(Event::Press(Action::TryAgain)),
            vec![Effect::RunLogin]
        );
        m.update(Event::LoginFinished(true));
        assert_eq!(m.login_state(), LoginState::SignedIn);
        m.update(Event::Press(Action::Continue));
        assert_eq!(m.page(), Page::Done);
        assert!(m.view().items.is_empty());

        // Already signed in: nothing to ask.
        let mut m = at_login_with(true);
        assert_eq!(m.login_state(), LoginState::AlreadySignedIn);
        assert!(m.view().button(Action::SignIn).is_none());
        m.update(Event::Press(Action::Continue));
        assert_eq!(m.page(), Page::Done);

        // A late answer after skipping changes nothing.
        let mut m = at_login();
        m.update(Event::Press(Action::SignIn));
        m.update(Event::Press(Action::SkipLogin));
        m.update(Event::LoginFinished(true));
        assert_eq!(m.page(), Page::Done);
    }

    fn at_login() -> Model {
        at_login_with(false)
    }

    fn at_login_with(signed_in: bool) -> Model {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Press(Action::Continue));
        m.update(Event::Planned(Ok(plan_ok())));
        m.update(Event::Press(Action::ConfirmInstall));
        m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: done_lines(),
        }));
        m.update(Event::LoginChecked(signed_in));
        m
    }

    #[test]
    fn repair_goes_straight_to_the_review_of_the_recorded_folders() {
        let mut m = start(status(Some("0.1.0"), &["D:\\Games\\Vodka"]));
        let fx = m.update(Event::Press(Action::Repair));
        assert_eq!(
            fx,
            vec![Effect::Plan {
                mode: Mode::Repair,
                folders: vec![PathBuf::from("D:\\Games\\Vodka")]
            }]
        );
        assert_eq!(m.page(), Page::Review);
        let mut p = plan_ok();
        p.kind = PlanKind::Repair;
        m.update(Event::Planned(Ok(p)));
        let v = m.view();
        assert_eq!(v.title, "Ready to repair");
        assert_eq!(v.step, 0);
        assert_eq!(v.steps.len(), 3);
        m.update(Event::Press(Action::ConfirmInstall));
        // A finished repair skips the sign-in.
        m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: done_lines(),
        }));
        assert_eq!(m.page(), Page::Done);
        assert_eq!(m.view().title, "ViceTunes is repaired");
        // Back from the review goes home, not to a folder list.
        let mut m = start(status(Some("0.1.0"), &["D:\\Games\\Vodka"]));
        m.update(Event::Press(Action::Repair));
        m.update(Event::Planned(Ok(plan_ok())));
        m.update(Event::Press(Action::Back));
        assert_eq!(m.page(), Page::Welcome);
    }

    #[test]
    fn repair_without_a_recorded_folder_asks_for_one() {
        let mut m = start(status(Some("0.1.0"), &[]));
        let fx = m.update(Event::Press(Action::Repair));
        assert_eq!(fx, vec![Effect::Discover(vec![])]);
        assert_eq!(m.page(), Page::Folder);
        assert_eq!(m.flow(), Flow::Repair);
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        let fx = m.update(Event::Press(Action::Continue));
        assert!(matches!(
            fx.as_slice(),
            [Effect::Plan {
                mode: Mode::Repair,
                ..
            }]
        ));
    }

    #[test]
    fn an_update_reviews_as_an_update_and_goes_through_the_sign_in_check() {
        let mut m = start(status(Some("0.0.1"), &["D:\\Games\\Vodka"])).with_version("0.1.0");
        assert_eq!(m.view().button(Action::Install).unwrap().label, "Update");
        m.update(Event::Press(Action::Install));
        m.update(Event::Discovered(vec![cand(
            "D:\\Games\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Press(Action::Continue));
        let mut p = plan_ok();
        p.kind = PlanKind::Update;
        m.update(Event::Planned(Ok(p)));
        let v = m.view();
        assert_eq!(v.title, "Ready to update");
        assert_eq!(v.button(Action::ConfirmInstall).unwrap().label, "Update");
        m.update(Event::Press(Action::ConfirmInstall));
        let fx = m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: done_lines(),
        }));
        assert_eq!(fx, vec![Effect::CheckLogin]);
    }

    #[test]
    fn a_review_with_nothing_to_change_says_continue() {
        let mut m = start(status(Some("0.1.0"), &["D:\\Games\\Vodka"]));
        m.update(Event::Press(Action::Repair));
        let mut p = plan_ok();
        p.changes_something = false;
        m.update(Event::Planned(Ok(p)));
        assert_eq!(
            m.view().button(Action::ConfirmInstall).unwrap().label,
            "Continue"
        );
    }

    #[test]
    fn uninstall_asks_first_and_keeps_the_login_unless_ticked() {
        let mut m = start(status(Some("0.1.0"), &["D:\\Games\\Vodka"]));
        assert_eq!(
            m.update(Event::Press(Action::Uninstall)),
            vec![Effect::PrepareUninstall]
        );
        assert_eq!(m.page(), Page::Uninstall);
        assert!(m.view().button(Action::ConfirmUninstall).is_none());
        m.update(Event::UninstallPrepared(UninstallView {
            removes: vec!["D:\\Games\\Vodka\\mods\\ViceTunes.asi".into()],
            data_paths: vec!["C:\\Users\\Alex\\AppData\\Roaming\\ViceTunes".into()],
        }));
        let v = m.view();
        let check = v.check.clone().expect("checkbox");
        assert!(!check.checked, "unticked by default");
        assert_eq!(check.label, "Also remove my login and settings");
        assert_eq!(v.items.len(), 1);
        // Leave it unticked.
        let mut keep = start(status(Some("0.1.0"), &["D:\\Games\\Vodka"]));
        keep.update(Event::Press(Action::Uninstall));
        keep.update(Event::UninstallPrepared(UninstallView {
            removes: vec!["x".into()],
            data_paths: vec!["y".into()],
        }));
        assert_eq!(
            keep.update(Event::Press(Action::ConfirmUninstall)),
            vec![Effect::Uninstall { remove_data: false }]
        );
        // Tick it.
        m.update(Event::SetRemoveData(true));
        assert!(m.view().check.unwrap().checked);
        assert_eq!(
            m.update(Event::Press(Action::ConfirmUninstall)),
            vec![Effect::Uninstall { remove_data: true }]
        );
        assert_eq!(m.view().title, "Removing ViceTunes");
        // Game running while uninstalling: stop, then retry with the same choice.
        m.update(Event::Uninstalled(Applied::Blocked(vec![
            "The game is running.".into(),
        ])));
        assert_eq!(m.view().title, "Close the game first");
        assert_eq!(
            m.update(Event::Press(Action::TryAgain)),
            vec![Effect::Uninstall { remove_data: true }]
        );
        m.update(Event::Uninstalled(Applied::Done {
            ok: true,
            lines: vec![Line {
                level: Level::Note,
                text: "Your Spotify login and settings were kept in C:\\x.".into(),
            }],
        }));
        assert_eq!(m.page(), Page::Done);
        let v = m.view();
        assert_eq!(v.title, "ViceTunes was removed");
        assert_eq!(v.items.len(), 1);
        assert_eq!(v.steps.len(), 3);
    }

    #[test]
    fn uninstall_without_player_data_shows_no_checkbox_and_cancel_goes_home() {
        let mut m = start(status(Some("0.1.0"), &["D:\\G"]));
        m.update(Event::Press(Action::Uninstall));
        m.update(Event::UninstallPrepared(UninstallView {
            removes: vec!["x".into()],
            data_paths: vec![],
        }));
        assert!(m.view().check.is_none());
        assert_eq!(
            m.update(Event::Press(Action::Back)),
            vec![Effect::LoadStatus]
        );
        assert_eq!(m.page(), Page::Welcome);
    }

    #[test]
    fn uninstall_and_repair_are_not_offered_when_nothing_is_installed() {
        let mut m = start(status(None, &[]));
        assert!(m.update(Event::Press(Action::Uninstall)).is_empty());
        assert!(m.update(Event::Press(Action::Repair)).is_empty());
        assert_eq!(m.page(), Page::Welcome);
    }

    #[test]
    fn the_setup_check_shows_the_report_and_copies_it() {
        let mut m = start(status(None, &[]));
        assert_eq!(
            m.update(Event::Press(Action::CheckSetup)),
            vec![Effect::Doctor]
        );
        assert!(!m.view().busy_text.is_empty());
        let checks = vec![
            Check {
                verdict: Verdict::Ok,
                title: "ViceTunes app".into(),
                detail: "C:\\Users\\Alex\\AppData\\Local\\ViceTunes\\vicetunes.exe (9 MB)".into(),
                fix: None,
            },
            Check {
                verdict: Verdict::Fail,
                title: "Plugin".into(),
                detail: "missing".into(),
                fix: Some("Choose Repair.".into()),
            },
        ];
        let d = DoctorView::from_checks(&checks, &Masker::new("Alex"), "REPORT".into());
        assert_eq!(d.headline, "1 problem found.");
        assert!(d.items[0].text.contains("<user>") && !d.items[0].text.contains("Alex"));
        m.update(Event::DoctorDone(d));
        let v = m.view();
        assert_eq!(v.items.len(), 2);
        assert_eq!(v.items[1].fix, "Choose Repair.");
        assert_eq!(
            m.update(Event::Press(Action::CopyReport)),
            vec![Effect::CopyText("REPORT".into())]
        );
        assert_eq!(m.view().button(Action::CopyReport).unwrap().label, "Copied");
        assert_eq!(
            m.update(Event::Press(Action::Back)),
            vec![Effect::LoadStatus]
        );
        assert_eq!(m.page(), Page::Welcome);
    }

    #[test]
    fn about_page_comes_and_goes() {
        let mut m = start(status(None, &[]));
        m.update(Event::Press(Action::About));
        assert_eq!(m.page(), Page::About);
        assert!(m.view().lead.contains("Slint"));
        m.update(Event::Press(Action::Back));
        assert_eq!(m.page(), Page::Welcome);
    }

    #[test]
    fn stale_answers_are_ignored() {
        let mut m = start(status(None, &[]));
        m.update(Event::Discovered(vec![cand(
            "D:\\A\\Vodka",
            Support::Works,
        )]));
        m.update(Event::Planned(Ok(plan_ok())));
        m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: vec![],
        }));
        m.update(Event::LoginFinished(true));
        m.update(Event::DoctorDone(DoctorView {
            items: vec![],
            headline: String::new(),
            all_fine: true,
            report: String::new(),
        }));
        assert_eq!(m.page(), Page::Welcome);
        // Closing during the work is refused; elsewhere it is fine.
        assert!(!m.is_busy());
    }

    #[test]
    fn every_page_has_plain_words_without_em_dashes_and_a_way_forward() {
        // Walk the model to each page and check its text.
        let mut seen = Vec::new();
        let mut check = |m: &Model| {
            let v = m.view();
            for t in v.all_text() {
                assert!(
                    !t.contains('\u{2014}') && !t.contains('\u{2013}'),
                    "dash in {t:?}"
                );
                assert!(!t.contains("  "), "double space in {t:?}");
            }
            assert!(
                v.buttons.iter().any(|b| b.enabled) || !v.busy_text.is_empty(),
                "{:?} has no way forward",
                v.page
            );
            seen.push(v.page);
        };
        let mut m = start(status(Some("0.0.1"), &["D:\\Games\\Vodka"])).with_version("0.1.0");
        check(&m);
        m.update(Event::Press(Action::About));
        check(&m);
        m.update(Event::Press(Action::Back));
        m.update(Event::StatusLoaded(status(
            Some("0.0.1"),
            &["D:\\Games\\Vodka"],
        )));
        m.update(Event::Press(Action::Install));
        check(&m);
        m.update(Event::Discovered(vec![
            cand("D:\\A\\Vodka", Support::NotYet),
            cand("D:\\B\\Larp", Support::Unknown),
        ]));
        m.update(Event::Select(0));
        check(&m);
        m.update(Event::Press(Action::Continue));
        check(&m);
        m.update(Event::Planned(Ok(plan_ok())));
        check(&m);
        m.update(Event::Press(Action::ConfirmInstall));
        check(&m);
        m.update(Event::Applied(Applied::Blocked(vec![
            "The game is running.".into(),
        ])));
        check(&m);
        m.update(Event::Press(Action::TryAgain));
        m.update(Event::Applied(Applied::Done {
            ok: true,
            lines: done_lines(),
        }));
        check(&m);
        m.update(Event::LoginChecked(false));
        check(&m);
        m.update(Event::Press(Action::SignIn));
        check(&m);
        m.update(Event::LoginFinished(false));
        check(&m);
        m.update(Event::Press(Action::SkipLogin));
        check(&m);
        for p in Page::ALL {
            if p != Page::Doctor && p != Page::Uninstall {
                assert!(seen.contains(&p), "{p:?} not visited");
            }
        }
    }

    #[test]
    fn plan_view_describes_files_and_settings_in_plain_words() {
        use crate::envstore::MemoryEnv;
        use crate::install::{plan_install, Ctx, InstallRequest, Payload};
        use crate::procs::NoProcesses;
        let tmp = tempfile::tempdir().unwrap();
        let loc = Locations::below(tmp.path());
        let dl = tmp.path().join("dl");
        std::fs::create_dir_all(dl.join("app")).unwrap();
        std::fs::write(dl.join("ViceTunes.asi"), b"MZ").unwrap();
        std::fs::write(dl.join("ViceTunes.dll"), b"MZ").unwrap();
        std::fs::write(dl.join("app/vicetunes.exe"), b"MZ app").unwrap();
        let game = tmp.path().join("Games/Vodka");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(
            game.join("vodka.exe"),
            b"MZ LARP_PHONE_SHM LARP_PHONE_LAUNCHER",
        )
        .unwrap();
        let mut env = MemoryEnv::default();
        let ctx = Ctx {
            loc: &loc,
            procs: &NoProcesses,
            env: &mut env,
        };
        let payload = Payload::locate(&dl).unwrap();
        let plan = plan_install(
            &ctx,
            &payload,
            &InstallRequest {
                runners: vec![game.clone()],
                mode: Mode::Install,
                set_env: true,
            },
        )
        .unwrap();
        let pv = PlanView::from_plan(&plan, &loc);
        assert_eq!(pv.kind, PlanKind::Install);
        assert!(pv.changes_something && pv.blockers.is_empty() && pv.problems.is_empty());
        let titles: Vec<_> = pv.summary.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "The ViceTunes app",
                "The plugin, for Vodka",
                "Two Windows settings for your account"
            ]
        );
        // Every file and both settings are listed with their full place.
        assert_eq!(pv.details.len(), 1 + 1 + 2);
        assert!(pv
            .details
            .iter()
            .any(|d| d.name == "vicetunes.exe" && d.action == "New"));
        assert!(pv
            .details
            .iter()
            .any(|d| d.name == "ViceTunes.asi" && d.place.ends_with("mods\\ViceTunes.asi")));
        assert!(pv.details.iter().any(|d| d.name == "LARP_PHONE_SHM = 1"));
    }
}
