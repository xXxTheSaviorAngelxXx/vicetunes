//! `doctor` and the console dialogue, with scripted input.

mod common;

use common::*;
use std::io::Cursor;
use vicetunes_installer::cli::{self, Command};
use vicetunes_installer::doctor::{self, Verdict};
use vicetunes_installer::envstore::{EnvStore, MemoryEnv};
use vicetunes_installer::install::Mode;
use vicetunes_installer::locations::Locations;
use vicetunes_installer::mask::Masker;
use vicetunes_installer::procs::{NoProcesses, ProcInfo, StaticProcesses};
use vicetunes_installer::ui::{self, App, Io};
use vphone_proto::layout::app_flags;
use vphone_proto::{Names, PhoneApp};

fn run_doctor(
    w: &World,
    procs: &dyn vicetunes_installer::procs::ProcessProbe,
    instance: &str,
) -> Vec<doctor::Check> {
    let input = doctor::DoctorInput {
        loc: &w.loc,
        procs,
        env: &w.env,
        names: Names::with_suffix(instance),
        process_env: vec![],
    };
    doctor::run(&input)
}

fn find<'a>(checks: &'a [doctor::Check], title: &str) -> &'a doctor::Check {
    checks
        .iter()
        .find(|c| c.title.contains(title))
        .unwrap_or_else(|| {
            panic!(
                "no check {title:?} in {:#?}",
                checks.iter().map(|c| &c.title).collect::<Vec<_>>()
            )
        })
}

#[test]
fn a_healthy_install_has_no_failures() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let checks = run_doctor(
        &w,
        &NoProcesses,
        &format!("dochealthy{}", std::process::id()),
    );
    assert!(doctor::healthy(&checks), "{checks:#?}");
    assert_eq!(find(&checks, "ViceTunes app").verdict, Verdict::Ok);
    assert_eq!(find(&checks, "Runner phone support").verdict, Verdict::Ok);
    assert_eq!(find(&checks, "Setting LARP_PHONE_SHM").verdict, Verdict::Ok);
    assert_eq!(
        find(&checks, "Setting LARP_PHONE_LAUNCHER").verdict,
        Verdict::Ok
    );
    assert!(
        checks.iter().all(|c| c.verdict != Verdict::Warn),
        "{checks:#?}"
    );
}

#[test]
fn problems_come_with_a_plain_fix() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    std::fs::remove_file(runner.join("mods/ViceTunes.asi")).unwrap();
    std::fs::remove_file(w.home().join("vicetunes.exe")).unwrap();
    w.env.remove("LARP_PHONE_SHM").unwrap();
    let checks = run_doctor(
        &w,
        &NoProcesses,
        &format!("docbroken{}", std::process::id()),
    );
    assert!(!doctor::healthy(&checks));
    let app = find(&checks, "ViceTunes app");
    assert_eq!(app.verdict, Verdict::Fail);
    assert!(app.fix.as_deref().unwrap().contains("Repair"));
    assert!(checks.iter().any(|c| c.verdict == Verdict::Fail
        && c.detail.contains("plugin")
        && c.detail.contains("missing")));
    assert_eq!(
        find(&checks, "Setting LARP_PHONE_SHM").verdict,
        Verdict::Warn
    );
}

#[test]
fn an_old_runner_is_explained() {
    let mut w = World::new();
    let runner = w.runner("old", &[]);
    assert!(w.install(&[&runner], Mode::Install).ok);
    let checks = run_doctor(&w, &NoProcesses, &format!("docold{}", std::process::id()));
    let c = find(&checks, "Runner phone support");
    assert_eq!(c.verdict, Verdict::Warn);
    assert!(c
        .detail
        .contains("does not support the ViceTunes phone yet"));
    assert!(c.fix.is_some());
}

#[test]
fn nothing_installed_says_so() {
    let w = World::new();
    let checks = run_doctor(&w, &NoProcesses, &format!("docnone{}", std::process::id()));
    assert!(!doctor::healthy(&checks));
    assert_eq!(find(&checks, "Install record").verdict, Verdict::Fail);
}

#[test]
fn the_game_running_without_the_app_is_called_out() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let procs = StaticProcesses(vec![ProcInfo {
        pid: 9,
        name: "vodka.exe".into(),
        path: Some(runner.join("vodka.exe")),
    }]);
    let checks = run_doctor(&w, &procs, &format!("docgame{}", std::process::id()));
    let c = find(&checks, "App not running");
    assert_eq!(c.verdict, Verdict::Warn);
    assert!(c.fix.as_deref().unwrap().contains("shim.log"));
}

