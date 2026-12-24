use serde::{Deserialize, Serialize};
use std::cell::UnsafeCell;
use std::mem::{align_of, offset_of, size_of};
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering, fence};

pub const BOOT_STATE_MAGIC: u32 = 0x5352_4253;
pub const BOOT_STATE_VERSION: u32 = 1;
pub const BOOT_STATE_SIZE: usize = 512;
pub const MAX_QUARANTINED_HOOKS: usize = 8;
pub const HOOK_NAME_CAP: usize = 64;
pub const QUARANTINE_NAME_CAP: usize = 32;
pub const MAX_SEQLOCK_RETRIES: usize = 64;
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
    pub seq: u32,
    pub reserved: [u32; 9],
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
const _: () = assert!(offset_of!(BootState, process_id) == 80);
const _: () = assert!(offset_of!(BootState, seq) == 88);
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
            seq: 0,
            reserved: [0; 9],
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
        let active_ptr =
            unsafe { &*(base.add(offset_of!(BootState, active_hook_id)) as *const AtomicU32) };
        let fault_hook_ptr =
            unsafe { &*(base.add(offset_of!(BootState, fault_hook_id)) as *const AtomicU32) };
        let fault_code_ptr =
            unsafe { &*(base.add(offset_of!(BootState, fault_code)) as *const AtomicU32) };
        let fault_rip_ptr =
            unsafe { &*(base.add(offset_of!(BootState, fault_rip)) as *const AtomicU64) };
        let fault_rva_ptr =
            unsafe { &*(base.add(offset_of!(BootState, fault_rva)) as *const AtomicU64) };
        let seq_ptr = unsafe { &*(base.add(offset_of!(BootState, seq)) as *const AtomicU32) };

        let hook_id = active_ptr.load(Ordering::Acquire);
        fault_hook_ptr.store(hook_id, Ordering::Release);
        fault_code_ptr.store(code, Ordering::Release);
        fault_rip_ptr.store(rip, Ordering::Release);
        fault_rva_ptr.store(rva, Ordering::Release);

        let src =
            unsafe { &*(base.add(offset_of!(BootState, active_hook_name)) as *const [AtomicU8; HOOK_NAME_CAP]) };
        let dst =
            unsafe { &*(base.add(offset_of!(BootState, fault_hook_name)) as *const [AtomicU8; HOOK_NAME_CAP]) };
        for i in 0..HOOK_NAME_CAP {
            let b = src[i].load(Ordering::Relaxed);
            dst[i].store(b, Ordering::Relaxed);
        }
        phase_ptr.store(BootPhase::Crashed as u32, Ordering::SeqCst);

        // Wait-free seqlock publication: advance to the next even sequence number without
        // spinning or locking so concurrent readers retry and any stuck odd seq is cleared.
        let cur = seq_ptr.load(Ordering::Relaxed);
        let next_even = cur.wrapping_add(2) & !1;
        seq_ptr.store(next_even, Ordering::Release);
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
        let hb_ptr =
            unsafe { &*(base.add(offset_of!(BootState, last_heartbeat_ms)) as *const AtomicU64) };
        hb_ptr.store(timestamp_ms, Ordering::Release);
    }
}

/// `UnsafeCell`-backed atomic view over a 512-byte `BootState` shared memory region.
///
/// All reads and writes go through typed atomics (`AtomicU32`, `AtomicU64`, `AtomicU8`)
/// synchronized by the `BootState::seq` seqlock counter, avoiding `&[u8]` / `&mut [u8]`
/// borrows over live shared memory.
#[repr(C, align(8))]
pub struct AtomicBootState {
    cell: UnsafeCell<[u8; BOOT_STATE_SIZE]>,
}

const _: () = assert!(size_of::<AtomicBootState>() == BOOT_STATE_SIZE);
const _: () = assert!(align_of::<AtomicBootState>() == 8);

unsafe impl Send for AtomicBootState {}
unsafe impl Sync for AtomicBootState {}

