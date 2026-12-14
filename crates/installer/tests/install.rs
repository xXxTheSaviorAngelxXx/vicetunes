//! Install, upgrade, repair and uninstall in temporary folders. Nothing here touches a real
//! user folder, the registry or a running program.

mod common;

use common::*;
use vicetunes_installer::envstore::EnvStore;
use vicetunes_installer::fsutil::sha256_file;
use vicetunes_installer::install::{self, Level, Mode, Payload, UninstallRequest};
use vicetunes_installer::manifest::{FileKind, Manifest};
use vicetunes_installer::procs::{NoProcesses, ProcInfo, StaticProcesses};

fn manifest(w: &World) -> Manifest {
    Manifest::load(&w.loc.manifest_path())
        .unwrap()
        .expect("manifest")
}

#[test]
fn fresh_install_puts_files_where_they_belong_and_records_hashes() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    let report = w.install(&[&runner], Mode::Install);
    assert!(report.ok, "{}", messages(&report));
    assert!(report.changed);

    assert_eq!(
        std::fs::read(w.home().join("vicetunes.exe")).unwrap(),
        APP_V1
    );
    assert_eq!(
        std::fs::read(w.home().join("LICENSES/MIT.txt")).unwrap(),
        b"licence text"
    );
    assert!(
        !w.home().join("config.toml").exists(),
        "settings must never be shipped"
    );
    assert_eq!(
        std::fs::read(runner.join("mods/ViceTunes.asi")).unwrap(),
        ASI_V1
    );
    assert!(
        !runner.join("mods/ViceTunes.dll").exists(),
        "the LarpCity loader gets the .asi only"
    );
    assert!(!runner.join("vodka.exe.vt-new").exists());

    let m = manifest(&w);
    assert_eq!(m.runners.len(), 1);
    let app = m.file(&w.home().join("vicetunes.exe")).unwrap();
    assert_eq!(
        app.sha256,
        sha256_file(&w.home().join("vicetunes.exe")).unwrap()
    );
    assert_eq!(app.kind, FileKind::App);
    let plugin = m.file(&runner.join("mods/ViceTunes.asi")).unwrap();
    assert_eq!(plugin.kind, FileKind::Plugin);
    assert_eq!(
        plugin.sha256,
        sha256_file(&runner.join("mods/ViceTunes.asi")).unwrap()
    );
    assert_eq!(m.files.len(), 3);
    // The phone switches, because this runner has the phone feature.
    assert_eq!(w.env.get("LARP_PHONE_SHM").unwrap().as_deref(), Some("1"));
    assert_eq!(
        w.env.get("LARP_PHONE_LAUNCHER").unwrap().as_deref(),
        Some("1")
    );
    assert_eq!(m.env.len(), 2);
}

#[test]
fn installing_again_changes_nothing() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let before = snapshot(w.tmp.path());
    let report = w.install(&[&runner], Mode::Install);
    assert!(report.ok, "{}", messages(&report));
    assert!(!report.changed, "{}", messages(&report));
    // Even the install record is byte-for-byte the same apart from its time stamp.
    let after = snapshot(w.tmp.path());
    let strip = |v: Vec<(String, Vec<u8>)>| {
        v.into_iter()
            .filter(|(n, _)| !n.ends_with("install-manifest.json"))
            .collect::<Vec<_>>()
    };
    assert_eq!(strip(before), strip(after));
}

#[test]
fn upgrade_replaces_only_what_it_installed() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    // Files of other mods and of the runner stay as they are.
    write(&runner.join("mods/OtherMod.asi"), b"someone else's mod");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let others_before = snapshot(&runner)
        .into_iter()
        .filter(|(n, _)| !n.ends_with("ViceTunes.asi"))
        .collect::<Vec<_>>();

    w.make_payload(b"MZ plugin version TWO", b"MZ app version TWO");
    let report = w.install(&[&runner], Mode::Install);
    assert!(report.ok, "{}", messages(&report));
    assert_eq!(
        std::fs::read(w.home().join("vicetunes.exe")).unwrap(),
        b"MZ app version TWO"
    );
    assert_eq!(
        std::fs::read(runner.join("mods/ViceTunes.asi")).unwrap(),
        b"MZ plugin version TWO"
    );
    let m = manifest(&w);
    assert_eq!(
        m.file(&runner.join("mods/ViceTunes.asi")).unwrap().sha256,
        sha256_file(&runner.join("mods/ViceTunes.asi")).unwrap()
    );
    let others_after = snapshot(&runner)
        .into_iter()
        .filter(|(n, _)| !n.ends_with("ViceTunes.asi"))
        .collect::<Vec<_>>();
    assert_eq!(others_before, others_after);
}

