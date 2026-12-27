use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::Mutex;
use windows::Win32::Foundation::S_OK;
use windows::core::{HRESULT, PCWSTR};

use crate::analytics::AnalyticsBlock;
use crate::detour::InlineDetour;
use crate::error::HooksError;
use crate::iat::{IatHook, IatHookTable, find_iat_slots_any_dll};
use crate::solver::TelemetryChokePoints;

pub const ENV_DISABLE_TELEMETRY: &str = "SUNRISE_DISABLE_TELEMETRY";
pub const ENV_DISABLE_CRASH_REPORTS: &str = "SUNRISE_DISABLE_CRASH_REPORTS";

const BLOCKED_CRASH_EXECUTABLES: &[&str] = &[
    "discord helper (crash handler).exe",
    "crashpad_handler.exe",
    "discord_wer.dll",
    "werfault.exe",
    "wermgr.exe",
];

const BLOCKED_TELEMETRY_HOSTS: &[&str] = &[
    "sentry.io",
    "ingest.sentry.io",
    "ingest.us.sentry.io",
    "o64374.ingest.sentry.io",
    "o64374.ingest.us.sentry.io",
    "sentry.discordapp.com",
    "sentry.discord.com",
    "telemetry.discord.com",
    "metrics.discord.com",
    "crash-reports.discord.com",
    "error-reporting.discord.com",
    "datadog.discord.tools",
    "api.lab.amplitude.com",
];

const BLOCKED_TELEMETRY_EXACT_OR_PREFIX_PATHS: &[&str] = &[
    "/science",
    "/beaker",
    "/track",
    "/metrics",
    "/error-reporting",
    "/sentry/events",
    "/crash-report",
    "/crash-reports",
    "/minidump",
    "/envelope",
];

const MAX_TELEMETRY_LOG: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryBlockRecord {
    pub source: String,
    pub target: String,
}

static TELEMETRY_GUARD_ENABLED: AtomicBool = AtomicBool::new(true);
static TELEMETRY_BLOCKED_COUNT: AtomicU64 = AtomicU64::new(0);
static ANALYTICS_BLOCKED_COUNT: AtomicU64 = AtomicU64::new(0);
static TELEMETRY_BLOCK_LOG: Mutex<Vec<TelemetryBlockRecord>> = Mutex::new(Vec::new());

pub fn should_enable_telemetry_guard_from_env() -> bool {
    let crash_off = std::env::var(ENV_DISABLE_CRASH_REPORTS)
        .map(|v| v == "0")
        .unwrap_or(false);
    let tel_off = std::env::var(ENV_DISABLE_TELEMETRY)
        .map(|v| v == "0")
        .unwrap_or(false);
    !(crash_off && tel_off)
}

pub fn is_telemetry_guard_enabled() -> bool {
    TELEMETRY_GUARD_ENABLED.load(Ordering::Acquire)
}

pub fn set_telemetry_guard_enabled(enabled: bool) {
    TELEMETRY_GUARD_ENABLED.store(enabled, Ordering::Release);
}

pub fn blocked_telemetry_count() -> u64 {
    TELEMETRY_BLOCKED_COUNT.load(Ordering::Acquire)
}

pub fn blocked_analytics_count() -> u64 {
    ANALYTICS_BLOCKED_COUNT.load(Ordering::Acquire)
}

pub fn blocked_telemetry_records() -> Vec<TelemetryBlockRecord> {
    TELEMETRY_BLOCK_LOG.lock().clone()
}

pub fn clear_telemetry_block_records() {
    TELEMETRY_BLOCK_LOG.lock().clear();
    TELEMETRY_BLOCKED_COUNT.store(0, Ordering::Release);
    ANALYTICS_BLOCKED_COUNT.store(0, Ordering::Release);
}

pub fn record_telemetry_block(source: &str, target: &str) {
    TELEMETRY_BLOCKED_COUNT.fetch_add(1, Ordering::Relaxed);
    let mut log = TELEMETRY_BLOCK_LOG.lock();
    if log.len() >= MAX_TELEMETRY_LOG {
        log.remove(0);
    }
    log.push(TelemetryBlockRecord {
        source: source.to_owned(),
        target: target.into(),
    });
}

pub(crate) fn record_analytics_block(request: &str) {
    ANALYTICS_BLOCKED_COUNT.fetch_add(1, Ordering::Relaxed);
    record_telemetry_block("analytics", request);
}

