//! A job object that kills every process of the job when our process ends, however it ends. The
//! WebView2 browser processes are started as our children, so they join the job and cannot outlive
//! us (a crash or a kill leaves nothing behind). A graceful exit closes the browser first (see
//! `engine`), so the profile is saved before the job closes.

use windows::core::PCWSTR;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::GetCurrentProcess;

/// Put this process in a kill-on-close job. Failures are harmless (the browser also exits when its
/// host dies); the handle is leaked on purpose so it closes with the process.
pub fn kill_children_on_exit() -> bool {
    unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else {
            return false;
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .is_err()
        {
            return false;
        }
        AssignProcessToJobObject(job, GetCurrentProcess()).is_ok()
    }
}
