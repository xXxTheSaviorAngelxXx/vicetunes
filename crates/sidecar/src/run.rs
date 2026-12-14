//! The worker thread: checks the host process, takes the mutex, starts the app in a job object,
//! waits for it and restarts it a few times after crashes. Also the process-exit hook.

use crate::logfile::{terminated, wide, Log};
use crate::policy::{self, Decision, RestartPolicy};
use crate::sys;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

const MUTEX_NAME: &str = "Local\\ViceTunes_Shim";
/// How long a normal game exit waits for the app to stop on its own before the job kills it.
const GRACEFUL_STOP_WAIT_MS: u32 = 3_000;

/// Handles shared with the process-exit hook. They are never closed: the process owns them until
/// it ends, and the job object must outlive everything (closing it kills the app).
static STOP_EVENT: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static CHILD: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static JOB: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
static STOPPING: AtomicBool = AtomicBool::new(false);

/// The game process is ending (`DllMain` got `DLL_PROCESS_DETACH` for a process exit). Ask the app
/// to stop and give it a moment. If it does not, the job object ends it with the process.
pub fn on_process_exit() {
    STOPPING.store(true, Ordering::SeqCst);
    let event = STOP_EVENT.load(Ordering::SeqCst);
    if event.is_null() {
        return;
    }
    // SAFETY: both handles stay valid until the process ends.
    unsafe {
        sys::SetEvent(event);
        let child = CHILD.load(Ordering::SeqCst);
        if !child.is_null() {
            sys::WaitForSingleObject(child, GRACEFUL_STOP_WAIT_MS);
        }
    }
}

/// Thread routine started by `DllMain`.
///
/// # Safety
/// Called by the system as a thread start routine.
pub unsafe extern "system" fn worker(_: *mut c_void) -> u32 {
    run();
    0
}

fn env_var(name: &str) -> Option<Vec<u16>> {
    let name = wide(name);
    // SAFETY: NUL-terminated name; the buffer is sized by the first call.
    unsafe {
        let need = sys::GetEnvironmentVariableW(name.as_ptr(), core::ptr::null_mut(), 0);
        if need == 0 {
            return None;
        }
        let mut buf = alloc::vec![0u16; need as usize];
        let got = sys::GetEnvironmentVariableW(name.as_ptr(), buf.as_mut_ptr(), need);
        if got == 0 || got >= need {
            return None;
        }
        buf.truncate(got as usize);
        Some(buf)
    }
}

fn env_string(name: &str) -> String {
    env_var(name)
        .map(|v| String::from_utf16_lossy(&v))
        .unwrap_or_default()
}

fn host_exe_path() -> Vec<u16> {
    let mut buf = alloc::vec![0u16; 32_768];
    // SAFETY: the buffer is 32768 UTF-16 units long.
    let n = unsafe {
        sys::GetModuleFileNameW(core::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32)
    };
    buf.truncate(n as usize);
    buf
}

fn file_exists(path: &[u16]) -> bool {
    let p = terminated(path);
    // SAFETY: NUL-terminated path.
    unsafe { sys::GetFileAttributesW(p.as_ptr()) != sys::INVALID_FILE_ATTRIBUTES }
}

fn run() {
    if env_string("VICETUNES_SHIM_DISABLE") == "1" {
        return;
    }
    // 1. Only inside a game runner. Nothing is created, logged or started anywhere else.
    let host = host_exe_path();
    let host_name = policy::file_name_of(&host);
    if !policy::is_runner_process(&host_name, &env_string("VICETUNES_SHIM_HOSTS")) {
        return;
    }
    // 2. One shim per game process, even if both ViceTunes.asi and ViceTunes.dll are loaded.
    let mutex_name = match env_var("VICETUNES_SHIM_MUTEX") {
        Some(n) if !n.is_empty() => terminated(&n),
        _ => wide(MUTEX_NAME),
    };
    // SAFETY: NUL-terminated name. The mutex handle is kept for the life of the process.
    unsafe {
        let mutex = sys::CreateMutexW(core::ptr::null_mut(), 0, mutex_name.as_ptr());
        if mutex.is_null() {
            return;
        }
        if sys::GetLastError() == sys::ERROR_ALREADY_EXISTS {
            sys::CloseHandle(mutex);
            return;
        }
    }
    // 3. Where is the app?
    let home = env_var("VICETUNES_HOME");
    let local = env_var("LOCALAPPDATA");
    let Some(dir) = policy::app_dir(home.as_deref(), local.as_deref()) else {
        return;
    };
    let exe = policy::join(&dir, policy::APP_EXE);
    // No ViceTunes folder at all means it was never installed here: stay silent and create nothing.
    if !file_exists(&dir) {
        return;
    }
    let log = Log::new(Some(policy::join(&dir, "shim.log")));
    if !file_exists(&exe) {
        log.line(&alloc::format!(
            "{host_name}: {} not found; ViceTunes is inactive this session (run Install-ViceTunes.exe to repair)",
            String::from_utf16_lossy(&exe)
        ));
        return;
    }
    let base_ms = env_string("VICETUNES_SHIM_RESTART_BASE_MS")
        .trim()
        .parse::<u32>()
        .unwrap_or(policy::DEFAULT_RESTART_BASE_MS);
    supervise(&log, &dir, &exe, &host_name, base_ms);
}

