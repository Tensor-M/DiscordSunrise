use std::ffi::c_void;
use std::mem::{align_of, offset_of, size_of};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};

use sunrise_abi::{BootState, HOOK_NAME_CAP};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_CONTINUE_SEARCH, RemoveVectoredExceptionHandler,
};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
};

#[repr(C)]
struct WinExceptionRecord {
    exception_code: u32,
    exception_flags: u32,
    exception_record: *mut WinExceptionRecord,
    exception_address: *mut c_void,
    number_parameters: u32,
    _pad: u32,
    exception_information: [usize; 15],
}

#[repr(C, align(16))]
struct WinContextX64 {
    _head: [u8; 0x98],
    rsp: u64,
    _mid: [u8; 0x58],
    rip: u64,
}

const _: () = assert!(offset_of!(WinContextX64, rsp) == 0x98);
const _: () = assert!(offset_of!(WinContextX64, rip) == 0xF8);

#[repr(C)]
struct WinExceptionPointers {
    exception_record: *mut WinExceptionRecord,
    context_record: *mut WinContextX64,
}

type VectoredHandlerFn = unsafe extern "system" fn(*mut WinExceptionPointers) -> i32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: Option<VectoredHandlerFn>) -> *mut c_void;
}

use crate::error::HooksError;

pub const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;
pub const STATUS_STACK_BUFFER_OVERRUN: u32 = 0xC000_0409;
pub const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
pub const STATUS_PRIV_INSTRUCTION: u32 = 0xC000_0096;
pub const STATUS_STACK_OVERFLOW: u32 = 0xC000_00FD;

const MAX_PROLOGUE_RANGES: usize = 64;

struct PrologueRangeEntry {
    start_va: AtomicUsize,
    end_va: AtomicUsize,
    hook_id: AtomicU32,
    name: [std::sync::atomic::AtomicU8; HOOK_NAME_CAP],
}

impl PrologueRangeEntry {
    const fn empty() -> Self {
        Self {
            start_va: AtomicUsize::new(0),
            end_va: AtomicUsize::new(0),
            hook_id: AtomicU32::new(0),
            name: [const { std::sync::atomic::AtomicU8::new(0) }; HOOK_NAME_CAP],
        }
    }
}

static BOOT_STATE_PTR: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static CORE_MODULE_START: AtomicUsize = AtomicUsize::new(0);
static CORE_MODULE_END: AtomicUsize = AtomicUsize::new(0);
static HOST_MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static PROLOGUE_COUNT: AtomicUsize = AtomicUsize::new(0);
static TERMINATE_LOCAL_ON_SUNRISE_FAULT: AtomicBool = AtomicBool::new(false);
static IN_VEH_HANDLER: AtomicBool = AtomicBool::new(false);
static PROLOGUE_RANGES: [PrologueRangeEntry; MAX_PROLOGUE_RANGES] =
    [const { PrologueRangeEntry::empty() }; MAX_PROLOGUE_RANGES];

pub fn veh_boot_state_ptr() -> *mut u8 {
    BOOT_STATE_PTR.load(Ordering::Acquire)
}

pub fn configure_veh_context(
    boot_state_mmap: *mut u8,
    core_module_base: usize,
    core_module_size: usize,
    host_module_base: usize,
    terminate_local_on_fault: bool,
) {
    BOOT_STATE_PTR.store(boot_state_mmap, Ordering::Release);
    CORE_MODULE_START.store(core_module_base, Ordering::Release);
    CORE_MODULE_END.store(core_module_base.saturating_add(core_module_size), Ordering::Release);
    HOST_MODULE_BASE.store(host_module_base, Ordering::Release);
    TERMINATE_LOCAL_ON_SUNRISE_FAULT.store(terminate_local_on_fault, Ordering::Release);
}

pub fn reset_prologue_registry() {
    PROLOGUE_COUNT.store(0, Ordering::Release);
    for entry in &PROLOGUE_RANGES {
        entry.start_va.store(0, Ordering::Relaxed);
        entry.end_va.store(0, Ordering::Relaxed);
        entry.hook_id.store(0, Ordering::Relaxed);
    }
}

