use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_LENGTH, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE,
    WIN32_ERROR,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use crate::error::LauncherError;
use crate::injector::{SpawnRequest, spawn_process};
use crate::job::{OwnedHandle, terminate_and_wait};
use crate::phoenix_locator::parse_launcher_distribution;

const DISCORD_EXE: &str = "Discord.exe";
const CORE_DLL: &str = "sunrise_core.dll";
const CLOSE_WAIT_MS: u32 = 5_000;
const FILETIME_TO_UNIX_MS: u64 = 11_644_473_600_000;
const SNAPSHOT_MAX_ATTEMPTS: usize = 5;
const SNAPSHOT_RETRY_BASE_MS: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningDiscord {
    pub pid: u32,
    pub has_sunrise: bool,
    pub started_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProcessCloseError {
    OpenFailed { pid: u32, code: u32 },
    TerminateFailed { pid: u32, reason: String },
    TimedOut { pid: u32, wait_ms: u32 },
}

impl std::fmt::Display for ProcessCloseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OpenFailed { pid, code } if *code == ERROR_ACCESS_DENIED.0 => {
                write!(f, "pid {pid}: access denied (OpenProcess code {code})")
            }
            Self::OpenFailed { pid, code } => {
                write!(f, "pid {pid}: OpenProcess failed (code {code})")
            }
            Self::TerminateFailed { pid, reason } => {
                write!(f, "pid {pid}: terminate failed ({reason})")
            }
            Self::TimedOut { pid, wait_ms } => {
                write!(f, "pid {pid}: timed out waiting {wait_ms}ms for exit")
            }
        }
    }
}

fn win32_error_code(err: &windows::core::Error) -> u32 {
    if let Some(win32) = WIN32_ERROR::from_error(err) {
        return win32.0;
    }
    let last = unsafe { GetLastError().0 };
    if last != 0 {
        last
    } else {
        err.code().0 as u32
    }
}

fn name_from(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn exe_path(process: HANDLE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 4096];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

fn try_started_ms(process: HANDLE) -> Option<u64> {
    let mut created = FILETIME::default();
    let mut other = [FILETIME::default(); 3];
    let [exited, kernel, user] = &mut other;
    unsafe { GetProcessTimes(process, &mut created, exited, kernel, user) }.ok()?;
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Some((ticks / 10_000).saturating_sub(FILETIME_TO_UNIX_MS))
}

fn started_ms(process: HANDLE) -> u64 {
    try_started_ms(process).unwrap_or(0)
}

fn retry_on_bad_length<T, F, S>(max_attempts: usize, mut op: F, mut sleep_fn: S) -> Option<T>
where
    F: FnMut() -> Result<T, u32>,
    S: FnMut(Duration),
{
    for attempt in 0..max_attempts {
        match op() {
            Ok(val) => return Some(val),
            Err(code) if code == ERROR_BAD_LENGTH.0 && attempt + 1 < max_attempts => {
                let delay_ms = SNAPSHOT_RETRY_BASE_MS.saturating_mul(1u64 << attempt);
                sleep_fn(Duration::from_millis(delay_ms));
            }
            Err(_) => return None,
        }
    }
    None
}

fn snapshot_has_sunrise(pid: u32) -> Result<bool, u32> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid) }
        .map(OwnedHandle)
        .map_err(|err| win32_error_code(&err))?;
    let mut module = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Module32FirstW(snapshot.raw(), &mut module) }.is_ok();
    while more {
        if name_from(&module.szModule).eq_ignore_ascii_case(CORE_DLL) {
            return Ok(true);
        }
        more = unsafe { Module32NextW(snapshot.raw(), &mut module) }.is_ok();
    }
    Ok(false)
}

fn has_sunrise_with<F, S>(max_attempts: usize, check_once: F, sleep_fn: S) -> bool
where
    F: FnMut() -> Result<bool, u32>,
    S: FnMut(Duration),
{
    retry_on_bad_length(max_attempts, check_once, sleep_fn).unwrap_or(false)
}