fn supervise(log: &Log, dir: &[u16], exe: &[u16], host_name: &str, base_ms: u32) {
    // SAFETY: plain kernel32 calls; handles are stored for the exit hook and never closed.
    let pid = unsafe { sys::GetCurrentProcessId() };
    let event_name = alloc::format!("Local\\ViceTunes_Stop_{pid}");
    // SAFETY: NUL-terminated name.
    let event =
        unsafe { sys::CreateEventW(core::ptr::null_mut(), 1, 0, wide(&event_name).as_ptr()) };
    if event.is_null() {
        log.line("cannot create the stop event; ViceTunes is inactive this session");
        return;
    }
    STOP_EVENT.store(event, Ordering::SeqCst);
    let job = create_kill_on_close_job();
    if job.is_null() {
        log.line("warning: no job object; the app will stop with the game through its own checks");
    } else {
        JOB.store(job, Ordering::SeqCst);
    }
    log.line(&alloc::format!(
        "{host_name}: starting {}",
        String::from_utf16_lossy(exe)
    ));

    let mut policy = RestartPolicy::new(base_ms);
    loop {
        // SAFETY: plain call.
        let started = unsafe { sys::GetTickCount64() };
        let code = match spawn(log, dir, exe, &event_name, pid, job) {
            Ok(process) => {
                CHILD.store(process, Ordering::SeqCst);
                // SAFETY: valid process handle until closed below.
                let code = unsafe {
                    sys::WaitForSingleObject(process, sys::INFINITE);
                    let mut code = 0u32;
                    if sys::GetExitCodeProcess(process, &mut code) == 0 {
                        code = sys::STILL_ACTIVE;
                    }
                    CHILD.store(core::ptr::null_mut(), Ordering::SeqCst);
                    sys::CloseHandle(process);
                    code
                };
                if STOPPING.load(Ordering::SeqCst) {
                    return;
                }
                log.line(&alloc::format!(
                    "the app ended with exit code {code} (0x{code:08X})"
                ));
                code
            }
            Err(error) => {
                log.line(&alloc::format!(
                    "cannot start the app: Windows error {error}"
                ));
                policy::EXIT_SPAWN_FAILED
            }
        };
        // SAFETY: plain call.
        let lived = unsafe { sys::GetTickCount64() }.saturating_sub(started);
        match policy.on_exit(code, lived) {
            Decision::Stop(why) => {
                log.line(&alloc::format!("not restarting: {why}"));
                return;
            }
            Decision::Restart { delay_ms } => {
                log.line(&alloc::format!("restarting the app in {delay_ms} ms"));
                // The stop event doubles as the interruptible sleep: it is set when the game ends.
                // SAFETY: valid event handle.
                let stopped =
                    unsafe { sys::WaitForSingleObject(event, delay_ms) } == sys::WAIT_OBJECT_0;
                if stopped || STOPPING.load(Ordering::SeqCst) {
                    return;
                }
            }
        }
    }
}

/// A job object that kills everything in it when its last handle closes, which is when the game
/// process ends in any way. Null if it cannot be created.
fn create_kill_on_close_job() -> sys::Handle {
    // SAFETY: the info struct is fully initialised and its size is passed.
    unsafe {
        let job = sys::CreateJobObjectW(core::ptr::null_mut(), core::ptr::null());
        if job.is_null() {
            return core::ptr::null_mut();
        }
        let mut info: sys::JobExtendedLimit = core::mem::zeroed();
        info.basic.limit_flags = sys::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = sys::SetInformationJobObject(
            job,
            sys::JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
            &mut info as *mut _ as *mut c_void,
            core::mem::size_of::<sys::JobExtendedLimit>() as u32,
        );
        if ok == 0 {
            sys::CloseHandle(job);
            return core::ptr::null_mut();
        }
        job
    }
}

