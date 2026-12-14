//! The kernel32 functions the sidecar uses, declared by hand so the import table stays at
//! kernel32 only (the `windows` crate links some functions from `api-ms-win-*` DLLs).

#![allow(non_snake_case, non_camel_case_types)]

use core::ffi::c_void;

pub type Handle = *mut c_void;
pub type Bool = i32;

pub const DLL_PROCESS_DETACH: u32 = 0;
pub const DLL_PROCESS_ATTACH: u32 = 1;

pub const GET_MODULE_HANDLE_EX_FLAG_PIN: u32 = 0x1;
pub const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;

pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const INFINITE: u32 = 0xFFFF_FFFF;
pub const WAIT_OBJECT_0: u32 = 0;
pub const STILL_ACTIVE: u32 = 259;

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const FILE_APPEND_DATA: u32 = 0x4;
pub const FILE_SHARE_READ: u32 = 0x1;
pub const FILE_SHARE_WRITE: u32 = 0x2;
pub const OPEN_EXISTING: u32 = 3;
pub const OPEN_ALWAYS: u32 = 4;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
pub const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
pub const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
pub const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

pub const CREATE_SUSPENDED: u32 = 0x4;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
pub const STARTF_USESHOWWINDOW: u32 = 0x1;
pub const STARTF_USESTDHANDLES: u32 = 0x100;
pub const SW_HIDE: u16 = 0;
pub const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;

pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

#[repr(C)]
pub struct SecurityAttributes {
    pub length: u32,
    pub descriptor: *mut c_void,
    pub inherit_handle: Bool,
}

#[repr(C)]
pub struct StartupInfoW {
    pub cb: u32,
    pub reserved: *mut u16,
    pub desktop: *mut u16,
    pub title: *mut u16,
    pub x: u32,
    pub y: u32,
    pub x_size: u32,
    pub y_size: u32,
    pub x_count_chars: u32,
    pub y_count_chars: u32,
    pub fill_attribute: u32,
    pub flags: u32,
    pub show_window: u16,
    pub cb_reserved2: u16,
    pub reserved2: *mut u8,
    pub std_input: Handle,
    pub std_output: Handle,
    pub std_error: Handle,
}

#[repr(C)]
pub struct StartupInfoExW {
    pub startup_info: StartupInfoW,
    pub attribute_list: *mut c_void,
}

#[repr(C)]
pub struct ProcessInformation {
    pub process: Handle,
    pub thread: Handle,
    pub process_id: u32,
    pub thread_id: u32,
}

#[repr(C)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

#[repr(C)]
pub struct JobBasicLimit {
    pub per_process_user_time_limit: i64,
    pub per_job_user_time_limit: i64,
    pub limit_flags: u32,
    pub minimum_working_set_size: usize,
    pub maximum_working_set_size: usize,
    pub active_process_limit: u32,
    pub affinity: usize,
    pub priority_class: u32,
    pub scheduling_class: u32,
}

#[repr(C)]
pub struct JobExtendedLimit {
    pub basic: JobBasicLimit,
    pub io_counters: [u64; 6],
    pub process_memory_limit: usize,
    pub job_memory_limit: usize,
    pub peak_process_memory_used: usize,
    pub peak_job_memory_used: usize,
}

pub type ThreadStart = unsafe extern "system" fn(*mut c_void) -> u32;

#[link(name = "kernel32")]
extern "system" {
    pub fn DisableThreadLibraryCalls(module: Handle) -> Bool;
    pub fn GetModuleHandleExW(flags: u32, address: *const u16, module: *mut Handle) -> Bool;
    pub fn CreateThread(
        attributes: *mut SecurityAttributes,
        stack_size: usize,
        start: ThreadStart,
        parameter: *mut c_void,
        flags: u32,
        thread_id: *mut u32,
    ) -> Handle;
    pub fn ExitThread(code: u32) -> !;
    pub fn CloseHandle(handle: Handle) -> Bool;
    pub fn GetLastError() -> u32;
    pub fn GetCurrentProcessId() -> u32;
    pub fn GetTickCount64() -> u64;

    pub fn GetProcessHeap() -> Handle;
    pub fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    pub fn HeapReAlloc(heap: Handle, flags: u32, memory: *mut c_void, bytes: usize) -> *mut c_void;
    pub fn HeapFree(heap: Handle, flags: u32, memory: *mut c_void) -> Bool;

    pub fn GetModuleFileNameW(module: Handle, buffer: *mut u16, size: u32) -> u32;
    pub fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
    pub fn GetLocalTime(time: *mut SystemTime);

    pub fn CreateMutexW(
        attributes: *mut SecurityAttributes,
        initial_owner: Bool,
        name: *const u16,
    ) -> Handle;
    pub fn CreateEventW(
        attributes: *mut SecurityAttributes,
        manual_reset: Bool,
        initial_state: Bool,
        name: *const u16,
    ) -> Handle;
    pub fn SetEvent(event: Handle) -> Bool;
    pub fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;

    pub fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        attributes: *mut SecurityAttributes,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    pub fn WriteFile(
        file: Handle,
        buffer: *const u8,
        bytes: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;
    pub fn GetFileSizeEx(file: Handle, size: *mut i64) -> Bool;
    pub fn GetFileAttributesW(name: *const u16) -> u32;
    pub fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> Bool;

    pub fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_attributes: *mut SecurityAttributes,
        thread_attributes: *mut SecurityAttributes,
        inherit_handles: Bool,
        flags: u32,
        environment: *mut c_void,
        current_directory: *const u16,
        startup_info: *mut StartupInfoW,
        process_information: *mut ProcessInformation,
    ) -> Bool;
    pub fn ResumeThread(thread: Handle) -> u32;
    pub fn GetExitCodeProcess(process: Handle, code: *mut u32) -> Bool;

    pub fn InitializeProcThreadAttributeList(
        list: *mut c_void,
        attribute_count: u32,
        flags: u32,
        size: *mut usize,
    ) -> Bool;
    pub fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *mut c_void,
        size: usize,
        previous: *mut c_void,
        return_size: *mut usize,
    ) -> Bool;
    pub fn DeleteProcThreadAttributeList(list: *mut c_void);

    pub fn CreateJobObjectW(attributes: *mut SecurityAttributes, name: *const u16) -> Handle;
    pub fn SetInformationJobObject(job: Handle, class: i32, info: *mut c_void, size: u32) -> Bool;
    pub fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
}