fn has_sunrise(pid: u32) -> bool {
    has_sunrise_with(
        SNAPSHOT_MAX_ATTEMPTS,
        || snapshot_has_sunrise(pid),
        std::thread::sleep,
    )
}

fn is_inside(path: &Path, dir: &Path) -> bool {
    sunrise_abi::is_path_inside(path, dir)
}

pub fn find_running(discord_dir: &Path) -> Vec<RunningDiscord> {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let snapshot = OwnedHandle(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) }.is_ok();
    while more {
        if name_from(&entry.szExeFile).eq_ignore_ascii_case(DISCORD_EXE) {
            let pid = entry.th32ProcessID;
            let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                .map(OwnedHandle);
            if let Ok(process) = process
                && exe_path(process.raw()).is_some_and(|path| is_inside(&path, discord_dir))
            {
                found.push(RunningDiscord {
                    pid,
                    has_sunrise: has_sunrise(pid),
                    started_ms: started_ms(process.raw()),
                });
            }
        }
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) }.is_ok();
    }
    found
}

fn close_running_with<H, O, I, T>(
    discord_dir: &Path,
    running_list: &[RunningDiscord],
    mut open_fn: O,
    mut inspect_fn: I,
    mut terminate_fn: T,
) -> Result<(), LauncherError>
where
    O: FnMut(u32) -> Result<H, u32>,
    I: FnMut(&H) -> (Option<PathBuf>, Option<u64>),
    T: FnMut(&H) -> Result<bool, LauncherError>,
{
    let mut failures = Vec::new();
    for running in running_list {
        let process = match open_fn(running.pid) {
            Ok(process) => process,
            Err(code) if code == ERROR_INVALID_PARAMETER.0 => continue,
            Err(code) => {
                failures.push(ProcessCloseError::OpenFailed {
                    pid: running.pid,
                    code,
                });
                continue;
            }
        };

        let (reopened_exe, reopened_started) = inspect_fn(&process);
        let matches_identity = reopened_exe
            .as_deref()
            .is_some_and(|path| is_inside(path, discord_dir))
            && reopened_started == Some(running.started_ms);
        if !matches_identity {
            continue;
        }

        match terminate_fn(&process) {
            Ok(true) => {}
            Ok(false) => failures.push(ProcessCloseError::TimedOut {
                pid: running.pid,
                wait_ms: CLOSE_WAIT_MS,
            }),
            Err(err) => failures.push(ProcessCloseError::TerminateFailed {
                pid: running.pid,
                reason: err.to_string(),
            }),
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        let summary = failures
            .into_iter()
            .map(|failure| failure.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        Err(LauncherError::CloseDiscord(summary))
    }
}

pub fn close_discord(discord_dir: &Path) -> Result<(), LauncherError> {
    let running = find_running(discord_dir);
    let rights = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
    close_running_with(
        discord_dir,
        &running,
        |pid| {
            unsafe { OpenProcess(rights, false, pid) }
                .map(OwnedHandle)
                .map_err(|err| win32_error_code(&err))
        },
        |process| (exe_path(process.raw()), try_started_ms(process.raw())),
        |process| terminate_and_wait(process.raw(), 0, CLOSE_WAIT_MS),
    )
}

pub fn uses_phoenix(discord_dir: &Path, args: &[String]) -> bool {
    if let Some(picked) = args.iter().find_map(|arg| arg.strip_prefix("--distribution=")) {
        return picked == "phoenix";
    }
    let settings = std::fs::read_to_string(discord_dir.join("launcher_settings.toml"));
    let picked = settings
        .ok()
        .and_then(|text| parse_launcher_distribution(&text).ok().flatten());
    picked.is_none_or(|picked| picked == "phoenix")
}

fn split_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut arg = String::new();
    let mut quoted = false;
    let mut started = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            ' ' if !quoted => {
                if started {
                    args.push(std::mem::take(&mut arg));
                }
                started = false;
            }
            _ => {
                arg.push(ch);
                started = true;
            }
        }
    }
    if started {
        args.push(arg);
    }
    args
}