impl AtomicBootState {
    pub fn new(initial: BootState) -> Self {
        Self {
            cell: UnsafeCell::new(initial.to_bytes()),
        }
    }

    /// Borrows a shared-memory mapping as `&AtomicBootState`.
    ///
    /// # Safety
    /// `ptr` must point to at least `BOOT_STATE_SIZE` readable and writable bytes that stay
    /// mapped for `'a` and are only accessed concurrently through atomic operations.
    pub unsafe fn from_ptr<'a>(ptr: *mut u8) -> Option<&'a Self> {
        if ptr.is_null() || (ptr as usize) % align_of::<Self>() != 0 {
            return None;
        }
        Some(unsafe { &*(ptr as *const Self) })
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.cell.get().cast::<u8>()
    }

    fn u32_at(&self, offset: usize) -> &AtomicU32 {
        unsafe { &*(self.as_ptr().add(offset) as *const AtomicU32) }
    }

    fn u64_at(&self, offset: usize) -> &AtomicU64 {
        unsafe { &*(self.as_ptr().add(offset) as *const AtomicU64) }
    }

    fn u8_array_at<const N: usize>(&self, offset: usize) -> &[AtomicU8; N] {
        unsafe { &*(self.as_ptr().add(offset) as *const [AtomicU8; N]) }
    }

    fn seq_atomic(&self) -> &AtomicU32 {
        self.u32_at(offset_of!(BootState, seq))
    }

    pub fn seq(&self) -> u32 {
        self.seq_atomic().load(Ordering::Acquire)
    }

    fn begin_seqlock_write(&self) -> u32 {
        let seq = self.seq_atomic();
        for _ in 0..MAX_SEQLOCK_RETRIES {
            let cur = seq.load(Ordering::Relaxed);
            if cur & 1 == 0 {
                let odd = cur.wrapping_add(1);
                if seq
                    .compare_exchange_weak(cur, odd, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    fence(Ordering::Release);
                    return odd;
                }
            }
            std::hint::spin_loop();
        }
        let prev = seq.fetch_add(2, Ordering::AcqRel);
        let odd = prev.wrapping_add(2) | 1;
        seq.store(odd, Ordering::Release);
        odd
    }

    fn end_seqlock_write(&self, odd: u32) {
        self.seq_atomic()
            .store(odd.wrapping_add(1), Ordering::Release);
    }