pub fn register_patched_prologue(
    start_va: usize,
    len: usize,
    hook_id: u32,
    hook_name: &str,
) -> Result<usize, HooksError> {
    let idx = PROLOGUE_COUNT.fetch_add(1, Ordering::AcqRel);
    if idx >= MAX_PROLOGUE_RANGES {
        PROLOGUE_COUNT.store(MAX_PROLOGUE_RANGES, Ordering::Release);
        return Err(HooksError::Veh("patched prologue table full".to_owned()));
    }
    let entry = &PROLOGUE_RANGES[idx];
    let bytes = hook_name.as_bytes();
    let max_copy = HOOK_NAME_CAP - 1;
    let copy_len = bytes.len().min(max_copy);
    for (i, slot) in entry.name.iter().enumerate() {
        let b = if i < copy_len { bytes[i] } else { 0 };
        slot.store(b, Ordering::Relaxed);
    }
    entry.hook_id.store(hook_id, Ordering::Relaxed);
    entry.end_va.store(start_va.saturating_add(len), Ordering::Relaxed);
    entry.start_va.store(start_va, Ordering::Release);
    Ok(idx)
}

pub fn is_fatal_exception_code(code: u32) -> bool {
    matches!(
        code,
        STATUS_ACCESS_VIOLATION
            | STATUS_STACK_BUFFER_OVERRUN
            | STATUS_ILLEGAL_INSTRUCTION
            | STATUS_PRIV_INSTRUCTION
            | STATUS_STACK_OVERFLOW
    )
}

pub unsafe fn attribute_fault_raw(
    boot_state_base: *mut u8,
    exception_code: u32,
    rip: u64,
    return_addr: u64,
) -> bool {
    if boot_state_base.is_null()
        || !(boot_state_base as usize).is_multiple_of(align_of::<BootState>())
        || !is_fatal_exception_code(exception_code)
    {
        return false;
    }
    let core_start = CORE_MODULE_START.load(Ordering::Acquire) as u64;
    let core_end = CORE_MODULE_END.load(Ordering::Acquire) as u64;
    let host_base = HOST_MODULE_BASE.load(Ordering::Acquire) as u64;

    let mut attributed = false;
    if let Some(entry) = match_prologue_entry(rip as usize).or_else(|| match_prologue_entry(return_addr as usize)) {
        unsafe {
            write_active_hook_atomic(boot_state_base, entry);
        }
        attributed = true;
    } else if core_start != 0
        && ((rip >= core_start && rip < core_end)
            || (return_addr >= core_start && return_addr < core_end))
    {
        attributed = true;
    }

    if !attributed {
        return false;
    }

    let rva = if core_start != 0 && rip >= core_start && rip < core_end {
        rip - core_start
    } else if host_base != 0 && rip >= host_base {
        rip - host_base
    } else {
        0
    };

    unsafe {
        BootState::record_fault_atomic(boot_state_base, exception_code, rip, rva);
    }
    true
}

fn match_prologue_entry(addr: usize) -> Option<&'static PrologueRangeEntry> {
    if addr == 0 {
        return None;
    }
    let count = PROLOGUE_COUNT.load(Ordering::Acquire).min(MAX_PROLOGUE_RANGES);
    for entry in &PROLOGUE_RANGES[..count] {
        let start = entry.start_va.load(Ordering::Acquire);
        let end = entry.end_va.load(Ordering::Relaxed);
        if start != 0 && addr >= start && addr < end {
            return Some(entry);
        }
    }
    None
}

unsafe fn write_active_hook_atomic(base: *mut u8, entry: &PrologueRangeEntry) {
    if base.is_null() {
        return;
    }
    let active_addr = unsafe { base.add(offset_of!(BootState, active_hook_id)) };
    if !(active_addr as usize).is_multiple_of(align_of::<AtomicU32>()) {
        return;
    }
    let active_ptr = unsafe { &*(active_addr as *const AtomicU32) };
    active_ptr.store(entry.hook_id.load(Ordering::Relaxed), Ordering::Release);
    let dst = unsafe { base.add(offset_of!(BootState, active_hook_name)) };
    for (i, slot) in entry.name.iter().enumerate() {
        let b = slot.load(Ordering::Relaxed);
        unsafe {
            std::ptr::write_volatile(dst.add(i), b);
        }
    }
}

pub struct VehReentrancyGuard;

