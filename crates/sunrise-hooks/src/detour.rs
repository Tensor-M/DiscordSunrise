use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use iced_x86::{BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, InstructionBlock};
use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_SUPPORTED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, FlushInstructionCache, GetThreadContext,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Memory::{
    CFG_CALL_TARGET_INFO, MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEM_RESERVE,
    MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
    PAGE_GUARD, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, SetProcessValidCallTargets, VirtualAlloc, VirtualFree, VirtualProtect,
    VirtualQuery,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread,
    SuspendThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME,
};

use crate::error::HooksError;

pub const ABS_JMP_LEN: usize = 14;
const CFG_CALL_TARGET_VALID: usize = 0x0000_0001;
const MAX_SUSPEND_RETRIES: usize = 8;

static CODE_PATCH_LOCK: Mutex<()> = Mutex::new(());
static RETIRED_TRAMPOLINE_SLABS: Mutex<Vec<ExecutableSlab>> = Mutex::new(Vec::new());

fn retire_trampoline_slab(slab: ExecutableSlab) {
    RETIRED_TRAMPOLINE_SLABS.lock().push(slab);
}

fn is_readable_protection(protect: u32) -> bool {
    if (protect & PAGE_GUARD.0) != 0 || (protect & PAGE_NOACCESS.0) != 0 {
        return false;
    }
    let base = protect & 0xFF;
    matches!(
        base,
        x if x == PAGE_READONLY.0
            || x == PAGE_READWRITE.0
            || x == PAGE_WRITECOPY.0
            || x == PAGE_EXECUTE_READ.0
            || x == PAGE_EXECUTE_READWRITE.0
            || x == PAGE_EXECUTE_WRITECOPY.0
    )
}

fn readable_committed_len(addr: usize, max_len: usize) -> Result<usize, HooksError> {
    if addr == 0 || max_len == 0 {
        return Err(HooksError::Detour(
            "invalid target address for prologue read".to_owned(),
        ));
    }
    let mut cur = addr;
    let mut total = 0usize;
    while total < max_len {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(cur as *const c_void),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.State != MEM_COMMIT || !is_readable_protection(mbi.Protect.0) {
            break;
        }
        let region_base = mbi.BaseAddress as usize;
        let region_end = region_base.saturating_add(mbi.RegionSize);
        if cur < region_base || cur >= region_end {
            break;
        }
        let avail = region_end - cur;
        let take = avail.min(max_len - total);
        total += take;
        cur = match cur.checked_add(take) {
            Some(next) => next,
            None => break,
        };
    }
    if total == 0 {
        return Err(HooksError::Detour(format!(
            "target address 0x{addr:x} is not readable committed memory"
        )));
    }
    Ok(total)
}

fn is_rip_in_range(rip: u64, patch_start: u64, patch_len: usize) -> bool {
    if patch_len == 0 {
        return false;
    }
    let patch_end = patch_start.saturating_add(patch_len as u64);
    rip >= patch_start && rip < patch_end
}

#[derive(Debug, Clone)]
pub struct RelocatedPrologue {
    pub stolen_bytes: Vec<u8>,
    pub trampoline_bytes: Vec<u8>,
    pub resume_va: u64,
}

pub fn encode_abs_jmp_x64(target_va: u64) -> [u8; ABS_JMP_LEN] {
    let mut out = [0u8; ABS_JMP_LEN];
    out[0] = 0xFF;
    out[1] = 0x25;
    out[2..6].copy_from_slice(&0i32.to_le_bytes());
    out[6..14].copy_from_slice(&target_va.to_le_bytes());
    out
}

pub fn relocate_prologue(
    target_va: u64,
    original_slice: &[u8],
    trampoline_va: u64,
    min_patch_bytes: usize,
) -> Result<RelocatedPrologue, HooksError> {
    if original_slice.len() < min_patch_bytes {
        return Err(HooksError::Detour(
            "insufficient target bytes for detour prologue".to_owned(),
        ));
    }
    let mut decoder = Decoder::with_ip(64, original_slice, target_va, DecoderOptions::NONE);
    let mut instructions = Vec::new();
    let mut stolen_len = 0usize;
    while decoder.can_decode() && stolen_len < min_patch_bytes {
        let instr = decoder.decode();
        if instr.is_invalid() {
            return Err(HooksError::Detour(format!(
                "invalid instruction at 0x{:x}",
                instr.ip()
            )));
        }
        stolen_len += instr.len();
        instructions.push(instr);
    }
    if stolen_len < min_patch_bytes {
        return Err(HooksError::Detour(format!(
            "decoded only {stolen_len} bytes, need at least {min_patch_bytes}"
        )));
    }

    let block = InstructionBlock::new(&instructions, trampoline_va);
    let encoded = BlockEncoder::encode(64, block, BlockEncoderOptions::NONE)
        .map_err(|e| HooksError::Detour(format!("iced-x86 relocation failed: {e}")))?;

    let resume_va = target_va + stolen_len as u64;
    let mut trampoline_bytes = encoded.code_buffer;
    trampoline_bytes.extend_from_slice(&encode_abs_jmp_x64(resume_va));

    Ok(RelocatedPrologue {
        stolen_bytes: original_slice[..stolen_len].to_vec(),
        trampoline_bytes,
        resume_va,
    })
}

