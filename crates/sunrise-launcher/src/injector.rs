use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::Path;
use windows::Win32::Foundation::{
    BOOL, ERROR_CALL_NOT_IMPLEMENTED, GetLastError, HANDLE, STILL_ACTIVE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows::Win32::System::SystemInformation::{IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_UNKNOWN};
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    GetExitCodeProcess, IsWow64Process, PROCESS_INFORMATION, QueueUserAPC, ResumeThread,
    STARTF_USESHOWWINDOW, STARTUPINFOW, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
use windows::core::{PCWSTR, PWSTR};

use crate::error::{LauncherError, win32_error_code};
use crate::job::{KillOnCloseJob, OwnedHandle, terminate_and_wait};

#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub exe_path: std::path::PathBuf,
    pub args: Vec<String>,
    pub working_dir: Option<std::path::PathBuf>,
    pub env_overrides: BTreeMap<String, String>,
    pub inherit_env: bool,
    pub dll_path: Option<std::path::PathBuf>,
    pub use_job_object: bool,
    pub background: bool,
}

pub fn build_startup_info(background: bool) -> STARTUPINFOW {
    let mut startup = STARTUPINFOW::default();
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    if background {
        startup.dwFlags = STARTF_USESHOWWINDOW;
        startup.wShowWindow = SW_SHOWNOACTIVATE.0 as u16;
    }
    startup
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Exited(u32),
    StillRunning,
    Failed(u32),
}

pub struct SpawnedProcess {
    pub pid: u32,
    pub injected: bool,
    process: OwnedHandle,
    _thread: OwnedHandle,
    _job: Option<KillOnCloseJob>,
}

impl SpawnedProcess {
    pub fn process_handle(&self) -> HANDLE {
        self.process.raw()
    }

    pub fn try_exit_code(&self) -> Option<u32> {
        let mut code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(self.process.raw(), &mut code) };
        if ok.is_ok() && code != STILL_ACTIVE.0 as u32 {
            Some(code)
        } else {
            None
        }
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        let status = unsafe { WaitForSingleObject(self.process.raw(), timeout_ms) };
        if status == WAIT_OBJECT_0 {
            let mut code: u32 = 0;
            match unsafe { GetExitCodeProcess(self.process.raw(), &mut code) } {
                Ok(()) => WaitOutcome::Exited(code),
                Err(err) => WaitOutcome::Failed(win32_error_code(&err)),
            }
        } else if status == WAIT_TIMEOUT {
            WaitOutcome::StillRunning
        } else {
            let err = unsafe { GetLastError().0 };
            WaitOutcome::Failed(err)
        }
    }

    pub fn terminate_and_wait(&self, exit_code: u32, wait_ms: u32) -> Result<bool, LauncherError> {
        terminate_and_wait(self.process.raw(), exit_code, wait_ms)
    }
}

