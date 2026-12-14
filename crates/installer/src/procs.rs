//! Which programs are running right now: needed to find runner folders (a running game shows where
//! it lives) and to refuse changes while the game or the app is running (their files are locked).

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    /// File name, e.g. `vodka.exe`.
    pub name: String,
    /// Full path, when Windows lets us read it.
    pub path: Option<PathBuf>,
}

pub trait ProcessProbe {
    fn list(&self) -> Vec<ProcInfo>;
}

/// A fixed list, for tests.
pub struct StaticProcesses(pub Vec<ProcInfo>);

impl ProcessProbe for StaticProcesses {
    fn list(&self) -> Vec<ProcInfo> {
        self.0.clone()
    }
}

/// Sees nothing (`--no-process-scan`, tests).
pub struct NoProcesses;

impl ProcessProbe for NoProcesses {
    fn list(&self) -> Vec<ProcInfo> {
        Vec::new()
    }
}

/// The real process list.
pub struct SystemProcesses;

#[cfg(windows)]
impl ProcessProbe for SystemProcesses {
    fn list(&self) -> Vec<ProcInfo> {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        use windows::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let mut out = Vec::new();
        // SAFETY: plain FFI; every handle is closed; buffers outlive the calls that fill them.
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snap, &mut entry).is_ok();
            while more {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let mut path = None;
                if let Ok(h) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    entry.th32ProcessID,
                ) {
                    let mut buf = vec![0u16; 32_768];
                    let mut size = buf.len() as u32;
                    if QueryFullProcessImageNameW(
                        h,
                        PROCESS_NAME_FORMAT(0),
                        PWSTR(buf.as_mut_ptr()),
                        &mut size,
                    )
                    .is_ok()
                    {
                        path = Some(PathBuf::from(String::from_utf16_lossy(
                            &buf[..size as usize],
                        )));
                    }
                    let _ = CloseHandle(h);
                }
                out.push(ProcInfo {
                    pid: entry.th32ProcessID,
                    name,
                    path,
                });
                more = Process32NextW(snap, &mut entry).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        out
    }
}

#[cfg(not(windows))]
impl ProcessProbe for SystemProcesses {
    fn list(&self) -> Vec<ProcInfo> {
        Vec::new()
    }
}
