//! Thin OS layer: file mappings, the owner mutex, QPC and process helpers.

use crate::error::{Error, Result};
use windows::core::{Error as WinError, HSTRING};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, ReleaseMutex, WaitForSingleObject,
    PROCESS_SYNCHRONIZE,
};

fn os_error(op: &'static str, name: &str, e: &WinError) -> Error {
    Error::Os {
        op,
        name: name.to_string(),
        code: e.code().0,
        message: e.message(),
    }
}

/// Access requested when opening an existing mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    ReadWrite,
}

/// An open file mapping plus a mapped view of its first `len` bytes. Unmaps and closes on drop.
pub(crate) struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

// The view is only used through the region types, which are Send + Sync by their own contract.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Create (or attach to) a pagefile-backed mapping of `size` bytes with default security.
    /// Returns the mapping and whether it already existed.
    pub(crate) fn create(name: &str, size: usize) -> Result<(Mapping, bool)> {
        let wide = HSTRING::from(name);
        let size64 = size as u64;
        // SAFETY: plain FFI call; INVALID_HANDLE_VALUE selects the paging file.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                (size64 >> 32) as u32,
                size64 as u32,
                &wide,
            )
        }
        .map_err(|e| os_error("CreateFileMappingW", name, &e))?;
        // SAFETY: must be read before any other call that could change the thread's last error.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        match Self::map(handle, FILE_MAP_READ | FILE_MAP_WRITE, size, name) {
            Ok(m) => Ok((m, existed)),
            Err(e) => {
                // SAFETY: handle is valid and owned here.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                Err(e)
            }
        }
    }

    /// Open an existing mapping.
    pub(crate) fn open(name: &str, access: Access, len: usize) -> Result<Mapping> {
        let wide = HSTRING::from(name);
        let flags = match access {
            Access::Read => FILE_MAP_READ,
            Access::ReadWrite => FILE_MAP_READ | FILE_MAP_WRITE,
        };
        // SAFETY: plain FFI call.
        let handle = unsafe { OpenFileMappingW(flags.0, false, &wide) }.map_err(|e| {
            if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() {
                Error::NotFound {
                    name: name.to_string(),
                }
            } else {
                os_error("OpenFileMappingW", name, &e)
            }
        })?;
        match Self::map(handle, flags, len, name) {
            Ok(m) => Ok(m),
            Err(e) => {
                // SAFETY: handle is valid and owned here.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                Err(e)
            }
        }
    }

    fn map(
        handle: HANDLE,
        flags: windows::Win32::System::Memory::FILE_MAP,
        len: usize,
        name: &str,
    ) -> Result<Mapping> {
        // SAFETY: handle is a valid mapping handle; len is within what the mapping was created with.
        let view = unsafe { MapViewOfFile(handle, flags, 0, 0, len) };
        if view.Value.is_null() {
            let e = WinError::from_thread();
            return Err(os_error("MapViewOfFile", name, &e));
        }
        Ok(Mapping { handle, view, len })
    }

    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.view.Value as *mut u8
    }

    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: view and handle were obtained in create/open and are released exactly once.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Result of trying to take the owner mutex (protocol.md section 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerState {
    /// Taken; no previous owner.
    Acquired,
    /// Taken after the previous owner died without releasing: follow the restart rules (2.5).
    AcquiredAbandoned,
    /// Another live process owns the phone.
    Busy,
}

/// The named owner mutex, held for the life of the value. Must be dropped on the thread that
/// created it (mutex ownership is per thread); the app keeps it on its main thread.
pub struct OwnerMutex {
    handle: HANDLE,
    owned: bool,
}

impl OwnerMutex {
    /// Create the mutex and try to take it without waiting.
    pub fn try_acquire(name: &str) -> Result<(OwnerMutex, OwnerState)> {
        let wide = HSTRING::from(name);
        // SAFETY: plain FFI call.
        let handle = unsafe { CreateMutexW(None, false, &wide) }
            .map_err(|e| os_error("CreateMutexW", name, &e))?;
        // SAFETY: handle is a valid mutex handle.
        let wait = unsafe { WaitForSingleObject(handle, 0) };
        let (owned, state) = if wait == WAIT_OBJECT_0 {
            (true, OwnerState::Acquired)
        } else if wait == WAIT_ABANDONED {
            (true, OwnerState::AcquiredAbandoned)
        } else {
            debug_assert!(wait == WAIT_TIMEOUT || wait.0 != 0);
            (false, OwnerState::Busy)
        };
        Ok((OwnerMutex { handle, owned }, state))
    }

    /// True if this value owns the mutex.
    pub fn owned(&self) -> bool {
        self.owned
    }
}

impl Drop for OwnerMutex {
    fn drop(&mut self) {
        // SAFETY: handle is valid and owned here.
        unsafe {
            if self.owned {
                let _ = ReleaseMutex(self.handle);
            }
            let _ = CloseHandle(self.handle);
        }
    }
}

/// `QueryPerformanceCounter`, 0 on failure.
pub fn qpc_now() -> u64 {
    let mut v = 0i64;
    // SAFETY: v is a valid out pointer.
    match unsafe { QueryPerformanceCounter(&mut v) } {
        Ok(()) => v as u64,
        Err(_) => 0,
    }
}

/// Current process id.
pub fn current_pid() -> u32 {
    // SAFETY: no preconditions.
    unsafe { GetCurrentProcessId() }
}

/// True if a process with this id exists and has not exited. Returns true when the question cannot
/// be answered (for example access denied), so that a live writer is never reported dead.
pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: plain FFI calls; the handle is closed before returning.
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
                let _ = CloseHandle(h);
                alive
            }
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

/// Local time as `YYYY-MM-DD HH:MM:SS.mmm`, for log lines.
pub fn local_timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: no preconditions.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}