fn to_wide_null(s: &str) -> Result<Vec<u16>, LauncherError> {
    if s.contains('\0') {
        return Err(LauncherError::InvalidArg(
            "wide string input must not contain interior NUL".to_owned(),
        ));
    }
    Ok(s.encode_utf16().chain(std::iter::once(0)).collect())
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

pub fn build_windows_command_line(exe: &Path, args: &[String]) -> Result<Vec<u16>, LauncherError> {
    let exe_str = exe.to_string_lossy();
    if exe_str.contains('\0') {
        return Err(LauncherError::InvalidArg(
            "executable path must not contain interior NUL".to_owned(),
        ));
    }
    let mut cmd = quote_win_arg(&exe_str);
    for arg in args {
        if arg.contains('\0') {
            return Err(LauncherError::InvalidArg(
                "command-line argument must not contain interior NUL".to_owned(),
            ));
        }
        cmd.push(' ');
        cmd.push_str(&quote_win_arg(arg));
    }
    to_wide_null(&cmd)
}

fn validate_env_entry(key: &str, value: &str) -> Result<(), LauncherError> {
    if key.is_empty() {
        return Err(LauncherError::InvalidArg(
            "environment variable key must not be empty".to_owned(),
        ));
    }
    if key.contains('\0') {
        return Err(LauncherError::InvalidArg(
            "environment variable key must not contain NUL".to_owned(),
        ));
    }
    if key.chars().skip(1).any(|c| c == '=') {
        return Err(LauncherError::InvalidArg(format!(
            "environment variable key must not contain '=' after index 0: {key}"
        )));
    }
    if value.contains('\0') {
        return Err(LauncherError::InvalidArg(format!(
            "environment variable value for '{key}' must not contain NUL"
        )));
    }
    Ok(())
}

pub fn build_unicode_env_block(
    base: &BTreeMap<String, String>,
    overrides: &BTreeMap<String, String>,
) -> Result<Vec<u16>, LauncherError> {
    let mut merged: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (k, v) in base {
        validate_env_entry(k, v)?;
        merged.insert(k.to_ascii_uppercase(), (k.clone(), v.clone()));
    }
    for (k, v) in overrides {
        validate_env_entry(k, v)?;
        merged.insert(k.to_ascii_uppercase(), (k.clone(), v.clone()));
    }
    if merged.is_empty() {
        return Ok(vec![0, 0]);
    }
    let mut block: Vec<u16> = Vec::new();
    for (_, (k, v)) in merged {
        block.extend(k.encode_utf16());
        block.push(b'=' as u16);
        block.extend(v.encode_utf16());
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn clean_dll_path(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = abs.to_string_lossy().into_owned();
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if !stripped.starts_with(r"UNC\") {
            return stripped.to_owned();
        }
    }
    text
}

pub fn validate_wow64_machine(process_machine: IMAGE_FILE_MACHINE) -> Result<(), LauncherError> {
    if process_machine != IMAGE_FILE_MACHINE_UNKNOWN {
        return Err(LauncherError::UnsafeTarget(format!(
            "target process is running under WoW64 (machine 0x{:04x}); 64-bit APC injection is unsupported",
            process_machine.0
        )));
    }
    Ok(())
}

pub fn validate_wow64_flag(is_wow64: bool) -> Result<(), LauncherError> {
    if is_wow64 {
        return Err(LauncherError::UnsafeTarget(
            "target process is running under WoW64; 64-bit APC injection is unsupported".to_owned(),
        ));
    }
    Ok(())
}

fn ensure_not_wow64(process: HANDLE) -> Result<(), LauncherError> {
    let k32_name = to_wide_null("kernel32.dll")?;
    let k32 = unsafe { GetModuleHandleW(PCWSTR(k32_name.as_ptr())) }.map_err(|e| {
        LauncherError::Win32 {
            api: "GetModuleHandleW",
            code: win32_error_code(&e),
        }
    })?;

    if let Some(proc_addr) = unsafe { GetProcAddress(k32, windows::core::s!("IsWow64Process2")) } {
        type IsWow64Process2Fn = unsafe extern "system" fn(
            HANDLE,
            *mut IMAGE_FILE_MACHINE,
            *mut IMAGE_FILE_MACHINE,
        ) -> BOOL;
        // SAFETY: `IsWow64Process2` in `kernel32.dll` has the exact Win32 ABI
        // `BOOL WINAPI IsWow64Process2(HANDLE, USHORT*, USHORT*)`, and
        // `IMAGE_FILE_MACHINE` is a `#[repr(transparent)]` wrapper around `u16`.
        let is_wow64_2: IsWow64Process2Fn = unsafe { std::mem::transmute(proc_addr) };
        let mut process_machine = IMAGE_FILE_MACHINE_UNKNOWN;
        let mut native_machine = IMAGE_FILE_MACHINE_UNKNOWN;
        let ok = unsafe { is_wow64_2(process, &mut process_machine, &mut native_machine) };
        if ok.as_bool() {
            return validate_wow64_machine(process_machine);
        }
        let code = unsafe { GetLastError().0 };
        if code != ERROR_CALL_NOT_IMPLEMENTED.0 {
            return Err(LauncherError::Win32 {
                api: "IsWow64Process2",
                code,
            });
        }
    }

    let mut is_wow64 = BOOL(0);
    unsafe { IsWow64Process(process, &mut is_wow64) }.map_err(|e| LauncherError::Win32 {
        api: "IsWow64Process",
        code: win32_error_code(&e),
    })?;
    validate_wow64_flag(is_wow64.as_bool())
}

pub fn inject_dll_apc(process: HANDLE, thread: HANDLE, dll_path: &Path) -> Result<(), LauncherError> {
    let _ = to_wide_null(&dll_path.to_string_lossy())?;
    if !dll_path.is_file() {
        return Err(LauncherError::DllNotFound(
            dll_path.to_string_lossy().into_owned(),
        ));
    }
    ensure_not_wow64(process)?;
    let cleaned = clean_dll_path(dll_path);
    let wide = to_wide_null(&cleaned)?;
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    let remote_mem = unsafe {
        VirtualAllocEx(
            process,
            None,
            byte_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote_mem.is_null() {
        let code = unsafe { GetLastError().0 };
        return Err(LauncherError::Win32 {
            api: "VirtualAllocEx",
            code,
        });
    }

    let mut written = 0usize;
    let write_ok = unsafe {
        WriteProcessMemory(
            process,
            remote_mem,
            wide.as_ptr().cast::<c_void>(),
            byte_len,
            Some(&mut written),
        )
    };
    if write_ok.is_err() {
        let code = unsafe { GetLastError().0 };
        unsafe {
            let _ = VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
        }
        return Err(LauncherError::Win32 {
            api: "WriteProcessMemory",
            code,
        });
    }
    if written != byte_len {
        unsafe {
            let _ = VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
        }
        return Err(LauncherError::ShortWrite {
            api: "WriteProcessMemory",
            written,
            expected: byte_len,
        });
    }

    let k32_name = to_wide_null("kernel32.dll")?;
    let k32 = unsafe { GetModuleHandleW(PCWSTR(k32_name.as_ptr())) }.map_err(|e| {
        unsafe {
            let _ = VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
        }
        LauncherError::Win32 {
            api: "GetModuleHandleW",
            code: win32_error_code(&e),
        }
    })?;
    let proc_addr = unsafe { GetProcAddress(k32, windows::core::s!("LoadLibraryW")) };
    let Some(load_lib_fn) = proc_addr else {
        let code = unsafe { GetLastError().0 };
        unsafe {
            let _ = VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
        }
        return Err(LauncherError::Win32 {
            api: "GetProcAddress(LoadLibraryW)",
            code,
        });
    };

    #[cfg(not(target_arch = "x86_64"))]
    compile_error!("inject_dll_apc requires x86_64 Windows ABI where LoadLibraryW matches PAPCFUNC");

    #[cfg(target_arch = "x86_64")]
    let apc_fn: unsafe extern "system" fn(usize) = {
        type ApcProc = unsafe extern "system" fn(usize);
        // SAFETY: On x86_64 Windows, all `extern "system"` functions use the
        // Microsoft x64 ABI. `LoadLibraryW(PCWSTR) -> HMODULE` accepts a single
        // pointer-sized argument in RCX and its return value in RAX is ignored
        // by the kernel APC dispatcher, matching `PAPCFUNC`
        // (`unsafe extern "system" fn(usize)`). `load_lib_fn` is a non-null
        // `FARPROC` resolved from `kernel32.dll!LoadLibraryW`.
        unsafe { std::mem::transmute::<_, ApcProc>(load_lib_fn) }
    };
    let queued = unsafe { QueueUserAPC(Some(apc_fn), thread, remote_mem as usize) };
    if queued == 0 {
        let code = unsafe { GetLastError().0 };
        unsafe {
            let _ = VirtualFreeEx(process, remote_mem, 0, MEM_RELEASE);
        }
        return Err(LauncherError::Win32 {
            api: "QueueUserAPC",
            code,
        });
    }
    Ok(())
}

pub fn spawn_process(req: &SpawnRequest) -> Result<SpawnedProcess, LauncherError> {
    let exe_wide = to_wide_null(&req.exe_path.to_string_lossy())?;
    let mut cmd_wide = build_windows_command_line(&req.exe_path, &req.args)?;
    let cwd_wide = req
        .working_dir
        .as_deref()
        .or_else(|| req.exe_path.parent())
        .map(|p| to_wide_null(&p.to_string_lossy()))
        .transpose()?;
    if let Some(ref dll_path) = req.dll_path {
        let _ = to_wide_null(&dll_path.to_string_lossy())?;
    }

    if !req.exe_path.is_file() {
        return Err(LauncherError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("executable not found: {}", req.exe_path.display()),
        )));
    }

    let mut base_env = BTreeMap::new();
    if req.inherit_env {
        for (k, v) in std::env::vars() {
            base_env.insert(k, v);
        }
    }
    if req
        .env_overrides
        .get(crate::privacy::ENV_DISABLE_TELEMETRY)
        .map(String::as_str)
        == Some("1")
    {
        for &unset_key in crate::privacy::PRIVACY_ENV_UNSET {
            base_env.retain(|k, _| !k.eq_ignore_ascii_case(unset_key));
        }
    }
    let env_block = build_unicode_env_block(&base_env, &req.env_overrides)?;

    let startup = build_startup_info(req.background);
    let mut proc_info = PROCESS_INFORMATION::default();

    let base_flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
    let try_flags = if !req.use_job_object {
        base_flags | CREATE_BREAKAWAY_FROM_JOB
    } else {
        base_flags
    };
    let mut created = unsafe {
        CreateProcessW(
            PCWSTR(exe_wide.as_ptr()),
            PWSTR(cmd_wide.as_mut_ptr()),
            None,
            None,
            false,
            try_flags,
            Some(env_block.as_ptr().cast::<c_void>()),
            cwd_wide
                .as_ref()
                .map(|w| PCWSTR(w.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            &startup,
            &mut proc_info,
        )
    };
    if created.is_err() && !req.use_job_object {
        let mut retry_cmd = build_windows_command_line(&req.exe_path, &req.args)?;
        created = unsafe {
            CreateProcessW(
                PCWSTR(exe_wide.as_ptr()),
                PWSTR(retry_cmd.as_mut_ptr()),
                None,
                None,
                false,
                base_flags,
                Some(env_block.as_ptr().cast::<c_void>()),
                cwd_wide
                    .as_ref()
                    .map(|w| PCWSTR(w.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                &startup,
                &mut proc_info,
            )
        };
    }
    if let Err(err) = created {
        return Err(LauncherError::Win32 {
            api: "CreateProcessW",
            code: win32_error_code(&err),
        });
    }

    let process = OwnedHandle(proc_info.hProcess);
    let thread = OwnedHandle(proc_info.hThread);

    let job = if req.use_job_object {
        match KillOnCloseJob::create() {
            Ok(j) => {
                if let Err(e) = j.assign(process.raw()) {
                    let _ = terminate_and_wait(process.raw(), 1, 2_000);
                    return Err(e);
                }
                Some(j)
            }
            Err(e) => {
                let _ = terminate_and_wait(process.raw(), 1, 2_000);
                return Err(e);
            }
        }
    } else {
        None
    };

    let injected = if let Some(ref dll_path) = req.dll_path {
        if let Err(e) = inject_dll_apc(process.raw(), thread.raw(), dll_path) {
            let _ = terminate_and_wait(process.raw(), 1, 2_000);
            return Err(e);
        }
        true
    } else {
        false
    };

    let prev_suspend = unsafe { ResumeThread(thread.raw()) };
    if prev_suspend == u32::MAX {
        let code = unsafe { GetLastError().0 };
        let _ = terminate_and_wait(process.raw(), 1, 2_000);
        return Err(LauncherError::Win32 {
            api: "ResumeThread",
            code,
        });
    }

    Ok(SpawnedProcess {
        pid: proc_info.dwProcessId,
        injected,
        process,
        _thread: thread,
        _job: job,
    })
}
