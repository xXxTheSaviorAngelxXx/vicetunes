//! Stands in for `vicetunes.exe` when the sidecar starts it.
//!
//! Writes `started-<pid>.txt` into `%FAKEAPP_DIR%` (what it was started with), then behaves per
//! `%FAKEAPP_MODE%`: `normal` waits for the stop event and writes `stopped-<pid>.txt` before it
//! exits 0, `ignore` never reacts to the event, `crash` exits 7 at once, `busy` exits 3 (the
//! app's "phone in use" code).

use shim_testbed::{ffi, wide};
use std::io::Write;
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::var_os("FAKEAPP_DIR").expect("FAKEAPP_DIR"));
    let mode = std::env::var("FAKEAPP_MODE").unwrap_or_else(|_| "normal".into());
    let pid = std::process::id();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let stop_event = args
        .iter()
        .position(|a| a == "--stop-event")
        .and_then(|i| args.get(i + 1))
        .cloned();

    // SAFETY: plain queries about this process's console.
    let (console_window, console_visible, stdout_type) = unsafe {
        let w = ffi::GetConsoleWindow();
        let vis = !w.is_null() && ffi::IsWindowVisible(w) != 0;
        // -11 = STD_OUTPUT_HANDLE; type 1 = disk file, 2 = character device (console)
        (
            !w.is_null(),
            vis,
            ffi::GetFileType(ffi::GetStdHandle(-11i32 as u32)),
        )
    };
    println!("fakeapp {pid} hello from stdout");
    let _ = std::fs::write(
        dir.join(format!("started-{pid}.txt")),
        format!(
            "args={}\nconsole_window={console_window}\nconsole_visible={console_visible}\nstdout_type={stdout_type}\ncwd={}\n",
            args.join(" "),
            std::env::current_dir().unwrap_or_default().display()
        ),
    );
    match mode.as_str() {
        "crash" => std::process::exit(7),
        "busy" => std::process::exit(3),
        "ignore" => loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        },
        _ => {
            let name = stop_event.expect("--stop-event");
            // SYNCHRONIZE
            // SAFETY: opens the sidecar's event by name and waits on it.
            let event = unsafe { ffi::OpenEventW(0x0010_0000, 0, wide(&name).as_ptr()) };
            if event.is_null() {
                std::process::exit(9);
            }
            // SAFETY: valid event handle.
            unsafe { ffi::WaitForSingleObject(event, 0xFFFF_FFFF) };
            let mut f = std::fs::File::create(dir.join(format!("stopped-{pid}.txt"))).unwrap();
            writeln!(f, "graceful").unwrap();
        }
    }
}