#[test]
fn a_file_with_our_name_that_we_did_not_install_is_never_replaced() {
    let mut w = World::new();
    let a = w.full_runner("a");
    let b = w.full_runner("b");
    write(
        &a.join("mods/ViceTunes.asi"),
        b"a different plugin that happens to share the name",
    );
    let report = w.install(&[&a, &b], Mode::Install);
    assert!(!report.ok);
    assert!(
        messages(&report).contains("not installed by ViceTunes"),
        "{}",
        messages(&report)
    );
    assert_eq!(
        std::fs::read(a.join("mods/ViceTunes.asi")).unwrap(),
        b"a different plugin that happens to share the name"
    );
    // The other folder was still done.
    assert_eq!(std::fs::read(b.join("mods/ViceTunes.asi")).unwrap(), ASI_V1);
    let m = manifest(&w);
    assert!(m.file(&a.join("mods/ViceTunes.asi")).is_none());
    assert!(!m.has_runner(&a));
    assert!(m.has_runner(&b));
}

#[test]
fn a_foreign_vicetunes_exe_stops_everything_before_anything_is_written() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(
        &w.home().join("vicetunes.exe"),
        b"a developer build someone put here",
    );
    let before = snapshot(w.tmp.path());
    let report = w.install(&[&runner], Mode::Install);
    assert!(!report.ok);
    assert!(messages(&report).contains("Nothing was changed"));
    assert_eq!(snapshot(w.tmp.path()), before);
    assert!(w.env.get("LARP_PHONE_SHM").unwrap().is_none());
}

#[test]
fn an_identical_manual_copy_is_adopted_not_overwritten() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&runner.join("mods/ViceTunes.asi"), ASI_V1);
    let report = w.install(&[&runner], Mode::Install);
    assert!(report.ok, "{}", messages(&report));
    assert!(messages(&report).contains("already in place"));
    assert!(manifest(&w)
        .file(&runner.join("mods/ViceTunes.asi"))
        .is_some());
}

#[test]
fn a_changed_file_needs_repair_and_repair_restores_it() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    // Someone replaces our plugin with their own build, and the app is deleted by antivirus.
    write(&runner.join("mods/ViceTunes.asi"), b"hand-made build");
    std::fs::remove_file(w.home().join("vicetunes.exe")).unwrap();

    let report = w.install(&[&runner], Mode::Install);
    assert!(
        !report.ok,
        "plain install must not overwrite a changed file"
    );
    assert!(
        messages(&report).contains("choose Repair"),
        "{}",
        messages(&report)
    );
    assert_eq!(
        std::fs::read(runner.join("mods/ViceTunes.asi")).unwrap(),
        b"hand-made build"
    );
    // The missing app was put back all the same.
    assert_eq!(
        std::fs::read(w.home().join("vicetunes.exe")).unwrap(),
        APP_V1
    );

    let report = w.install(&[&runner], Mode::Repair);
    assert!(report.ok, "{}", messages(&report));
    assert_eq!(
        std::fs::read(runner.join("mods/ViceTunes.asi")).unwrap(),
        ASI_V1
    );
}

#[test]
fn repair_never_touches_an_unrecorded_file() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&runner.join("mods/ViceTunes.asi"), b"not ours");
    let report = w.install(&[&runner], Mode::Repair);
    assert!(!report.ok);
    assert_eq!(
        std::fs::read(runner.join("mods/ViceTunes.asi")).unwrap(),
        b"not ours"
    );
}