pub fn register_cfg_valid_target(
    slab_base: usize,
    region_size: usize,
    entry_offset: usize,
) -> Result<(), HooksError> {
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let queried = unsafe {
        VirtualQuery(
            Some(slab_base as *const c_void),
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    let (base_addr, actual_size, adj_offset) = if queried != 0 && !mbi.AllocationBase.is_null() {
        let alloc_base = mbi.AllocationBase as usize;
        let base_delta = slab_base.saturating_sub(alloc_base);
        let reg_sz = mbi.RegionSize.max((region_size + 0xFFF) & !0xFFF);
        (alloc_base, base_delta + reg_sz, base_delta + entry_offset)
    } else {
        (slab_base, (region_size + 0xFFF) & !0xFFF, entry_offset)
    };

    let mut info = [CFG_CALL_TARGET_INFO {
        Offset: adj_offset,
        Flags: CFG_CALL_TARGET_VALID as usize,
    }];

    let res = unsafe {
        SetProcessValidCallTargets(
            GetCurrentProcess(),
            base_addr as *const c_void,
            actual_size,
            &mut info,
        )
    };
    match res {
        Ok(()) => Ok(()),
        Err(err) => {
            let code = err.code().0 as u32 & 0xFFFF;
            if code == ERROR_NOT_SUPPORTED.0 || code == 50 {
                Ok(())
            } else {
                Err(HooksError::Cfg(format!(
                    "SetProcessValidCallTargets(base=0x{base_addr:x}, size=0x{actual_size:x}, off=0x{adj_offset:x}) failed: {err}"
                )))
            }
        }
    }
}

pub(crate) fn virtual_alloc_near(near_va: Option<usize>, alloc_size: usize) -> *mut c_void {
    if let Some(target) = near_va {
        let max_delta = 0x6000_0000usize;
        let min_addr = target.saturating_sub(max_delta).max(0x10000);
        let max_addr = target.saturating_add(max_delta);
        let step = 0x10000usize;
        let mut offset = step;
        while offset <= max_delta {
            for candidate in [target.saturating_add(offset), target.saturating_sub(offset)] {
                let aligned = candidate & !0xFFFF;
                if aligned < min_addr || aligned > max_addr {
                    continue;
                }
                let mut mbi = MEMORY_BASIC_INFORMATION::default();
                let queried = unsafe {
                    VirtualQuery(
                        Some(aligned as *const c_void),
                        &mut mbi,
                        std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                    )
                };
                if queried != 0 && mbi.State == MEM_FREE && mbi.RegionSize >= alloc_size {
                    let ptr = unsafe {
                        VirtualAlloc(
                            Some(aligned as *const c_void),
                            alloc_size,
                            MEM_COMMIT | MEM_RESERVE,
                            PAGE_READWRITE,
                        )
                    };
                    if !ptr.is_null() {
                        return ptr;
                    }
                }
            }
            offset = offset.saturating_add(step * 16);
        }
    }
    unsafe { VirtualAlloc(None, alloc_size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }
}

pub struct ExecutableSlab {
    base: *mut u8,
    size: usize,
}

unsafe impl Send for ExecutableSlab {}
unsafe impl Sync for ExecutableSlab {}

impl ExecutableSlab {
    pub fn allocate(bytes: &[u8]) -> Result<Self, HooksError> {
        Self::allocate_with_cfg_registrar(bytes, register_cfg_valid_target)
    }

    fn allocate_with_cfg_registrar<F>(bytes: &[u8], register_cfg: F) -> Result<Self, HooksError>
    where
        F: FnOnce(usize, usize, usize) -> Result<(), HooksError>,
    {
        let alloc_size = bytes.len().max(1).div_ceil(4096) * 4096;
        let ptr = unsafe {
            VirtualAlloc(
                None,
                alloc_size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if ptr.is_null() {
            return Err(HooksError::Detour("VirtualAlloc failed for trampoline slab".to_owned()));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
            let mut old = PAGE_PROTECTION_FLAGS(0);
            if VirtualProtect(ptr, alloc_size, PAGE_EXECUTE_READ, &mut old).is_err() {
                let _ = VirtualFree(ptr, 0, MEM_RELEASE);
                return Err(HooksError::Detour(
                    "VirtualProtect PAGE_EXECUTE_READ failed".to_owned(),
                ));
            }
            if FlushInstructionCache(GetCurrentProcess(), Some(ptr), bytes.len()).is_err() {
                let _ = VirtualFree(ptr, 0, MEM_RELEASE);
                return Err(HooksError::Detour(
                    "FlushInstructionCache failed for trampoline slab".to_owned(),
                ));
            }
        }
        if let Err(err) = register_cfg(ptr as usize, alloc_size, 0) {
            unsafe {
                let _ = VirtualFree(ptr, 0, MEM_RELEASE);
            }
            return Err(err);
        }
        Ok(Self {
            base: ptr as *mut u8,
            size: alloc_size,
        })
    }

    pub fn address(&self) -> usize {
        self.base as usize
    }

    pub fn size(&self) -> usize {
        self.size
    }
}

impl Drop for ExecutableSlab {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe {
                let _ = VirtualFree(self.base as *mut c_void, 0, MEM_RELEASE);
            }
            self.base = std::ptr::null_mut();
        }
    }
}

pub struct InlineDetour {
    target_va: usize,
    detour_va: usize,
    original_bytes: Vec<u8>,
    slab: Option<ExecutableSlab>,
    installed: AtomicBool,
}

unsafe impl Send for InlineDetour {}
unsafe impl Sync for InlineDetour {}

impl InlineDetour {
    pub unsafe fn new(target_va: usize, detour_va: usize) -> Result<Self, HooksError> {
        if target_va == 0 || detour_va == 0 {
            return Err(HooksError::Detour(
                "target_va and detour_va must be non-zero".to_owned(),
            ));
        }
        let readable_len = readable_committed_len(target_va, 48)?;
        if readable_len < ABS_JMP_LEN {
            return Err(HooksError::Detour(format!(
                "insufficient readable target bytes ({readable_len}) at 0x{target_va:x}; need at least {ABS_JMP_LEN}"
            )));
        }
        let alloc_size = 4096usize;
        let slab_ptr = virtual_alloc_near(Some(target_va), alloc_size);
        if slab_ptr.is_null() {
            return Err(HooksError::Detour("VirtualAlloc failed".to_owned()));
        }
        let probe_bytes = unsafe { std::slice::from_raw_parts(target_va as *const u8, readable_len) };
        let relocated = match relocate_prologue(
            target_va as u64,
            probe_bytes,
            slab_ptr as u64,
            ABS_JMP_LEN,
        ) {
            Ok(r) => r,
            Err(e) => {
                unsafe {
                    let _ = VirtualFree(slab_ptr, 0, MEM_RELEASE);
                }
                return Err(e);
            }
        };

        unsafe {
            std::ptr::copy_nonoverlapping(
                relocated.trampoline_bytes.as_ptr(),
                slab_ptr as *mut u8,
                relocated.trampoline_bytes.len(),
            );
            let mut old = PAGE_PROTECTION_FLAGS(0);
            if VirtualProtect(slab_ptr, alloc_size, PAGE_EXECUTE_READ, &mut old).is_err() {
                let _ = VirtualFree(slab_ptr, 0, MEM_RELEASE);
                return Err(HooksError::Detour(
                    "VirtualProtect failed on trampoline".to_owned(),
                ));
            }
            if FlushInstructionCache(
                GetCurrentProcess(),
                Some(slab_ptr),
                relocated.trampoline_bytes.len(),
            )
            .is_err()
            {
                let _ = VirtualFree(slab_ptr, 0, MEM_RELEASE);
                return Err(HooksError::Detour(
                    "FlushInstructionCache failed on trampoline".to_owned(),
                ));
            }
        }
        if let Err(e) = register_cfg_valid_target(slab_ptr as usize, alloc_size, 0) {
            unsafe {
                let _ = VirtualFree(slab_ptr, 0, MEM_RELEASE);
            }
            return Err(e);
        }

        Ok(Self {
            target_va,
            detour_va,
            original_bytes: relocated.stolen_bytes,
            slab: Some(ExecutableSlab {
                base: slab_ptr as *mut u8,
                size: alloc_size,
            }),
            installed: AtomicBool::new(false),
        })
    }

    pub fn trampoline_va(&self) -> usize {
        self.slab.as_ref().map_or(0, ExecutableSlab::address)
    }

    pub fn target_va(&self) -> usize {
        self.target_va
    }

    pub fn stolen_len(&self) -> usize {
        self.original_bytes.len()
    }

    pub fn install(&self) -> Result<(), HooksError> {
        if self.installed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let mut patch = vec![0x90u8; self.original_bytes.len()];
        let jmp = encode_abs_jmp_x64(self.detour_va as u64);
        patch[..ABS_JMP_LEN].copy_from_slice(&jmp);
        if let Err(e) = unsafe { write_protected_code(self.target_va, &patch) } {
            self.installed.store(false, Ordering::Release);
            return Err(e);
        }
        Ok(())
    }

    pub fn remove(&self) -> Result<(), HooksError> {
        if !self.installed.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        if let Err(e) = unsafe { write_protected_code(self.target_va, &self.original_bytes) } {
            self.installed.store(true, Ordering::Release);
            return Err(e);
        }
        Ok(())
    }
}

impl Drop for InlineDetour {
    fn drop(&mut self) {
        let _ = self.remove();
        if let Some(slab) = self.slab.take() {
            retire_trampoline_slab(slab);
        }
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct SuspendedThreads {
    handles: Vec<HANDLE>,
}

impl SuspendedThreads {
    fn with_capacity(cap: usize) -> Self {
        Self {
            handles: Vec::with_capacity(cap),
        }
    }

    fn push_preallocated(&mut self, handle: HANDLE) {
        debug_assert!(self.handles.len() < self.handles.capacity());
        self.handles.push(handle);
    }
}

impl Drop for SuspendedThreads {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            unsafe {
                let _ = ResumeThread(handle);
                let _ = CloseHandle(handle);
            }
        }
    }
}

#[repr(C, align(16))]
struct AlignedContext(CONTEXT);

fn collect_other_thread_handles() -> Result<Vec<HANDLE>, HooksError> {
    let current_pid = unsafe { GetCurrentProcessId() };
    let current_tid = unsafe { GetCurrentThreadId() };
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }
        .map_err(|e| HooksError::Detour(format!("CreateToolhelp32Snapshot failed: {e}")))?;
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(HooksError::Detour(
            "CreateToolhelp32Snapshot returned INVALID_HANDLE_VALUE".to_owned(),
        ));
    }
    let _snapshot_guard = OwnedHandle(snapshot);

    let mut handles = Vec::new();
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };

    if unsafe { Thread32First(snapshot, &mut entry) }.is_ok() {
        loop {
            if entry.th32OwnerProcessID == current_pid
                && entry.th32ThreadID != current_tid
                && let Ok(handle) = unsafe {
                    OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT,
                        false,
                        entry.th32ThreadID,
                    )
                }
                && !handle.is_invalid()
            {
                handles.push(handle);
            }
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            if unsafe { Thread32Next(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }

    Ok(handles)
}

fn suspend_other_threads_safely(
    patch_start: u64,
    patch_len: usize,
) -> Result<SuspendedThreads, HooksError> {
    for attempt in 0..MAX_SUSPEND_RETRIES {
        let opened = collect_other_thread_handles()?;
        let mut suspended = SuspendedThreads::with_capacity(opened.len());

        // Suspend threads without performing any heap allocations so we cannot
        // deadlock if a suspended thread holds a process heap or allocator lock.
        for handle in opened {
            let prev_count = unsafe { SuspendThread(handle) };
            if prev_count == u32::MAX {
                unsafe {
                    let _ = CloseHandle(handle);
                }
            } else {
                suspended.push_preallocated(handle);
            }
        }

        let mut conflict_or_context_err = false;
        for &handle in &suspended.handles {
            let mut ctx = AlignedContext(CONTEXT::default());
            ctx.0.ContextFlags = CONTEXT_CONTROL_AMD64;
            if unsafe { GetThreadContext(handle, &mut ctx.0) }.is_err() {
                conflict_or_context_err = true;
                break;
            }
            if is_rip_in_range(ctx.0.Rip, patch_start, patch_len) {
                conflict_or_context_err = true;
                break;
            }
        }

        if !conflict_or_context_err {
            return Ok(suspended);
        }

        // Resume all threads before yielding/retrying.
        drop(suspended);
        if attempt + 1 < MAX_SUSPEND_RETRIES {
            std::thread::yield_now();
        }
    }

    Err(HooksError::Detour(format!(
        "aborted live code patch at 0x{patch_start:x} ({patch_len} bytes): another thread remained inside the patched range after {MAX_SUSPEND_RETRIES} retries"
    )))
}

pub unsafe fn write_protected_code(addr: usize, bytes: &[u8]) -> Result<(), HooksError> {
    if bytes.is_empty() {
        return Ok(());
    }
    if addr == 0 {
        return Err(HooksError::Detour(
            "cannot patch code at null address".to_owned(),
        ));
    }
    if addr.checked_add(bytes.len()).is_none() {
        return Err(HooksError::Detour(format!(
            "code patch range overflow at 0x{addr:x} ({} bytes)",
            bytes.len()
        )));
    }

    let _patch_guard = CODE_PATCH_LOCK.lock();
    let suspended = suspend_other_threads_safely(addr as u64, bytes.len())?;

    let mut old = PAGE_PROTECTION_FLAGS(0);
    let rwx_res = unsafe {
        VirtualProtect(
            addr as *const c_void,
            bytes.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        )
    };
    if let Err(e) = rwx_res {
        drop(suspended);
        return Err(HooksError::Detour(format!("VirtualProtect RWX failed: {e}")));
    }

    let (restore_res, flush_res) = unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
        let mut discard = PAGE_PROTECTION_FLAGS(0);
        let restore_res = VirtualProtect(addr as *const c_void, bytes.len(), old, &mut discard);
        let flush_res =
            FlushInstructionCache(GetCurrentProcess(), Some(addr as *const c_void), bytes.len());
        (restore_res, flush_res)
    };

    // Always resume all suspended threads before formatting errors or invoking CFG registration.
    drop(suspended);

    if let Err(e) = restore_res {
        return Err(HooksError::Detour(format!(
            "VirtualProtect restore failed: {e}"
        )));
    }
    if let Err(e) = flush_res {
        return Err(HooksError::Detour(format!(
            "FlushInstructionCache failed: {e}"
        )));
    }

    let _ = register_cfg_valid_target(addr & !0xFFF, 4096, addr & 0xFFF);
    Ok(())
}

pub type EntryCallbackFn = unsafe extern "C" fn();

#[derive(Clone, Copy)]
struct EntryPointState {
    entry_va: usize,
    callback: Option<EntryCallbackFn>,
    original_len: usize,
    original_bytes: [u8; 32],
    restored: bool,
}

impl EntryPointState {
    const fn new() -> Self {
        Self {
            entry_va: 0,
            callback: None,
            original_len: 0,
            original_bytes: [0u8; 32],
            restored: false,
        }
    }
}

static ENTRY_STATE: Mutex<EntryPointState> = Mutex::new(EntryPointState::new());

pub struct EntryPointDetour {
    entry_va: usize,
    original_bytes: Vec<u8>,
    thunk_slab: ExecutableSlab,
}

impl EntryPointDetour {
    pub unsafe fn install_for_module(
        module_base: usize,
        callback: EntryCallbackFn,
    ) -> Result<Self, HooksError> {
        let entry_rva = unsafe { read_module_entry_rva(module_base)? };
        let entry_va = module_base.wrapping_add(entry_rva as usize);
        unsafe { Self::install_at_va(entry_va, callback) }
    }

    pub unsafe fn install_at_va(
        entry_va: usize,
        callback: EntryCallbackFn,
    ) -> Result<Self, HooksError> {
        if entry_va == 0 {
            return Err(HooksError::Detour(
                "entry_va must be non-zero".to_owned(),
            ));
        }
        let readable_len = readable_committed_len(entry_va, 32)?;
        if readable_len < ABS_JMP_LEN {
            return Err(HooksError::Detour(format!(
                "insufficient readable entrypoint bytes ({readable_len}) at 0x{entry_va:x}; need at least {ABS_JMP_LEN}"
            )));
        }
        let probe = unsafe { std::slice::from_raw_parts(entry_va as *const u8, readable_len) };
        let mut dec = Decoder::with_ip(64, probe, entry_va as u64, DecoderOptions::NONE);
        let mut stolen = 0usize;
        while dec.can_decode() && stolen < ABS_JMP_LEN {
            let instr = dec.decode();
            if instr.is_invalid() {
                return Err(HooksError::Detour(
                    "invalid instruction in entrypoint prologue".to_owned(),
                ));
            }
            stolen += instr.len();
        }
        if stolen < ABS_JMP_LEN || stolen > 32 {
            return Err(HooksError::Detour(format!(
                "entrypoint prologue patch size {stolen} unsupported"
            )));
        }

        let original_bytes = probe[..stolen].to_vec();
        let thunk_bytes = build_entrypoint_trampoline_thunk(
            entrypoint_dispatch_shim as *const () as usize as u64,
            entry_va as u64,
        );
        let thunk_slab = ExecutableSlab::allocate(&thunk_bytes)?;

        let mut patch = vec![0x90u8; stolen];
        patch[..ABS_JMP_LEN].copy_from_slice(&encode_abs_jmp_x64(thunk_slab.address() as u64));

        {
            let mut state = ENTRY_STATE.lock();
            let prev = *state;
            state.entry_va = entry_va;
            state.callback = Some(callback);
            state.original_len = stolen;
            state.original_bytes = [0u8; 32];
            state.original_bytes[..stolen].copy_from_slice(&original_bytes);
            state.restored = false;

            if let Err(err) = unsafe { write_protected_code(entry_va, &patch) } {
                *state = prev;
                return Err(err);
            }
        }

        Ok(Self {
            entry_va,
            original_bytes,
            thunk_slab,
        })
    }

    pub fn entry_va(&self) -> usize {
        self.entry_va
    }

    pub fn thunk_va(&self) -> usize {
        self.thunk_slab.address()
    }

    pub fn original_bytes(&self) -> &[u8] {
        &self.original_bytes
    }

    pub fn restore_now(&self) -> Result<(), HooksError> {
        restore_entrypoint_prologue()
    }
}

pub fn restore_entrypoint_prologue() -> Result<(), HooksError> {
    let mut state = ENTRY_STATE.lock();
    if state.restored {
        return Ok(());
    }
    let entry_va = state.entry_va;
    let len = state.original_len;
    if entry_va == 0 || len == 0 || len > 32 {
        return Err(HooksError::Detour("entrypoint detour not initialized".to_owned()));
    }
    let copy = state.original_bytes;
    unsafe { write_protected_code(entry_va, &copy[..len])? };
    state.restored = true;
    Ok(())
}

unsafe extern "C" fn entrypoint_dispatch_shim() {
    let _ = restore_entrypoint_prologue();
    let cb = ENTRY_STATE.lock().callback;
    if let Some(f) = cb {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { f() }));
    }
}

