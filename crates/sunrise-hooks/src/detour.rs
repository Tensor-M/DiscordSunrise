use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

use iced_x86::{BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, InstructionBlock};
use parking_lot::Mutex;
use windows::Win32::Foundation::ERROR_NOT_SUPPORTED;
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Memory::{
    CFG_CALL_TARGET_INFO, MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEM_RESERVE,
    MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS,
    PAGE_READWRITE, SetProcessValidCallTargets, VirtualAlloc, VirtualFree, VirtualProtect,
    VirtualQuery,
};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::error::HooksError;

pub const ABS_JMP_LEN: usize = 14;
const CFG_CALL_TARGET_VALID: usize = 0x0000_0001;

/// Zero-allocation, lock-free RAII guard that resets a `&'static AtomicUsize`
/// to `0` (`Ordering::Release`) on drop unless explicitly disarmed.
///
/// Declare guards before local [`InlineDetour`] values so Rust drops detours
/// (unpatching target code) before clearing published trampoline or helper statics.
pub struct StaticResetGuard {
    slot: &'static AtomicUsize,
    armed: bool,
}

impl StaticResetGuard {
    /// Creates a disarmed guard bound to `slot`. Call [`Self::store`] to publish
    /// a value and arm automatic rollback to `0` on drop.
    pub const fn disarmed(slot: &'static AtomicUsize) -> Self {
        Self { slot, armed: false }
    }

    /// Publishes `value` into the guarded static with `Ordering::Release` and
    /// arms the guard to reset it to `0` on drop.
    pub fn store(&mut self, value: usize) {
        self.slot.store(value, Ordering::Release);
        self.armed = true;
    }

    /// Disarms the guard so dropping it leaves the guarded static unchanged.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StaticResetGuard {
    fn drop(&mut self) {
        if self.armed {
            self.slot.store(0, Ordering::Release);
        }
    }
}

#[cfg(test)]
static FAIL_DETOUR_INSTALL_AFTER: AtomicUsize = AtomicUsize::new(usize::MAX);

#[cfg(test)]
pub(crate) static DETOUR_INSTALL_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) struct DetourInstallFailureGuard;

#[cfg(test)]
impl DetourInstallFailureGuard {
    pub(crate) fn fail_after(succeed_count: usize) -> Self {
        FAIL_DETOUR_INSTALL_AFTER.store(succeed_count, Ordering::Release);
        Self
    }
}

#[cfg(test)]
impl Drop for DetourInstallFailureGuard {
    fn drop(&mut self) {
        FAIL_DETOUR_INSTALL_AFTER.store(usize::MAX, Ordering::Release);
    }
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
            let _ = FlushInstructionCache(GetCurrentProcess(), Some(ptr), bytes.len());
        }
        register_cfg_valid_target(ptr as usize, alloc_size, 0)?;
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
    slab: ExecutableSlab,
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
        let alloc_size = 4096usize;
        let slab_ptr = virtual_alloc_near(Some(target_va), alloc_size);
        if slab_ptr.is_null() {
            return Err(HooksError::Detour("VirtualAlloc failed".to_owned()));
        }
        let probe_bytes = unsafe { std::slice::from_raw_parts(target_va as *const u8, 48) };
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
            let _ = FlushInstructionCache(
                GetCurrentProcess(),
                Some(slab_ptr),
                relocated.trampoline_bytes.len(),
            );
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
            slab: ExecutableSlab {
                base: slab_ptr as *mut u8,
                size: alloc_size,
            },
            installed: AtomicBool::new(false),
        })
    }

    pub fn trampoline_va(&self) -> usize {
        self.slab.address()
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
        #[cfg(test)]
        {
            let remaining = FAIL_DETOUR_INSTALL_AFTER.load(Ordering::Acquire);
            if remaining != usize::MAX {
                if remaining == 0 {
                    self.installed.store(false, Ordering::Release);
                    return Err(HooksError::Detour(
                        "simulated detour install failure".to_owned(),
                    ));
                }
                FAIL_DETOUR_INSTALL_AFTER.store(remaining - 1, Ordering::Release);
            }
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
        unsafe { write_protected_code(self.target_va, &self.original_bytes) }
    }
}

