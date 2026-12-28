use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS,
    PAGE_PROTECTION_FLAGS, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualFree,
    VirtualQuery,
};

use crate::detour::{virtual_alloc_near, write_protected_code};
use crate::error::HooksError;

fn is_readable_range(addr: usize, len: usize) -> bool {
    if addr == 0 || len == 0 {
        return false;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };
    let mut cursor = addr;
    while cursor < end {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(cursor as *const c_void),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.State != MEM_COMMIT || mbi.RegionSize == 0 {
            return false;
        }
        if (mbi.Protect.0 & (PAGE_GUARD.0 | PAGE_NOACCESS.0)) != 0 {
            return false;
        }
        let base_protect = PAGE_PROTECTION_FLAGS(mbi.Protect.0 & 0xFF);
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
        let Some(region_end) = (mbi.BaseAddress as usize).checked_add(mbi.RegionSize) else {
            return false;
        };
        if region_end <= cursor {
            return false;
        }
        cursor = region_end;
    }
    true
}

fn read_site_target(site: usize, target_len: usize) -> Option<(i32, usize)> {
    if !is_readable_range(site, std::mem::size_of::<i32>()) {
        return None;
    }
    let next_ip = site.checked_add(std::mem::size_of::<i32>())?;
    let distance = unsafe { std::ptr::read_unaligned(site as *const i32) };
    let target = next_ip.checked_add_signed(distance as isize)?;
    if !is_readable_range(target, target_len) {
        return None;
    }
    Some((distance, target))
}

fn compute_rip_displacement(site: usize, target: usize) -> Option<i32> {
    let next_ip = site.checked_add(std::mem::size_of::<i32>())?;
    let delta = (target as i128).checked_sub(next_ip as i128)?;
    i32::try_from(delta).ok()
}

#[repr(C)]
struct Number {
    double: AtomicU64,
    float: AtomicU32,
}

pub struct SharedNumber {
    number: *const Number,
    sites: Vec<(usize, i32)>,
}

unsafe impl Send for SharedNumber {}
unsafe impl Sync for SharedNumber {}

impl SharedNumber {
    pub unsafe fn install(floats: &[usize], doubles: &[usize], now: f32) -> Result<Self, HooksError> {
        let Some(&first) = floats.first().or(doubles.first()) else {
            return Err(HooksError::Detour("an instruction reads another number".to_owned()));
        };

        let mut original_distances = Vec::with_capacity(floats.len() + doubles.len());
        for &site in floats {
            let Some((distance, target)) = read_site_target(site, std::mem::size_of::<f32>())
            else {
                return Err(HooksError::Detour(
                    "unreadable float site or target".to_owned(),
                ));
            };
            let own = unsafe { std::ptr::read_unaligned(target as *const f32) };
            if own != now {
                return Err(HooksError::Detour("an instruction reads another number".to_owned()));
            }
            original_distances.push(distance);
        }
        for &site in doubles {
            let Some((distance, target)) = read_site_target(site, std::mem::size_of::<f64>())
            else {
                return Err(HooksError::Detour(
                    "unreadable double site or target".to_owned(),
                ));
            };
            let own = unsafe { std::ptr::read_unaligned(target as *const f64) };
            if own != f64::from(now) {
                return Err(HooksError::Detour("an instruction reads another number".to_owned()));
            }
            original_distances.push(distance);
        }

        let page = virtual_alloc_near(Some(first), std::mem::size_of::<Number>());
        if page.is_null() {
            return Err(HooksError::Detour("VirtualAlloc failed".to_owned()));
        }
        let number = page as *const Number;
        let float_target = (page as usize).checked_add(std::mem::offset_of!(Number, float));
        let distances: Option<Vec<i32>> = float_target.and_then(|float_target| {
            floats
                .iter()
                .map(|&site| (site, float_target))
                .chain(doubles.iter().map(|&site| (site, page as usize)))
                .map(|(site, target)| compute_rip_displacement(site, target))
                .collect()
        });
        let Some(distances) = distances else {
            let _ = unsafe { VirtualFree(page as *mut c_void, 0, MEM_RELEASE) };
            return Err(HooksError::Detour("no free memory close to Discord's code".to_owned()));
        };

        let mut shared = Self {
            number,
            sites: Vec::new(),
        };
        shared.set(now);
        for ((&site, own), distance) in floats
            .iter()
            .chain(doubles)
            .zip(original_distances)
            .zip(distances)
        {
            unsafe { write_protected_code(site, &distance.to_le_bytes())? };
            shared.sites.push((site, own));
        }
        Ok(shared)
    }