const CFG_THUNK_STRIDE: usize = 16;

pub struct CfgCallThunkTable {
    base: *mut u8,
    size: usize,
    entries: BTreeMap<usize, usize>,
}

unsafe impl Send for CfgCallThunkTable {}
unsafe impl Sync for CfgCallThunkTable {}

impl CfgCallThunkTable {
    pub fn from_targets(targets: &[usize]) -> Result<Self, HooksError> {
        let mut unique: Vec<usize> = targets.iter().copied().filter(|&va| va != 0).collect();
        unique.sort_unstable();
        unique.dedup();
        if unique.is_empty() {
            return Ok(Self {
                base: std::ptr::null_mut(),
                size: 0,
                entries: BTreeMap::new(),
            });
        }
        let alloc_size = (unique.len() * CFG_THUNK_STRIDE).div_ceil(4096) * 4096;
        let ptr = unsafe {
            VirtualAlloc(
                None,
                alloc_size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if ptr.is_null() {
            return Err(HooksError::Cfg(
                "VirtualAlloc failed for CFG call thunk table".to_owned(),
            ));
        }
        let mut entries = BTreeMap::new();
        let mut cfg_targets = Vec::with_capacity(unique.len());
        unsafe {
            let base = ptr as *mut u8;
            for (idx, &target_va) in unique.iter().enumerate() {
                let offset = idx * CFG_THUNK_STRIDE;
                let jmp = encode_abs_jmp_x64(target_va as u64);
                std::ptr::copy_nonoverlapping(jmp.as_ptr(), base.add(offset), ABS_JMP_LEN);
                *base.add(offset + ABS_JMP_LEN) = 0x90;
                *base.add(offset + ABS_JMP_LEN + 1) = 0x90;
                entries.insert(target_va, (ptr as usize) + offset);
                cfg_targets.push(CFG_CALL_TARGET_INFO {
                    Offset: offset,
                    Flags: CFG_CALL_TARGET_VALID,
                });
            }
            let mut old = PAGE_PROTECTION_FLAGS(0);
            if VirtualProtect(ptr, alloc_size, PAGE_EXECUTE_READ, &mut old).is_err() {
                let _ = VirtualFree(ptr, 0, MEM_RELEASE);
                return Err(HooksError::Cfg(
                    "VirtualProtect failed for CFG call thunk table".to_owned(),
                ));
            }
            let _ = FlushInstructionCache(
                GetCurrentProcess(),
                Some(ptr),
                unique.len() * CFG_THUNK_STRIDE,
            );
            let res = SetProcessValidCallTargets(
                GetCurrentProcess(),
                ptr as *const c_void,
                alloc_size,
                &mut cfg_targets,
            );
            if let Err(err) = res {
                let code = err.code().0 as u32 & 0xFFFF;
                if code != ERROR_NOT_SUPPORTED.0 && code != 50 {
                    let _ = VirtualFree(ptr, 0, MEM_RELEASE);
                    return Err(HooksError::Cfg(format!(
                        "SetProcessValidCallTargets batch failed: {err}"
                    )));
                }
            }
        }
        Ok(Self {
            base: ptr as *mut u8,
            size: alloc_size,
            entries,
        })
    }

    pub fn lookup(&self, target_va: usize) -> Option<usize> {
        self.entries.get(&target_va).copied()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn size_bytes(&self) -> usize {
        self.size
    }
}

impl Drop for CfgCallThunkTable {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe {
                let _ = VirtualFree(self.base as *mut c_void, 0, MEM_RELEASE);
            }
            self.base = std::ptr::null_mut();
        }
    }
}

struct GlobalCfgThunkPool {
    batches: Vec<CfgCallThunkTable>,
    map: BTreeMap<usize, usize>,
    singles: Vec<ExecutableSlab>,
}

static GLOBAL_CFG_THUNKS: OnceLock<Mutex<GlobalCfgThunkPool>> = OnceLock::new();

fn cfg_thunk_pool() -> &'static Mutex<GlobalCfgThunkPool> {
    GLOBAL_CFG_THUNKS.get_or_init(|| {
        Mutex::new(GlobalCfgThunkPool {
            batches: Vec::new(),
            map: BTreeMap::new(),
            singles: Vec::new(),
        })
    })
}

