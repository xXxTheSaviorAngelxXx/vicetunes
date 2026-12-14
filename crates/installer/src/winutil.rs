//! Windows helpers for the windowed program: console access, message box, clipboard, folder picker. `Install-ViceTunes.exe` has no console of its own (a
//! double-click must not flash a black window), so when it is given a command line it borrows the
//! console of the shell that started it, and only for the standard streams that are not already
//! redirected to a file or a pipe.

#[allow(unused_imports)]
use std::path::PathBuf;

#[cfg(windows)]
pub fn attach_parent_console() {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    fn missing(which: windows::Win32::System::Console::STD_HANDLE) -> bool {
        // SAFETY: a plain query.
        match unsafe { GetStdHandle(which) } {
            Ok(h) => h.is_invalid() || h.0.is_null(),
            Err(_) => true,
        }
    }

    let streams = [
        (STD_INPUT_HANDLE, "CONIN$", false),
        (STD_OUTPUT_HANDLE, "CONOUT$", true),
        (STD_ERROR_HANDLE, "CONOUT$", true),
    ];
    if !streams.iter().any(|(s, _, _)| missing(*s)) {
        return;
    }
    // SAFETY: attaching to the parent's console has no preconditions; failure just means there is
    // no console (started from Explorer), and then nothing can be printed anyway.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }
    for (stream, name, write) in streams {
        if !missing(stream) {
            continue;
        }
        let file = std::fs::OpenOptions::new()
            .read(!write)
            .write(write)
            .open(name);
        if let Ok(f) = file {
            let raw = f.into_raw_handle();
            // SAFETY: the handle is valid and now owned by the process's standard handle slot.
            unsafe {
                let _ = SetStdHandle(stream, HANDLE(raw));
            }
        }
    }
}

#[cfg(not(windows))]
pub fn attach_parent_console() {}

/// Tells the player something when there is no console to print to (the window could not open).
#[cfg(windows)]
pub fn message_box(title: &str, text: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    // SAFETY: plain call with valid strings.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn message_box(title: &str, text: &str) {
    eprintln!("{title}: {text}");
}

/// The folder picker (the modern Explorer dialog), owned by the window `owner` (0: none).
/// Blocks until the player chooses or cancels, so call it from a worker thread.
#[cfg(windows)]
pub fn pick_folder(owner: isize) -> Option<PathBuf> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    // SAFETY: standard COM use on this thread; the returned string is freed after it is copied.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        let _ = dialog.SetTitle(&HSTRING::from("Choose your game folder"));
        let owner = (owner != 0).then_some(HWND(owner as *mut _));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        text.map(PathBuf::from)
    }
}

#[cfg(not(windows))]
pub fn pick_folder(_owner: isize) -> Option<PathBuf> {
    None
}

/// Puts text on the clipboard. False if Windows would not let us.
#[cfg(windows)]
pub fn set_clipboard_text(text: &str) -> bool {
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the clipboard owns the memory once SetClipboardData succeeds; before that it is
    // freed here. The lock and unlock calls are paired.
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let bytes = wide.len() * 2;
        let ok = (|| -> Option<()> {
            let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes).ok()?;
            let ptr = GlobalLock(mem);
            if ptr.is_null() {
                let _ = GlobalFree(Some(mem));
                return None;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
            let _ = GlobalUnlock(mem);
            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_err() {
                let _ = GlobalFree(Some(mem));
                return None;
            }
            Some(())
        })()
        .is_some();
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(not(windows))]
pub fn set_clipboard_text(_text: &str) -> bool {
    false
}
