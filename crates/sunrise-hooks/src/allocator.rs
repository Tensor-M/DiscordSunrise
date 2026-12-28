use std::alloc::Layout;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;

use crate::detour::make_cfg_call_thunk;
use crate::error::HooksError;

pub type TrackingAllocFn = unsafe extern "C" fn(size: usize, align: usize) -> *mut u8;
pub type TrackingDeallocFn = unsafe extern "C" fn(ptr: *mut u8, size: usize, align: usize);

#[derive(Debug, Clone, Copy)]
pub struct TrackingAllocatorBridge {
    alloc_fn: TrackingAllocFn,
    dealloc_fn: TrackingDeallocFn,
    live_bytes_ptr: *const AtomicU64,
}

unsafe impl Send for TrackingAllocatorBridge {}
unsafe impl Sync for TrackingAllocatorBridge {}

impl TrackingAllocatorBridge {
    pub unsafe fn from_resolved(
        module_base: usize,
        alloc_rva: u64,
        dealloc_rva: u64,
        live_bytes_rva: u64,
    ) -> Result<Self, HooksError> {
        if module_base == 0 || alloc_rva == 0 || dealloc_rva == 0 || live_bytes_rva == 0 {
            return Err(HooksError::Allocator(
                "allocator bridge requires non-zero base and resolved rvas".to_owned(),
            ));
        }
        let alloc_va = usize::try_from(alloc_rva)
            .ok()
            .and_then(|rva| module_base.checked_add(rva))
            .ok_or_else(|| HooksError::Allocator("alloc_rva address overflow".to_owned()))?;
        let dealloc_va = usize::try_from(dealloc_rva)
            .ok()
            .and_then(|rva| module_base.checked_add(rva))
            .ok_or_else(|| HooksError::Allocator("dealloc_rva address overflow".to_owned()))?;
        let live_addr = usize::try_from(live_bytes_rva)
            .ok()
            .and_then(|rva| module_base.checked_add(rva))
            .ok_or_else(|| HooksError::Allocator("live_bytes_rva address overflow".to_owned()))?;
        let live_bytes_ptr = live_addr as *const AtomicU64;
        if !live_bytes_ptr.is_aligned() {
            return Err(HooksError::Allocator(format!(
                "live_bytes_ptr is not aligned to {} bytes: {live_addr:#x}",
                std::mem::align_of::<AtomicU64>()
            )));
        }
        let alloc_addr = make_cfg_call_thunk(alloc_va)?;
        let dealloc_addr = make_cfg_call_thunk(dealloc_va)?;
        Ok(Self {
            alloc_fn: unsafe { std::mem::transmute::<usize, TrackingAllocFn>(alloc_addr) },
            dealloc_fn: unsafe { std::mem::transmute::<usize, TrackingDeallocFn>(dealloc_addr) },
            live_bytes_ptr,
        })
    }

    pub unsafe fn from_raw_fns(
        alloc_fn: TrackingAllocFn,
        dealloc_fn: TrackingDeallocFn,
        live_bytes_ptr: *const AtomicU64,
    ) -> Result<Self, HooksError> {
        if live_bytes_ptr.is_null() {
            return Err(HooksError::Allocator("live_bytes_ptr is null".to_owned()));
        }
        if !live_bytes_ptr.is_aligned() {
            return Err(HooksError::Allocator(format!(
                "live_bytes_ptr is not aligned to {} bytes: {:p}",
                std::mem::align_of::<AtomicU64>(),
                live_bytes_ptr
            )));
        }
        Ok(Self {
            alloc_fn,
            dealloc_fn,
            live_bytes_ptr,
        })
    }

    pub fn alloc(&self, size: usize, align: usize) -> Result<NonNull<u8>, HooksError> {
        if size == 0 || Layout::from_size_align(size, align).is_err() {
            return Err(HooksError::Allocator(format!(
                "invalid allocation layout: size={size}, align={align}"
            )));
        }
        let ptr = unsafe { (self.alloc_fn)(size, align) };
        NonNull::new(ptr)
            .ok_or_else(|| HooksError::Allocator(format!("allocation failed for {size} bytes")))
    }

    pub unsafe fn dealloc(&self, ptr: NonNull<u8>, size: usize, align: usize) {
        if size == 0 || Layout::from_size_align(size, align).is_err() {
            return;
        }
        unsafe {
            (self.dealloc_fn)(ptr.as_ptr(), size, align);
        }
    }

    pub fn alloc_bytes(&self, data: &[u8]) -> Result<TrackingAllocation, HooksError> {
        let len = data.len().max(1);
        let ptr = self.alloc(len, 1)?;
        if !data.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.as_ptr(), data.len());
            }
        }
        Ok(TrackingAllocation {
            bridge: *self,
            ptr,
            size: len,
            align: 1,
            logical_len: data.len(),
            owned: true,
        })
    }

    pub fn read_live_bytes(&self) -> u64 {
        unsafe { (*self.live_bytes_ptr).load(Ordering::Acquire) }
    }

    pub fn alloc_fn_addr(&self) -> usize {
        self.alloc_fn as usize
    }

    pub fn dealloc_fn_addr(&self) -> usize {
        self.dealloc_fn as usize
    }
}

pub struct TrackingAllocation {
    bridge: TrackingAllocatorBridge,
    ptr: NonNull<u8>,
    size: usize,
    align: usize,
    logical_len: usize,
    owned: bool,
}

impl TrackingAllocation {
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr()
    }

    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub fn len(&self) -> usize {
        self.logical_len
    }

    pub fn is_empty(&self) -> bool {
        self.logical_len == 0
    }

    pub fn into_raw(mut self) -> (*mut u8, usize, usize) {
        self.owned = false;
        (self.ptr.as_ptr(), self.logical_len, self.size)
    }
}

impl Drop for TrackingAllocation {
    fn drop(&mut self) {
        if self.owned {
            unsafe {
                self.bridge.dealloc(self.ptr, self.size, self.align);
            }
        }
    }
}

static GLOBAL_ALLOCATOR: RwLock<Option<TrackingAllocatorBridge>> = RwLock::new(None);

pub fn register_global_allocator(bridge: TrackingAllocatorBridge) {
    *GLOBAL_ALLOCATOR.write() = Some(bridge);
}

pub fn global_allocator() -> Option<TrackingAllocatorBridge> {
    *GLOBAL_ALLOCATOR.read()
}