pub fn is_crash_reporter_spawn(application_name: &str, command_line: &str) -> bool {
    if !is_telemetry_guard_enabled() {
        return false;
    }
    let app_l = application_name.replace('/', "\\").to_ascii_lowercase();
    let cmd_l = command_line.replace('/', "\\").to_ascii_lowercase();
    for needle in BLOCKED_CRASH_EXECUTABLES {
        if app_l.contains(needle) || cmd_l.contains(needle) {
            return true;
        }
    }
    if cmd_l.contains("--crash-handler")
        || cmd_l.contains("--crashpad")
        || cmd_l.contains("--crash-reporter")
        || cmd_l.contains("crash-reporter")
        || cmd_l.contains("crash_reporter")
        || cmd_l.contains("minidump")
    {
        return true;
    }
    false
}

pub fn is_blocked_telemetry_url(url_or_host_or_path: &str) -> bool {
    is_blocked_telemetry_request("POST", url_or_host_or_path, &[])
}

pub fn is_blocked_telemetry_request(
    method: &str,
    url_or_host_or_path: &str,
    headers: &[(String, String)],
) -> bool {
    if !is_telemetry_guard_enabled() {
        return false;
    }
    for (k, v) in headers {
        let kl = k.to_ascii_lowercase();
        if kl == "sentry-auth" || kl == "x-sentry-auth" {
            return true;
        }
        if kl == "content-type" && v.to_ascii_lowercase().contains("application/x-sentry-envelope")
        {
            return true;
        }
    }

    let lower = url_or_host_or_path.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }

    let without_scheme = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .or_else(|| lower.strip_prefix("wss://"))
        .or_else(|| lower.strip_prefix("ws://"))
        .unwrap_or(&lower);

    let (host_part, path_part) = if without_scheme.starts_with('/') {
        ("", without_scheme)
    } else if let Some(slash) = without_scheme.find('/') {
        (&without_scheme[..slash], &without_scheme[slash..])
    } else {
        (without_scheme, "")
    };

    let host = host_part.split('@').last().unwrap_or("").split(':').next().unwrap_or("");
    if !host.is_empty()
        && BLOCKED_TELEMETRY_HOSTS
            .iter()
            .any(|&h| host == h || host.ends_with(&format!(".{h}")))
    {
        return true;
    }

    let path_clean = path_part.split('?').next().unwrap_or(path_part);
    if path_clean.is_empty() {
        return false;
    }
    if path_clean.contains("/client-integrity") {
        return false;
    }

    let stripped_api = strip_api_version_prefix(path_clean);
    for &blocked in BLOCKED_TELEMETRY_EXACT_OR_PREFIX_PATHS {
        if stripped_api == blocked || stripped_api.starts_with(&format!("{blocked}/")) {
            return true;
        }
    }

    let segs: Vec<&str> = path_clean.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 3 && segs[0] == "api" && matches!(segs[2], "minidump" | "envelope") {
        return true;
    }
    if segs.len() >= 3 {
        let m = method.to_ascii_uppercase();
        if m == "POST" || m == "PUT" {
            let api_segs: Vec<&str> = stripped_api.split('/').filter(|s| !s.is_empty()).collect();
            if api_segs.len() >= 3 && api_segs[0] == "guilds" && api_segs[2] == "analytics" {
                return true;
            }
        }
    }
    false
}

fn strip_api_version_prefix(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix("/api/v") {
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            let tail = &rest[digits..];
            if tail.starts_with('/') {
                return tail;
            }
        }
    }
    path
}

unsafe extern "system" fn always_on_wer_block(
    out_of_process_callback_dll: PCWSTR,
    _context: *const c_void,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "always_on_wer_block",
        {
            let target = unsafe { read_wide(out_of_process_callback_dll) };
            record_telemetry_block("WerRegisterRuntimeExceptionModule", &target);
            S_OK
        },
        fallback => S_OK
    )
}

pub unsafe extern "C" fn suppress_sentry_hook_minidump_stub(
    _a1: usize,
    _a2: usize,
    _a3: usize,
    _a4: usize,
) -> u8 {
    sunrise_abi::ffi_guard!(
        "suppress_sentry_hook_minidump_stub",
        {
            record_telemetry_block("sentry_hook_minidump", "consent_disabled");
            2
        },
        fallback => 2
    )
}

pub unsafe extern "C" fn suppress_live_minidump_stub(
    out_sret: *mut u8,
    _ptr: *const u8,
    _len: usize,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "suppress_live_minidump_stub",
        {
            record_telemetry_block("live_minidump_writer", "suppressed");
            if !out_sret.is_null() {
                unsafe {
                    crate::win32_ffi::write_u64_unaligned(out_sret, u64::MAX);
                }
            }
            out_sret
        },
        fallback => {
            if !out_sret.is_null() {
                unsafe {
                    crate::win32_ffi::write_u64_unaligned(out_sret, u64::MAX);
                }
            }
            out_sret
        }
    )
}

