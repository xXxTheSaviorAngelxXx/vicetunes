//! Cooperation with the sidecar (`ViceTunes.asi`), which starts this program hidden with the game:
//!
//! * `--stop-event <name>`: a named event the sidecar sets when the game ends. Setting it stops the
//!   app gracefully, like Ctrl+C: the player shuts down, the frame is released (`APP_ACTIVE`
//!   cleared) and the owner mutex goes with the process.
//! * `--parent-pid <pid>`: the game's process id. If that process ends the app stops too. The
//!   sidecar also puts the app in a job object that ends it with the game, so this is the polite
//!   path for a normal exit and the fallback when the job could not be set up.
//!
//! Without these options nothing here runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    OpenEventW, OpenProcess, WaitForMultipleObjects, INFINITE, PROCESS_SYNCHRONIZE,
    SYNCHRONIZATION_SYNCHRONIZE,
};

/// What the sidecar passed on the command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Managed {
    pub stop_event: Option<String>,
    pub parent_pid: Option<u32>,
}

impl Managed {
    pub fn is_managed(&self) -> bool {
        self.stop_event.is_some() || self.parent_pid.is_some()
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn SetErrorMode(mode: u32) -> u32;
}

/// A hidden app must never put a "has stopped working" or critical-error box in front of the
/// game: crash silently (the sidecar logs the exit code and restarts a few times).
pub fn quiet_crashes() {
    const SEM_FAILCRITICALERRORS: u32 = 0x1;
    const SEM_NOGPFAULTERRORBOX: u32 = 0x2;
    // SAFETY: sets this process's error mode; no pointers.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
}

/// Starts the watcher thread: it sets `stop` when the event is signalled or the parent process
/// ends. Does nothing if neither was given. A thread that cannot open its handles logs and
/// carries on with whatever it could open.
pub fn watch(managed: &Managed, stop: Arc<AtomicBool>) {
    if !managed.is_managed() {
        return;
    }
    let mut handles: Vec<HANDLE> = Vec::new();
    let mut names: Vec<&'static str> = Vec::new();
    if let Some(name) = &managed.stop_event {
        // SAFETY: opens an existing named event for waiting.
        match unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                &HSTRING::from(name.as_str()),
            )
        } {
            Ok(h) => {
                handles.push(h);
                names.push("the sidecar asked it to stop");
            }
            Err(e) => log::warn!("cannot open the stop event {name}: {e}"),
        }
    }
    if let Some(pid) = managed.parent_pid {
        // SAFETY: opens a process for waiting.
        match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(h) => {
                handles.push(h);
                names.push("the game process ended");
            }
            Err(e) => log::warn!("cannot watch the game process {pid}: {e}"),
        }
    }
    if handles.is_empty() {
        return;
    }
    // HANDLE is not Send in the windows crate; carry the raw values into the thread.
    let raw: Vec<isize> = handles.iter().map(|h| h.0 as isize).collect();
    let spawned = std::thread::Builder::new()
        .name("vicetunes-managed".into())
        .spawn(move || {
            let handles: Vec<HANDLE> = raw.iter().map(|&r| HANDLE(r as *mut _)).collect();
            // SAFETY: valid handles owned by this thread until closed below.
            let r = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            let index = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            match names.get(index) {
                Some(why) => log::info!("stopping: {why}"),
                None => log::warn!("stopping: waiting for the sidecar failed ({r:?})"),
            }
            stop.store(true, Ordering::SeqCst);
            for h in handles {
                // SAFETY: closing the handles opened above.
                let _ = unsafe { CloseHandle(h) };
            }
        });
    if let Err(e) = spawned {
        log::warn!("cannot start the sidecar watcher: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmanaged_by_default() {
        assert!(!Managed::default().is_managed());
        let m = Managed {
            parent_pid: Some(5),
            ..Default::default()
        };
        assert!(m.is_managed());
    }

    #[test]
    fn nothing_given_starts_nothing() {
        let stop = Arc::new(AtomicBool::new(false));
        watch(&Managed::default(), stop.clone());
        assert!(!stop.load(Ordering::SeqCst));
    }

    #[test]
    fn a_missing_event_and_parent_do_not_stop_the_app() {
        let stop = Arc::new(AtomicBool::new(false));
        let m = Managed {
            stop_event: Some("Local\\ViceTunes_Stop_does_not_exist_unit_test".into()),
            parent_pid: Some(0xFFFF_FF00),
        };
        watch(&m, stop.clone());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!stop.load(Ordering::SeqCst));
    }
}
