use crate::error::RuntimeError;
use rquickjs::Ctx;
use rquickjs::allocator::{Allocator, RustAllocator};
use std::cell::Cell;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const SMALL_SIZE: usize = 4096;

thread_local! {
    static UNLIMITED: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn unlimited<T>(run: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            UNLIMITED.set(self.0);
        }
    }
    let _reset = Reset(UNLIMITED.replace(true));
    run()
}

#[derive(Clone)]
pub(super) struct PluginMemory {
    used: Arc<AtomicUsize>,
    collect_from: Arc<AtomicUsize>,
    limit: usize,
}

impl PluginMemory {
    pub(super) fn new(limit: usize) -> Self {
        let limit = if limit == 0 { usize::MAX } else { limit };
        Self {
            used: Arc::default(),
            collect_from: Arc::new(AtomicUsize::new(limit / 8 * 7)),
            limit,
        }
    }

    pub(super) fn allocator(&self) -> PluginAllocator {
        PluginAllocator(self.clone())
    }

    pub(super) fn is_over_limit(&self) -> bool {
        self.used.load(Ordering::Relaxed) > self.limit
    }

    pub(super) fn limit_error(&self) -> RuntimeError {
        RuntimeError::MemoryLimitExceeded {
            limit_bytes: self.limit,
        }
    }

    pub(super) fn make_room(&self, ctx: &Ctx<'_>) -> Result<(), RuntimeError> {
        if self.used.load(Ordering::Relaxed) >= self.collect_from.load(Ordering::Relaxed) {
            ctx.run_gc();
            let next = self.used.load(Ordering::Relaxed) + self.limit / 16;
            self.collect_from.store(next.max(self.limit / 8 * 7), Ordering::Relaxed);
        }
        if self.is_over_limit() {
            return Err(self.limit_error());
        }
        Ok(())
    }

    fn has_room(&self, before: usize, now: usize) -> bool {
        let others = self.used.load(Ordering::Relaxed) - before;
        now < SMALL_SIZE
            || now <= before
            || others.saturating_add(now) <= self.limit
            || UNLIMITED.get()
    }

    fn count(&self, before: usize, now: usize) {
        let used = self.used.load(Ordering::Relaxed);
        self.used.store(used - before + now, Ordering::Relaxed);
    }
}

pub(super) struct PluginAllocator(PluginMemory);

unsafe impl Allocator for PluginAllocator {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if !self.0.has_room(0, size) {
            return ptr::null_mut();
        }
        self.counted(RustAllocator.alloc(size), 0)
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        if !count.checked_mul(size).is_some_and(|size| self.0.has_room(0, size)) {
            return ptr::null_mut();
        }
        self.counted(RustAllocator.calloc(count, size), 0)
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        self.0.count(unsafe { RustAllocator::usable_size(ptr) }, 0);
        unsafe { RustAllocator.dealloc(ptr) }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        let old_size = unsafe { RustAllocator::usable_size(ptr) };
        if !self.0.has_room(old_size, new_size) {
            return ptr::null_mut();
        }
        self.counted(unsafe { RustAllocator.realloc(ptr, new_size) }, old_size)
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        unsafe { RustAllocator::usable_size(ptr) }
    }
}

impl PluginAllocator {
    fn counted(&self, ptr: *mut u8, old_size: usize) -> *mut u8 {
        if !ptr.is_null() {
            self.0.count(old_size, unsafe { RustAllocator::usable_size(ptr) });
        }
        ptr
    }
}
