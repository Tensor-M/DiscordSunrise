use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use parking_lot::Mutex;
use windows::Win32::Foundation::{BOOL, ERROR_ACCESS_DENIED, FALSE, SetLastError};
use windows::core::{PCWSTR, PWSTR};

use crate::error::HooksError;
use crate::iat::{IatHook, IatHookTable, find_iat_slots_any_dll};
use crate::telemetry_guard::{is_crash_reporter_spawn, record_telemetry_block};

const IGNORED_HELPER_EXES: &[&str] = &[
    "discord_media.exe",
    "video-codec-probe.exe",
    "discord helper (crash handler).exe",
    "discordsystemhelper.exe",
    "update.exe",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessLaunchDecision {
    PassThrough,
    BounceThroughLauncher {
        launcher_exe: PathBuf,
        command_line: String,
    },
    BlockCrashReporter {
        target: String,
    },
}

const NON_RELAUNCH_DISCORD_FLAGS: &[&str] = &[
    "--crash",
    "--minidump",
    "--capture-self-test",
    "--media-self-test",
    "--startup-self-test",
    "--krisp-self-test",
    "--bench",
    "--logout",
    "--diag-dump",
    "--print-voice-engine",
    "--start-inactive",
];

const CRASH_REPORTER_ENV_PREFIXES: &[&str] = &[
    "crash_reporter=",
    "crash_reporter_ready=",
    "crash_helper_marker=",
    "crash_parent=",
    "crash_queue_dir=",
    "crash_wer_dir=",
    "crash_dumping_file=",
    "crash_summary_file=",
    "crash_panic_file=",
    "crash_engine_log=",
    "crash_feature_file=",
    "crash_feature_fd=",
    "crash_scope=",
    "errmon_crash_file=",
    "discord_desktop_crash_reporter=",
    "discord_desktop_crash_reporter_ready=",
    "discord_desktop_crash_helper_marker=",
    "discord_desktop_crash_parent=",
    "discord_desktop_crash_queue_dir=",
    "discord_desktop_crash_wer_dir=",
    "discord_desktop_crash_dumping_file=",
    "discord_desktop_crash_summary_file=",
    "discord_desktop_crash_panic_file=",
    "discord_desktop_crash_engine_log=",
    "discord_desktop_crash_feature_file=",
    "discord_desktop_crash_feature_fd=",
    "discord_desktop_crash_scope=",
    "discord_desktop_errmon_crash_file=",
];

const MAX_ENV_ENTRY_LEN: usize = 32_767;
const MAX_ENV_BLOCK_UNITS: usize = 65_536;
const MAX_ENV_ENTRIES: usize = 512;
const RESTART_EXE_VAR: &str = "GPUI_RESTART_EXECUTABLE";
const RESTART_ARGS_VAR: &str = "GPUI_RESTART_ARGUMENTS";
const CREATE_UNICODE_ENVIRONMENT_FLAG: u32 = 0x0000_0400;
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

pub fn has_crash_reporter_env(entries: &[String]) -> bool {
    entries.iter().any(|entry| {
        let lower = entry.to_ascii_lowercase();
        CRASH_REPORTER_ENV_PREFIXES
            .iter()
            .any(|&prefix| lower.starts_with(prefix))
    })
}

pub unsafe fn parse_windows_env_block(env: *const c_void, is_unicode: bool) -> Vec<String> {
    let mut entries = Vec::new();
    if env.is_null() {
        return entries;
    }
    if is_unicode {
        let base = env as *const u16;
        let mut total = 0usize;
        while total < MAX_ENV_BLOCK_UNITS && entries.len() < MAX_ENV_ENTRIES {
            let mut units = Vec::new();
            let mut found_nul = false;
            while units.len() < MAX_ENV_ENTRY_LEN && total + units.len() < MAX_ENV_BLOCK_UNITS {
                let unit =
                    unsafe { crate::win32_ffi::read_u16_unaligned(base.add(total + units.len())) };
                if unit == 0 {
                    found_nul = true;
                    break;
                }
                units.push(unit);
            }
            if !found_nul && total + units.len() < MAX_ENV_BLOCK_UNITS {
                let next =
                    unsafe { crate::win32_ffi::read_u16_unaligned(base.add(total + units.len())) };
                if next == 0 {
                    found_nul = true;
                }
            }
            if units.is_empty() {
                break;
            }
            let len = units.len();
            entries.push(String::from_utf16_lossy(&units));
            if !found_nul {
                break;
            }
            total += len + 1;
        }
    } else {
        let base = env as *const u8;
        let mut total = 0usize;
        while total < MAX_ENV_BLOCK_UNITS && entries.len() < MAX_ENV_ENTRIES {
            let mut len = 0usize;
            let mut found_nul = false;
            while len < MAX_ENV_ENTRY_LEN && total + len < MAX_ENV_BLOCK_UNITS {
                if unsafe { *base.add(total + len) } == 0 {
                    found_nul = true;
                    break;
                }
                len += 1;
            }
            if !found_nul && total + len < MAX_ENV_BLOCK_UNITS {
                if unsafe { *base.add(total + len) } == 0 {
                    found_nul = true;
                }
            }
            if len == 0 {
                break;
            }
            let slice = unsafe { std::slice::from_raw_parts(base.add(total), len) };
            entries.push(String::from_utf8_lossy(slice).into_owned());
            if !found_nul {
                break;
            }
            total += len + 1;
        }
    }
    entries
}

pub fn classify_process_launch(
    application_name: Option<&str>,
    command_line: Option<&str>,
    launcher_exe: Option<&Path>,
    block_crash_reporters: bool,
) -> ProcessLaunchDecision {
    classify_process_launch_with_env(
        application_name,
        command_line,
        &[],
        launcher_exe,
        block_crash_reporters,
    )
}

pub fn classify_process_launch_with_env(
    application_name: Option<&str>,
    command_line: Option<&str>,
    env_entries: &[String],
    launcher_exe: Option<&Path>,
    block_crash_reporters: bool,
) -> ProcessLaunchDecision {
    let app = application_name.unwrap_or("").trim();
    let cmd = command_line.unwrap_or("").trim();
    if block_crash_reporters && (is_crash_reporter_spawn(app, cmd) || has_crash_reporter_env(env_entries)) {
        let target = if !app.is_empty() {
            app.to_owned()
        } else if !cmd.is_empty() {
            cmd.to_owned()
        } else {
            "crash_reporter_env".to_owned()
        };
        return ProcessLaunchDecision::BlockCrashReporter { target };
    }

    let Some(launcher) = launcher_exe else {
        return ProcessLaunchDecision::PassThrough;
    };

    let target_exe = extract_target_executable(app, cmd);
    let lower_exe = target_exe.to_ascii_lowercase();
    if lower_exe.is_empty() {
        return ProcessLaunchDecision::PassThrough;
    }
    if IGNORED_HELPER_EXES
        .iter()
        .any(|&helper| lower_exe.ends_with(helper))
    {
        return ProcessLaunchDecision::PassThrough;
    }

    let is_discord_self_relaunch = (lower_exe.ends_with("\\discord.exe") || lower_exe == "discord.exe")
        && !lower_exe.contains("sunrise-launcher");
    if !is_discord_self_relaunch {
        return ProcessLaunchDecision::PassThrough;
    }

    let cmd_lower = cmd.to_ascii_lowercase();
    if NON_RELAUNCH_DISCORD_FLAGS
        .iter()
        .any(|&flag| cmd_lower.contains(flag))
    {
        return ProcessLaunchDecision::PassThrough;
    }

    let forwarded_args = extract_trailing_args(cmd);
    let mut bounced_cmd = format!("\"{}\" launch", launcher.display());
    if lower_exe.contains("\\phoenix-") {
        bounced_cmd.push_str(&format!(" --exe \"{target_exe}\""));
    }
    if !forwarded_args.is_empty() {
        bounced_cmd.push_str(&format!(" -- {forwarded_args}"));
    }
    ProcessLaunchDecision::BounceThroughLauncher {
        launcher_exe: launcher.to_path_buf(),
        command_line: bounced_cmd,
    }
}

pub fn restart_through_launcher(env_entries: &[String], launcher: &Path) -> Option<Vec<String>> {
    let value_of = |name: &str| {
        env_entries.iter().find_map(|entry| {
            let (key, value) = entry.split_once('=')?;
            key.eq_ignore_ascii_case(name).then_some(value)
        })
    };
    let target = value_of(RESTART_EXE_VAR)?.to_ascii_lowercase();
    if !target.ends_with("\\discord.exe") {
        return None;
    }
    let args = value_of(RESTART_ARGS_VAR).unwrap_or_default();
    let mut entries: Vec<String> = env_entries
        .iter()
        .filter(|entry| {
            let key = entry.split_once('=').map(|(key, _)| key).unwrap_or_default();
            !key.eq_ignore_ascii_case(RESTART_EXE_VAR) && !key.eq_ignore_ascii_case(RESTART_ARGS_VAR)
        })
        .cloned()
        .collect();
    entries.push(format!("{RESTART_ARGS_VAR}={}", format!("launch -- {args}").trim_end()));
    entries.push(format!("{RESTART_EXE_VAR}={}", launcher.display()));
    entries.sort_by_key(|entry| entry.to_ascii_uppercase());
    Some(entries)
}

fn extract_target_executable(app: &str, cmd: &str) -> String {
    if !app.is_empty() {
        return app.trim_matches('"').replace('/', "\\");
    }
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].replace('/', "\\");
        }
    }
    cmd.split_whitespace()
        .next()
        .unwrap_or("")
        .replace('/', "\\")
}

