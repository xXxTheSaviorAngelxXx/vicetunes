//! The installer window's pages driven end to end: the wizard model, the real services and a pretend
//! machine in a temporary folder. Nothing here opens a window, a Spotify login or the game.

mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use vicetunes_installer::envstore::{EnvStore, MemoryEnv};
use vicetunes_installer::install::Mode;
use vicetunes_installer::locations::Locations;
use vicetunes_installer::procs::{ProcInfo, ProcessProbe};
use vicetunes_installer::services::{LoginRunner, Services};
use vicetunes_installer::wizard::{
    Action, Effect, Event, Flow, Installed, LoginState, Model, Page, Support, Tone, View,
};

/// The running programs, changeable in the middle of a test.
#[derive(Clone, Default)]
struct Running(Arc<Mutex<Vec<ProcInfo>>>);

impl ProcessProbe for Running {
    fn list(&self) -> Vec<ProcInfo> {
        self.0.lock().unwrap().clone()
    }
}

impl Running {
    fn start(&self, exe: &Path) {
        self.0.lock().unwrap().push(ProcInfo {
            pid: 4242,
            name: exe.file_name().unwrap().to_string_lossy().into_owned(),
            path: Some(exe.to_path_buf()),
        });
    }
    fn stop_all(&self) {
        self.0.lock().unwrap().clear();
    }
}

/// Answers the sign-in questions from a script; counts calls.
struct FakeLogin {
    answers: Mutex<Vec<bool>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl LoginRunner for FakeLogin {
    fn run(&self, _loc: &Locations, flag: &str) -> bool {
        self.calls.lock().unwrap().push(flag.to_string());
        let mut a = self.answers.lock().unwrap();
        if a.is_empty() {
            false
        } else {
            a.remove(0)
        }
    }
}

struct Machine {
    w: World,
    running: Running,
    calls: Arc<Mutex<Vec<String>>>,
    copied: Arc<Mutex<Vec<String>>>,
    services: Services,
}

static COPIES: AtomicUsize = AtomicUsize::new(0);

impl Machine {
    fn new(login_answers: &[bool]) -> Machine {
        let w = World::new();
        let running = Running::default();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let copied = Arc::new(Mutex::new(Vec::new()));
        let services = Services {
            loc: w.loc.clone(),
            procs: Box::new(running.clone()),
            env: Mutex::new(Box::new(MemoryEnv::default()) as Box<dyn EnvStore + Send>),
            payload_dir: w.payload_dir.clone(),
            names: vphone_proto::Names::with_suffix(&format!(
                "wizardtest{}",
                COPIES.fetch_add(1, Ordering::Relaxed) + std::process::id() as usize
            )),
            process_env: vec![],
            set_env: true,
            login: Box::new(FakeLogin {
                answers: Mutex::new(login_answers.to_vec()),
                calls: calls.clone(),
            }),
            pick_folder: None,
            copy_text: None,
            owner_window: Default::default(),
        };
        Machine {
            w,
            running,
            calls,
            copied,
            services,
        }
    }

    /// Installs through the services, like a finished earlier run of the window.
    fn install(&self, game: &Path) {
        match self.services.apply(Mode::Install, &[game.to_path_buf()]) {
            vicetunes_installer::wizard::Applied::Done { ok: true, .. } => {}
            other => panic!("{other:?}"),
        }
    }

    /// A model on the welcome page, with the machine's status loaded.
    fn open(&self, preferred: Vec<PathBuf>) -> Model {
        let mut m = Model::new(&self.w.loc.user_name(), preferred);
        let fx = m.start();
        self.run_effects(&mut m, fx);
        m
    }

    /// Feeds one event and carries out every effect it causes, and the effects of the answers.
    fn send(&self, m: &mut Model, ev: Event) -> Vec<Effect> {
        let fx = m.update(ev);
        self.run_effects(m, fx.clone());
        fx
    }

    fn press(&self, m: &mut Model, a: Action) -> Vec<Effect> {
        self.send(m, Event::Press(a))
    }

