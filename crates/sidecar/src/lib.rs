//! `ViceTunes.asi` / `ViceTunes.dll`: the sidecar plugin that sits in a runner's `mods\` folder.
//!
//! It starts `vicetunes.exe` (hidden) when the game process starts and ends it when the game
//! process ends. The rules it keeps:
//!
//! * `DllMain` only starts a thread. Nothing else runs under the loader lock.
//! * The import table is kernel32 only. The crate is `no_std`, links the C runtime statically
//!   (`.cargo/config.toml`) and declares the handful of kernel32 functions it needs itself.
//! * A named mutex (`Local\ViceTunes_Shim`) makes a second load of the same plugin (the `.asi`
//!   and the `.dll` copy together) harmless.
//! * The app is found at `%VICETUNES_HOME%\vicetunes.exe`, else
//!   `%LOCALAPPDATA%\ViceTunes\vicetunes.exe`, never relative to the DLL (ViceHook loads plugins
//!   from copies in `%TEMP%`).
//! * The app runs in a job object that kills it when the game process goes away for any reason
//!   (crash, `TerminateProcess`). A normal exit asks the app to stop first, through a named event.
//! * It acts only inside a game runner process, never in a launcher or any other host.
//! * Failures are logged to `shim.log` beside the app (bounded size) and never shown. A missing
//!   or crashing app leaves the game alone. A crashed app is restarted a few times.
//!
//! Environment variables it reads (all optional; the last three are for tests and support):
//! `VICETUNES_HOME`, `VICETUNES_SHIM_DISABLE=1` (do nothing), `VICETUNES_SHIM_MUTEX`,
//! `VICETUNES_SHIM_HOSTS` (extra host process names, `;` separated),
//! `VICETUNES_SHIM_RESTART_BASE_MS`.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

mod policy;

#[cfg(windows)]
mod heap;
#[cfg(windows)]
mod logfile;
#[cfg(windows)]
mod run;
#[cfg(windows)]
mod sys;

/// The plugin entry point. Does nothing but start the worker thread (and pin the DLL so it can
/// never be unloaded while that thread runs), and asks the app to stop when the process exits.
///
/// # Safety
/// Called by the Windows loader only.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    module: sys::Handle,
    reason: u32,
    reserved: *mut core::ffi::c_void,
) -> sys::Bool {
    match reason {
        sys::DLL_PROCESS_ATTACH => {
            // SAFETY: plain kernel32 calls with valid arguments; the thread routine is ours.
            unsafe {
                sys::DisableThreadLibraryCalls(module);
                let mut pinned: sys::Handle = core::ptr::null_mut();
                sys::GetModuleHandleExW(
                    sys::GET_MODULE_HANDLE_EX_FLAG_PIN
                        | sys::GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                    DllMain as *const u16,
                    &mut pinned,
                );
                let thread = sys::CreateThread(
                    core::ptr::null_mut(),
                    0,
                    run::worker,
                    core::ptr::null_mut(),
                    0,
                    core::ptr::null_mut(),
                );
                if !thread.is_null() {
                    sys::CloseHandle(thread);
                }
            }
        }
        sys::DLL_PROCESS_DETACH if !reserved.is_null() => run::on_process_exit(),
        _ => {}
    }
    1
}

/// A panic ends the worker thread only. It never takes the game down: this plugin has no other
/// code that can panic, and `DllMain` itself cannot.
#[cfg(all(windows, not(test)))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // SAFETY: ends the calling thread.
    unsafe { sys::ExitThread(1) }
}
