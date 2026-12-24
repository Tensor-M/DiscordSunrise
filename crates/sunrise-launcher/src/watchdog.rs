use memmap2::{MmapMut, MmapOptions};
use serde::{Deserialize, Serialize};
use std::cell::UnsafeCell;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sunrise_abi::{
    AtomicBootState, BOOT_STATE_SIZE, BootPhase, BootStage, BootState, EARLY_CRASH_WINDOW_MS,
    FAILURE_THRESHOLD_VANILLA,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};

use crate::error::LauncherError;
use crate::injector::{SpawnRequest, spawn_process_with_pre_resume};
use crate::privacy::apply_privacy_env_defaults;

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn is_shift_key_down() -> bool {
    unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineStore {
    pub quarantined_hooks: Vec<String>,
    pub consecutive_failures: u32,
    pub last_stage: BootStage,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub made_for: String,
}

impl Default for QuarantineStore {
    fn default() -> Self {
        Self {
            quarantined_hooks: Vec::new(),
            consecutive_failures: 0,
            last_stage: BootStage::NormalBoot,
            updated_at_ms: 0,
            made_for: String::new(),
        }
    }
}

pub fn changed_ms(path: &Path) -> u64 {
    path.metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|age| age.as_millis() as u64)
        .unwrap_or(0)
}

pub fn build_key(exe: &Path, dll: Option<&Path>) -> String {
    let stamp = |path: &Path| {
        let size = path.metadata().map(|meta| meta.len()).unwrap_or(0);
        format!("{size}-{}", changed_ms(path))
    };
    format!("{}/{}", stamp(exe), dll.map(stamp).unwrap_or_default())
}

impl QuarantineStore {
    pub fn load(path: &Path) -> Self {
        let Ok(mut file) = File::open(path) else {
            return Self::default();
        };
        let mut raw = String::new();
        if file.read_to_string(&mut raw).is_err() {
            return Self::default();
        }
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), LauncherError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(self)?;
        {
            let mut file = File::create(&tmp)?;
            file.write_all(&payload)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn record_quarantine(&mut self, hook_name: &str) {
        if !hook_name.is_empty() && !self.quarantined_hooks.iter().any(|h| h == hook_name) {
            self.quarantined_hooks.push(hook_name.to_owned());
        }
    }

    pub fn reset_failures(&mut self) {
        self.consecutive_failures = 0;
        self.last_stage = BootStage::NormalBoot;
        self.updated_at_ms = now_unix_ms();
    }
}

pub struct BootStateFile {
    base: *mut u8,
    _mmap: UnsafeCell<MmapMut>,
}

unsafe impl Send for BootStateFile {}
unsafe impl Sync for BootStateFile {}

impl BootStateFile {
    pub fn open_or_create(
        path: &Path,
        process_id: u32,
        stage: BootStage,
        consecutive_failures: u32,
        quarantined: &[String],
    ) -> Result<Self, LauncherError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.set_len(BOOT_STATE_SIZE as u64)?;
        let mut mmap = unsafe { MmapOptions::new().len(BOOT_STATE_SIZE).map_mut(&file)? };
        let base = mmap.as_mut_ptr();

        let mut state = BootState::new(process_id, now_unix_ms());
        state.stage = stage as u32;
        state.consecutive_failures = consecutive_failures;
        for hook in quarantined {
            let _ = state.quarantine_hook_name(hook);
        }
        unsafe {
            AtomicBootState::from_ptr(base)
                .expect("boot-state mmap base must be non-null and 8-byte aligned")
                .write_snapshot(&state);
        }
        mmap.flush()?;
        Ok(Self {
            base,
            _mmap: UnsafeCell::new(mmap),
        })
    }

    fn view(&self) -> &AtomicBootState {
        unsafe {
            AtomicBootState::from_ptr(self.base)
                .expect("boot-state mmap base must be non-null and 8-byte aligned")
        }
    }