    pub fn set(&self, value: f32) {
        let number = unsafe { &*self.number };
        number.double.store(f64::from(value).to_bits(), Ordering::Release);
        number.float.store(value.to_bits(), Ordering::Release);
    }
}

impl Drop for SharedNumber {
    fn drop(&mut self) {
        let mut all_restored = true;
        for &(site, own) in &self.sites {
            if let Err(error) = unsafe { write_protected_code(site, &own.to_le_bytes()) } {
                all_restored = false;
                tracing::warn!(
                    site,
                    %error,
                    "failed to restore SharedNumber site; keeping page mapped"
                );
            }
        }
        if all_restored && !self.number.is_null() {
            unsafe {
                let _ = VirtualFree(self.number as *mut c_void, 0, MEM_RELEASE);
            }
            self.number = std::ptr::null();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detour::ExecutableSlab;
    use windows::Win32::System::Memory::{
        MEM_FREE, MEM_RESERVE, VirtualAlloc, VirtualProtect,
    };

    const FLOAT_AT: usize = 0x40;
    const DOUBLE_AT: usize = 0x48;
    const DOUBLE_CODE_AT: usize = 0x20;

    fn code(number: f32) -> (ExecutableSlab, usize, usize) {
        let mut bytes = [0xCC_u8; 0x50];
        let mut load = |at: usize, prefix: u8, target: usize| {
            bytes[at..at + 4].copy_from_slice(&[prefix, 0x0F, 0x10, 0x05]);
            bytes[at + 4..at + 8].copy_from_slice(&((target - at - 8) as i32).to_le_bytes());
            bytes[at + 8] = 0xC3;
        };
        load(0, 0xF3, FLOAT_AT);
        load(DOUBLE_CODE_AT, 0xF2, DOUBLE_AT);
        bytes[FLOAT_AT..FLOAT_AT + 4].copy_from_slice(&number.to_le_bytes());
        bytes[DOUBLE_AT..DOUBLE_AT + 8].copy_from_slice(&f64::from(number).to_le_bytes());
        let slab = ExecutableSlab::allocate(&bytes).expect("executable memory");
        let start = slab.address();
        (slab, start + 4, start + DOUBLE_CODE_AT + 4)
    }

    fn read(slab: &ExecutableSlab) -> (f32, f64) {
        let float: extern "C" fn() -> f32 = unsafe { std::mem::transmute(slab.address()) };
        let double: extern "C" fn() -> f64 =
            unsafe { std::mem::transmute(slab.address() + DOUBLE_CODE_AT) };
        (float(), double())
    }

    #[test]
    fn the_code_reads_the_shared_number_until_it_is_dropped() {
        let (slab, float, double) = code(200.0);
        assert_eq!(read(&slab), (200.0, 200.0));
        let shared = unsafe { SharedNumber::install(&[float], &[double], 200.0) }.expect("install");
        assert_eq!(read(&slab), (200.0, 200.0));
        shared.set(300.0);
        assert_eq!(read(&slab), (300.0, 300.0));
        drop(shared);
        assert_eq!(read(&slab), (200.0, 200.0));
    }

    #[test]
    fn code_that_reads_another_number_is_left_alone() {
        let (slab, float, double) = code(150.0);
        assert!(unsafe { SharedNumber::install(&[float], &[double], 200.0) }.is_err());
        assert_eq!(read(&slab), (150.0, 150.0));
        assert!(unsafe { SharedNumber::install(&[], &[], 200.0) }.is_err());
    }

    #[test]
    fn null_and_unreadable_sites_are_rejected() {
        assert!(unsafe { SharedNumber::install(&[0], &[], 200.0) }.is_err());
        assert!(unsafe { SharedNumber::install(&[], &[0], 200.0) }.is_err());
        assert!(unsafe { SharedNumber::install(&[usize::MAX], &[], 200.0) }.is_err());

        let noaccess = unsafe {
            VirtualAlloc(None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS)
        };
        assert!(!noaccess.is_null());
        assert!(unsafe { SharedNumber::install(&[noaccess as usize], &[], 200.0) }.is_err());
        assert!(unsafe { SharedNumber::install(&[], &[noaccess as usize], 200.0) }.is_err());
        let _ = unsafe { VirtualFree(noaccess, 0, MEM_RELEASE) };

        let guard = unsafe {
            VirtualAlloc(
                None,
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE | PAGE_GUARD,
            )
        };
        assert!(!guard.is_null());
        assert!(unsafe { SharedNumber::install(&[guard as usize], &[], 200.0) }.is_err());
        let _ = unsafe { VirtualFree(guard, 0, MEM_RELEASE) };
    }

    #[test]
    fn unreadable_rip_relative_target_is_rejected() {
        let pages = unsafe {
            VirtualAlloc(None, 8192, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
        };
        assert!(!pages.is_null());
        let base = pages as usize;

        // Protect the second page as PAGE_NOACCESS.
        let mut old = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            VirtualProtect(
                (base + 4096) as *const c_void,
                4096,
                PAGE_NOACCESS,
                &mut old,
            )
            .expect("protect second page");
        }

        // Target fully inside the PAGE_NOACCESS page.
        let disp_to_noaccess = (4096i32 - 4).to_le_bytes();
        unsafe {
            std::ptr::copy_nonoverlapping(disp_to_noaccess.as_ptr(), base as *mut u8, 4);
        }
        assert!(unsafe { SharedNumber::install(&[base], &[], 200.0) }.is_err());
        assert!(unsafe { SharedNumber::install(&[], &[base], 200.0) }.is_err());

        // Target spanning the page boundary between readable and PAGE_NOACCESS pages.
        let disp_crossing_boundary = (4094i32 - 4).to_le_bytes();
        unsafe {
            std::ptr::copy_nonoverlapping(disp_crossing_boundary.as_ptr(), base as *mut u8, 4);
        }
        assert!(!is_readable_range(base + 4094, std::mem::size_of::<f32>()));
        assert!(unsafe { SharedNumber::install(&[base], &[], 200.0) }.is_err());
        assert!(unsafe { SharedNumber::install(&[], &[base], 200.0) }.is_err());

        let _ = unsafe { VirtualFree(pages, 0, MEM_RELEASE) };
    }

    #[test]
    fn out_of_range_displacements_are_rejected() {
        let base = 0x1_0000_0000usize;
        let next_ip = base + 4;
        assert_eq!(
            compute_rip_displacement(base, next_ip + i32::MAX as usize),
            Some(i32::MAX)
        );
        assert_eq!(
            compute_rip_displacement(base, next_ip + i32::MAX as usize + 1),
            None
        );
        let min_distance = (i32::MAX as usize) + 1;
        assert_eq!(
            compute_rip_displacement(base, next_ip - min_distance),
            Some(i32::MIN)
        );
        assert_eq!(
            compute_rip_displacement(base, next_ip - min_distance - 1),
            None
        );
        assert_eq!(compute_rip_displacement(usize::MAX - 2, 0), None);
        assert_eq!(
            compute_rip_displacement(0x7fff_ffff_ffff_fff0, 0x8000_0000_0000_0000),
            Some(12)
        );
    }

    #[test]
    fn drop_frees_the_allocated_page() {
        let (slab, float, double) = code(200.0);
        let shared = unsafe { SharedNumber::install(&[float], &[double], 200.0) }.expect("install");
        let page = shared.number as *const c_void;

        let mut before = MEMORY_BASIC_INFORMATION::default();
        let queried_before = unsafe {
            VirtualQuery(
                Some(page),
                &mut before,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(queried_before, 0);
        assert_eq!(before.State, MEM_COMMIT);

        drop(shared);

        let mut after = MEMORY_BASIC_INFORMATION::default();
        let queried_after = unsafe {
            VirtualQuery(
                Some(page),
                &mut after,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(queried_after, 0);
        assert_eq!(after.State, MEM_FREE);
        assert_eq!(read(&slab), (200.0, 200.0));
    }
}
