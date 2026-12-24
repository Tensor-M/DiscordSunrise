use std::mem::{size_of, zeroed};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};

use crate::error::LauncherError;

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

const _: () = assert!(size_of::<JobObjectBasicLimitInformation>() == 64);
const _: () = assert!(size_of::<IoCounters>() == 48);
const _: () = assert!(size_of::<JobObjectExtendedLimitInformation>() == 144);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const core::ffi::c_void, name: *const u16) -> HANDLE;
    fn SetInformationJobObject(
        job: HANDLE,
        info_class: i32,
        info: *const core::ffi::c_void,
        info_len: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
}

pub struct OwnedHandle(pub HANDLE);

impl OwnedHandle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub struct KillOnCloseJob(OwnedHandle);

impl KillOnCloseJob {
    pub fn create() -> Result<Self, LauncherError> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_invalid() {
            let code = unsafe { GetLastError().0 };
            return Err(LauncherError::Win32 {
                api: "CreateJobObjectW",
                code,
            });
        }
        let job = Self(OwnedHandle(handle));
        let mut info: JobObjectExtendedLimitInformation = unsafe { zeroed() };
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0.raw(),
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&info as *const JobObjectExtendedLimitInformation).cast(),
                size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError().0 };
            return Err(LauncherError::Win32 {
                api: "SetInformationJobObject",
                code,
            });
        }
        Ok(job)
    }

    pub fn assign(&self, process: HANDLE) -> Result<(), LauncherError> {
        let ok = unsafe { AssignProcessToJobObject(self.0.raw(), process) };
        if ok == 0 {
            let code = unsafe { GetLastError().0 };
            return Err(LauncherError::Win32 {
                api: "AssignProcessToJobObject",
                code,
            });
        }
        Ok(())
    }
}

pub fn terminate_and_wait(process: HANDLE, exit_code: u32, wait_ms: u32) -> Result<bool, LauncherError> {
    if process.is_invalid() {
        return Ok(false);
    }
    let term_err = match unsafe { TerminateProcess(process, exit_code) } {
        Ok(()) => None,
        Err(err) => {
            let last_err = unsafe { GetLastError().0 };
            Some(if last_err != 0 {
                last_err
            } else {
                err.code().0 as u32
            })
        }
    };
    let waited = unsafe { WaitForSingleObject(process, wait_ms) };
    if waited != WAIT_OBJECT_0 {
        if let Some(code) = term_err {
            return Err(LauncherError::Win32 {
                api: "TerminateProcess",
                code,
            });
        }
    }
    Ok(waited == WAIT_OBJECT_0)
}
