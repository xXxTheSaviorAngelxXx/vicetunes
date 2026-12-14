//! The real `Install-ViceTunes.exe`, run in a temporary world: every folder it could touch is
//! moved below a temp directory with the override options, the registry switches go to a scratch
//! key, and the process list is not scanned.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

// The console twin, and the windowed program used with a command (it must behave the same, with its
// output readable through a pipe and the same exit codes).
const EXE: &str = env!("CARGO_BIN_EXE_Install-ViceTunes-Console");
const GUI_EXE: &str = env!("CARGO_BIN_EXE_Install-ViceTunes");

struct World {
    exe: &'static str,
    tmp: tempfile::TempDir,
    key: String,
}

fn write(p: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

impl World {
    fn new(tag: &str) -> World {
        World::with(EXE, tag)
    }

    fn with(exe: &'static str, tag: &str) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("download");
        write(&d.join("ViceTunes.asi"), b"MZ asi");
        write(&d.join("ViceTunes.dll"), b"MZ asi");
        write(&d.join("app/vicetunes.exe"), b"MZ app");
        write(&d.join("app/LICENSES/MIT.txt"), b"mit");
        World {
            exe,
            tmp,
            key: format!("Software\\ViceTunes-cli-test-{tag}-{}", std::process::id()),
        }
    }

    fn runner(&self) -> PathBuf {
        let dir = self.tmp.path().join("Profile/Downloads/vodka-win64");
        write(
            &dir.join("vodka.exe"),
            b"MZ LARP_PHONE_SHM LARP_PHONE_LAUNCHER",
        );
        dir
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(self.exe)
            .args(args)
            .args(["--payload"])
            .arg(self.tmp.path().join("download"))
            .arg("--local-appdata")
            .arg(self.tmp.path().join("Local"))
            .arg("--appdata")
            .arg(self.tmp.path().join("Roaming"))
            .arg("--userprofile")
            .arg(self.tmp.path().join("Profile"))
            .args(["--no-process-scan", "--env-key", &self.key])
            .args(["--instance", &format!("clitest{}", std::process::id())])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        #[cfg(windows)]
        vicetunes_installer::envstore::RegistryEnv::at(&self.key).delete_key();
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn install_doctor_repair_uninstall_from_the_command_line(w: &World) {
    let runner = w.runner();

    let o = w.run(&["list"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("vodka"), "{}", text(&o));
    assert!(text(&o).contains("phone support: yes, with home-screen icon"));

    let o = w.run(&["/install", runner.to_str().unwrap(), "--yes"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("All done"));
    assert!(runner.join("mods/ViceTunes.asi").is_file());
    assert!(w.tmp.path().join("Local/ViceTunes/vicetunes.exe").is_file());
    assert!(w
        .tmp
        .path()
        .join("Local/ViceTunes/install-manifest.json")
        .is_file());

    let o = w.run(&["doctor"]);
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    assert!(t.contains("Everything looks fine"), "{t}");
    assert!(t.contains("[ OK ] Setting LARP_PHONE_SHM"), "{t}");

    std::fs::remove_file(runner.join("mods/ViceTunes.asi")).unwrap();
    let o = w.run(&["doctor"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    let o = w.run(&["repair", "--yes"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(runner.join("mods/ViceTunes.asi").is_file());

    let o = w.run(&["/uninstall", "--yes"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(!runner.join("mods/ViceTunes.asi").exists());
    assert!(runner.join("vodka.exe").is_file());
    assert!(!w.tmp.path().join("Local/ViceTunes").exists());
}

fn a_dropped_folder_installs_into_it(w: &World) {
    let runner = w.runner();
    let o = w.run(&[runner.to_str().unwrap(), "--yes"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(runner.join("mods/ViceTunes.asi").is_file());
}

fn an_incomplete_download_gets_a_plain_message_and_exit_code_2(w: &World) {
    std::fs::remove_file(w.tmp.path().join("download/ViceTunes.dll")).unwrap();
    let o = w.run(&["install", "--all", "--yes"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o).contains("Extract the whole zip"));
}

#[test]
fn no_arguments_and_no_keyboard_exits_cleanly_without_changes() {
    let w = World::new("idle");
    let o = w.run(&[]);
    assert!(!o.status.success());
    assert!(text(&o).contains("ViceTunes setup"));
    assert!(!w.tmp.path().join("Local/ViceTunes").exists());
}

#[test]
fn help_and_bad_options() {
    let w = World::new("help");
    let o = w.run(&["--help"]);
    assert!(o.status.success());
    assert!(text(&o).contains("Just double-click it"));
    let o = Command::new(EXE)
        .arg("--nonsense")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o).contains("unknown option --nonsense"));
}

#[test]
fn console_twin_install_doctor_repair_uninstall() {
    install_doctor_repair_uninstall_from_the_command_line(&World::new("full"));
}

#[test]
fn console_twin_dropped_folder() {
    a_dropped_folder_installs_into_it(&World::new("drop"));
}

#[test]
fn console_twin_incomplete_download() {
    an_incomplete_download_gets_a_plain_message_and_exit_code_2(&World::new("nodl"));
}

#[test]
fn window_program_with_a_command_is_the_same_command_line_tool() {
    install_doctor_repair_uninstall_from_the_command_line(&World::with(GUI_EXE, "gfull"));
}

#[test]
fn window_program_with_a_dropped_folder_and_yes_installs_without_a_window() {
    a_dropped_folder_installs_into_it(&World::with(GUI_EXE, "gdrop"));
}

#[test]
fn window_program_reports_a_bad_download_with_exit_code_2() {
    an_incomplete_download_gets_a_plain_message_and_exit_code_2(&World::with(GUI_EXE, "gnodl"));
}

#[test]
fn window_program_help_and_bad_options_work_through_a_pipe() {
    let o = Command::new(GUI_EXE)
        .arg("--help")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(text(&o).contains("Just double-click it"), "{}", text(&o));
    let o = Command::new(GUI_EXE)
        .arg("--nonsense")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o).contains("unknown option --nonsense"));
}

#[test]
fn ui_shots_writes_every_page_at_two_scales() {
    let dir = tempfile::tempdir().unwrap();
    let o = Command::new(GUI_EXE)
        .arg("--ui-shots")
        .arg(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let pages = vicetunes_installer::samples::pages().len();
    assert_eq!(names.len(), pages * 2, "{names:?}");
    for n in &names {
        let b = std::fs::read(dir.path().join(n)).unwrap();
        assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n", "{n}");
        let w = u32::from_be_bytes(b[16..20].try_into().unwrap());
        assert_eq!(w, if n.contains("@2x") { 1720 } else { 860 }, "{n}");
    }
}