impl VehReentrancyGuard {
    fn try_enter() -> Option<Self> {
        if IN_VEH_HANDLER.swap(true, Ordering::AcqRel) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for VehReentrancyGuard {
    fn drop(&mut self) {
        IN_VEH_HANDLER.store(false, Ordering::Release);
    }
}

pub fn enter_veh_reentrancy_guard() -> Option<VehReentrancyGuard> {
    VehReentrancyGuard::try_enter()
}

pub fn is_readable_stack_ptr(addr: u64) -> bool {
    if addr == 0 || (addr & 0x7) != 0 {
        return false;
    }
    let Ok(addr_usize) = usize::try_from(addr) else {
        return false;
    };
    let Some(end_usize) = addr_usize.checked_add(size_of::<u64>()) else {
        return false;
    };
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let queried = unsafe {
        VirtualQuery(
            Some(addr_usize as *const c_void),
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if queried < size_of::<MEMORY_BASIC_INFORMATION>() || mbi.State != MEM_COMMIT {
        return false;
    }
    let protect = mbi.Protect;
    if (protect & PAGE_GUARD) != PAGE_PROTECTION_FLAGS(0)
        || (protect & PAGE_NOACCESS) != PAGE_PROTECTION_FLAGS(0)
    {
        return false;
    }
    let base_protect = PAGE_PROTECTION_FLAGS(protect.0 & 0xFF);
    let readable = matches!(
        base_protect,
        PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY
    );
    if !readable {
        return false;
    }
    let region_start = mbi.BaseAddress as usize;
    let Some(region_end) = region_start.checked_add(mbi.RegionSize) else {
        return false;
    };
    addr_usize >= region_start && end_usize <= region_end
}

/// Reads a potential return address from `*rsp` when `exception_code` is not
/// `STATUS_STACK_OVERFLOW` and `rsp` points to committed, readable, non-guard memory.
///
/// # Safety
/// The caller must ensure that if `rsp` passes `VirtualQuery` validation, reading an
/// aligned `u64` from `rsp` does not race with unmapping the underlying page.
pub unsafe fn try_read_stack_return_addr(exception_code: u32, rsp: u64) -> u64 {
    if exception_code == STATUS_STACK_OVERFLOW || !is_readable_stack_ptr(rsp) {
        return 0;
    }
    unsafe { std::ptr::read_volatile(rsp as *const u64) }
}

unsafe fn dispatch_veh_fault_inner(code: u32, rip: u64, rsp: u64) -> bool {
    if !is_fatal_exception_code(code) {
        return false;
    }
    let return_addr = unsafe { try_read_stack_return_addr(code, rsp) };
    let boot_ptr = BOOT_STATE_PTR.load(Ordering::Acquire);
    unsafe { attribute_fault_raw(boot_ptr, code, rip, return_addr) }
}

/// Dispatches a fatal exception through the VEH reentrancy guard, stack validation,
/// and `BootState` attribution pipeline without terminating the process.
///
/// # Safety
/// The configured `BOOT_STATE_PTR` (if non-null and aligned) must point to a valid
/// writable `BootState` buffer, and `rsp` (if valid) must remain mapped during the read.
pub unsafe fn dispatch_veh_fault(code: u32, rip: u64, rsp: u64) -> bool {
    let Some(_reentrancy) = VehReentrancyGuard::try_enter() else {
        return false;
    };
    unsafe { dispatch_veh_fault_inner(code, rip, rsp) }
}

unsafe extern "system" fn sunrise_veh_handler(info: *mut WinExceptionPointers) -> i32 {
    let Some(_reentrancy) = VehReentrancyGuard::try_enter() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if info.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let rec = unsafe { (*info).exception_record };
    let ctx = unsafe { (*info).context_record };
    if rec.is_null() || ctx.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let code = unsafe { (*rec).exception_code };
    if !is_fatal_exception_code(code) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let rip = unsafe { (*ctx).rip };
    let rsp = unsafe { (*ctx).rsp };
    let attributed = unsafe { dispatch_veh_fault_inner(code, rip, rsp) };
    if attributed && TERMINATE_LOCAL_ON_SUNRISE_FAULT.load(Ordering::Acquire) {
        unsafe {
            windows::Win32::System::Threading::TerminateProcess(
                windows::Win32::System::Threading::GetCurrentProcess(),
                code,
            )
            .ok();
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

pub struct VehGuard {
    handle: *mut c_void,
}

unsafe impl Send for VehGuard {}
unsafe impl Sync for VehGuard {}

impl VehGuard {
    pub fn install(
        boot_state_mmap: *mut u8,
        core_module_base: usize,
        core_module_size: usize,
        host_module_base: usize,
        terminate_local_on_fault: bool,
    ) -> Result<Self, HooksError> {
        configure_veh_context(
            boot_state_mmap,
            core_module_base,
            core_module_size,
            host_module_base,
            terminate_local_on_fault,
        );
        let handle = unsafe { AddVectoredExceptionHandler(1, Some(sunrise_veh_handler)) };
        if handle.is_null() {
            BOOT_STATE_PTR.store(std::ptr::null_mut(), Ordering::Release);
            return Err(HooksError::Veh(
                "AddVectoredExceptionHandler returned null".to_owned(),
            ));
        }
        Ok(Self { handle })
    }
}

impl Drop for VehGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                RemoveVectoredExceptionHandler(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
        BOOT_STATE_PTR.store(std::ptr::null_mut(), Ordering::Release);
    }
}