#[test]
fn shared_memory_state_is_read_from_a_live_app() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let instance = format!("doclive{}", std::process::id());
    let names = Names::with_suffix(&instance);
    let app = PhoneApp::create(&names, app_flags::ACTIVE | app_flags::RAW_INPUT).unwrap();
    let checks = run_doctor(&w, &NoProcesses, &instance);
    let shm = find(&checks, "Phone screen");
    assert_eq!(shm.verdict, Verdict::Ok, "{shm:?}");
    assert!(
        shm.detail.contains("running") && shm.detail.contains("shown to the game"),
        "{}",
        shm.detail
    );
    assert!(find(&checks, "Game connection")
        .detail
        .contains("not connected"));
    drop(app);
}

#[test]
fn the_report_hides_the_user_name_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    // A profile folder named like a person, as on a real machine.
    let loc = Locations {
        local_appdata: tmp.path().join("Users/Annabel Quinn/AppData/Local"),
        appdata: tmp.path().join("Users/Annabel Quinn/AppData/Roaming"),
        userprofile: tmp.path().join("Users/Annabel Quinn"),
    };
    write(&loc.app_home().join("shim.log"), b"2026-12-12 10:00:00.000 [1] vodka.exe: C:\\Users\\Annabel Quinn\\AppData\\Local\\ViceTunes\\vicetunes.exe not found\r\n");
    let env = MemoryEnv::default();
    let checks = doctor::run(&doctor::DoctorInput {
        loc: &loc,
        procs: &NoProcesses,
        env: &env,
        names: Names::with_suffix(&format!("docmask{}", std::process::id())),
        process_env: vec![],
    });
    let text = doctor::render(&checks, &Masker::new(&loc.user_name()), "9.9.9");
    assert!(!text.contains("Annabel"), "{text}");
    assert!(!text.contains("Quinn"), "{text}");
    assert!(text.contains("Users\\<user>"), "{text}");
    assert!(
        text.contains("not found"),
        "the log excerpt is still there: {text}"
    );
    assert!(text.contains("installer 9.9.9"));
}

// ---- the dialogue ----------------------------------------------------------------------------

fn dialogue(
    w: &mut World,
    procs: &dyn vicetunes_installer::procs::ProcessProbe,
    args: &[&str],
    input: &str,
) -> (i32, String) {
    let opts = cli::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
    let mut app = App {
        loc: w.loc.clone(),
        procs,
        env: &mut w.env,
        payload_dir: w.payload_dir.clone(),
        names: Names::with_suffix(&format!("docui{}", std::process::id())),
        process_env: vec![],
        browse: None,
    };
    let mut cursor = Cursor::new(input.as_bytes().to_vec());
    let mut out = Vec::new();
    let code = {
        let mut io = Io {
            input: &mut cursor,
            out: &mut out,
        };
        ui::run(&opts, &mut app, &mut io)
    };
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn the_guided_install_finds_the_runner_shows_the_plan_and_asks() {
    let mut w = World::new();
    // A runner in the places a player really has them: Downloads.
    let runner = w.loc.userprofile.join("Downloads/vodka-win64");
    write(
        &runner.join("vodka.exe"),
        b"MZ LARP_PHONE_SHM LARP_PHONE_LAUNCHER",
    );
    let (code, out) = dialogue(&mut w, &NoProcesses, &[], "1\n1\ny\n");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("ViceTunes is not installed yet"));
    assert!(out.contains("I found these game folders"), "{out}");
    assert!(
        out.contains("phone support: yes, with home-screen icon"),
        "{out}"
    );
    assert!(out.contains("Here is what will happen"));
    assert!(out.contains("No other file is touched"));
    assert!(out.contains("Go ahead?"));
    assert!(out.contains("All done"));
    assert!(runner.join("mods/ViceTunes.asi").exists());
    assert!(w.home().join("vicetunes.exe").exists());
}