fn extract_trailing_args(cmd: &str) -> String {
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[end + 1..].trim().to_owned();
        }
    }
    match cmd.split_once(char::is_whitespace) {
        Some((_, tail)) => tail.trim().to_owned(),
        None => String::new(),
    }
}

type CreateProcessWFn = unsafe extern "system" fn(
    application_name: PCWSTR,
    command_line: PWSTR,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: BOOL,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: PCWSTR,
    startup_info: *const c_void,
    process_information: *mut c_void,
) -> BOOL;

static ORIG_CREATE_PROCESS_W: AtomicUsize = AtomicUsize::new(0);
static LAUNCHER_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static BLOCK_CRASH_HANDLERS_FLAG: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

unsafe extern "system" fn hook_create_process_w(
    application_name: PCWSTR,
    command_line: PWSTR,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: BOOL,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: PCWSTR,
    startup_info: *const c_void,
    process_information: *mut c_void,
) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_create_process_w",
        {
            let orig_addr = ORIG_CREATE_PROCESS_W.load(Ordering::Acquire);
            if orig_addr == 0 {
                return FALSE;
            }
            let orig: CreateProcessWFn = unsafe { std::mem::transmute(orig_addr) };

            let app_str = unsafe { read_wide_opt(application_name.0) };
            let cmd_str = unsafe { read_wide_opt(command_line.0 as *const u16) };
            let env_entries = unsafe {
                parse_windows_env_block(
                    environment,
                    (creation_flags & CREATE_UNICODE_ENVIRONMENT_FLAG) != 0,
                )
            };
            let launcher = LAUNCHER_PATH.lock().clone();
            let block_crash = BLOCK_CRASH_HANDLERS_FLAG.load(Ordering::Acquire);

            let restart_env = launcher
                .as_deref()
                .and_then(|launcher| restart_through_launcher(&env_entries, launcher));
            if let Some(entries) = restart_env {
                tracing::info!("Discord is restarting through Sunrise");
                let mut block: Vec<u16> = Vec::new();
                for entry in &entries {
                    block.extend(entry.encode_utf16());
                    block.push(0);
                }
                block.push(0);
                return unsafe {
                    orig(
                        application_name,
                        command_line,
                        process_attributes,
                        thread_attributes,
                        inherit_handles,
                        creation_flags | CREATE_UNICODE_ENVIRONMENT_FLAG,
                        block.as_ptr().cast(),
                        current_directory,
                        startup_info,
                        process_information,
                    )
                };
            }

            let mut decision = classify_process_launch_with_env(
                app_str.as_deref(),
                cmd_str.as_deref(),
                &env_entries,
                launcher.as_deref(),
                block_crash,
            );
            if matches!(decision, ProcessLaunchDecision::BounceThroughLauncher { .. })
                && (creation_flags & CREATE_NO_WINDOW_FLAG) != 0
            {
                decision = if block_crash {
                    ProcessLaunchDecision::BlockCrashReporter {
                        target: app_str
                            .clone()
                            .or_else(|| cmd_str.clone())
                            .unwrap_or_else(|| "discord_no_window_child".to_owned()),
                    }
                } else {
                    ProcessLaunchDecision::PassThrough
                };
            }

            let crash_keys: Vec<String> = env_entries
                .iter()
                .filter_map(|e| e.split_once('=').map(|(k, _)| k))
                .filter(|k| {
                    let kl = k.to_ascii_lowercase();
                    kl.contains("crash") || kl.contains("sentry") || kl.contains("errmon")
                })
                .map(str::to_owned)
                .collect();
            tracing::info!(
                app = ?app_str,
                cmd = ?cmd_str,
                creation_flags,
                env_null = environment.is_null(),
                env_count = env_entries.len(),
                crash_keys = ?crash_keys,
                decision = ?decision,
                "CreateProcessW intercepted"
            );

            match decision {
                ProcessLaunchDecision::PassThrough => unsafe {
                    orig(
                        application_name,
                        command_line,
                        process_attributes,
                        thread_attributes,
                        inherit_handles,
                        creation_flags,
                        environment,
                        current_directory,
                        startup_info,
                        process_information,
                    )
                },
                ProcessLaunchDecision::BlockCrashReporter { target } => {
                    record_telemetry_block("CreateProcessW", &target);
                    unsafe { SetLastError(ERROR_ACCESS_DENIED) };
                    FALSE
                }
                ProcessLaunchDecision::BounceThroughLauncher {
                    launcher_exe,
                    command_line: bounced_cmd,
                } => {
                    let mut app_w: Vec<u16> = launcher_exe
                        .as_os_str()
                        .to_string_lossy()
                        .encode_utf16()
                        .collect();
                    app_w.push(0);
                    let mut cmd_w: Vec<u16> = bounced_cmd.encode_utf16().collect();
                    cmd_w.push(0);
                    unsafe {
                        orig(
                            PCWSTR(app_w.as_ptr()),
                            PWSTR(cmd_w.as_mut_ptr()),
                            process_attributes,
                            thread_attributes,
                            inherit_handles,
                            creation_flags,
                            environment,
                            current_directory,
                            startup_info,
                            process_information,
                        )
                    }
                }
            }
        },
        fallback => {
            let orig_addr = ORIG_CREATE_PROCESS_W.load(Ordering::Acquire);
            if orig_addr == 0 {
                return FALSE;
            }
            let orig: CreateProcessWFn = unsafe { std::mem::transmute(orig_addr) };
            unsafe {
                orig(
                    application_name,
                    command_line,
                    process_attributes,
                    thread_attributes,
                    inherit_handles,
                    creation_flags,
                    environment,
                    current_directory,
                    startup_info,
                    process_information,
                )
            }
        }
    )
}