    fn read_fields_relaxed(&self, seq: u32) -> BootState {
        let mut reserved = [0u32; 9];
        let reserved_base = offset_of!(BootState, reserved);
        for (i, slot) in reserved.iter_mut().enumerate() {
            *slot = self.u32_at(reserved_base + i * 4).load(Ordering::Relaxed);
        }

        let mut active_hook_name = [0u8; HOOK_NAME_CAP];
        let active_src = self.u8_array_at::<HOOK_NAME_CAP>(offset_of!(BootState, active_hook_name));
        for (dst, src) in active_hook_name.iter_mut().zip(active_src.iter()) {
            *dst = src.load(Ordering::Relaxed);
        }

        let mut fault_hook_name = [0u8; HOOK_NAME_CAP];
        let fault_src = self.u8_array_at::<HOOK_NAME_CAP>(offset_of!(BootState, fault_hook_name));
        for (dst, src) in fault_hook_name.iter_mut().zip(fault_src.iter()) {
            *dst = src.load(Ordering::Relaxed);
        }

        let mut quarantined_hooks = [[0u8; QUARANTINE_NAME_CAP]; MAX_QUARANTINED_HOOKS];
        let q_base = offset_of!(BootState, quarantined_hooks);
        for (slot_idx, slot) in quarantined_hooks.iter_mut().enumerate() {
            let src =
                self.u8_array_at::<QUARANTINE_NAME_CAP>(q_base + slot_idx * QUARANTINE_NAME_CAP);
            for (dst, byte) in slot.iter_mut().zip(src.iter()) {
                *dst = byte.load(Ordering::Relaxed);
            }
        }

        BootState {
            magic: self.u32_at(offset_of!(BootState, magic)).load(Ordering::Relaxed),
            version: self.u32_at(offset_of!(BootState, version)).load(Ordering::Relaxed),
            stage: self.u32_at(offset_of!(BootState, stage)).load(Ordering::Relaxed),
            phase: self.u32_at(offset_of!(BootState, phase)).load(Ordering::Relaxed),
            active_hook_id: self
                .u32_at(offset_of!(BootState, active_hook_id))
                .load(Ordering::Relaxed),
            fault_hook_id: self
                .u32_at(offset_of!(BootState, fault_hook_id))
                .load(Ordering::Relaxed),
            fault_code: self
                .u32_at(offset_of!(BootState, fault_code))
                .load(Ordering::Relaxed),
            consecutive_failures: self
                .u32_at(offset_of!(BootState, consecutive_failures))
                .load(Ordering::Relaxed),
            boot_timestamp_ms: self
                .u64_at(offset_of!(BootState, boot_timestamp_ms))
                .load(Ordering::Relaxed),
            last_heartbeat_ms: self
                .u64_at(offset_of!(BootState, last_heartbeat_ms))
                .load(Ordering::Relaxed),
            fault_rip: self
                .u64_at(offset_of!(BootState, fault_rip))
                .load(Ordering::Relaxed),
            fault_rva: self
                .u64_at(offset_of!(BootState, fault_rva))
                .load(Ordering::Relaxed),
            quarantined_mask: self
                .u64_at(offset_of!(BootState, quarantined_mask))
                .load(Ordering::Relaxed),
            first_frame_seen: self
                .u32_at(offset_of!(BootState, first_frame_seen))
                .load(Ordering::Relaxed),
            safe_mode_override: self
                .u32_at(offset_of!(BootState, safe_mode_override))
                .load(Ordering::Relaxed),
            process_id: self
                .u32_at(offset_of!(BootState, process_id))
                .load(Ordering::Relaxed),
            quarantine_count: self
                .u32_at(offset_of!(BootState, quarantine_count))
                .load(Ordering::Relaxed),
            seq,
            reserved,
            active_hook_name,
            fault_hook_name,
            quarantined_hooks,
        }
    }