pub fn prewarm_cfg_call_thunks(targets: &[usize]) -> Result<usize, HooksError> {
    let mut pool = cfg_thunk_pool().lock();
    let missing: Vec<usize> = targets
        .iter()
        .copied()
        .filter(|&va| va != 0 && !pool.map.contains_key(&va))
        .collect();
    if missing.is_empty() {
        return Ok(0);
    }
    let table = CfgCallThunkTable::from_targets(&missing)?;
    let count = table.len();
    for (&target_va, &thunk_va) in &table.entries {
        pool.map.insert(target_va, thunk_va);
    }
    pool.batches.push(table);
    Ok(count)
}

pub fn make_cfg_call_thunk(target_va: usize) -> Result<usize, HooksError> {
    if target_va == 0 {
        return Err(HooksError::Cfg("cannot create CFG thunk for null target".to_owned()));
    }
    let mut pool = cfg_thunk_pool().lock();
    if let Some(&existing) = pool.map.get(&target_va) {
        return Ok(existing);
    }
    let mut stub = [0x90u8; CFG_THUNK_STRIDE];
    let jmp = encode_abs_jmp_x64(target_va as u64);
    stub[..ABS_JMP_LEN].copy_from_slice(&jmp);
    let slab = ExecutableSlab::allocate(&stub)?;
    let thunk_va = slab.address();
    pool.map.insert(target_va, thunk_va);
    pool.singles.push(slab);
    Ok(thunk_va)
}