    pub fn raw_ptr(&self) -> *mut u8 {
        self.base
    }

    pub fn read(&self) -> Option<BootState> {
        self.view().read_snapshot()
    }

    pub fn write(&mut self, state: &BootState) -> Result<(), LauncherError> {
        self.view().write_snapshot(state);
        Ok(())
    }

    pub fn set_process_id(&self, pid: u32) -> Result<(), LauncherError> {
        self.view().set_process_id(pid);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchdogDecision {
    CleanExit,
    Healthy,
    Retry {
        next_stage: BootStage,
        failures: u32,
        quarantined_hook: Option<String>,
        reason: String,
    },
    VanillaFallback {
        failures: u32,
        quarantined_hook: Option<String>,
        reason: String,
    },
}

pub fn evaluate_boot_outcome(
    current_stage: BootStage,
    prior_failures: u32,
    exit_code: Option<u32>,
    elapsed_ms: u64,
    state: Option<&BootState>,
    early_window_ms: u64,
) -> WatchdogDecision {
    let phase = state.map(BootState::boot_phase).unwrap_or(BootPhase::Init);
    let first_frame = state.map(|s| s.first_frame_seen != 0).unwrap_or(false);
    let fault_hook = state
        .map(BootState::fault_hook_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if exit_code == Some(0) && phase != BootPhase::Crashed {
        return WatchdogDecision::CleanExit;
    }

    if exit_code.is_none() && (first_frame || phase == BootPhase::Healthy) && elapsed_ms >= early_window_ms {
        return WatchdogDecision::Healthy;
    }

    let crashed = phase == BootPhase::Crashed
        || exit_code.map(|c| c != 0).unwrap_or(false);

    if !crashed {
        return WatchdogDecision::Healthy;
    }

    if (first_frame || phase == BootPhase::Healthy) && elapsed_ms >= early_window_ms {
        return WatchdogDecision::Healthy;
    }

    let failures = prior_failures.saturating_add(1);
    let next_stage = current_stage.next_on_failure(failures);
    let reason = match (phase, exit_code) {
        (BootPhase::Crashed, Some(c)) => format!("fault recorded in boot-state (exit {c})"),
        (BootPhase::Crashed, None) => "fault recorded in boot-state".to_owned(),
        (_, Some(c)) => format!("early exit code {c} after {elapsed_ms}ms"),
        (_, None) => format!("unstable boot after {elapsed_ms}ms"),
    };

    if failures >= FAILURE_THRESHOLD_VANILLA || next_stage == BootStage::VanillaFallback {
        WatchdogDecision::VanillaFallback {
            failures,
            quarantined_hook: fault_hook,
            reason,
        }
    } else {
        WatchdogDecision::Retry {
            next_stage,
            failures,
            quarantined_hook: fault_hook,
            reason,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WatchdogConfig {
    pub early_window_ms: u64,
    pub poll_interval_ms: u64,
    pub force_safe_mode: bool,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            early_window_ms: EARLY_CRASH_WINDOW_MS,
            poll_interval_ms: 100,
            force_safe_mode: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOutcome {
    pub final_stage: BootStage,
    pub pid: u32,
    pub attempts: u32,
    pub injected: bool,
    pub quarantined_hooks: Vec<String>,
}

pub fn find_late_crash(boot_state_path: &Path) -> Option<String> {
    let state = BootState::from_bytes(&std::fs::read(boot_state_path).ok()?)?;
    let hook = state.fault_hook_str();
    if state.boot_phase() != BootPhase::Crashed || hook.is_empty() {
        return None;
    }
    Some(hook.to_owned())
}

pub fn run_watched_launch(
    base_req: &SpawnRequest,
    boot_state_path: &Path,
    quarantine_path: &Path,
    config: &WatchdogConfig,
) -> Result<LaunchOutcome, LauncherError> {
    let mut store = QuarantineStore::load(quarantine_path);
    let made_for = build_key(&base_req.exe_path, base_req.dll_path.as_deref());
    if store.made_for != made_for {
        store = QuarantineStore {
            made_for,
            ..Default::default()
        };
    } else if let Some(hook) = find_late_crash(boot_state_path) {
        tracing::warn!(%hook, "turning off a feature that crashed last time");
        store.record_quarantine(&hook);
        let _ = store.save_atomic(quarantine_path);
    }
    let mut stage = if config.force_safe_mode || is_shift_key_down() {
        BootStage::VanillaFallback
    } else {
        store.last_stage
    };
    let mut attempts = 0u32;

    loop {
        attempts += 1;
        let use_injection = stage != BootStage::VanillaFallback && base_req.dll_path.is_some();

        let boot_file = BootStateFile::open_or_create(
            boot_state_path,
            0,
            stage,
            store.consecutive_failures,
            &store.quarantined_hooks,
        )?;

        let mut req = base_req.clone();
        apply_privacy_env_defaults(&mut req.env_overrides);
        req.env_overrides.insert(
            "SUNRISE_BOOT_STATE_PATH".to_owned(),
            boot_state_path.to_string_lossy().into_owned(),
        );
        req.env_overrides
            .insert("SUNRISE_BOOT_STAGE".to_owned(), (stage as u32).to_string());
        if !use_injection {
            req.dll_path = None;
        }

        let spawned = spawn_process_with_pre_resume(&req, |pid| boot_file.set_process_id(pid))?;

        if !use_injection {
            return Ok(LaunchOutcome {
                final_stage: stage,
                pid: spawned.pid,
                attempts,
                injected: false,
                quarantined_hooks: store.quarantined_hooks,
            });
        }

        let started = Instant::now();
        let poll = Duration::from_millis(config.poll_interval_ms.max(10));
        let decision = loop {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let exit_code = spawned.try_exit_code();
            let snapshot = boot_file.read();
            let phase = snapshot.as_ref().map(BootState::boot_phase);

            if exit_code.is_some()
                || phase == Some(BootPhase::Crashed)
                || elapsed_ms >= config.early_window_ms
            {
                break evaluate_boot_outcome(
                    stage,
                    store.consecutive_failures,
                    exit_code,
                    elapsed_ms,
                    snapshot.as_ref(),
                    config.early_window_ms,
                );
            }
            std::thread::sleep(poll);
        };

        match decision {
            WatchdogDecision::Healthy | WatchdogDecision::CleanExit => {
                store.reset_failures();
                let _ = store.save_atomic(quarantine_path);
                return Ok(LaunchOutcome {
                    final_stage: stage,
                    pid: spawned.pid,
                    attempts,
                    injected: true,
                    quarantined_hooks: store.quarantined_hooks,
                });
            }
            WatchdogDecision::Retry {
                next_stage,
                failures,
                quarantined_hook,
                reason,
            } => {
                tracing::warn!(%reason, failures, ?next_stage, "retrying with degraded boot stage");
                let _ = spawned.terminate_and_wait(1, 3_000);
                store.consecutive_failures = failures;
                store.last_stage = next_stage;
                store.updated_at_ms = now_unix_ms();
                if let Some(hook) = quarantined_hook {
                    store.record_quarantine(&hook);
                }
                let _ = store.save_atomic(quarantine_path);
                stage = next_stage;
            }
            WatchdogDecision::VanillaFallback {
                failures,
                quarantined_hook,
                reason,
            } => {
                tracing::error!(%reason, failures, "switching to vanilla fallback");
                let _ = spawned.terminate_and_wait(1, 3_000);
                store.consecutive_failures = failures;
                store.last_stage = BootStage::VanillaFallback;
                store.updated_at_ms = now_unix_ms();
                if let Some(hook) = quarantined_hook {
                    store.record_quarantine(&hook);
                }
                let _ = store.save_atomic(quarantine_path);
                stage = BootStage::VanillaFallback;
            }
        }
    }
}