#[test]
fn saying_no_changes_nothing() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    let (code, out) = dialogue(
        &mut w,
        &NoProcesses,
        &["install", runner.to_str().unwrap()],
        "n\n",
    );
    assert_eq!(code, 1);
    assert!(out.contains("Nothing was changed"));
    assert!(!runner.join("mods").exists());
    assert!(!w.home().exists());
    // No answer at all (closed input) is also a no.
    let (code, out) = dialogue(
        &mut w,
        &NoProcesses,
        &["install", runner.to_str().unwrap()],
        "",
    );
    assert_eq!(code, 1, "{out}");
    assert!(!runner.join("mods").exists());
}

#[test]
fn a_path_can_be_typed_and_an_odd_folder_needs_a_yes() {
    let mut w = World::new();
    let odd = w.tmp.path().join("SomeFolder");
    std::fs::create_dir_all(&odd).unwrap();
    let typed = format!("1\np\n{}\ny\ny\n", odd.display());
    let (code, out) = dialogue(&mut w, &NoProcesses, &[], &typed);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("I could not find a game runner program"),
        "{out}"
    );
    assert!(odd.join("mods/ViceTunes.asi").exists());
}

#[test]
fn an_unclear_answer_is_asked_again() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    let (code, out) = dialogue(
        &mut w,
        &NoProcesses,
        &["install", runner.to_str().unwrap()],
        "maybe\ny\n",
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Please answer y or n."));
}

#[test]
fn the_plan_is_refused_while_the_game_runs() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    let procs = StaticProcesses(vec![ProcInfo {
        pid: 5,
        name: "vodka.exe".into(),
        path: Some(runner.join("vodka.exe")),
    }]);
    let (code, out) = dialogue(
        &mut w,
        &procs,
        &["install", runner.to_str().unwrap(), "--yes"],
        "",
    );
    assert_eq!(code, 1);
    assert!(out.contains("[STOP] The game is running"), "{out}");
    assert!(out.contains("Nothing was changed"));
    assert!(!runner.join("mods").exists());
}

#[test]
fn a_missing_download_is_explained_in_plain_words() {
    let mut w = World::new();
    std::fs::remove_dir_all(&w.payload_dir).unwrap();
    let (code, out) = dialogue(&mut w, &NoProcesses, &["install", "--all", "--yes"], "");
    assert_eq!(code, 2);
    assert!(out.contains("Extract the whole zip"), "{out}");
}

#[test]
fn upgrade_is_announced_in_the_plan() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    let args = ["install", runner.to_str().unwrap(), "--yes"];
    assert_eq!(dialogue(&mut w, &NoProcesses, &args, "").0, 0);
    w.make_payload(b"MZ plugin v2", b"MZ app v2");
    let (code, out) = dialogue(&mut w, &NoProcesses, &args, "");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("replace the older ViceTunes copy"), "{out}");
    // Same version string but new bytes: shown as an install again.
    assert!(out.contains("Install again (same version)"), "{out}");
}

#[test]
fn the_guided_uninstall_asks_about_data_separately() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&w.loc.user_data().join("tokens.bin"), b"login");
    assert!(w.install(&[&runner], Mode::Install).ok);
    // Menu 3, no to deleting the data, yes to go ahead.
    let (code, out) = dialogue(&mut w, &NoProcesses, &[], "3\nn\ny\n");
    assert_eq!(code, 0, "{out}");
    let _ = out;
    assert!(w.loc.user_data().join("tokens.bin").exists());
    assert!(!runner.join("mods/ViceTunes.asi").exists());

    // Again, this time with yes to deleting the data.
    assert!(w.install(&[&runner], Mode::Install).ok);
    let (code, out) = dialogue(&mut w, &NoProcesses, &[], "3\ny\ny\n");
    assert_eq!(code, 0, "{out}");
    assert!(!w.loc.user_data().exists());
}

#[test]
fn command_line_uninstall_keeps_data_unless_told() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&w.loc.user_data().join("tokens.bin"), b"login");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let (code, out) = dialogue(&mut w, &NoProcesses, &["/uninstall", "--yes"], "");
    assert_eq!(code, 0, "{out}");
    assert!(w.loc.user_data().join("tokens.bin").exists());
    assert!(!runner.join("mods/ViceTunes.asi").exists());
    assert!(out.contains("were kept in"));
}

#[test]
fn doctor_through_the_dialogue_prints_the_report() {
    let mut w = World::new();
    let (code, out) = dialogue(&mut w, &NoProcesses, &["doctor"], "");
    assert_eq!(code, 1);
    assert!(out.contains("ViceTunes check-up"));
    assert!(out.contains("What to do:"));
    let _ = Command::Doctor;
}
