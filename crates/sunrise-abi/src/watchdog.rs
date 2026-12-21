use serde::{Deserialize, Serialize};
use std::mem::{align_of, offset_of, size_of};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const BOOT_STATE_MAGIC: u32 = 0x5352_4253;
pub const BOOT_STATE_VERSION: u32 = 1;
pub const BOOT_STATE_SIZE: usize = 512;
pub const MAX_QUARANTINED_HOOKS: usize = 8;
pub const HOOK_NAME_CAP: usize = 64;
pub const QUARANTINE_NAME_CAP: usize = 32;
pub const FAILURE_THRESHOLD_PARTIAL: u32 = 1;
pub const FAILURE_THRESHOLD_MINIMAL: u32 = 2;
pub const FAILURE_THRESHOLD_VANILLA: u32 = 4;
pub const EARLY_CRASH_WINDOW_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u32)]
pub enum BootStage {
    NormalBoot = 0,
    PartialSafeMode = 1,
    MinimalMode = 2,
    VanillaFallback = 3,
}

impl BootStage {
    pub fn from_u32(value: u32) -> Self {
        match value {
            0 => Self::NormalBoot,
            1 => Self::PartialSafeMode,
            2 => Self::MinimalMode,
            _ => Self::VanillaFallback,
        }
    }