impl Drop for InlineDetour {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

pub unsafe fn write_protected_code(addr: usize, bytes: &[u8]) -> Result<(), HooksError> {
    let mut old = PAGE_PROTECTION_FLAGS(0);
    unsafe {
        VirtualProtect(
            addr as *const c_void,
            bytes.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        )
        .map_err(|e| HooksError::Detour(format!("VirtualProtect RWX failed: {e}")))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
        let mut discard = PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(addr as *const c_void, bytes.len(), old, &mut discard);
        let _ = FlushInstructionCache(GetCurrentProcess(), Some(addr as *const c_void), bytes.len());
    }
    let _ = register_cfg_valid_target(addr & !0xFFF, 4096, addr & 0xFFF);
    Ok(())
}

pub type EntryCallbackFn = unsafe extern "C" fn();

static ENTRY_VA: AtomicUsize = AtomicUsize::new(0);
static ENTRY_CALLBACK: AtomicUsize = AtomicUsize::new(0);
static ENTRY_ORIGINAL_LEN: AtomicUsize = AtomicUsize::new(0);
static mut ENTRY_ORIGINAL_BYTES: [u8; 32] = [0u8; 32];
static ENTRY_RESTORED: AtomicBool = AtomicBool::new(false);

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
        let probe = unsafe { std::slice::from_raw_parts(entry_va as *const u8, 32) };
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
        ENTRY_VA.store(entry_va, Ordering::Release);
        ENTRY_CALLBACK.store(callback as usize, Ordering::Release);
        ENTRY_ORIGINAL_LEN.store(stolen, Ordering::Release);
        ENTRY_RESTORED.store(false, Ordering::Release);
        unsafe {
            ENTRY_ORIGINAL_BYTES[..stolen].copy_from_slice(&original_bytes);
        }

        let thunk_bytes = build_entrypoint_trampoline_thunk(
            entrypoint_dispatch_shim as *const () as usize as u64,
            entry_va as u64,
        );
        let thunk_slab = ExecutableSlab::allocate(&thunk_bytes)?;

        let mut patch = vec![0x90u8; stolen];
        patch[..ABS_JMP_LEN].copy_from_slice(&encode_abs_jmp_x64(thunk_slab.address() as u64));
        unsafe {
            write_protected_code(entry_va, &patch)?;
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
    if ENTRY_RESTORED.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let entry_va = ENTRY_VA.load(Ordering::Acquire);
    let len = ENTRY_ORIGINAL_LEN.load(Ordering::Acquire);
    if entry_va == 0 || len == 0 || len > 32 {
        return Err(HooksError::Detour("entrypoint detour not initialized".to_owned()));
    }
    let mut copy = [0u8; 32];
    unsafe {
        copy[..len].copy_from_slice(&ENTRY_ORIGINAL_BYTES[..len]);
        write_protected_code(entry_va, &copy[..len])
    }
}

unsafe extern "C" fn entrypoint_dispatch_shim() {
    sunrise_abi::ffi_guard!(
        "entrypoint_dispatch_shim",
        {
            let _ = restore_entrypoint_prologue();
            let cb = ENTRY_CALLBACK.load(Ordering::Acquire);
            if cb != 0 {
                let f: EntryCallbackFn = unsafe { std::mem::transmute(cb) };
                unsafe { f() };
            }
        },
        fallback => ()
    )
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
pub(crate) struct TestTargetPage {
    base: *mut u8,
}

#[cfg(test)]
impl TestTargetPage {
    pub(crate) fn new_nops() -> Self {
        let ptr = unsafe {
            VirtualAlloc(
                None,
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        };
        assert!(!ptr.is_null(), "VirtualAlloc failed for TestTargetPage");
        unsafe {
            std::ptr::write_bytes(ptr as *mut u8, 0x90, 4096);
            *((ptr as *mut u8).add(4095)) = 0xC3;
        }
        Self {
            base: ptr as *mut u8,
        }
    }

    pub(crate) fn va(&self, offset: usize) -> usize {
        (self.base as usize) + offset
    }

    pub(crate) fn bytes(&self, offset: usize, len: usize) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.base.add(offset), len) }
    }
}

#[cfg(test)]
impl Drop for TestTargetPage {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe {
                let _ = VirtualFree(self.base as *mut c_void, 0, MEM_RELEASE);
            }
            self.base = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_reset_guard_resets_on_drop_and_preserves_when_disarmed() {
        static TEST_SLOT: AtomicUsize = AtomicUsize::new(0);

        // Disarmed guard does not touch an existing value when dropped.
        TEST_SLOT.store(0x1111, Ordering::Release);
        {
            let _guard = StaticResetGuard::disarmed(&TEST_SLOT);
        }
        assert_eq!(TEST_SLOT.load(Ordering::Acquire), 0x1111);

        // Armed guard resets the static to 0 on drop.
        {
            let mut guard = StaticResetGuard::disarmed(&TEST_SLOT);
            guard.store(0x2222);
            assert_eq!(TEST_SLOT.load(Ordering::Acquire), 0x2222);
        }
        assert_eq!(TEST_SLOT.load(Ordering::Acquire), 0);

        // Disarming after store preserves the stored value on drop.
        {
            let mut guard = StaticResetGuard::disarmed(&TEST_SLOT);
            guard.store(0x3333);
            guard.disarm();
        }
        assert_eq!(TEST_SLOT.load(Ordering::Acquire), 0x3333);
        TEST_SLOT.store(0, Ordering::Release);
    }
}
