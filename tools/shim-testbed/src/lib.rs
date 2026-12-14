//! Test bed for the sidecar (`crates/sidecar`): a host program that loads the plugin like a
//! runner would, and a fake `vicetunes.exe`. Also runs the sidecar's pure unit tests, because the
//! sidecar is its own workspace (it must build with panic = "abort").

extern crate alloc;

/// The sidecar's decisions (runner names, restart policy, paths), included from its source.
#[allow(dead_code)]
#[path = "../../../crates/sidecar/src/policy.rs"]
mod policy;

/// The few kernel32/user32 functions the test programs need.
pub mod ffi {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryW(name: *const u16) -> *mut c_void;
        pub fn ExitProcess(code: u32) -> !;
        pub fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        pub fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        pub fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        pub fn GetConsoleWindow() -> *mut c_void;
        pub fn GetStdHandle(which: u32) -> *mut c_void;
        pub fn GetFileType(handle: *mut c_void) -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn IsWindowVisible(window: *mut c_void) -> i32;
    }
}

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Whether a process with this id is still running (false once it has ended or never existed).
pub fn process_alive(pid: u32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain queries; the handle is closed.
    unsafe {
        let h = ffi::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = ffi::GetExitCodeProcess(h, &mut code) != 0;
        ffi::CloseHandle(h);
        ok && code == STILL_ACTIVE
    }
}
