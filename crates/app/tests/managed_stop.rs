//! The real `vicetunes.exe` started the way the sidecar starts it: it stops gracefully when the
//! stop event is signalled, and when the process named by `--parent-pid` ends. Uses private
//! shared-memory names (`--instance`) so a running ViceTunes is never touched.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use vphone_proto::layout::app_flags;
use vphone_proto::{FrameReader, Names};
use windows::core::HSTRING;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{CreateEventW, SetEvent};

const APP: &str = env!("CARGO_BIN_EXE_vicetunes");

fn start_app(instance: &str, log: &Path, extra: &[&str]) -> Child {
    Command::new(APP)
        .args(["--test-pattern", "--instance", instance, "--log-file"])
        .arg(log)
        .args(["--duration", "60"])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start vicetunes.exe")
}

fn wait_for_frame(names: &Names, child: &mut Child) -> FrameReader {
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        if let Ok(r) = FrameReader::open(names) {
            if r.header().app_flags & app_flags::ACTIVE != 0 {
                return r;
            }
        }
        assert!(child.try_wait().unwrap().is_none(), "the app exited early");
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the app never published a frame");
}

fn wait_exit(child: &mut Child, secs: u64) -> std::process::ExitStatus {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if let Some(s) = child.try_wait().unwrap() {
            return s;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    panic!("the app did not stop in {secs} s");
}

#[test]
fn the_stop_event_stops_the_app_gracefully() {
    let tmp = tempfile::tempdir().unwrap();
    let instance = format!("mgd{}", std::process::id());
    let names = Names::with_suffix(&instance);
    let event_name = format!("Local\\ViceTunes_Stop_test_{}", std::process::id());
    // SAFETY: creates a manual-reset named event, like the sidecar does.
    let event =
        unsafe { CreateEventW(None, true, false, &HSTRING::from(event_name.as_str())) }.unwrap();
    let mut app = start_app(
        &instance,
        &tmp.path().join("in.log"),
        &["--stop-event", &event_name],
    );
    let reader = wait_for_frame(&names, &mut app);
    // SAFETY: valid event handle.
    unsafe { SetEvent(event).unwrap() };
    let status = wait_exit(&mut app, 10);
    assert!(status.success(), "{status}");
    // The graceful path released the frame: APP_ACTIVE is cleared so the runner shows its own screen.
    assert_eq!(reader.header().app_flags & app_flags::ACTIVE, 0);
    // SAFETY: closing our handle.
    let _ = unsafe { CloseHandle(event) };
}

#[test]
fn the_app_stops_when_the_parent_process_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let instance = format!("mgp{}", std::process::id());
    let names = Names::with_suffix(&instance);
    // Any short-lived process stands in for the game.
    let mut parent = Command::new("ping")
        .args(["-n", "4", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut app = start_app(
        &instance,
        &tmp.path().join("in.log"),
        &["--parent-pid", &parent.id().to_string()],
    );
    let reader = wait_for_frame(&names, &mut app);
    assert!(
        app.try_wait().unwrap().is_none(),
        "stopped while the parent still ran"
    );
    let _ = parent.kill();
    let _ = parent.wait();
    let status = wait_exit(&mut app, 10);
    assert!(status.success(), "{status}");
    assert_eq!(reader.header().app_flags & app_flags::ACTIVE, 0);
}

#[test]
fn a_bad_parent_pid_is_an_argument_error() {
    let out = Command::new(APP)
        .args(["--parent-pid", "abc"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
