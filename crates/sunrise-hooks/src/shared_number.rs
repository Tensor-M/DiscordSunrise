//! Lets Sunrise change a number that Discord's code reads.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows::Win32::System::Memory::{MEM_RELEASE, VirtualFree};

use crate::detour::{virtual_alloc_near, write_protected_code};
use crate::error::HooksError;

#[repr(C)]
struct Number {
    double: AtomicU64,
    float: AtomicU32,
}

/// A number of Sunrise's that some of Discord's instructions read instead of their own. They read
/// their own again once this is dropped.
pub struct SharedNumber {
    number: *const Number,
    /// Where each instruction keeps the distance to its number, and the one it had.
    sites: Vec<(usize, i32)>,
}

unsafe impl Send for SharedNumber {}
unsafe impl Sync for SharedNumber {}

impl SharedNumber {
    /// `floats` and `doubles` are where instructions keep the distance to the number they read,
    /// as their last four bytes. Nothing is changed unless all of them read `now`.
    ///
    /// # Safety
    /// The places have to be in code that is loaded.
    pub unsafe fn install(floats: &[usize], doubles: &[usize], now: f32) -> Result<Self, HooksError> {
        let own_number = |site: usize| {
            let distance = unsafe { std::ptr::read_unaligned(site as *const i32) };
            (distance, (site + 4).wrapping_add_signed(distance as isize))
        };
        let reads_now = floats.iter().all(|&site| {
            let own = unsafe { std::ptr::read_unaligned(own_number(site).1 as *const f32) };
            own == now
        }) && doubles.iter().all(|&site| {
            let own = unsafe { std::ptr::read_unaligned(own_number(site).1 as *const f64) };
            own == f64::from(now)
        });
        let first = floats.first().or(doubles.first());
        let Some(&first) = first.filter(|_| reads_now) else {
            return Err(HooksError::Detour("an instruction reads another number".to_owned()));
        };

        let page = virtual_alloc_near(Some(first), std::mem::size_of::<Number>());
        if page.is_null() {
            return Err(HooksError::Detour("VirtualAlloc failed".to_owned()));
        }
        let number = page as *const Number;
        let distances: Option<Vec<i32>> = floats
            .iter()
            .map(|&site| (site, page as usize + std::mem::offset_of!(Number, float)))
            .chain(doubles.iter().map(|&site| (site, page as usize)))
            .map(|(site, target)| i32::try_from(target as i64 - (site as i64 + 4)).ok())
            .collect();
        let Some(distances) = distances else {
            let _ = unsafe { VirtualFree(page as *mut c_void, 0, MEM_RELEASE) };
            return Err(HooksError::Detour("no free memory close to Discord's code".to_owned()));
        };

        let mut shared = Self {
            number,
            sites: Vec::new(),
        };
        shared.set(now);
        for (&site, distance) in floats.iter().chain(doubles).zip(distances) {
            let own = own_number(site).0;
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
        for &(site, own) in &self.sites {
            let _ = unsafe { write_protected_code(site, &own.to_le_bytes()) };
        }
        // The page stays. Discord may be in the middle of reading it.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detour::ExecutableSlab;

    const FLOAT_AT: usize = 0x40;
    const DOUBLE_AT: usize = 0x48;
    const DOUBLE_CODE_AT: usize = 0x20;

    /// `movss xmm0, [number]; ret` and `movsd xmm0, [number]; ret`, and where they keep the distance.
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
}
