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

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;

fn check_rva_range(rva: usize, len: usize, size_of_image: usize) -> bool {
    rva.checked_add(len)
        .is_some_and(|end| end <= size_of_image)
}

pub unsafe fn find_iat_slot(
    module_base: usize,
    dll_name: &str,
    fn_name: &str,
) -> Result<*mut usize, HooksError> {
    if module_base == 0 {
        return Err(HooksError::Iat("module_base is null".to_owned()));
    }
    if module_base.checked_add(0x40).is_none() {
        return Err(HooksError::Iat("DOS header address overflow".to_owned()));
    }
    let dos = unsafe { std::slice::from_raw_parts(module_base as *const u8, 0x40) };
    if u16::from_le_bytes([dos[0], dos[1]]) != IMAGE_DOS_SIGNATURE {
        return Err(HooksError::Iat("invalid MZ signature".to_owned()));
    }
    let e_lfanew_raw = i32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]);
    if e_lfanew_raw < 0x40 {
        return Err(HooksError::Iat("invalid e_lfanew offset".to_owned()));
    }
    let e_lfanew = e_lfanew_raw as usize;
    let nt_addr = module_base
        .checked_add(e_lfanew)
        .ok_or_else(|| HooksError::Iat("e_lfanew address overflow".to_owned()))?;
    let opt_addr = nt_addr
        .checked_add(24)
        .ok_or_else(|| HooksError::Iat("NT header address overflow".to_owned()))?;
    let nt_hdr = unsafe { std::slice::from_raw_parts(nt_addr as *const u8, 24) };
    if u32::from_le_bytes([nt_hdr[0], nt_hdr[1], nt_hdr[2], nt_hdr[3]]) != IMAGE_NT_SIGNATURE {
        return Err(HooksError::Iat("invalid PE signature".to_owned()));
    }
    let opt_size = u16::from_le_bytes([nt_hdr[20], nt_hdr[21]]) as usize;
    if opt_size < 2 {
        return Err(HooksError::Iat("optional header too small".to_owned()));
    }
    if opt_addr.checked_add(opt_size).is_none() {
        return Err(HooksError::Iat(
            "optional header address overflow".to_owned(),
        ));
    }
    let opt = unsafe { std::slice::from_raw_parts(opt_addr as *const u8, opt_size) };
    if u16::from_le_bytes([opt[0], opt[1]]) != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return Err(HooksError::Iat("expected PE32+ optional header".to_owned()));
    }
    if opt_size < 112 {
        return Err(HooksError::Iat("PE32+ optional header truncated".to_owned()));
    }
    let size_of_image = u32::from_le_bytes([opt[56], opt[57], opt[58], opt[59]]) as usize;
    let nt_end = e_lfanew
        .checked_add(24)
        .and_then(|v| v.checked_add(opt_size))
        .ok_or_else(|| HooksError::Iat("NT header size overflow".to_owned()))?;
    if size_of_image < nt_end || module_base.checked_add(size_of_image).is_none() {
        return Err(HooksError::Iat("invalid SizeOfImage".to_owned()));
    }
    let num_rvas = u32::from_le_bytes([opt[108], opt[109], opt[110], opt[111]]);
    if num_rvas <= 1 || opt_size < 128 {
        return Err(HooksError::Iat(
            "module has no import data directory".to_owned(),
        ));
    }
    let import_dir_rva = u32::from_le_bytes([opt[120], opt[121], opt[122], opt[123]]) as usize;
    if import_dir_rva == 0 {
        return Err(HooksError::Iat("module has no import directory".to_owned()));
    }
    if !check_rva_range(import_dir_rva, 20, size_of_image) {
        return Err(HooksError::Iat(
            "import directory RVA out of image bounds".to_owned(),
        ));
    }

    let mut desc_rva = import_dir_rva;
    while check_rva_range(desc_rva, 20, size_of_image) {
        let desc_ptr = (module_base + desc_rva) as *const u32;
        let ilt_rva = unsafe { std::ptr::read_unaligned(desc_ptr) } as usize;
        let name_rva = unsafe { std::ptr::read_unaligned(desc_ptr.add(3)) } as usize;
        let iat_rva = unsafe { std::ptr::read_unaligned(desc_ptr.add(4)) } as usize;
        if name_rva == 0 {
            break;
        }
        if iat_rva == 0 || name_rva >= size_of_image {
            desc_rva += 20;
            continue;
        }
        let dll = unsafe {
            read_cstr_ptr(
                (module_base + name_rva) as *const u8,
                size_of_image - name_rva,
            )
        };
        if dll.eq_ignore_ascii_case(dll_name) {
            let lookup_rva = if ilt_rva != 0 { ilt_rva } else { iat_rva };
            let mut cur_lookup_rva = lookup_rva;
            let mut cur_iat_rva = iat_rva;
            while check_rva_range(cur_lookup_rva, std::mem::size_of::<u64>(), size_of_image)
                && check_rva_range(cur_iat_rva, std::mem::size_of::<usize>(), size_of_image)
            {
                let thunk =
                    unsafe { std::ptr::read_unaligned((module_base + cur_lookup_rva) as *const u64) };
                if thunk == 0 {
                    break;
                }
                if (thunk >> 63) == 0 {
                    let hint_name_rva = (thunk & 0x7FFF_FFFF) as usize;
                    if let Some(imp_name_rva) = hint_name_rva.checked_add(2)
                        && imp_name_rva < size_of_image
                    {
                        let imp_name = unsafe {
                            read_cstr_ptr(
                                (module_base + imp_name_rva) as *const u8,
                                size_of_image - imp_name_rva,
                            )
                        };
                        if imp_name == fn_name {
                            return Ok((module_base + cur_iat_rva) as *mut usize);
                        }
                    }
                }
                cur_lookup_rva += std::mem::size_of::<u64>();
                cur_iat_rva += std::mem::size_of::<usize>();
            }
        }
        desc_rva += 20;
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

pub(crate) unsafe fn swap_iat_slot_prepublish(
    slot: *mut usize,
    replacement: usize,
    mut publish_original: impl FnMut(usize),
) -> usize {
    let atomic_slot = unsafe { &*(slot as *const AtomicUsize) };
    let pre_original = atomic_slot.load(Ordering::Acquire);
    publish_original(pre_original);
    let original = atomic_slot.swap(replacement, Ordering::SeqCst);
    if original != pre_original {
        publish_original(original);
    }
    original
}

impl IatHook {
    pub unsafe fn install_slot_with_publisher(
        slot: *mut usize,
        replacement: usize,
        publish_original: impl FnMut(usize),
    ) -> Result<Self, HooksError> {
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
        let original = unsafe { swap_iat_slot_prepublish(slot, replacement, publish_original) };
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

    pub unsafe fn install_slot(slot: *mut usize, replacement: usize) -> Result<Self, HooksError> {
        unsafe { Self::install_slot_with_publisher(slot, replacement, |_| {}) }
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

unsafe fn read_cstr_ptr(ptr: *const u8, max_len: usize) -> String {
    let limit = max_len.min(260);
    let mut len = 0usize;
    while len < limit {
        if unsafe { *ptr.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf8_lossy(slice).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepublish_runs_before_slot_swap() {
        let mut slot: usize = 0x1111_2222;
        let replacement: usize = 0x3333_4444;
        let published = AtomicUsize::new(0);
        let mut slot_during_publish = None;

        let slot_ptr: *mut usize = &mut slot;
        let orig = unsafe {
            swap_iat_slot_prepublish(slot_ptr, replacement, |addr| {
                // Observe the live slot value while publishing the original address.
                let live = (&*(slot_ptr as *const AtomicUsize)).load(Ordering::Acquire);
                slot_during_publish = Some(live);
                published.store(addr, Ordering::Release);
            })
        };

        assert_eq!(orig, 0x1111_2222);
        assert_eq!(slot_during_publish, Some(0x1111_2222));
        assert_eq!(published.load(Ordering::Acquire), 0x1111_2222);
        assert_eq!(slot, replacement);
    }

    #[test]
    fn install_slot_with_publisher_rejects_null_slot_without_publishing() {
        let mut called = false;
        let res = unsafe {
            IatHook::install_slot_with_publisher(std::ptr::null_mut(), 0x1234, |_| {
                called = true;
            })
        };
        assert!(res.is_err());
        assert!(!called);
    }

    #[test]
    fn install_slot_with_publisher_publishes_before_swapping() {
        let mut slot: usize = 0x5555_6666;
        let replacement: usize = 0x7777_8888;
        let published = AtomicUsize::new(0);
        let mut slot_during_publish = None;

        let slot_ptr: *mut usize = &mut slot;
        let hook = unsafe {
            IatHook::install_slot_with_publisher(slot_ptr, replacement, |addr| {
                let live = (&*(slot_ptr as *const AtomicUsize)).load(Ordering::Acquire);
                slot_during_publish = Some(live);
                published.store(addr, Ordering::Release);
            })
        }
        .expect("install_slot_with_publisher should succeed on stack slot");

        assert_eq!(slot_during_publish, Some(0x5555_6666));
        assert_eq!(published.load(Ordering::Acquire), 0x5555_6666);
        assert_eq!(hook.original(), 0x5555_6666);
        assert_eq!(slot, replacement);

        drop(hook);
        assert_eq!(slot, 0x5555_6666);
    }

    const TEST_E_LFANEW: usize = 0x80;
    const TEST_OPT_OFF: usize = TEST_E_LFANEW + 24;
    const TEST_OPT_SIZE: usize = 0xF0;

    fn write_u16(buf: &mut [u8], off: usize, val: u16) {
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn build_in_memory_pe(size_of_image: usize) -> Vec<u8> {
        let mut buf = vec![0u8; size_of_image];
        write_u16(&mut buf, 0, IMAGE_DOS_SIGNATURE);
        write_u32(&mut buf, 0x3C, TEST_E_LFANEW as u32);
        write_u32(&mut buf, TEST_E_LFANEW, IMAGE_NT_SIGNATURE);
        write_u16(&mut buf, TEST_E_LFANEW + 20, TEST_OPT_SIZE as u16);
        write_u16(&mut buf, TEST_OPT_OFF, IMAGE_NT_OPTIONAL_HDR64_MAGIC);
        write_u32(&mut buf, TEST_OPT_OFF + 56, size_of_image as u32);
        write_u32(&mut buf, TEST_OPT_OFF + 108, 16);
        // Import directory at RVA 0x200.
        write_u32(&mut buf, TEST_OPT_OFF + 120, 0x200);
        write_u32(&mut buf, TEST_OPT_OFF + 124, 40);

        // Descriptor 0 at 0x200: ILT=0x240, Name=0x280, IAT=0x260.
        write_u32(&mut buf, 0x200, 0x240);
        write_u32(&mut buf, 0x200 + 12, 0x280);
        write_u32(&mut buf, 0x200 + 16, 0x260);

        // ILT at 0x240: ordinal thunk at index 0, named thunk at index 1.
        write_u64(&mut buf, 0x240, (1u64 << 63) | 7);
        write_u64(&mut buf, 0x248, 0x2A0);
        write_u64(&mut buf, 0x250, 0);

        // IAT at 0x260.
        write_u64(&mut buf, 0x260, 0x1111_0000);
        write_u64(&mut buf, 0x268, 0x2222_0000);
        write_u64(&mut buf, 0x270, 0);

        // DLL name at 0x280.
        buf[0x280..0x28B].copy_from_slice(b"user32.dll\0");
        // Hint/Name at 0x2A0.
        buf[0x2A2..0x2AF].copy_from_slice(b"PeekMessageW\0");
        buf
    }

    #[test]
    fn find_iat_slot_resolves_valid_pe32_plus_and_skips_ordinals() {
        let mut img = build_in_memory_pe(0x400);
        let base = img.as_mut_ptr() as usize;
        let slot = unsafe { find_iat_slot(base, "USER32.DLL", "PeekMessageW") }
            .expect("should find named import after ordinal");
        assert_eq!(slot as usize, base + 0x268);
    }

    #[test]
    fn find_iat_slot_rejects_non_pe32_plus_magic() {
        let mut img = build_in_memory_pe(0x400);
        write_u16(&mut img, TEST_OPT_OFF, 0x010B); // PE32 instead of PE32+
        let err = unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }
            .unwrap_err();
        assert!(err.to_string().contains("PE32+"));
    }

    #[test]
    fn find_iat_slot_rejects_missing_import_data_directory() {
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, TEST_OPT_OFF + 108, 1); // NumberOfRvaAndSizes <= 1
        let err = unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }
            .unwrap_err();
        assert!(err.to_string().contains("import data directory"));
    }

    #[test]
    fn find_iat_slot_rejects_zero_iat_rva() {
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, 0x200, 0); // ilt_rva = 0
        write_u32(&mut img, 0x200 + 16, 0); // iat_rva = 0
        let res = unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") };
        assert!(res.is_err());

        // Also reject when ilt_rva != 0 but iat_rva == 0.
        write_u32(&mut img, 0x200, 0x240);
        let res = unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") };
        assert!(res.is_err());
    }

    #[test]
    fn find_iat_slot_rejects_out_of_image_rvas() {
        // Out-of-image import_dir_rva.
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, TEST_OPT_OFF + 120, 0x3F8);
        assert!(
            unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }.is_err()
        );

        // Out-of-image name_rva.
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, 0x200 + 12, 0x500);
        assert!(
            unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }.is_err()
        );

        // Out-of-image lookup_rva (ilt_rva).
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, 0x200, 0x500);
        assert!(
            unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }.is_err()
        );

        // Out-of-image iat_rva.
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, 0x200 + 16, 0x500);
        assert!(
            unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }.is_err()
        );

        // Out-of-image hint_name_rva + 2.
        let mut img = build_in_memory_pe(0x400);
        write_u64(&mut img, 0x248, 0x3FE);
        assert!(
            unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }.is_err()
        );

        // Unterminated DLL name at end of SizeOfImage must not read past SizeOfImage.
        let mut img = build_in_memory_pe(0x400);
        write_u32(&mut img, 0x200 + 12, 0x3FA);
        img[0x3FA..0x400].copy_from_slice(b"user32");
        assert!(
            unsafe { find_iat_slot(img.as_ptr() as usize, "user32.dll", "PeekMessageW") }.is_err()
        );
    }
}