    pub fn next_on_failure(self, consecutive_failures: u32) -> Self {
        if consecutive_failures >= FAILURE_THRESHOLD_VANILLA {
            Self::VanillaFallback
        } else if consecutive_failures >= FAILURE_THRESHOLD_MINIMAL {
            Self::MinimalMode
        } else if consecutive_failures >= FAILURE_THRESHOLD_PARTIAL {
            Self::PartialSafeMode
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u32)]
pub enum BootPhase {
    Init = 0,
    DllAttach = 1,
    EntryHook = 2,
    LocatorsLoaded = 3,
    HooksInstalling = 4,
    RuntimeBoot = 5,
    FirstFrame = 6,
    Healthy = 7,
    Crashed = 8,
    CleanExit = 9,
}

impl BootPhase {
    pub fn from_u32(value: u32) -> Self {
        match value {
            0 => Self::Init,
            1 => Self::DllAttach,
            2 => Self::EntryHook,
            3 => Self::LocatorsLoaded,
            4 => Self::HooksInstalling,
            5 => Self::RuntimeBoot,
            6 => Self::FirstFrame,
            7 => Self::Healthy,
            8 => Self::Crashed,
            9 => Self::CleanExit,
            _ => Self::Init,
        }
    }
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct BootState {
    pub magic: u32,
    pub version: u32,
    pub stage: u32,
    pub phase: u32,
    pub active_hook_id: u32,
    pub fault_hook_id: u32,
    pub fault_code: u32,
    pub consecutive_failures: u32,
    pub boot_timestamp_ms: u64,
    pub last_heartbeat_ms: u64,
    pub fault_rip: u64,
    pub fault_rva: u64,
    pub quarantined_mask: u64,
    pub first_frame_seen: u32,
    pub safe_mode_override: u32,
    pub process_id: u32,
    pub quarantine_count: u32,
    pub reserved: [u32; 10],
    pub active_hook_name: [u8; HOOK_NAME_CAP],
    pub fault_hook_name: [u8; HOOK_NAME_CAP],
    pub quarantined_hooks: [[u8; QUARANTINE_NAME_CAP]; MAX_QUARANTINED_HOOKS],
}

const _: () = assert!(size_of::<BootState>() == BOOT_STATE_SIZE);
const _: () = assert!(align_of::<BootState>() == 8);
const _: () = assert!(offset_of!(BootState, magic) == 0);
const _: () = assert!(offset_of!(BootState, stage) == 8);
const _: () = assert!(offset_of!(BootState, phase) == 12);
const _: () = assert!(offset_of!(BootState, active_hook_id) == 16);
const _: () = assert!(offset_of!(BootState, fault_hook_id) == 20);
const _: () = assert!(offset_of!(BootState, fault_code) == 24);
const _: () = assert!(offset_of!(BootState, consecutive_failures) == 28);
const _: () = assert!(offset_of!(BootState, boot_timestamp_ms) == 32);
const _: () = assert!(offset_of!(BootState, fault_rip) == 48);
const _: () = assert!(offset_of!(BootState, quarantined_mask) == 64);
const _: () = assert!(offset_of!(BootState, active_hook_name) == 128);
const _: () = assert!(offset_of!(BootState, fault_hook_name) == 192);
const _: () = assert!(offset_of!(BootState, quarantined_hooks) == 256);

impl Default for BootState {
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl BootState {
    pub const fn new(process_id: u32, boot_timestamp_ms: u64) -> Self {
        Self {
            magic: BOOT_STATE_MAGIC,
            version: BOOT_STATE_VERSION,
            stage: BootStage::NormalBoot as u32,
            phase: BootPhase::Init as u32,
            active_hook_id: 0,
            fault_hook_id: 0,
            fault_code: 0,
            consecutive_failures: 0,
            boot_timestamp_ms,
            last_heartbeat_ms: boot_timestamp_ms,
            fault_rip: 0,
            fault_rva: 0,
            quarantined_mask: 0,
            first_frame_seen: 0,
            safe_mode_override: 0,
            process_id,
            quarantine_count: 0,
            reserved: [0; 10],
            active_hook_name: [0; HOOK_NAME_CAP],
            fault_hook_name: [0; HOOK_NAME_CAP],
            quarantined_hooks: [[0; QUARANTINE_NAME_CAP]; MAX_QUARANTINED_HOOKS],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.magic == BOOT_STATE_MAGIC && self.version == BOOT_STATE_VERSION
    }

    pub fn boot_stage(&self) -> BootStage {
        BootStage::from_u32(self.stage)
    }

    pub fn boot_phase(&self) -> BootPhase {
        BootPhase::from_u32(self.phase)
    }

    pub fn set_active_hook(&mut self, hook_id: u32, name: &str) {
        self.active_hook_id = hook_id;
        copy_c_bytes(&mut self.active_hook_name, name.as_bytes());
    }

    pub fn record_fault(&mut self, code: u32, rip: u64, rva: u64) {
        self.phase = BootPhase::Crashed as u32;
        self.fault_code = code;
        self.fault_rip = rip;
        self.fault_rva = rva;
        self.fault_hook_id = self.active_hook_id;
        self.fault_hook_name = self.active_hook_name;
    }

    pub fn quarantine_active_hook(&mut self) -> bool {
        if self.fault_hook_id < 64 && self.fault_hook_id > 0 {
            self.quarantined_mask |= 1u64 << (self.fault_hook_id - 1);
        }
        let buf = self.fault_hook_name;
        let name = read_c_str(&buf);
        if name.is_empty() {
            return false;
        }
        self.quarantine_hook_name(name)
    }

    pub fn quarantine_hook_name(&mut self, name: &str) -> bool {
        if self.is_hook_quarantined(name) {
            return true;
        }
        let idx = self.quarantine_count as usize;
        if idx >= MAX_QUARANTINED_HOOKS {
            return false;
        }
        copy_c_bytes(&mut self.quarantined_hooks[idx], name.as_bytes());
        self.quarantine_count += 1;
        true
    }

    pub fn is_hook_quarantined(&self, name: &str) -> bool {
        let count = (self.quarantine_count as usize).min(MAX_QUARANTINED_HOOKS);
        for slot in &self.quarantined_hooks[..count] {
            if read_c_str(slot) == name {
                return true;
            }
        }
        false
    }

    pub fn active_hook_str(&self) -> &str {
        read_c_str(&self.active_hook_name)
    }

    pub fn fault_hook_str(&self) -> &str {
        read_c_str(&self.fault_hook_name)
    }

    pub fn quarantined_list(&self) -> Vec<String> {
        let count = (self.quarantine_count as usize).min(MAX_QUARANTINED_HOOKS);
        self.quarantined_hooks[..count]
            .iter()
            .map(|slot| read_c_str(slot).to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub fn to_bytes(&self) -> [u8; BOOT_STATE_SIZE] {
        unsafe { std::mem::transmute_copy(self) }
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < BOOT_STATE_SIZE {
            return None;
        }
        let mut aligned = [0u64; BOOT_STATE_SIZE / 8];
        let raw_dst = unsafe {
            std::slice::from_raw_parts_mut(aligned.as_mut_ptr() as *mut u8, BOOT_STATE_SIZE)
        };
        raw_dst.copy_from_slice(&bytes[..BOOT_STATE_SIZE]);
        let state: Self = unsafe { std::mem::transmute_copy(&aligned) };
        if state.is_valid() { Some(state) } else { None }
    }

    pub unsafe fn record_fault_atomic(base: *mut u8, code: u32, rip: u64, rva: u64) {
        if base.is_null() {
            return;
        }
        let phase_ptr = unsafe { &*(base.add(offset_of!(BootState, phase)) as *const AtomicU32) };
        let active_ptr = unsafe { &*(base.add(offset_of!(BootState, active_hook_id)) as *const AtomicU32) };
        let fault_hook_ptr = unsafe { &*(base.add(offset_of!(BootState, fault_hook_id)) as *const AtomicU32) };
        let fault_code_ptr = unsafe { &*(base.add(offset_of!(BootState, fault_code)) as *const AtomicU32) };
        let fault_rip_ptr = unsafe { &*(base.add(offset_of!(BootState, fault_rip)) as *const AtomicU64) };
        let fault_rva_ptr = unsafe { &*(base.add(offset_of!(BootState, fault_rva)) as *const AtomicU64) };

        let hook_id = active_ptr.load(Ordering::Acquire);
        fault_hook_ptr.store(hook_id, Ordering::Release);
        fault_code_ptr.store(code, Ordering::Release);
        fault_rip_ptr.store(rip, Ordering::Release);
        fault_rva_ptr.store(rva, Ordering::Release);

        let src = unsafe { base.add(offset_of!(BootState, active_hook_name)) };
        let dst = unsafe { base.add(offset_of!(BootState, fault_hook_name)) };
        for i in 0..HOOK_NAME_CAP {
            let b = unsafe { std::ptr::read_volatile(src.add(i)) };
            unsafe { std::ptr::write_volatile(dst.add(i), b) };
        }
        phase_ptr.store(BootPhase::Crashed as u32, Ordering::SeqCst);
    }

    pub unsafe fn set_phase_atomic(base: *mut u8, phase: BootPhase) {
        if base.is_null() {
            return;
        }
        let phase_ptr = unsafe { &*(base.add(offset_of!(BootState, phase)) as *const AtomicU32) };
        phase_ptr.store(phase as u32, Ordering::SeqCst);
    }

    pub unsafe fn set_heartbeat_atomic(base: *mut u8, timestamp_ms: u64) {
        if base.is_null() {
            return;
        }
        let hb_ptr = unsafe { &*(base.add(offset_of!(BootState, last_heartbeat_ms)) as *const AtomicU64) };
        hb_ptr.store(timestamp_ms, Ordering::Release);
    }
}

fn copy_c_bytes(dst: &mut [u8], src: &[u8]) {
    dst.fill(0);
    let max_copy = dst.len().saturating_sub(1);
    let len = src.len().min(max_copy);
    dst[..len].copy_from_slice(&src[..len]);
}

fn read_c_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}