pub fn phoenix_args(args: &[String]) -> Vec<String> {
    let mut cleaned = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--processStart" | "--processStartAndWait" => {
                rest.next();
            }
            "--process-start-args" => {
                cleaned.extend(rest.next().map(|line| split_args(line)).unwrap_or_default());
            }
            "--" => {
                cleaned.push(arg.clone());
                cleaned.extend(rest.by_ref().cloned());
            }
            _ if arg.starts_with("--distribution=") => {}
            _ => cleaned.push(arg.clone()),
        }
    }
    cleaned
}

pub fn open_without_sunrise(exe: &Path, args: &[String]) -> Result<u32, LauncherError> {
    let spawned = spawn_process(&SpawnRequest {
        exe_path: exe.to_path_buf(),
        args: args.to_vec(),
        working_dir: None,
        env_overrides: Default::default(),
        inherit_env: true,
        dll_path: None,
        use_job_object: false,
        background: false,
    })?;
    Ok(spawned.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_inside_handles_trailing_backslash_and_mixed_separators() {
        let exe = Path::new(r"C:\Users\me\AppData\Local\Discord\phoenix-2.0\Discord.exe");
        assert!(is_inside(exe, Path::new(r"C:\Users\me\AppData\Local\Discord")));
        assert!(is_inside(exe, Path::new(r"C:\Users\me\AppData\Local\Discord\")));
        assert!(is_inside(exe, Path::new("C:/Users/me/AppData/Local/Discord/")));
        assert!(is_inside(
            Path::new("c:/users/me/appdata/local/discord/Discord.exe"),
            Path::new(r"C:\Users\me\AppData\Local\Discord\")
        ));
        assert!(!is_inside(
            Path::new(r"C:\Users\me\AppData\Local\Discord2\Discord.exe"),
            Path::new(r"C:\Users\me\AppData\Local\Discord")
        ));
        assert!(!is_inside(
            Path::new(r"C:\Windows\System32\notepad.exe"),
            Path::new(r"C:\Users\me\AppData\Local\Discord\")
        ));
    }

    #[test]
    fn has_sunrise_retries_error_bad_length_with_bounded_backoff() {
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();
        let found = has_sunrise_with(
            SNAPSHOT_MAX_ATTEMPTS,
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(ERROR_BAD_LENGTH.0)
                } else {
                    Ok(true)
                }
            },
            |delay| sleeps.push(delay),
        );

        assert!(found);
        assert_eq!(attempts, 3);
        assert_eq!(
            sleeps,
            vec![Duration::from_millis(10), Duration::from_millis(20)]
        );
    }

    #[test]
    fn has_sunrise_stops_after_max_attempts_on_persistent_bad_length() {
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();
        let found = has_sunrise_with(
            SNAPSHOT_MAX_ATTEMPTS,
            || {
                attempts += 1;
                Err(ERROR_BAD_LENGTH.0)
            },
            |delay| sleeps.push(delay),
        );

        assert!(!found);
        assert_eq!(attempts, SNAPSHOT_MAX_ATTEMPTS);
        assert_eq!(
            sleeps,
            vec![
                Duration::from_millis(10),
                Duration::from_millis(20),
                Duration::from_millis(40),
                Duration::from_millis(80),
            ]
        );
    }

    #[test]
    fn has_sunrise_does_not_retry_non_bad_length_errors() {
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();
        let found = has_sunrise_with(
            SNAPSHOT_MAX_ATTEMPTS,
            || {
                attempts += 1;
                Err(ERROR_ACCESS_DENIED.0)
            },
            |delay| sleeps.push(delay),
        );

        assert!(!found);
        assert_eq!(attempts, 1);
        assert!(sleeps.is_empty());
    }

    #[test]
    fn close_running_skips_reused_or_exited_pid_without_terminating() {
        let discord_dir = Path::new(r"C:\Users\me\AppData\Local\Discord\");
        let running = vec![
            RunningDiscord {
                pid: 101,
                has_sunrise: true,
                started_ms: 1_000,
            },
            RunningDiscord {
                pid: 102,
                has_sunrise: true,
                started_ms: 2_000,
            },
            RunningDiscord {
                pid: 103,
                has_sunrise: false,
                started_ms: 3_000,
            },
            RunningDiscord {
                pid: 104,
                has_sunrise: false,
                started_ms: 4_000,
            },
        ];

        let mut terminated = Vec::new();
        let result = close_running_with(
            discord_dir,
            &running,
            |pid| {
                if pid == 104 {
                    Err(ERROR_INVALID_PARAMETER.0)
                } else {
                    Ok(pid)
                }
            },
            |&pid| match pid {
                // Reused by another program outside discord_dir
                101 => (Some(PathBuf::from(r"C:\Windows\System32\notepad.exe")), Some(1_000)),
                // Reused by another Discord process with a different start time
                102 => (
                    Some(PathBuf::from(r"C:\Users\me\AppData\Local\Discord\Discord.exe")),
                    Some(9_999),
                ),
                // Exited before QueryFullProcessImageNameW / GetProcessTimes
                103 => (None, None),
                _ => unreachable!(),
            },
            |&pid| {
                terminated.push(pid);
                Ok(true)
            },
        );

        assert!(result.is_ok());
        assert!(terminated.is_empty());
    }

    #[test]
    fn close_running_continues_across_all_pids_and_aggregates_failures() {
        let discord_dir = Path::new(r"C:\Users\me\AppData\Local\Discord\");
        let running = vec![
            RunningDiscord {
                pid: 201,
                has_sunrise: true,
                started_ms: 1_000,
            },
            RunningDiscord {
                pid: 202,
                has_sunrise: true,
                started_ms: 2_000,
            },
            RunningDiscord {
                pid: 203,
                has_sunrise: true,
                started_ms: 3_000,
            },
            RunningDiscord {
                pid: 204,
                has_sunrise: true,
                started_ms: 4_000,
            },
            RunningDiscord {
                pid: 205,
                has_sunrise: true,
                started_ms: 5_000,
            },
        ];

        let mut terminate_calls = Vec::new();
        let err = close_running_with(
            discord_dir,
            &running,
            |pid| match pid {
                201 => Err(ERROR_ACCESS_DENIED.0),
                202 => Err(ERROR_INVALID_PARAMETER.0),
                _ => Ok(pid),
            },
            |&pid| {
                (
                    Some(PathBuf::from(r"C:\Users\me\AppData\Local\Discord\phoenix-2.0\Discord.exe")),
                    Some(u64::from(pid - 200) * 1_000),
                )
            },
            |&pid| {
                terminate_calls.push(pid);
                match pid {
                    203 => Err(LauncherError::Win32 {
                        api: "TerminateProcess",
                        code: 5,
                    }),
                    204 => Ok(false),
                    205 => Ok(true),
                    _ => unreachable!(),
                }
            },
        )
        .unwrap_err();

        assert_eq!(terminate_calls, vec![203, 204, 205]);
        let msg = err.to_string();
        assert!(matches!(err, LauncherError::CloseDiscord(_)));
        assert!(msg.contains("pid 201: access denied"), "msg: {msg}");
        assert!(!msg.contains("pid 202"), "msg: {msg}");
        assert!(msg.contains("pid 203: terminate failed"), "msg: {msg}");
        assert!(msg.contains("pid 204: timed out"), "msg: {msg}");
        assert!(!msg.contains("pid 205"), "msg: {msg}");
    }
}