#[test]
fn nothing_changes_while_the_game_or_the_app_runs() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    let payload = w.payload();
    let req = |runner: &std::path::Path| install::InstallRequest {
        runners: vec![runner.to_path_buf()],
        mode: Mode::Install,
        set_env: true,
    };
    let before = snapshot(w.tmp.path());

    let game = StaticProcesses(vec![ProcInfo {
        pid: 77,
        name: "vodka.exe".into(),
        path: Some(runner.join("vodka.exe")),
    }]);
    let report = install::install(&mut w.ctx(&game), &payload, &req(&runner));
    assert!(!report.ok && !report.changed);
    assert!(
        messages(&report).contains("The game is running"),
        "{}",
        messages(&report)
    );

    let app = StaticProcesses(vec![ProcInfo {
        pid: 78,
        name: "vicetunes.exe".into(),
        path: Some(w.home().join("vicetunes.exe")),
    }]);
    let report = install::install(&mut w.ctx(&app), &payload, &req(&runner));
    assert!(!report.ok && !report.changed);
    assert!(messages(&report).contains("ViceTunes is running"));
    assert_eq!(snapshot(w.tmp.path()), before);

    // A game running from some other folder, or a launcher, does not block this one.
    let elsewhere = StaticProcesses(vec![
        ProcInfo {
            pid: 1,
            name: "vodka.exe".into(),
            path: Some(w.tmp.path().join("Other/vodka.exe")),
        },
        ProcInfo {
            pid: 2,
            name: "vodka-launcher.exe".into(),
            path: Some(runner.join("vodka-launcher.exe")),
        },
        ProcInfo {
            pid: 3,
            name: "vicetunes.exe".into(),
            path: Some("C:\\dev\\somewhere\\vicetunes.exe".into()),
        },
    ]);
    let report = install::install(&mut w.ctx(&elsewhere), &payload, &req(&runner));
    assert!(report.ok, "{}", messages(&report));

    // Uninstall is refused the same way.
    let r = install::uninstall(
        &mut w.ctx(&game),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(!r.ok && messages(&r).contains("The game is running"));
    assert!(runner.join("mods/ViceTunes.asi").exists());
}

#[test]
fn only_what_is_listed_in_the_plan_changes_on_disk() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&runner.join("mods/Other.dll"), b"x");
    write(&w.loc.user_data().join("config.toml"), b"my settings");
    let before = snapshot(w.tmp.path());
    assert!(w.install(&[&runner], Mode::Install).ok);
    let after = snapshot(w.tmp.path());
    let new: Vec<String> = after
        .iter()
        .filter(|(n, _)| {
            !before
                .iter()
                .any(|(m, b)| m == n && b == &after.iter().find(|(x, _)| x == n).unwrap().1)
        })
        .map(|(n, _)| n.replace('/', "\\"))
        .collect();
    let mut expected = vec![
        "Games\\vodka-win64\\mods\\ViceTunes.asi".to_string(),
        "Local\\ViceTunes\\LICENSES\\MIT.txt".to_string(),
        "Local\\ViceTunes\\install-manifest.json".to_string(),
        "Local\\ViceTunes\\vicetunes.exe".to_string(),
    ];
    let mut new = new;
    new.sort();
    expected.sort();
    assert_eq!(new, expected);
}

#[test]
fn runners_without_phone_support_get_plain_words_and_no_switches() {
    let mut w = World::new();
    let old = w.runner("old-vodka", &[]);
    let report = w.install(&[&old], Mode::Install);
    assert!(report.ok, "{}", messages(&report));
    let text = messages(&report);
    assert!(
        text.contains("does not support the ViceTunes phone yet"),
        "{text}"
    );
    assert!(report.lines.iter().any(|l| l.level == Level::Warn));
    assert!(w.env.get("LARP_PHONE_SHM").unwrap().is_none());
    assert!(manifest(&w).env.is_empty());
}

#[test]
fn a_runner_with_the_screen_but_no_launcher_says_so() {
    let mut w = World::new();
    let half = w.runner("half", &["LARP_PHONE_SHM"]);
    let report = w.install(&[&half], Mode::Install);
    assert!(
        messages(&report).contains("no home-screen icon"),
        "{}",
        messages(&report)
    );
    assert_eq!(w.env.get("LARP_PHONE_SHM").unwrap().as_deref(), Some("1"));
    assert!(w.env.get("LARP_PHONE_LAUNCHER").unwrap().is_none());
}

#[test]
fn the_switches_respect_what_the_player_already_has() {
    let mut w = World::new();
    w.env.set("LARP_PHONE_SHM", "0").unwrap();
    let runner = w.full_runner("vodka-win64");
    let report = w.install(&[&runner], Mode::Install);
    assert!(
        messages(&report).contains("I left it alone"),
        "{}",
        messages(&report)
    );
    assert_eq!(w.env.get("LARP_PHONE_SHM").unwrap().as_deref(), Some("0"));
    assert_eq!(
        w.env.get("LARP_PHONE_LAUNCHER").unwrap().as_deref(),
        Some("1")
    );
    // Uninstall removes only what it set.
    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert_eq!(w.env.get("LARP_PHONE_SHM").unwrap().as_deref(), Some("0"));
    assert!(w.env.get("LARP_PHONE_LAUNCHER").unwrap().is_none());
}

#[test]
fn switches_the_player_changed_afterwards_survive_uninstall() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    w.env.set("LARP_PHONE_LAUNCHER", "0").unwrap();
    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert_eq!(
        w.env.get("LARP_PHONE_LAUNCHER").unwrap().as_deref(),
        Some("0")
    );
    assert!(w.env.get("LARP_PHONE_SHM").unwrap().is_none());
}