pub struct ProcessLaunchHook {
    hooks: IatHookTable,
}

impl ProcessLaunchHook {
    pub unsafe fn install(
        module_base: usize,
        launcher_exe: Option<PathBuf>,
        block_crash_reporters: bool,
    ) -> Result<Self, HooksError> {
        *LAUNCHER_PATH.lock() = launcher_exe;
        BLOCK_CRASH_HANDLERS_FLAG.store(block_crash_reporters, Ordering::Release);

        let mut hooks = IatHookTable::new();
        let dlls = [
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-processthreads-l1-1-0.dll",
        ];
        for slot in unsafe { find_iat_slots_any_dll(module_base, &dlls, "CreateProcessW") } {
            let h = unsafe {
                IatHook::install_slot_with_publisher(
                    slot,
                    hook_create_process_w as *const () as usize,
                    |orig| ORIG_CREATE_PROCESS_W.store(orig, Ordering::Release),
                )?
            };
            unsafe { hooks.push_hook(h) };
        }
        Ok(Self { hooks })
    }

    pub fn installed_count(&self) -> usize {
        self.hooks.len()
    }
}

impl Drop for ProcessLaunchHook {
    fn drop(&mut self) {
        self.hooks.rollback();
        ORIG_CREATE_PROCESS_W.store(0, Ordering::Release);
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ActionDescriptor {
    pub name_ptr: *const u8,
    pub name_len: usize,
    pub builder_ptr: usize,
    pub type_id_or_vtable: usize,
    pub aliases_ptr: *const u8,
    pub aliases_len: usize,
}

const _: () = assert!(std::mem::size_of::<ActionDescriptor>() == 48);

pub type ActionCtorFn = unsafe extern "C" fn() -> ActionDescriptor;

#[repr(C)]
pub struct ActionListNode {
    pub ctor_slot: *const ActionCtorFn,
    pub reserved: usize,
    pub next: AtomicPtr<ActionListNode>,
}

const _: () = assert!(std::mem::offset_of!(ActionListNode, ctor_slot) == 0);
const _: () = assert!(std::mem::offset_of!(ActionListNode, next) == 16);

impl ActionListNode {
    pub const fn new(ctor_slot: *const ActionCtorFn) -> Self {
        Self {
            ctor_slot,
            reserved: 0,
            next: AtomicPtr::new(std::ptr::null_mut()),
        }
    }
}

pub unsafe fn prepend_action_node(
    head_slot: *mut *mut ActionListNode,
    node: *mut ActionListNode,
) -> Result<(), HooksError> {
    if head_slot.is_null() || node.is_null() {
        return Err(HooksError::Gateway(
            "action list head or node is null".to_owned(),
        ));
    }
    let head_atomic = unsafe { &*(head_slot as *const AtomicPtr<ActionListNode>) };
    loop {
        let current = head_atomic.load(Ordering::Acquire);
        unsafe {
            (*node).next.store(current, Ordering::Release);
        }
        if head_atomic
            .compare_exchange_weak(current, node, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(());
        }
    }
}

pub unsafe fn walk_action_list(head_slot: *const *mut ActionListNode) -> Vec<ActionDescriptor> {
    let mut out = Vec::new();
    if head_slot.is_null() {
        return out;
    }
    let mut cur = unsafe { (&*(head_slot as *const AtomicPtr<ActionListNode>)).load(Ordering::Acquire) };
    let mut guard = 0usize;
    while !cur.is_null() && guard < 16_384 {
        let ctor_slot = unsafe { (*cur).ctor_slot };
        if !ctor_slot.is_null() {
            let ctor = unsafe { *ctor_slot };
            let desc = unsafe { ctor() };
            out.push(desc);
        }
        cur = unsafe { (*cur).next.load(Ordering::Acquire) };
        guard += 1;
    }
    out
}

pub struct ActionListRegistrar {
    head_slot: *mut *mut ActionListNode,
    pinned_nodes: Mutex<Vec<(*mut ActionListNode, *mut ActionCtorFn)>>,
}

unsafe impl Send for ActionListRegistrar {}
unsafe impl Sync for ActionListRegistrar {}

impl ActionListRegistrar {
    pub unsafe fn from_resolved(module_base: usize, action_list_head_rva: u64) -> Result<Self, HooksError> {
        if module_base == 0 || action_list_head_rva == 0 {
            return Err(HooksError::Gateway(
                "invalid action_list_head address".to_owned(),
            ));
        }
        let head_slot = module_base.wrapping_add(action_list_head_rva as usize) as *mut *mut ActionListNode;
        Ok(Self {
            head_slot,
            pinned_nodes: Mutex::new(Vec::new()),
        })
    }

    pub unsafe fn from_raw_head(head_slot: *mut *mut ActionListNode) -> Result<Self, HooksError> {
        if head_slot.is_null() {
            return Err(HooksError::Gateway("head_slot is null".to_owned()));
        }
        Ok(Self {
            head_slot,
            pinned_nodes: Mutex::new(Vec::new()),
        })
    }

    pub fn register_action(&self, ctor: ActionCtorFn) -> Result<(), HooksError> {
        let probe = unsafe { ctor() };
        if probe.name_ptr.is_null() || probe.name_len == 0 || probe.builder_ptr == 0 {
            return Err(HooksError::Gateway(
                "refusing to prepend action node without valid name and builder".to_owned(),
            ));
        }
        let ctor_box = Box::into_raw(Box::new(ctor));
        let node_box = Box::into_raw(Box::new(ActionListNode::new(ctor_box)));
        unsafe {
            prepend_action_node(self.head_slot, node_box)?;
        }
        self.pinned_nodes.lock().push((node_box, ctor_box));
        Ok(())
    }

    pub fn registered_count(&self) -> usize {
        self.pinned_nodes.lock().len()
    }
}

unsafe fn read_wide_opt(ptr: *const u16) -> Option<String> {
    unsafe { crate::win32_ffi::read_wide_opt(ptr, 2048) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_unicode_env_unaligned(entries: &[&str]) -> Vec<u8> {
        let mut bytes = vec![0xA5u8]; // odd-byte prefix
        for entry in entries {
            for unit in entry.encode_utf16() {
                bytes.extend_from_slice(&unit.to_ne_bytes());
            }
            bytes.extend_from_slice(&0u16.to_ne_bytes());
        }
        bytes.extend_from_slice(&0u16.to_ne_bytes());
        bytes
    }

    #[test]
    fn parse_windows_env_block_decodes_odd_byte_unaligned_unicode() {
        let raw = encode_unicode_env_unaligned(&["FOO=bar", "CRASH_REPORTER=1", "PATH=C:\\Windows"]);
        let unaligned_ptr = unsafe { raw.as_ptr().add(1) };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        let parsed = unsafe { parse_windows_env_block(unaligned_ptr.cast(), true) };
        assert_eq!(
            parsed,
            vec!["FOO=bar", "CRASH_REPORTER=1", "PATH=C:\\Windows"]
        );
    }

    #[test]
    fn parse_windows_env_block_stops_at_max_entry_len_when_unterminated() {
        // Unicode: MAX_ENV_ENTRY_LEN + 10 non-NUL units at odd-byte offset.
        let mut raw = vec![0x5Au8];
        for _ in 0..(MAX_ENV_ENTRY_LEN + 10) {
            raw.extend_from_slice(&(b'A' as u16).to_ne_bytes());
        }
        let unaligned_ptr = unsafe { raw.as_ptr().add(1) };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        let parsed_wide = unsafe { parse_windows_env_block(unaligned_ptr.cast(), true) };
        assert_eq!(parsed_wide.len(), 1);
        assert_eq!(parsed_wide[0].len(), MAX_ENV_ENTRY_LEN);

        // ANSI: MAX_ENV_ENTRY_LEN + 10 non-NUL bytes.
        let ansi = vec![b'B'; MAX_ENV_ENTRY_LEN + 10];
        let parsed_ansi = unsafe { parse_windows_env_block(ansi.as_ptr().cast(), false) };
        assert_eq!(parsed_ansi.len(), 1);
        assert_eq!(parsed_ansi[0].len(), MAX_ENV_ENTRY_LEN);
    }

    #[test]
    fn parse_windows_env_block_handles_exact_max_entry_len_with_nul() {
        let exact_entry = "X".repeat(MAX_ENV_ENTRY_LEN);
        let raw = encode_unicode_env_unaligned(&[&exact_entry, "NEXT=ok"]);
        let unaligned_ptr = unsafe { raw.as_ptr().add(1) };
        let parsed = unsafe { parse_windows_env_block(unaligned_ptr.cast(), true) };
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].len(), MAX_ENV_ENTRY_LEN);
        assert_eq!(parsed[1], "NEXT=ok");
    }

    #[test]
    fn parse_windows_env_block_never_reads_past_65536_unit_cap_on_unterminated_blocks() {
        // Build an exact 65,536-unit block:
        // Entry 1: 30,000 'A's + NUL (30,001)
        // Entry 2: 30,000 'B's + NUL (30,001 -> total 60,002)
        // Entry 3: 5,534 'C's with NO NUL (total 65,536)
        let mut wide = Vec::with_capacity(MAX_ENV_BLOCK_UNITS);
        wide.extend(std::iter::repeat_n(b'A' as u16, 30_000));
        wide.push(0);
        wide.extend(std::iter::repeat_n(b'B' as u16, 30_000));
        wide.push(0);
        wide.extend(std::iter::repeat_n(b'C' as u16, 5_534));
        assert_eq!(wide.len(), MAX_ENV_BLOCK_UNITS);

        // Copy to odd-byte unaligned buffer with exact size (1 prefix + 65,536 * 2 bytes).
        let mut wide_bytes = Vec::with_capacity(1 + MAX_ENV_BLOCK_UNITS * 2);
        wide_bytes.push(0xEE);
        for u in &wide {
            wide_bytes.extend_from_slice(&u.to_ne_bytes());
        }
        let unaligned_ptr = unsafe { wide_bytes.as_ptr().add(1) };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        let parsed_wide = unsafe { parse_windows_env_block(unaligned_ptr.cast(), true) };
        assert_eq!(parsed_wide.len(), 3);
        assert_eq!(parsed_wide[0].len(), 30_000);
        assert_eq!(parsed_wide[1].len(), 30_000);
        assert_eq!(parsed_wide[2].len(), 5_534);

        // Exact 65,536-byte unterminated ANSI block.
        let mut ansi = Vec::with_capacity(MAX_ENV_BLOCK_UNITS);
        ansi.extend(std::iter::repeat_n(b'A', 30_000));
        ansi.push(0);
        ansi.extend(std::iter::repeat_n(b'B', 30_000));
        ansi.push(0);
        ansi.extend(std::iter::repeat_n(b'C', 5_534));
        assert_eq!(ansi.len(), MAX_ENV_BLOCK_UNITS);

        let parsed_ansi = unsafe { parse_windows_env_block(ansi.as_ptr().cast(), false) };
        assert_eq!(parsed_ansi.len(), 3);
        assert_eq!(parsed_ansi[0].len(), 30_000);
        assert_eq!(parsed_ansi[1].len(), 30_000);
        assert_eq!(parsed_ansi[2].len(), 5_534);
    }

    #[test]
    fn read_wide_opt_reads_odd_byte_unaligned_pointer() {
        let mut raw = vec![0x99u8];
        for u in "Discord.exe\0".encode_utf16() {
            raw.extend_from_slice(&u.to_ne_bytes());
        }
        let unaligned_ptr = unsafe { raw.as_ptr().add(1) as *const u16 };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        assert_eq!(
            unsafe { read_wide_opt(unaligned_ptr) }.as_deref(),
            Some("Discord.exe")
        );
        assert_eq!(unsafe { read_wide_opt(std::ptr::null()) }, None);
    }
}