    fn run_effects(&self, m: &mut Model, fx: Vec<Effect>) {
        let mut queue = fx;
        while !queue.is_empty() {
            let e = queue.remove(0);
            if let Effect::CopyText(t) = &e {
                self.copied.lock().unwrap().push(t.clone());
            }
            if let Some(ev) = self.services.execute(e) {
                queue.extend(m.update(ev));
            }
        }
    }
}

fn texts(v: &View) -> String {
    v.all_text().join("\n")
}

#[test]
fn a_whole_install_with_a_cancelled_and_a_finished_sign_in() {
    let mx = Machine::new(&[false, true]);
    let game = mx.w.full_runner("Vodka");
    let mut m = mx.open(vec![]);
    assert_eq!(m.view().button(Action::Install).unwrap().label, "Install");
    assert!(m.view().button(Action::Uninstall).is_none());

    mx.press(&mut m, Action::Install);
    let v = m.view();
    assert_eq!(m.page(), Page::Folder);
    // The pretend machine has one runner, in a place discovery searches? It does not (Games is
    // not a searched folder), so it is added the way a player would: dropping the folder.
    assert!(v.cards.is_empty());
    mx.send(&mut m, Event::Dropped(game.clone()));
    let v = m.view();
    assert_eq!(v.cards.len(), 1);
    assert_eq!(v.cards[0].name, "Vodka");
    assert_eq!(v.cards[0].badge, "Works with ViceTunes");
    assert_eq!(v.selected, 0);
    assert!(v.notice.is_none());

    // The review changes nothing.
    mx.press(&mut m, Action::Continue);
    let v = m.view();
    assert_eq!(m.page(), Page::Review);
    assert_eq!(v.title, "Ready to install");
    assert!(
        !mx.w.home().exists(),
        "nothing before the player presses Install"
    );
    assert!(!game.join("mods").exists());
    assert_eq!(
        v.details.len(),
        2 + 1 + 2,
        "2 app files, 1 plugin, 2 settings"
    );
    assert!(v
        .details
        .iter()
        .all(|d| d.action == "New" || d.action == "Will be turned on"));
    mx.press(&mut m, Action::ToggleDetails);
    assert!(m.view().details_open);

    // Install, sign in is cancelled, then it works.
    mx.press(&mut m, Action::ConfirmInstall);
    assert_eq!(m.page(), Page::Login);
    assert!(game.join("mods/ViceTunes.asi").is_file());
    assert!(mx.w.home().join("vicetunes.exe").is_file());
    assert_eq!(
        m.login_state(),
        LoginState::Idle,
        "no browser profile yet, so no check ran"
    );
    assert!(mx.calls.lock().unwrap().is_empty());
    mx.press(&mut m, Action::SignIn);
    assert_eq!(m.login_state(), LoginState::NotFinished);
    mx.press(&mut m, Action::TryAgain);
    assert_eq!(m.login_state(), LoginState::SignedIn);
    assert_eq!(*mx.calls.lock().unwrap(), ["--web-login", "--web-login"]);
    mx.press(&mut m, Action::Continue);
    let v = m.view();
    assert_eq!(m.page(), Page::Done);
    assert_eq!(
        v.lead,
        "Close and reopen your game launcher, then start the game."
    );
    assert!(v.items.is_empty(), "{:?}", v.items);

    // The welcome page now knows it is installed.
    let m2 = mx.open(vec![]);
    let v = m2.view();
    assert_eq!(v.button(Action::Install).unwrap().label, "Install again");
    assert!(v.button(Action::Repair).is_some() && v.button(Action::Uninstall).is_some());
    assert!(v.status.unwrap().text.contains("1 game folder"));
}

#[test]
fn sign_in_is_checked_first_when_there_is_a_browser_profile() {
    let mx = Machine::new(&[true]);
    let game = mx.w.full_runner("Vodka");
    std::fs::create_dir_all(mx.w.loc.web_profile().join("EBWebView")).unwrap();
    let mut m = mx.open(vec![game.clone()]);
    mx.press(&mut m, Action::Install);
    // The folder given on the command line is preselected.
    assert_eq!(m.view().cards.len(), 1);
    assert_eq!(m.view().selected, 0);
    mx.press(&mut m, Action::Continue);
    mx.press(&mut m, Action::ConfirmInstall);
    assert_eq!(m.login_state(), LoginState::AlreadySignedIn);
    assert_eq!(*mx.calls.lock().unwrap(), ["--web-login-check"]);
    assert!(m.view().button(Action::SignIn).is_none());
}

#[test]
fn a_running_game_blocks_the_review_the_install_and_the_uninstall_until_it_is_closed() {
    let mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    let mut m = mx.open(vec![game.clone()]);
    mx.running.start(&game.join("vodka.exe"));
    mx.press(&mut m, Action::Install);
    mx.press(&mut m, Action::Continue);
    let v = m.view();
    assert_eq!(v.notice.as_ref().unwrap().title, "Close the game first");
    assert!(v.notice.as_ref().unwrap().text.contains("vodka.exe"));
    assert!(v.button(Action::ConfirmInstall).is_none());
    // Still running: try again keeps saying so.
    mx.press(&mut m, Action::TryAgain);
    assert_eq!(m.view().notice.unwrap().title, "Close the game first");
    assert!(!mx.w.home().exists());
    // The game closes, the review clears, and then it starts again before the click.
    mx.running.stop_all();
    mx.press(&mut m, Action::TryAgain);
    assert!(m.view().notice.is_none());
    mx.running.start(&game.join("vodka.exe"));
    mx.press(&mut m, Action::ConfirmInstall);
    assert_eq!(m.page(), Page::Result);
    assert_eq!(m.view().title, "Close the game first");
    assert!(!mx.w.home().exists(), "nothing was written");
    assert!(!game.join("mods").exists());
    // Closed for good: Try again installs.
    mx.running.stop_all();
    mx.press(&mut m, Action::TryAgain);
    assert_eq!(m.page(), Page::Login);
    assert!(game.join("mods/ViceTunes.asi").is_file());
    // The app running blocks a repair and an uninstall the same way.
    mx.press(&mut m, Action::SkipLogin);
    mx.press(&mut m, Action::Finish);
    let mut m = mx.open(vec![]);
    mx.running.start(&mx.w.home().join("vicetunes.exe"));
    mx.press(&mut m, Action::Uninstall);
    mx.press(&mut m, Action::ConfirmUninstall);
    assert_eq!(m.view().title, "Close the game first");
    assert!(game.join("mods/ViceTunes.asi").is_file());
    mx.running.stop_all();
    mx.press(&mut m, Action::TryAgain);
    assert_eq!(m.page(), Page::Done);
    assert!(!game.join("mods/ViceTunes.asi").exists());
}

#[test]
fn a_runner_without_the_phone_feature_is_badged_warned_about_and_still_installed() {
    let mx = Machine::new(&[]);
    let old = mx.w.runner("OldVodka", &[]);
    let mut m = mx.open(vec![]);
    mx.press(&mut m, Action::Install);
    mx.send(&mut m, Event::Dropped(old.clone()));
    let v = m.view();
    assert_eq!(v.cards[0].badge, "This version can't show ViceTunes yet");
    assert_eq!(v.cards[0].tone, Tone::Warn);
    assert_eq!(
        v.notice.as_ref().unwrap().title,
        "This version of Vodka can't show ViceTunes yet"
    );
    assert_eq!(v.button(Action::Continue).unwrap().label, "Continue anyway");
    mx.press(&mut m, Action::Continue);
    // No Windows setting is offered for a runner that cannot use it.
    let v = m.view();
    assert!(
        v.details.iter().all(|d| !d.name.contains("LARP_PHONE")),
        "{:?}",
        v.details
    );
    assert!(v
        .items
        .iter()
        .any(|i| i.title.contains("can't show ViceTunes yet")));
    mx.press(&mut m, Action::ConfirmInstall);
    assert!(old.join("mods/ViceTunes.asi").is_file());
    mx.press(&mut m, Action::SkipLogin);
    let v = m.view();
    assert_eq!(m.page(), Page::Done);
    assert!(
        texts(&v).contains("does not support the ViceTunes phone yet"),
        "{}",
        texts(&v)
    );
    assert!(texts(&v).contains("skipped"));
}

#[test]
fn a_folder_with_no_runner_program_is_marked_as_not_checked() {
    let mx = Machine::new(&[]);
    let dir = mx.w.tmp.path().join("Mystery");
    std::fs::create_dir_all(&dir).unwrap();
    let mut m = mx.open(vec![]);
    mx.press(&mut m, Action::Install);
    mx.send(&mut m, Event::Dropped(dir));
    assert_eq!(m.view().cards[0].badge, "Couldn't check");
    assert_eq!(m.view().selected, 0);
    // A file that is not a runner and a missing path are explained.
    let junk = mx.w.tmp.path().join("notes.txt");
    std::fs::write(&junk, "x").unwrap();
    mx.send(&mut m, Event::Dropped(junk));
    assert!(m.view().notice.unwrap().text.contains("is not a folder"));
    mx.send(&mut m, Event::Dropped(mx.w.tmp.path().join("nope")));
    assert_eq!(m.view().cards.len(), 1);
    // Dropping the game program itself uses its folder.
    let game = mx.w.full_runner("Vodka");
    mx.send(&mut m, Event::Dropped(game.join("vodka.exe")));
    assert_eq!(m.view().cards.len(), 2);
    assert_eq!(m.view().cards[1].badge, "Works with ViceTunes");
}

#[test]
fn an_update_replaces_only_what_was_installed_and_says_so() {
    let mut mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    mx.install(&game);
    // Pretend the earlier install came from an older installer, then ship new files.
    let manifest = mx.w.loc.manifest_path();
    let text = std::fs::read_to_string(&manifest).unwrap();
    let old = text.replace(
        &format!(
            "\"installer_version\": \"{}\"",
            vicetunes_installer::install::VERSION
        ),
        "\"installer_version\": \"0.0.1\"",
    );
    assert_ne!(text, old);
    std::fs::write(&manifest, old).unwrap();
    mx.w.make_payload(b"MZ plugin version two", b"MZ app version two");
    mx.services.payload_dir = mx.w.payload_dir.clone();

    let mut m = mx.open(vec![]);
    let v = m.view();
    assert_eq!(v.button(Action::Install).unwrap().label, "Update");
    assert!(v.status.unwrap().title.contains("0.0.1"));
    mx.press(&mut m, Action::Install);
    // The folder is known from the earlier install, so it is listed (and preselected).
    let v = m.view();
    assert_eq!(v.cards.len(), 1);
    assert!(v.cards[0].installed_here);
    mx.press(&mut m, Action::Continue);
    let v = m.view();
    assert_eq!(v.title, "Ready to update");
    assert!(v
        .details
        .iter()
        .any(|d| d.action == "Replaces the older ViceTunes copy"));
    assert_eq!(v.button(Action::ConfirmInstall).unwrap().label, "Update");
    mx.press(&mut m, Action::ConfirmInstall);
    assert_eq!(
        std::fs::read(game.join("mods/ViceTunes.asi")).unwrap(),
        b"MZ plugin version two"
    );
    assert_eq!(
        std::fs::read(mx.w.home().join("vicetunes.exe")).unwrap(),
        b"MZ app version two"
    );
    let st = mx.services.status();
    assert_eq!(
        st.installed_version.as_deref(),
        Some(vicetunes_installer::install::VERSION)
    );
}

#[test]
fn a_file_that_is_not_ours_is_left_alone_and_the_review_says_why() {
    let mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    write(&game.join("mods/ViceTunes.asi"), b"somebody else's file");
    let mut m = mx.open(vec![game.clone()]);
    mx.press(&mut m, Action::Install);
    mx.press(&mut m, Action::Continue);
    let v = m.view();
    assert_eq!(v.notice.as_ref().unwrap().title, "This can't be done yet");
    assert!(v
        .notice
        .as_ref()
        .unwrap()
        .text
        .contains("not made by ViceTunes"));
    assert!(!v.button(Action::ConfirmInstall).unwrap().enabled);
    assert_eq!(
        std::fs::read(game.join("mods/ViceTunes.asi")).unwrap(),
        b"somebody else's file"
    );
}

#[test]
fn an_incomplete_download_ends_on_an_error_page() {
    let mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    std::fs::remove_file(mx.w.payload_dir.join("ViceTunes.dll")).unwrap();
    let mut m = mx.open(vec![game]);
    mx.press(&mut m, Action::Install);
    mx.press(&mut m, Action::Continue);
    assert_eq!(m.page(), Page::Result);
    assert!(m.view().lead.contains("Extract the whole zip"));
    assert!(!mx.w.home().exists());
}

#[test]
fn repair_puts_a_missing_plugin_back_without_asking_for_a_folder() {
    let mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    mx.install(&game);
    std::fs::remove_file(game.join("mods/ViceTunes.asi")).unwrap();
    let mut m = mx.open(vec![]);
    mx.press(&mut m, Action::Repair);
    assert_eq!(m.page(), Page::Review);
    assert_eq!(m.view().title, "Ready to repair");
    assert!(m
        .view()
        .details
        .iter()
        .any(|d| d.name == "ViceTunes.asi" && d.action == "New"));
    mx.press(&mut m, Action::ConfirmInstall);
    assert_eq!(m.page(), Page::Done);
    assert_eq!(m.view().title, "ViceTunes is repaired");
    assert!(game.join("mods/ViceTunes.asi").is_file());
    assert!(
        mx.calls.lock().unwrap().is_empty(),
        "no sign-in after a repair"
    );
}

#[test]
fn uninstall_keeps_the_login_unless_asked_and_removes_it_when_asked() {
    for remove in [false, true] {
        let mx = Machine::new(&[]);
        let game = mx.w.full_runner("Vodka");
        mx.install(&game);
        write(&mx.w.loc.user_data().join("config.toml"), b"settings");
        write(&mx.w.loc.web_profile().join("EBWebView/Cookies"), b"login");
        let mut m = mx.open(vec![]);
        mx.press(&mut m, Action::Uninstall);
        let v = m.view();
        assert_eq!(m.flow(), Flow::Uninstall);
        let check = v
            .check
            .clone()
            .expect("the box is there because data exists");
        assert!(!check.checked);
        assert!(v.items.iter().any(|i| i.title.ends_with("ViceTunes.asi")));
        assert!(v.items.iter().any(|i| i.title.contains("LARP_PHONE_SHM")));
        assert!(v.items.iter().any(|i| i.title.ends_with("vicetunes.exe")));
        assert!(
            game.join("mods/ViceTunes.asi").is_file(),
            "nothing before the click"
        );
        if remove {
            mx.send(&mut m, Event::SetRemoveData(true));
        }
        mx.press(&mut m, Action::ConfirmUninstall);
        assert_eq!(m.page(), Page::Done);
        assert!(!game.join("mods/ViceTunes.asi").exists());
        assert!(game.join("vodka.exe").is_file());
        assert_eq!(mx.w.loc.user_data().exists(), !remove);
        assert_eq!(mx.w.loc.web_profile().exists(), !remove);
        let v = m.view();
        assert_eq!(v.title, "ViceTunes was removed");
        assert_eq!(
            v.items.iter().any(|i| i.title.contains("were kept in")),
            !remove,
            "{:?}",
            v.items
        );
        // And the machine is back to "not installed".
        let m = mx.open(vec![]);
        assert_eq!(m.view().button(Action::Install).unwrap().label, "Install");
        assert!(m.view().button(Action::Uninstall).is_none());
    }
}

#[test]
fn uninstall_offers_no_login_box_when_there_is_nothing_to_keep() {
    let mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    mx.install(&game);
    let mut m = mx.open(vec![]);
    mx.press(&mut m, Action::Uninstall);
    assert!(m.view().check.is_none());
}

#[test]
fn the_setup_check_reads_like_the_report_and_hides_the_user_name() {
    let mx = Machine::new(&[]);
    let game = mx.w.full_runner("Vodka");
    mx.install(&game);
    let mut m = mx.open(vec![]);
    mx.press(&mut m, Action::CheckSetup);
    assert_eq!(m.page(), Page::Doctor);
    let v = m.view();
    assert!(!v.items.is_empty());
    assert!(v
        .items
        .iter()
        .any(|i| i.title.contains("ViceTunes app") && i.tone == Tone::Ok));
    let on_screen = texts(&v);
    assert!(
        !on_screen.contains(&format!("\\{}\\", mx.w.loc.user_name())),
        "{on_screen}"
    );
    mx.press(&mut m, Action::CopyReport);
    let copied = mx.copied.lock().unwrap().clone();
    assert_eq!(copied.len(), 1);
    assert!(copied[0].starts_with("ViceTunes check-up"));
    assert!(copied[0].contains("<user>"), "{}", copied[0]);
    assert!(!copied[0].contains(&format!("\\{}\\", mx.w.loc.user_name())));
    assert_eq!(m.view().button(Action::CopyReport).unwrap().label, "Copied");
    mx.press(&mut m, Action::Back);
    assert_eq!(m.page(), Page::Welcome);
}

#[test]
fn a_damaged_install_record_is_explained_on_the_welcome_page() {
    let mx = Machine::new(&[]);
    write(&mx.w.loc.manifest_path(), b"{ not json");
    let m = mx.open(vec![]);
    let st = m.view().status.unwrap();
    assert_eq!(st.tone, Tone::Warn);
    assert!(st.title.contains("can't be read"));
    assert!(matches!(
        vicetunes_installer::wizard::installed_relation(&mx.services.status(), "0.1.0"),
        Installed::No
    ));
    let _ = Support::Works;
}
