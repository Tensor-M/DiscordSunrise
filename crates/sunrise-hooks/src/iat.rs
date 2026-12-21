use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};

use crate::error::HooksError;

pub fn current_exe_module_base() -> Result<usize, HooksError> {
    let hmod = unsafe { GetModuleHandleW(None) }
        .map_err(|e| HooksError::Iat(format!("GetModuleHandleW(None) failed: {e}")))?;
    Ok(hmod.0 as usize)
}

pub unsafe fn find_iat_slot(
    module_base: usize,
    dll_name: &str,
    fn_name: &str,
) -> Result<*mut usize, HooksError> {
    if module_base == 0 {
        return Err(HooksError::Iat("module_base is null".to_owned()));
    }
    let dos = unsafe { std::slice::from_raw_parts(module_base as *const u8, 0x40) };
    if u16::from_le_bytes([dos[0], dos[1]]) != 0x5A4D {
        return Err(HooksError::Iat("invalid MZ signature".to_owned()));
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as usize;
    let nt = unsafe { std::slice::from_raw_parts((module_base + e_lfanew) as *const u8, 0x120) };
    if u32::from_le_bytes([nt[0], nt[1], nt[2], nt[3]]) != 0x0000_4550 {
        return Err(HooksError::Iat("invalid PE signature".to_owned()));
    }
    let opt_off = 24usize;
    let import_dir_rva = u32::from_le_bytes([
        nt[opt_off + 120],
        nt[opt_off + 121],
        nt[opt_off + 122],
        nt[opt_off + 123],
    ]) as usize;
    if import_dir_rva == 0 {
        return Err(HooksError::Iat("module has no import directory".to_owned()));
    }

    let mut desc_ptr = (module_base + import_dir_rva) as *const u32;
    loop {
        let ilt_rva = unsafe { *desc_ptr } as usize;
        let name_rva = unsafe { *desc_ptr.add(3) } as usize;
        let iat_rva = unsafe { *desc_ptr.add(4) } as usize;
        if name_rva == 0 {
            break;
        }
        let dll = unsafe { read_cstr_ptr((module_base + name_rva) as *const u8) };
        if dll.eq_ignore_ascii_case(dll_name) {
            let lookup_rva = if ilt_rva != 0 { ilt_rva } else { iat_rva };
            let mut ilt_ptr = (module_base + lookup_rva) as *const u64;
            let mut iat_ptr = (module_base + iat_rva) as *mut usize;
            loop {
                let thunk = unsafe { *ilt_ptr };
                if thunk == 0 {
                    break;
                }
                if (thunk >> 63) == 0 {
                    let hint_name_rva = (thunk & 0x7FFF_FFFF) as usize;
                    let imp_name =
                        unsafe { read_cstr_ptr((module_base + hint_name_rva + 2) as *const u8) };
                    if imp_name == fn_name {
                        return Ok(iat_ptr);
                    }
                }
                ilt_ptr = unsafe { ilt_ptr.add(1) };
                iat_ptr = unsafe { iat_ptr.add(1) };
            }
        }
        desc_ptr = unsafe { desc_ptr.add(5) };
    }

    Err(HooksError::Iat(format!(
        "import {dll_name}!{fn_name} not found in module IAT"
    )))
}

pub unsafe fn find_iat_slots_any_dll(
    module_base: usize,
    dll_candidates: &[&str],
    fn_name: &str,
) -> Vec<*mut usize> {
    let mut slots = Vec::new();
    for &dll in dll_candidates {
        if let Ok(slot) = unsafe { find_iat_slot(module_base, dll, fn_name) } {
            slots.push(slot);
        }
    }
    slots
}

pub struct IatHook {
    slot: *mut usize,
    original: usize,
    active: AtomicBool,
}

unsafe impl Send for IatHook {}
unsafe impl Sync for IatHook {}

impl IatHook {
    pub unsafe fn install_slot(slot: *mut usize, replacement: usize) -> Result<Self, HooksError> {
        if slot.is_null() || replacement == 0 {
            return Err(HooksError::Iat("null IAT slot or replacement".to_owned()));
        }
        let mut old = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            VirtualProtect(
                slot as *const c_void,
                std::mem::size_of::<usize>(),
                PAGE_READWRITE,
                &mut old,
            )
            .map_err(|e| HooksError::Iat(format!("VirtualProtect IAT failed: {e}")))?;
        }
        let atomic_slot = unsafe { &*(slot as *const AtomicUsize) };
        let original = atomic_slot.swap(replacement, Ordering::SeqCst);
        let mut discard = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            let _ = VirtualProtect(
                slot as *const c_void,
                std::mem::size_of::<usize>(),
                old,
                &mut discard,
            );
        }
        Ok(Self {
            slot,
            original,
            active: AtomicBool::new(true),
        })
    }

    pub unsafe fn install(
        module_base: usize,
        dll_name: &str,
        fn_name: &str,
        replacement: usize,
    ) -> Result<Self, HooksError> {
        let slot = unsafe { find_iat_slot(module_base, dll_name, fn_name)? };
        unsafe { Self::install_slot(slot, replacement) }
    }

    pub fn original(&self) -> usize {
        self.original
    }

    pub fn remove(&self) -> Result<(), HooksError> {
        if !self.active.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        let mut old = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            VirtualProtect(
                self.slot as *const c_void,
                std::mem::size_of::<usize>(),
                PAGE_READWRITE,
                &mut old,
            )
            .map_err(|e| HooksError::Iat(format!("VirtualProtect restore IAT failed: {e}")))?;
        }
        let atomic_slot = unsafe { &*(self.slot as *const AtomicUsize) };
        atomic_slot.store(self.original, Ordering::SeqCst);
        let mut discard = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            let _ = VirtualProtect(
                self.slot as *const c_void,
                std::mem::size_of::<usize>(),
                old,
                &mut discard,
            );
        }
        Ok(())
    }
}

impl Drop for IatHook {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

#[derive(Default)]
pub struct IatHookTable {
    hooks: Vec<IatHook>,
}

impl IatHookTable {
    pub fn new() -> Self {
        Self { hooks: Vec::new() }
    }

    pub unsafe fn push_hook(&mut self, hook: IatHook) {
        self.hooks.push(hook);
    }

    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    pub fn rollback(&mut self) {
        while let Some(hook) = self.hooks.pop() {
            let _ = hook.remove();
        }
    }
}

unsafe fn read_cstr_ptr(ptr: *const u8) -> String {
    let mut len = 0usize;
    while len < 260 {
        if unsafe { *ptr.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf8_lossy(slice).into_owned()
}
