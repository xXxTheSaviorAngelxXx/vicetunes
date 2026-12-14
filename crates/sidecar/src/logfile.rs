//! `shim.log`: one line per event, opened and closed for each line (events are rare), bounded by
//! rotation. Failures to log are ignored: logging must never get in the game's way.

use crate::{policy, sys};
use alloc::string::String;
use alloc::vec::Vec;

/// A NUL-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// A NUL-terminated copy of a UTF-16 path.
pub fn terminated(path: &[u16]) -> Vec<u16> {
    let mut v = path.to_vec();
    v.push(0);
    v
}

/// If the file at `path` (NUL-terminated) is at the size limit, keep it as `<path>.1`
/// (replacing an older one) so the next writer starts a fresh file.
pub fn rotate_if_needed(path: &[u16]) {
    // SAFETY: path is NUL-terminated; every handle is closed.
    unsafe {
        let file = sys::CreateFileW(
            path.as_ptr(),
            sys::GENERIC_READ,
            sys::FILE_SHARE_READ | sys::FILE_SHARE_WRITE,
            core::ptr::null_mut(),
            sys::OPEN_EXISTING,
            sys::FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        );
        if file == sys::INVALID_HANDLE_VALUE || file.is_null() {
            return;
        }
        let mut size = 0i64;
        let ok = sys::GetFileSizeEx(file, &mut size) != 0;
        sys::CloseHandle(file);
        if ok && policy::needs_rotation(size) {
            let mut old: Vec<u16> = path[..path.len() - 1].to_vec();
            old.extend(".1".encode_utf16());
            old.push(0);
            sys::MoveFileExW(path.as_ptr(), old.as_ptr(), sys::MOVEFILE_REPLACE_EXISTING);
        }
    }
}

/// Appends timestamped lines to one file. A `None` path (no app folder) logs nowhere.
pub struct Log {
    path: Option<Vec<u16>>,
}

impl Log {
    pub fn new(path: Option<Vec<u16>>) -> Log {
        let path = path.map(|p| terminated(&p));
        if let Some(p) = &path {
            rotate_if_needed(p);
        }
        Log { path }
    }

    pub fn line(&self, text: &str) {
        let Some(path) = &self.path else { return };
        let mut t = sys::SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        // SAFETY: plain kernel32 calls; the buffer outlives them; the handle is closed.
        unsafe {
            sys::GetLocalTime(&mut t);
            let mut line = String::new();
            line.push_str(&policy::format_stamp(
                t.year,
                t.month,
                t.day,
                t.hour,
                t.minute,
                t.second,
                t.milliseconds,
            ));
            line.push_str(&alloc::format!(" [{}] ", sys::GetCurrentProcessId()));
            line.push_str(text);
            line.push_str("\r\n");
            let file = sys::CreateFileW(
                path.as_ptr(),
                sys::FILE_APPEND_DATA,
                sys::FILE_SHARE_READ | sys::FILE_SHARE_WRITE,
                core::ptr::null_mut(),
                sys::OPEN_ALWAYS,
                sys::FILE_ATTRIBUTE_NORMAL,
                core::ptr::null_mut(),
            );
            if file == sys::INVALID_HANDLE_VALUE || file.is_null() {
                return;
            }
            let mut written = 0u32;
            sys::WriteFile(
                file,
                line.as_ptr(),
                line.len() as u32,
                &mut written,
                core::ptr::null_mut(),
            );
            sys::CloseHandle(file);
        }
    }
}
