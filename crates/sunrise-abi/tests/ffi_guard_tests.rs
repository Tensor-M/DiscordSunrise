use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use sunrise_abi::{
    PANIC_LOG_INITIAL_BURST, PANIC_LOG_RATE_LIMIT_MS, PanicRateLimiter, ThreadLocalFlagGuard,
    caught_panic_count, ffi_guard,
};

thread_local! {
    static TEST_REENTRANT_FLAG: Cell<bool> = const { Cell::new(false) };
    static TEST_STATE_FLAG: Cell<bool> = const { Cell::new(false) };
}

static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn fake_orig_add(a: i32, b: i32) -> i32 {
    ORIG_CALLS.fetch_add(1, Ordering::Relaxed);
    a.wrapping_add(b)
}

unsafe extern "C" fn guarded_c_callback_with_default(should_panic: bool, val: i32) -> i32 {
    ffi_guard!(
        "test_guarded_c_callback_with_default",
        {
            if should_panic {
                panic!("injected hook panic with val={val}");
            }
            val * 2
        },
        fallback => -1
    )
}

unsafe extern "system" fn guarded_system_callback_delegates_orig(
    should_panic: bool,
    a: i32,
    b: i32,
) -> i32 {
    ffi_guard!(
        "test_guarded_system_callback_delegates_orig",
        {
            if should_panic {
                panic!("simulated layout drift");
            }
            a.wrapping_sub(b)
        },
        fallback => unsafe { fake_orig_add(a, b) }
    )
}

unsafe extern "C" fn guarded_reentrant_callback(should_panic: bool) -> i32 {
    ffi_guard!(
        "test_guarded_reentrant_callback",
        {
            let Some(_guard) = ThreadLocalFlagGuard::try_enter(&TEST_REENTRANT_FLAG) else {
                return 99;
            };
            assert!(TEST_REENTRANT_FLAG.get());
            if should_panic {
                panic!("panic while reentrancy flag is set");
            }
            42
        },
        fallback => -7
    )
}

unsafe extern "C" fn guarded_state_flag_callback(should_panic: bool) -> i32 {
    ffi_guard!(
        "test_guarded_state_flag_callback",
        {
            let _guard = ThreadLocalFlagGuard::set(&TEST_STATE_FLAG, true);
            assert!(TEST_STATE_FLAG.get());
            if should_panic {
                std::panic::panic_any(12345_u32);
            }
            7
        },
        fallback => 0
    )
}

static DONE_SLOT_ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn fake_done_slot_orig_add(a: i32, b: i32) -> i32 {
    DONE_SLOT_ORIG_CALLS.fetch_add(1, Ordering::Relaxed);
    a.wrapping_add(b)
}

unsafe extern "C" fn guarded_with_done_slot(
    panic_before_orig: bool,
    panic_after_orig: bool,
    a: i32,
    b: i32,
) -> i32 {
    ffi_guard!(
        "test_guarded_with_done_slot",
        |done| {
            if panic_before_orig {
                panic!("panic before invoking orig");
            }
            let res = unsafe { fake_done_slot_orig_add(a, b) };
            done.set(Some(res));
            if panic_after_orig {
                panic!("panic after invoking orig");
            }
            res
        },
        fallback => done.get().unwrap_or_else(|| unsafe { fake_done_slot_orig_add(a, b) })
    )
}

#[test]
fn ffi_guard_fast_path_and_default_fallback() {
    let before = caught_panic_count();
    assert_eq!(unsafe { guarded_c_callback_with_default(false, 21) }, 42);
    assert_eq!(caught_panic_count(), before);

    assert_eq!(unsafe { guarded_c_callback_with_default(true, 21) }, -1);
    assert!(caught_panic_count() > before);
}