pub struct TelemetryGuard {
    hooks: IatHookTable,
    suppressed_detours: Vec<InlineDetour>,
    analytics: Option<AnalyticsBlock>,
}

impl TelemetryGuard {
    pub unsafe fn install(module_base: usize) -> Result<Self, HooksError> {
        unsafe { Self::install_with_typed_choke_points(module_base, &TelemetryChokePoints::default()) }
    }

    pub unsafe fn install_with_typed_choke_points(
        module_base: usize,
        chokes: &TelemetryChokePoints,
    ) -> Result<Self, HooksError> {
        set_telemetry_guard_enabled(should_enable_telemetry_guard_from_env());
        let mut hooks = IatHookTable::new();
        let mut suppressed_detours = Vec::new();
        if !is_telemetry_guard_enabled() {
            return Ok(Self {
                hooks,
                suppressed_detours,
                analytics: None,
            });
        }

        let wer_dlls = ["kernel32.dll", "kernelbase.dll", "wer.dll"];
        for slot in unsafe {
            find_iat_slots_any_dll(module_base, &wer_dlls, "WerRegisterRuntimeExceptionModule")
        } {
            let h = unsafe {
                IatHook::install_slot(slot, always_on_wer_block as *const () as usize)?
            };
            unsafe { hooks.push_hook(h) };
        }

        if let Some(rva) = chokes.sentry_hook_minidump {
            if rva != 0 {
                let va = module_base.wrapping_add(rva as usize);
                if let Ok(detour) = unsafe {
                    InlineDetour::new(
                        va,
                        suppress_sentry_hook_minidump_stub as *const () as usize,
                    )
                } {
                    if detour.install().is_ok() {
                        suppressed_detours.push(detour);
                    }
                }
            }
        }

        if let Some(rva) = chokes.live_minidump_writer {
            if rva != 0 {
                let va = module_base.wrapping_add(rva as usize);
                if let Ok(detour) = unsafe {
                    InlineDetour::new(va, suppress_live_minidump_stub as *const () as usize)
                } {
                    if detour.install().is_ok() {
                        suppressed_detours.push(detour);
                    }
                }
            }
        }

        let analytics = unsafe {
            AnalyticsBlock::install(
                module_base,
                chokes.science,
                chokes.client_telemetry,
                chokes.metrics,
            )
        };

        Ok(Self {
            hooks,
            suppressed_detours,
            analytics: Some(analytics),
        })
    }

    pub fn installed_hook_count(&self) -> usize {
        self.hooks.len()
            + self.suppressed_detours.len()
            + self.analytics.as_ref().map_or(0, AnalyticsBlock::len)
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        for detour in self.suppressed_detours.drain(..) {
            let _ = detour.remove();
        }
        self.hooks.rollback();
    }
}

unsafe fn read_wide(ptr: PCWSTR) -> String {
    unsafe { crate::win32_ffi::read_wide_string(ptr, 512) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppress_live_minidump_stub_writes_unaligned_out_sret() {
        #[repr(align(16))]
        struct Aligned16([u8; 16]);

        let mut raw = Aligned16([0x11u8; 16]);
        let unaligned_sret = unsafe { raw.0.as_mut_ptr().add(1) };
        assert_eq!(unaligned_sret as usize % std::mem::align_of::<u64>(), 1);

        let ret = unsafe { suppress_live_minidump_stub(unaligned_sret, std::ptr::null(), 0) };
        assert_eq!(ret, unaligned_sret);
        assert_eq!(raw.0[0], 0x11);
        assert_eq!(&raw.0[1..9], &u64::MAX.to_ne_bytes());
        assert_eq!(raw.0[9], 0x11);

        // Null pointer is a safe no-op.
        let ret_null = unsafe { suppress_live_minidump_stub(std::ptr::null_mut(), std::ptr::null(), 0) };
        assert!(ret_null.is_null());
    }

    #[test]
    fn read_wide_handles_odd_byte_unaligned_pointer() {
        let mut raw = vec![0x66u8];
        for u in "discord_wer.dll\0".encode_utf16() {
            raw.extend_from_slice(&u.to_ne_bytes());
        }
        let unaligned_ptr = unsafe { raw.as_ptr().add(1).cast::<u16>() };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        assert_eq!(
            unsafe { read_wide(PCWSTR(unaligned_ptr)) },
            "discord_wer.dll"
        );
    }
}
