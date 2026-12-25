use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use sunrise_abi::{DispatchPhase, GatewayEvent, GatewayEventRef, GatewayInterceptOutcome};
use sunrise_hooks::{
    GatewayInterceptor, GwLookup, dispatch_single_with_fns, set_gateway_interceptor,
};

struct CountingAlloc;

thread_local! {
    static TRACK_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
}
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACK_THIS_THREAD.with(Cell::get) {
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACK_THIS_THREAD.with(Cell::get) && new_size > layout.size() {
            ALLOC_BYTES.fetch_add(new_size - layout.size(), Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

struct BorrowCheckInterceptor {
    expected_name_ptr: usize,
    expected_json_ptr: usize,
    expected_json_len: usize,
    drop_event: bool,
    calls: AtomicUsize,
}

impl GatewayInterceptor for BorrowCheckInterceptor {
    fn intercept(&self, _event: &GatewayEvent) -> GatewayInterceptOutcome {
        panic!("dispatch_single_with_fns must invoke intercept_ref without allocating GatewayEvent");
    }

    fn intercept_ref(&self, event: GatewayEventRef<'_>) -> GatewayInterceptOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(event.name.as_ptr() as usize, self.expected_name_ptr);
        assert_eq!(event.payload_json.as_ptr() as usize, self.expected_json_ptr);
        assert_eq!(event.payload_json.len(), self.expected_json_len);
        if self.drop_event {
            GatewayInterceptOutcome::Drop
        } else {
            GatewayInterceptOutcome::Pass
        }
    }
}

static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn mock_orig(
    out: *mut u8,
    _state: *mut u8,
    _lookup: *const GwLookup,
    _json: *const u8,
    _len: usize,
) -> *mut u8 {
    ORIG_CALLS.fetch_add(1, Ordering::SeqCst);
    out
}

#[test]
fn dispatch_single_borrows_slices_with_zero_heap_allocations_on_pass() {
    let name = "GUILD_CREATE";
    let payload = format!(r#"{{"id":"1","pad":"{}"}}"#, "x".repeat(64 * 1024));
    let lookup = GwLookup {
        name_ptr: name.as_ptr(),
        name_len: name.len(),
        fn_ptr: 0x1000,
        domain_id: 7,
        _pad: [0; 7],
    };

    let interceptor = Arc::new(BorrowCheckInterceptor {
        expected_name_ptr: name.as_ptr() as usize,
        expected_json_ptr: payload.as_ptr() as usize,
        expected_json_len: payload.len(),
        drop_event: false,
        calls: AtomicUsize::new(0),
    });
    set_gateway_interceptor(Some(interceptor.clone()));

    let mut out = [0u8; 64];
    let mut phase = DispatchPhase::BeforeOrig;
    ORIG_CALLS.store(0, Ordering::SeqCst);

    // Warm up synthetic channel once before measuring.
    unsafe {
        dispatch_single_with_fns(
            mock_orig,
            None,
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            &lookup,
            payload.as_ptr(),
            payload.len(),
            &mut phase,
        );
    }

    ALLOC_BYTES.store(0, Ordering::SeqCst);
    TRACK_THIS_THREAD.with(|t| t.set(true));
    phase = DispatchPhase::BeforeOrig;
    unsafe {
        dispatch_single_with_fns(
            mock_orig,
            None,
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            &lookup,
            payload.as_ptr(),
            payload.len(),
            &mut phase,
        );
    }
    TRACK_THIS_THREAD.with(|t| t.set(false));

    assert_eq!(ALLOC_BYTES.load(Ordering::SeqCst), 0);
    assert_eq!(phase, DispatchPhase::AfterOrig);
    assert_eq!(ORIG_CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(interceptor.calls.load(Ordering::SeqCst), 2);

    // Also verify Drop still skips orig and writes SKIPPED_DISPATCH_SRET.
    let drop_interceptor = Arc::new(BorrowCheckInterceptor {
        expected_name_ptr: name.as_ptr() as usize,
        expected_json_ptr: payload.as_ptr() as usize,
        expected_json_len: payload.len(),
        drop_event: true,
        calls: AtomicUsize::new(0),
    });
    set_gateway_interceptor(Some(drop_interceptor));
    phase = DispatchPhase::BeforeOrig;
    out = [0u8; 64];
    unsafe {
        dispatch_single_with_fns(
            mock_orig,
            None,
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            &lookup,
            payload.as_ptr(),
            payload.len(),
            &mut phase,
        );
    }
    assert_eq!(phase, DispatchPhase::AfterOrig);
    assert_eq!(ORIG_CALLS.load(Ordering::SeqCst), 2);

    set_gateway_interceptor(None);
}