    fn write_fields_relaxed(&self, state: &BootState) {
        self.u32_at(offset_of!(BootState, magic))
            .store(state.magic, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, version))
            .store(state.version, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, stage))
            .store(state.stage, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, phase))
            .store(state.phase, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, active_hook_id))
            .store(state.active_hook_id, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, fault_hook_id))
            .store(state.fault_hook_id, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, fault_code))
            .store(state.fault_code, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, consecutive_failures))
            .store(state.consecutive_failures, Ordering::Relaxed);
        self.u64_at(offset_of!(BootState, boot_timestamp_ms))
            .store(state.boot_timestamp_ms, Ordering::Relaxed);
        self.u64_at(offset_of!(BootState, last_heartbeat_ms))
            .store(state.last_heartbeat_ms, Ordering::Relaxed);
        self.u64_at(offset_of!(BootState, fault_rip))
            .store(state.fault_rip, Ordering::Relaxed);
        self.u64_at(offset_of!(BootState, fault_rva))
            .store(state.fault_rva, Ordering::Relaxed);
        self.u64_at(offset_of!(BootState, quarantined_mask))
            .store(state.quarantined_mask, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, first_frame_seen))
            .store(state.first_frame_seen, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, safe_mode_override))
            .store(state.safe_mode_override, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, process_id))
            .store(state.process_id, Ordering::Relaxed);
        self.u32_at(offset_of!(BootState, quarantine_count))
            .store(state.quarantine_count, Ordering::Relaxed);

        let reserved_base = offset_of!(BootState, reserved);
        for (i, &val) in state.reserved.iter().enumerate() {
            self.u32_at(reserved_base + i * 4)
                .store(val, Ordering::Relaxed);
        }

        let active_dst = self.u8_array_at::<HOOK_NAME_CAP>(offset_of!(BootState, active_hook_name));
        for (dst, &byte) in active_dst.iter().zip(state.active_hook_name.iter()) {
            dst.store(byte, Ordering::Relaxed);
        }

        let fault_dst = self.u8_array_at::<HOOK_NAME_CAP>(offset_of!(BootState, fault_hook_name));
        for (dst, &byte) in fault_dst.iter().zip(state.fault_hook_name.iter()) {
            dst.store(byte, Ordering::Relaxed);
        }

        let q_base = offset_of!(BootState, quarantined_hooks);
        for (slot_idx, slot) in state.quarantined_hooks.iter().enumerate() {
            let dst =
                self.u8_array_at::<QUARANTINE_NAME_CAP>(q_base + slot_idx * QUARANTINE_NAME_CAP);
            for (d, &byte) in dst.iter().zip(slot.iter()) {
                d.store(byte, Ordering::Relaxed);
            }
        }
    }

    /// Reads a consistent seqlock snapshot with bounded retries.
    ///
    /// Returns `None` if the header is invalid or if `MAX_SEQLOCK_RETRIES` is exhausted
    /// (for example, when a writer crashed mid-update leaving `seq` odd) so callers
    /// never loop indefinitely and never observe a torn snapshot.
    pub fn read_snapshot(&self) -> Option<BootState> {
        let seq = self.seq_atomic();
        for attempt in 0..MAX_SEQLOCK_RETRIES {
            let s1 = seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                if attempt >= 16 {
                    std::thread::yield_now();
                } else {
                    std::hint::spin_loop();
                }
                continue;
            }
            let state = self.read_fields_relaxed(s1);
            fence(Ordering::Acquire);
            let s2 = seq.load(Ordering::Relaxed);
            if s1 == s2 {
                return if state.is_valid() { Some(state) } else { None };
            }
            if attempt >= 16 {
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
        None
    }

    pub fn write_snapshot(&self, state: &BootState) {
        let odd = self.begin_seqlock_write();
        self.write_fields_relaxed(state);
        self.end_seqlock_write(odd);
    }

    pub fn set_active_hook(&self, hook_id: u32, name: &str) {
        let odd = self.begin_seqlock_write();
        let bytes = name.as_bytes();
        let copy_len = bytes.len().min(HOOK_NAME_CAP - 1);
        let dst = self.u8_array_at::<HOOK_NAME_CAP>(offset_of!(BootState, active_hook_name));
        for (i, slot) in dst.iter().enumerate() {
            let b = if i < copy_len { bytes[i] } else { 0 };
            slot.store(b, Ordering::Relaxed);
        }
        self.u32_at(offset_of!(BootState, active_hook_id))
            .store(hook_id, Ordering::Release);
        self.end_seqlock_write(odd);
    }

    pub fn set_process_id(&self, pid: u32) {
        self.u32_at(offset_of!(BootState, process_id))
            .store(pid, Ordering::Release);
    }

    pub fn set_phase(&self, phase: BootPhase) {
        self.u32_at(offset_of!(BootState, phase))
            .store(phase as u32, Ordering::SeqCst);
    }

    pub fn set_heartbeat(&self, timestamp_ms: u64) {
        self.u64_at(offset_of!(BootState, last_heartbeat_ms))
            .store(timestamp_ms, Ordering::Release);
    }

    pub fn set_first_frame_seen(&self, seen: bool) {
        self.u32_at(offset_of!(BootState, first_frame_seen))
            .store(u32::from(seen), Ordering::SeqCst);
    }

    pub fn record_fault_wait_free(&self, code: u32, rip: u64, rva: u64) {
        unsafe {
            BootState::record_fault_atomic(self.as_ptr(), code, rip, rva);
        }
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
