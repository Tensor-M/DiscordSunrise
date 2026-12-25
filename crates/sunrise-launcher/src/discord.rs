use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{FILETIME, HANDLE};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningDiscord {
    pub pid: u32,
    pub has_sunrise: bool,
    pub started_ms: u64,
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

fn started_ms(process: HANDLE) -> u64 {
    let mut created = FILETIME::default();
    let mut other = [FILETIME::default(); 3];
    let [exited, kernel, user] = &mut other;
    if unsafe { GetProcessTimes(process, &mut created, exited, kernel, user) }.is_err() {
        return 0;
    }
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    (ticks / 10_000).saturating_sub(FILETIME_TO_UNIX_MS)
}

fn has_sunrise(pid: u32) -> bool {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid) }) else {
        return false;
    };
    let snapshot = OwnedHandle(snapshot);
    let mut module = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Module32FirstW(snapshot.raw(), &mut module) }.is_ok();
    while more {
        if name_from(&module.szModule).eq_ignore_ascii_case(CORE_DLL) {
            return true;
        }
        more = unsafe { Module32NextW(snapshot.raw(), &mut module) }.is_ok();
    }
    false
}

fn is_inside(path: &Path, dir: &Path) -> bool {
    let path = path.to_string_lossy().to_ascii_lowercase();
    let dir = dir.to_string_lossy().to_ascii_lowercase();
    path.strip_prefix(&dir).is_some_and(|rest| rest.starts_with('\\'))
}

#[derive(Debug, Default)]
pub struct ProcessModuleCache {
    entries: HashMap<u32, (u64, bool)>,
    module_scans: u64,
}

impl ProcessModuleCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate(&mut self) {
        self.entries.clear();
    }

    pub fn invalidate_negative(&mut self) {
        self.entries.retain(|_, (_, has_sunrise)| *has_sunrise);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn module_scans(&self) -> u64 {
        self.module_scans
    }

    pub fn inspect_with<F>(
        &mut self,
        processes: &[(u32, u64)],
        mut probe: F,
    ) -> Vec<RunningDiscord>
    where
        F: FnMut(u32) -> bool,
    {
        let mut alive = HashSet::with_capacity(processes.len());
        let mut found = Vec::with_capacity(processes.len());

        for &(pid, started_ms) in processes {
            alive.insert(pid);
            let has_sunrise = if started_ms != 0
                && let Some(&(cached_started_ms, cached_has_sunrise)) = self.entries.get(&pid)
                && cached_started_ms == started_ms
            {
                cached_has_sunrise
            } else {
                self.module_scans += 1;
                let detected = probe(pid);
                if started_ms != 0 {
                    self.entries.insert(pid, (started_ms, detected));
                } else {
                    self.entries.remove(&pid);
                }
                detected
            };
            found.push(RunningDiscord {
                pid,
                has_sunrise,
                started_ms,
            });
        }

        self.entries.retain(|pid, _| alive.contains(pid));
        found
    }
}

fn snapshot_discord_processes(discord_dir: &Path) -> Vec<(u32, u64)> {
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
                found.push((pid, started_ms(process.raw())));
            }
        }
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) }.is_ok();
    }
    found
}

pub fn find_running_cached(
    discord_dir: &Path,
    cache: &mut ProcessModuleCache,
) -> Vec<RunningDiscord> {
    let processes = snapshot_discord_processes(discord_dir);
    cache.inspect_with(&processes, has_sunrise)
}

pub fn find_running(discord_dir: &Path) -> Vec<RunningDiscord> {
    let processes = snapshot_discord_processes(discord_dir);
    processes
        .into_iter()
        .map(|(pid, started_ms)| RunningDiscord {
            pid,
            has_sunrise: has_sunrise(pid),
            started_ms,
        })
        .collect()
}

pub fn close_discord(discord_dir: &Path) -> Result<(), LauncherError> {
    for running in find_running(discord_dir) {
        let rights = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let Ok(process) = (unsafe { OpenProcess(rights, false, running.pid) }) else {
            continue;
        };
        terminate_and_wait(OwnedHandle(process).raw(), 0, CLOSE_WAIT_MS)?;
    }
    Ok(())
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