/// Starts the app: hidden, in the job, with its output in `app.log` and nothing else inherited.
/// Returns the process handle.
fn spawn(
    log: &Log,
    dir: &[u16],
    exe: &[u16],
    event_name: &str,
    host_pid: u32,
    job: sys::Handle,
) -> Result<sys::Handle, u32> {
    let app_log_path = terminated(&policy::join(dir, "app.log"));
    crate::logfile::rotate_if_needed(&app_log_path);
    let exe_z = terminated(exe);
    let dir_z = terminated(dir);
    let mut cmd: Vec<u16> = Vec::new();
    cmd.push(u16::from(b'"'));
    cmd.extend_from_slice(exe);
    cmd.push(u16::from(b'"'));
    cmd.extend(alloc::format!(" --stop-event {event_name} --parent-pid {host_pid}").encode_utf16());
    cmd.push(0);
    let nul = wide("NUL");

    // SAFETY: every pointer passed lives until the call returns; handles opened here are closed
    // before leaving (the child has its own copies).
    unsafe {
        let mut inherit = sys::SecurityAttributes {
            length: core::mem::size_of::<sys::SecurityAttributes>() as u32,
            descriptor: core::ptr::null_mut(),
            inherit_handle: 1,
        };
        let input = sys::CreateFileW(
            nul.as_ptr(),
            sys::GENERIC_READ,
            sys::FILE_SHARE_READ | sys::FILE_SHARE_WRITE,
            &mut inherit,
            sys::OPEN_EXISTING,
            sys::FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        );
        let output = sys::CreateFileW(
            app_log_path.as_ptr(),
            sys::FILE_APPEND_DATA,
            sys::FILE_SHARE_READ | sys::FILE_SHARE_WRITE,
            &mut inherit,
            sys::OPEN_ALWAYS,
            sys::FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        );
        let valid = |h: sys::Handle| !h.is_null() && h != sys::INVALID_HANDLE_VALUE;
        if !valid(input) || !valid(output) {
            let err = sys::GetLastError();
            for h in [input, output] {
                if valid(h) {
                    sys::CloseHandle(h);
                }
            }
            return Err(err);
        }

        // Only the three standard handles are inherited, not whatever the game left inheritable.
        let mut handles: [sys::Handle; 2] = [input, output];
        let mut size = 0usize;
        sys::InitializeProcThreadAttributeList(core::ptr::null_mut(), 1, 0, &mut size);
        let mut list_mem = alloc::vec![0u64; size.div_ceil(8).max(1)];
        let list = list_mem.as_mut_ptr() as *mut c_void;
        let mut have_list = sys::InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0;
        if have_list {
            have_list = sys::UpdateProcThreadAttribute(
                list,
                0,
                sys::PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                handles.as_mut_ptr() as *mut c_void,
                core::mem::size_of_val(&handles),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            ) != 0;
        }

        let mut si: sys::StartupInfoExW = core::mem::zeroed();
        si.startup_info.cb = core::mem::size_of::<sys::StartupInfoExW>() as u32;
        si.startup_info.flags = sys::STARTF_USESHOWWINDOW | sys::STARTF_USESTDHANDLES;
        si.startup_info.show_window = sys::SW_HIDE;
        si.startup_info.std_input = input;
        si.startup_info.std_output = output;
        si.startup_info.std_error = output;
        let mut flags = sys::CREATE_NO_WINDOW | sys::CREATE_SUSPENDED;
        if have_list {
            si.attribute_list = list;
            flags |= sys::EXTENDED_STARTUPINFO_PRESENT;
        } else {
            si.startup_info.cb = core::mem::size_of::<sys::StartupInfoW>() as u32;
        }
        let mut pi: sys::ProcessInformation = core::mem::zeroed();
        let ok = sys::CreateProcessW(
            exe_z.as_ptr(),
            cmd.as_mut_ptr(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            1,
            flags,
            core::ptr::null_mut(),
            dir_z.as_ptr(),
            &mut si.startup_info,
            &mut pi,
        );
        let err = sys::GetLastError();
        if have_list {
            sys::DeleteProcThreadAttributeList(list);
        }
        sys::CloseHandle(input);
        sys::CloseHandle(output);
        if ok == 0 {
            return Err(err);
        }
        // Into the job before it runs a single instruction, so nothing it starts escapes.
        if !job.is_null() && sys::AssignProcessToJobObject(job, pi.process) == 0 {
            log.line(&alloc::format!(
                "warning: cannot put the app in the job object (Windows error {})",
                sys::GetLastError()
            ));
        }
        log.line(&alloc::format!(
            "started the app, process id {}",
            pi.process_id
        ));
        sys::ResumeThread(pi.thread);
        sys::CloseHandle(pi.thread);
        Ok(pi.process)
    }
}
