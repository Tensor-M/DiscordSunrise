use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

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
        let alloc_addr = make_cfg_call_thunk(module_base.wrapping_add(alloc_rva as usize))?;
        let dealloc_addr = make_cfg_call_thunk(module_base.wrapping_add(dealloc_rva as usize))?;
        let live_addr = module_base.wrapping_add(live_bytes_rva as usize);
        Ok(Self {
            alloc_fn: unsafe { std::mem::transmute::<usize, TrackingAllocFn>(alloc_addr) },
            dealloc_fn: unsafe { std::mem::transmute::<usize, TrackingDeallocFn>(dealloc_addr) },
            live_bytes_ptr: live_addr as *const AtomicU64,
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
        Ok(Self {
            alloc_fn,
            dealloc_fn,
            live_bytes_ptr,
        })
    }

    pub fn alloc(&self, size: usize, align: usize) -> Result<NonNull<u8>, HooksError> {
        if size == 0 || !align.is_power_of_two() {
            return Err(HooksError::Allocator(format!(
                "invalid allocation layout: size={size}, align={align}"
            )));
        }
        let ptr = unsafe { (self.alloc_fn)(size, align) };
        NonNull::new(ptr)
            .ok_or_else(|| HooksError::Allocator(format!("allocation failed for {size} bytes")))
    }

    pub unsafe fn dealloc(&self, ptr: NonNull<u8>, size: usize, align: usize) {
        if size == 0 || !align.is_power_of_two() {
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

static GLOBAL_ALLOC_FN: AtomicUsize = AtomicUsize::new(0);
static GLOBAL_DEALLOC_FN: AtomicUsize = AtomicUsize::new(0);
static GLOBAL_LIVE_BYTES_PTR: AtomicUsize = AtomicUsize::new(0);

pub fn register_global_allocator(bridge: TrackingAllocatorBridge) {
    GLOBAL_ALLOC_FN.store(bridge.alloc_fn as usize, Ordering::Release);
    GLOBAL_DEALLOC_FN.store(bridge.dealloc_fn as usize, Ordering::Release);
    GLOBAL_LIVE_BYTES_PTR.store(bridge.live_bytes_ptr as usize, Ordering::Release);
}

pub fn clear_global_allocator() {
    GLOBAL_ALLOC_FN.store(0, Ordering::Release);
    GLOBAL_DEALLOC_FN.store(0, Ordering::Release);
    GLOBAL_LIVE_BYTES_PTR.store(0, Ordering::Release);
}

pub fn global_allocator() -> Option<TrackingAllocatorBridge> {
    let alloc = GLOBAL_ALLOC_FN.load(Ordering::Acquire);
    let dealloc = GLOBAL_DEALLOC_FN.load(Ordering::Acquire);
    let live = GLOBAL_LIVE_BYTES_PTR.load(Ordering::Acquire);
    if alloc == 0 || dealloc == 0 || live == 0 {
        return None;
    }
    unsafe {
        TrackingAllocatorBridge::from_raw_fns(
            std::mem::transmute::<usize, TrackingAllocFn>(alloc),
            std::mem::transmute::<usize, TrackingDeallocFn>(dealloc),
            live as *const AtomicU64,
        )
        .ok()
    }
}