#[test]
fn uninstall_removes_what_it_installed_and_keeps_the_players_data() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&runner.join("mods/Other.asi"), b"other mod");
    write(&w.loc.user_data().join("tokens.bin"), b"secret login");
    write(&w.loc.user_data().join("config.toml"), b"settings");
    assert!(w.install(&[&runner], Mode::Install).ok);
    // The plugin and app write logs while running.
    write(&w.home().join("shim.log"), b"log");
    write(&w.home().join("app.log"), b"log");

    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert!(!runner.join("mods/ViceTunes.asi").exists());
    assert_eq!(
        std::fs::read(runner.join("mods/Other.asi")).unwrap(),
        b"other mod"
    );
    assert!(runner.join("vodka.exe").exists());
    assert!(
        !w.home().exists(),
        "the app folder is gone: {:?}",
        snapshot(&w.home())
    );
    assert_eq!(
        std::fs::read(w.loc.user_data().join("tokens.bin")).unwrap(),
        b"secret login"
    );
    assert!(messages(&r).contains("were kept in"));
    assert!(w.env.get("LARP_PHONE_SHM").unwrap().is_none());
}

#[test]
fn uninstall_can_remove_the_players_data_when_asked() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&w.loc.web_profile().join("EBWebView/Cookies"), b"web login");
    write(&w.loc.user_data().join("tokens.bin"), b"secret login");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: true,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert!(!w.loc.user_data().exists());
    assert!(!w.home().exists(), "the web login goes with the app folder");
    assert!(w.loc.appdata.exists(), "only the ViceTunes folder goes");
}

#[test]
fn uninstall_leaves_files_that_were_changed_or_added() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    write(&runner.join("mods/ViceTunes.asi"), b"my own build");
    write(&w.home().join("my-notes.txt"), b"notes");
    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert_eq!(
        std::fs::read(runner.join("mods/ViceTunes.asi")).unwrap(),
        b"my own build"
    );
    assert!(messages(&r).contains("left it in place"));
    assert_eq!(
        std::fs::read(w.home().join("my-notes.txt")).unwrap(),
        b"notes"
    );
    assert!(!w.home().join("vicetunes.exe").exists());
    assert!(!w.loc.manifest_path().exists());
}

#[test]
fn several_runner_folders_share_one_app() {
    let mut w = World::new();
    let a = w.full_runner("a");
    let b = w.full_runner("b");
    assert!(w.install(&[&a, &b], Mode::Install).ok);
    assert_eq!(manifest(&w).runners.len(), 2);

    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![a.clone()],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert!(!a.join("mods/ViceTunes.asi").exists());
    assert!(b.join("mods/ViceTunes.asi").exists());
    assert!(
        w.home().join("vicetunes.exe").exists(),
        "still needed by the other folder"
    );
    assert_eq!(w.env.get("LARP_PHONE_SHM").unwrap().as_deref(), Some("1"));
    assert_eq!(manifest(&w).runners.len(), 1);

    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert!(!b.join("mods/ViceTunes.asi").exists());
    assert!(!w.home().exists());
    assert!(w.env.get("LARP_PHONE_SHM").unwrap().is_none());
}

#[test]
fn repair_with_no_folder_given_is_up_to_the_caller_but_adds_a_second_folder() {
    let mut w = World::new();
    let a = w.full_runner("a");
    let b = w.full_runner("b");
    assert!(w.install(&[&a], Mode::Install).ok);
    assert!(w.install(&[&b], Mode::Install).ok);
    let m = manifest(&w);
    assert_eq!(m.runners.len(), 2);
    assert_eq!(
        m.files.iter().filter(|f| f.kind == FileKind::App).count(),
        2
    );
}

#[test]
fn uninstall_of_a_folder_that_was_deleted_just_forgets_it() {
    let mut w = World::new();
    let a = w.full_runner("a");
    assert!(w.install(&[&a], Mode::Install).ok);
    std::fs::remove_dir_all(&a).unwrap();
    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok, "{}", messages(&r));
    assert!(!w.home().exists());
}

#[test]
fn uninstall_without_an_install_does_nothing() {
    let mut w = World::new();
    write(&w.home().join("vicetunes.exe"), b"someone's own copy");
    let r = install::uninstall(
        &mut w.ctx(&NoProcesses),
        &UninstallRequest {
            runners: vec![],
            remove_data: false,
        },
    );
    assert!(r.ok);
    assert!(!r.changed);
    assert_eq!(
        std::fs::read(w.home().join("vicetunes.exe")).unwrap(),
        b"someone's own copy"
    );
}