pub fn build_entrypoint_trampoline_thunk(shim_va: u64, resume_entry_va: u64) -> Vec<u8> {
    let mut code = Vec::with_capacity(128);
    code.extend_from_slice(&[
        0x50,
        0x51,
        0x52,
        0x41, 0x50,
        0x41, 0x51,
        0x41, 0x52,
        0x41, 0x53,
        0x48, 0x83, 0xEC, 0x20,
        0x48, 0xB8,
    ]);
    code.extend_from_slice(&shim_va.to_le_bytes());
    code.extend_from_slice(&[
        0xFF, 0xD0,
        0x48, 0x83, 0xC4, 0x20,
        0x41, 0x5B,
        0x41, 0x5A,
        0x41, 0x59,
        0x41, 0x58,
        0x5A,
        0x59,
        0x58,
    ]);
    code.extend_from_slice(&encode_abs_jmp_x64(resume_entry_va));
    code
}

unsafe fn read_module_entry_rva(module_base: usize) -> Result<u32, HooksError> {
    let dos = unsafe { std::slice::from_raw_parts(module_base as *const u8, 0x40) };
    if u16::from_le_bytes([dos[0], dos[1]]) != 0x5A4D {
        return Err(HooksError::InvalidPe("invalid module MZ header".to_owned()));
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as usize;
    let nt = unsafe { std::slice::from_raw_parts((module_base + e_lfanew) as *const u8, 0x40) };
    if u32::from_le_bytes([nt[0], nt[1], nt[2], nt[3]]) != 0x0000_4550 {
        return Err(HooksError::InvalidPe("invalid module PE header".to_owned()));
    }
    let entry_rva = u32::from_le_bytes([nt[40], nt[41], nt[42], nt[43]]);
    if entry_rva == 0 {
        return Err(HooksError::InvalidPe("module has zero AddressOfEntryPoint".to_owned()));
    }
    Ok(entry_rva)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use windows::Win32::System::Memory::PAGE_EXECUTE;

    use super::*;

    #[test]
    fn readable_protection_and_rip_range_checks() {
        assert!(is_readable_protection(PAGE_READONLY.0));
        assert!(is_readable_protection(PAGE_READWRITE.0));
        assert!(is_readable_protection(PAGE_WRITECOPY.0));
        assert!(is_readable_protection(PAGE_EXECUTE_READ.0));
        assert!(is_readable_protection(PAGE_EXECUTE_READWRITE.0));
        assert!(is_readable_protection(PAGE_EXECUTE_WRITECOPY.0));
        assert!(!is_readable_protection(PAGE_NOACCESS.0));
        assert!(!is_readable_protection(PAGE_EXECUTE.0));
        assert!(!is_readable_protection(PAGE_READWRITE.0 | PAGE_GUARD.0));
        assert!(!is_readable_protection(PAGE_EXECUTE_READ.0 | PAGE_GUARD.0));

        assert!(!is_rip_in_range(0x1000, 0x1000, 0));
        assert!(!is_rip_in_range(0x0FFF, 0x1000, 14));
        assert!(is_rip_in_range(0x1000, 0x1000, 14));
        assert!(is_rip_in_range(0x100D, 0x1000, 14));
        assert!(!is_rip_in_range(0x100E, 0x1000, 14));
        assert!(is_rip_in_range(u64::MAX - 1, u64::MAX - 4, 16));
    }

    #[test]
    fn page_boundary_prologue_bounds_checks() {
        unsafe extern "C" fn dummy_detour() {}

        const PAGE_SIZE: usize = 4096;
        let reserved = unsafe {
            VirtualAlloc(None, PAGE_SIZE * 2, MEM_RESERVE, PAGE_NOACCESS)
        };
        assert!(!reserved.is_null(), "VirtualAlloc MEM_RESERVE failed");

        struct FreeOnDrop(*mut c_void);
        impl Drop for FreeOnDrop {
            fn drop(&mut self) {
                unsafe {
                    let _ = VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
        let _guard = FreeOnDrop(reserved);

        let committed = unsafe {
            VirtualAlloc(Some(reserved), PAGE_SIZE, MEM_COMMIT, PAGE_READWRITE)
        };
        assert_eq!(committed, reserved, "VirtualAlloc MEM_COMMIT first page failed");

        let base = reserved as usize;
        // Write 17 valid instructions (16 NOPs + RET) ending right at the page boundary.
        let valid_start = base + PAGE_SIZE - 17;
        let short_start = base + PAGE_SIZE - 8;
        let uncommitted_start = base + PAGE_SIZE;

        unsafe {
            let slice = std::slice::from_raw_parts_mut(valid_start as *mut u8, 17);
            slice[..16].fill(0x90);
            slice[16] = 0xC3;
            let mut old = PAGE_PROTECTION_FLAGS(0);
            VirtualProtect(reserved, PAGE_SIZE, PAGE_EXECUTE_READ, &mut old)
                .expect("VirtualProtect PAGE_EXECUTE_READ");
        }

        assert_eq!(
            readable_committed_len(short_start, 48).expect("8 readable bytes before boundary"),
            8
        );
        assert_eq!(
            readable_committed_len(valid_start, 48).expect("17 readable bytes before boundary"),
            17
        );
        assert!(
            readable_committed_len(uncommitted_start, 48).is_err(),
            "uncommitted page should fail bounds check"
        );

        let short_inline = unsafe { InlineDetour::new(short_start, dummy_detour as *const () as usize) };
        assert!(
            matches!(short_inline, Err(HooksError::Detour(_))),
            "short page-boundary prologue must fail cleanly with HooksError::Detour"
        );

        let short_entry = unsafe { EntryPointDetour::install_at_va(short_start, dummy_detour) };
        assert!(
            matches!(short_entry, Err(HooksError::Detour(_))),
            "short page-boundary entrypoint must fail cleanly with HooksError::Detour"
        );

        let valid_inline = unsafe { InlineDetour::new(valid_start, dummy_detour as *const () as usize) }
            .expect("17-byte prologue ending at page boundary should succeed");
        assert!(valid_inline.stolen_len() >= ABS_JMP_LEN);
        assert!(valid_inline.stolen_len() <= 17);
    }

    #[test]
    fn synchronized_entrypoint_restoration() {
        unsafe extern "C" fn noop_cb() {}

        let stub_code: &[u8] = &[
            0x48, 0x89, 0xC8, // mov rax, rcx
            0x48, 0x01, 0xD0, // add rax, rdx
            0x48, 0x83, 0xC0, 0x07, // add rax, 7
            0x90, 0x90, 0x90, 0x90,
            0x90, 0x90, 0x90, 0xC3, // ret
        ];
        let stub = ExecutableSlab::allocate(stub_code).expect("allocate entry stub");
        let entry_va = stub.address();

        let detour = unsafe { EntryPointDetour::install_at_va(entry_va, noop_cb) }
            .expect("install entrypoint detour");
        let stolen = detour.original_bytes().to_vec();
        assert!(stolen.len() >= ABS_JMP_LEN);

        let patched_prefix = unsafe { std::slice::from_raw_parts(entry_va as *const u8, 2) };
        assert_eq!(patched_prefix, &[0xFF, 0x25]);

        let thread_count = 4;
        let barrier = Arc::new(Barrier::new(thread_count));
        let mut handles = Vec::with_capacity(thread_count);
        for _ in 0..thread_count {
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                restore_entrypoint_prologue()
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("restoration thread should not panic")
                .expect("synchronized restoration should succeed");
        }

        let restored = unsafe { std::slice::from_raw_parts(entry_va as *const u8, stolen.len()) };
        assert_eq!(restored, stolen.as_slice());
        assert!(restore_entrypoint_prologue().is_ok());
    }

    #[test]
    fn executable_slab_frees_memory_on_cfg_registration_error() {
        let mut recorded_base = 0usize;
        let res = ExecutableSlab::allocate_with_cfg_registrar(&[0x90, 0xC3], |base, _size, _off| {
            recorded_base = base;
            Err(HooksError::Cfg("injected cfg failure".to_owned()))
        });
        assert!(matches!(res, Err(HooksError::Cfg(_))));
        assert_ne!(recorded_base, 0, "registrar should have received allocated base");

        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(recorded_base as *const c_void),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(queried, 0);
        assert_eq!(
            mbi.State, MEM_FREE,
            "ExecutableSlab::allocate must VirtualFree slab on CFG failure"
        );
    }

    #[test]
    fn inline_detour_retains_trampoline_on_drop() {
        unsafe extern "C" fn dummy_detour() {}

        let stub_code: &[u8] = &[
            0x90, 0x90, 0x90, 0x90,
            0x90, 0x90, 0x90, 0x90,
            0x90, 0x90, 0x90, 0x90,
            0x90, 0x90, 0x90, 0xC3,
        ];
        let target = ExecutableSlab::allocate(stub_code).expect("allocate target stub");
        let detour = unsafe { InlineDetour::new(target.address(), dummy_detour as *const () as usize) }
            .expect("create inline detour");
        detour.install().expect("install inline detour");

        let tramp_va = detour.trampoline_va();
        let retired_before = RETIRED_TRAMPOLINE_SLABS.lock().len();

        drop(detour);

        {
            let retired = RETIRED_TRAMPOLINE_SLABS.lock();
            assert!(retired.len() > retired_before);
            assert!(
                retired.iter().any(|slab| slab.address() == tramp_va),
                "dropped InlineDetour trampoline slab must be moved into retired list"
            );
        }

        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(tramp_va as *const c_void),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(queried, 0);
        assert_eq!(
            mbi.State, MEM_COMMIT,
            "retired trampoline page must remain committed after InlineDetour::drop"
        );
        assert!(is_readable_protection(mbi.Protect.0));

        let restored = unsafe { std::slice::from_raw_parts(target.address() as *const u8, stub_code.len()) };
        assert_eq!(restored, stub_code);
    }
}
