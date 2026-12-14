//! Stands in for a game runner: loads the given plugin DLLs, then ends the way it is told to.
//!
//! `shim-testhost <dll>... [--run-ms N] [--end exit|terminate|wait]`
//!
//! Prints `loaded <n> load_ms=<ms>` once all DLLs are loaded. `--end exit` calls `ExitProcess`
//! (what a normal game exit does), `terminate` kills itself the hard way, `wait` runs until
//! someone else kills it.

use shim_testbed::{ffi, wide};
use std::io::Write;
use std::time::{Duration, Instant};

fn main() {
    let mut dlls = Vec::new();
    let mut run_ms = 500u64;
    let mut end = String::from("exit");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--run-ms" => run_ms = args.next().and_then(|v| v.parse().ok()).unwrap_or(500),
            "--end" => end = args.next().unwrap_or_default(),
            _ => dlls.push(a),
        }
    }
    let started = Instant::now();
    let mut loaded = 0;
    for d in &dlls {
        // SAFETY: loading a DLL by path, exactly what a runner's mod loader does.
        let h = unsafe { ffi::LoadLibraryW(wide(d).as_ptr()) };
        if h.is_null() {
            println!("load failed: {d}");
        } else {
            loaded += 1;
        }
    }
    println!("loaded {loaded} load_ms={}", started.elapsed().as_millis());
    std::io::stdout().flush().ok();
    std::thread::sleep(Duration::from_millis(run_ms));
    match end.as_str() {
        "terminate" => {
            // SAFETY: ends this process at once, like a crash.
            unsafe {
                ffi::TerminateProcess(ffi::GetCurrentProcess(), 9);
            }
        }
        "wait" => loop {
            std::thread::sleep(Duration::from_secs(60));
        },
        // SAFETY: the normal way a Windows process ends; runs DLL_PROCESS_DETACH.
        _ => unsafe { ffi::ExitProcess(0) },
    }
}