#[test]
fn the_victory_family_without_a_hook_gets_the_dll() {
    let mut w = World::new();
    let dir = w.tmp.path().join("Local").join("darner");
    write(&dir.join("mods/placeholder.txt"), b"x");
    let report = w.install(&[&dir], Mode::Install);
    assert!(report.ok, "{}", messages(&report));
    assert_eq!(
        std::fs::read(dir.join("mods/ViceTunes.dll")).unwrap(),
        ASI_V1
    );
    assert!(!dir.join("mods/ViceTunes.asi").exists());
}

#[test]
fn a_damaged_install_record_is_reported_not_overwritten() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    write(&w.loc.manifest_path(), b"{ broken");
    let report = w.install(&[&runner], Mode::Install);
    assert!(!report.ok);
    assert!(messages(&report).contains("damaged"));
    assert_eq!(std::fs::read(w.loc.manifest_path()).unwrap(), b"{ broken");
    assert!(!runner.join("mods").exists());
}

#[test]
fn a_missing_game_folder_is_an_error() {
    let mut w = World::new();
    let nowhere = w.tmp.path().join("nowhere");
    let report = w.install(&[&nowhere], Mode::Install);
    assert!(!report.ok);
    assert!(messages(&report).contains("does not exist"));
    assert!(!w.home().exists());
}

#[test]
fn the_download_is_checked() {
    let w = World::new();
    std::fs::remove_file(w.payload_dir.join("ViceTunes.dll")).unwrap();
    let e = Payload::locate(&w.payload_dir).unwrap_err();
    assert!(
        e.contains("ViceTunes.dll") && e.contains("Extract the whole zip"),
        "{e}"
    );
    write(&w.payload_dir.join("ViceTunes.dll"), b"different");
    let e = Payload::locate(&w.payload_dir).unwrap_err();
    assert!(e.contains("damaged"), "{e}");
    let empty = w.tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(Payload::locate(&empty)
        .unwrap_err()
        .contains("app\\vicetunes.exe"));
}

#[test]
fn the_status_reflects_the_record() {
    let mut w = World::new();
    assert!(install::status(&w.loc).installed_version.is_none());
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let st = install::status(&w.loc);
    assert_eq!(st.installed_version.as_deref(), Some(install::VERSION));
    assert_eq!(st.runners.len(), 1);
}

#[cfg(windows)]
#[test]
fn the_registry_store_reads_writes_and_removes_values() {
    use vicetunes_installer::envstore::RegistryEnv;
    // A scratch key of our own below HKEY_CURRENT_USER, never the real Environment key.
    let key = format!("Software\\ViceTunes-installer-test-{}", std::process::id());
    let mut env = RegistryEnv::at(&key);
    assert_eq!(env.get("LARP_X").unwrap(), None);
    env.set("LARP_X", "1 \u{e9}").unwrap();
    assert_eq!(env.get("LARP_X").unwrap().as_deref(), Some("1 \u{e9}"));
    env.set("LARP_X", "2").unwrap();
    assert_eq!(env.get("LARP_X").unwrap().as_deref(), Some("2"));
    env.remove("LARP_X").unwrap();
    assert_eq!(env.get("LARP_X").unwrap(), None);
    env.remove("LARP_X").unwrap(); // removing what is not there is fine
    env.announce_change(); // does nothing for a scratch key
    env.delete_key();
    assert_eq!(env.get("LARP_X").unwrap(), None);
}

#[test]
fn uninstall_keeps_the_web_login_and_says_where_unless_asked() {
    let mut w = World::new();
    let runner = w.full_runner("vodka-win64");
    assert!(w.install(&[&runner], Mode::Install).ok);
    let cookies = w.loc.web_profile().join("EBWebView/Cookies");
    write(&cookies, b"web login");
    let ask = |w: &mut World, remove_data| {
        install::uninstall(
            &mut w.ctx(&NoProcesses),
            &UninstallRequest {
                runners: vec![],
                remove_data,
            },
        )
    };
    let r = ask(&mut w, false);
    assert!(r.ok, "{}", messages(&r));
    assert!(cookies.exists());
    assert!(messages(&r).contains("were kept in"), "{}", messages(&r));
    assert!(
        !messages(&r).contains("not ViceTunes's"),
        "{}",
        messages(&r)
    );
    // Asked later, after the app itself is gone.
    let r = ask(&mut w, true);
    assert!(r.ok, "{}", messages(&r));
    assert!(!w.loc.web_profile().exists());
}