#[test]
fn ffi_guard_delegates_to_original_function_on_panic() {
    let orig_before = ORIG_CALLS.load(Ordering::Relaxed);
    assert_eq!(
        unsafe { guarded_system_callback_delegates_orig(false, 10, 3) },
        7
    );
    assert_eq!(ORIG_CALLS.load(Ordering::Relaxed), orig_before);

    assert_eq!(
        unsafe { guarded_system_callback_delegates_orig(true, 10, 3) },
        13
    );
    assert_eq!(ORIG_CALLS.load(Ordering::Relaxed), orig_before + 1);
}

#[test]
fn raii_reentrancy_flag_resets_after_panic_unwind() {
    TEST_REENTRANT_FLAG.set(false);
    // Trigger panic while inside the guarded section; RAII guard must clear the flag.
    assert_eq!(unsafe { guarded_reentrant_callback(true) }, -7);
    assert!(
        !TEST_REENTRANT_FLAG.get(),
        "reentrancy flag must be cleared after panic unwind"
    );

    // Subsequent call must enter normally instead of being permanently stuck in reentrant mode.
    assert_eq!(unsafe { guarded_reentrant_callback(false) }, 42);
    assert!(!TEST_REENTRANT_FLAG.get());
}

#[test]
fn raii_state_flag_restores_previous_value_on_panic_and_nesting() {
    TEST_STATE_FLAG.set(false);
    assert_eq!(unsafe { guarded_state_flag_callback(true) }, 0);
    assert!(!TEST_STATE_FLAG.get());

    // Verify nested set restores outer `true` rather than blindly clearing to `false`.
    let _outer = ThreadLocalFlagGuard::set(&TEST_STATE_FLAG, true);
    assert!(TEST_STATE_FLAG.get());
    assert_eq!(unsafe { guarded_state_flag_callback(true) }, 0);
    assert!(
        TEST_STATE_FLAG.get(),
        "nested guard must restore outer true value"
    );
    drop(_outer);
    assert!(!TEST_STATE_FLAG.get());
}

#[test]
fn panic_rate_limiter_allows_initial_burst_then_throttles_until_window_elapses() {
    let limiter = PanicRateLimiter::new();

    for i in 1..=PANIC_LOG_INITIAL_BURST {
        assert_eq!(limiter.record_and_should_log(100 + i), Some((i, 0)));
    }

    // Within rate-limit window: suppressed.
    assert_eq!(limiter.record_and_should_log(100 + PANIC_LOG_INITIAL_BURST + 10), None);
    assert_eq!(limiter.record_and_should_log(100 + PANIC_LOG_INITIAL_BURST + 50), None);
    assert_eq!(limiter.total_panics(), PANIC_LOG_INITIAL_BURST + 2);

    // Once window elapses: logs again with suppressed count = 2.
    let after_window = 100 + PANIC_LOG_INITIAL_BURST + PANIC_LOG_RATE_LIMIT_MS;
    assert_eq!(
        limiter.record_and_should_log(after_window),
        Some((PANIC_LOG_INITIAL_BURST + 3, 2))
    );
}

#[test]
fn ffi_guard_done_slot_avoids_duplicate_orig_call_on_post_orig_panic() {
    let orig_before = DONE_SLOT_ORIG_CALLS.load(Ordering::Relaxed);

    // Normal path: orig called once.
    assert_eq!(unsafe { guarded_with_done_slot(false, false, 4, 5) }, 9);
    assert_eq!(DONE_SLOT_ORIG_CALLS.load(Ordering::Relaxed), orig_before + 1);

    // Panic before orig: fallback invokes orig once.
    assert_eq!(unsafe { guarded_with_done_slot(true, false, 6, 7) }, 13);
    assert_eq!(DONE_SLOT_ORIG_CALLS.load(Ordering::Relaxed), orig_before + 2);

    // Panic after orig: fallback returns recorded result without calling orig a second time.
    assert_eq!(unsafe { guarded_with_done_slot(false, true, 8, 9) }, 17);
    assert_eq!(DONE_SLOT_ORIG_CALLS.load(Ordering::Relaxed), orig_before + 3);
}
