//! Shared Phoenix test harnesses and FFI mock stubs.
//!
//! Compiled only under `#[cfg(test)]` or when the opt-in `test-support` feature
//! is enabled (via `[dev-dependencies]`), so production `sunrise_core.dll` and
//! `sunrise.exe` binaries contain zero test scaffolding.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::thread::LocalKey;

use parking_lot::{Mutex, MutexGuard};
use sunrise_abi::ffi_guard;

use crate::dom_mutations::{
    DRAWABLE_DIV_INNER_OFFSET, INTERACTIVITY_ELEMENT_ID_OFFSET, read_div_children,
    sunrise_div_request_layout_detour,
};
use crate::prepaint::{
    DRAWABLE_DIV_BOUNDS_OFFSET, DRAWABLE_DIV_INTERACTIVITY_OFFSET, DRAWABLE_DIV_STATE_READY,
    sunrise_div_prepaint_detour, sunrise_stateful_div_paint_detour,
};
#[cfg(test)]
use crate::redraw::{AppRefMut, AppUpdateBindings};
use crate::scope_tree::{PHOENIX_ELEMENT_ID_TAG_NAME, PHOENIX_SHARED_STRING_STATIC_FLAG};
use crate::settings_shell::{PhoenixSharedString24, make_counted_shared_string_24};
use crate::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps};

/// Tag for Phoenix `ElementId::NamedInteger(SharedString, u64)` / numbered element IDs.
pub const PHOENIX_ELEMENT_ID_TAG_NUMBERED: u8 = 5;

/// Size in 64-bit words of a mock `Drawable<Div>` stack buffer (`0x22 * 8 = 0x110` bytes).
pub const DRAWABLE_DIV_BUFFER_WORDS: usize = 0x22;

/// Size in bytes of a mock `Drawable<Div>` stack buffer (`0x110` bytes).
pub const DRAWABLE_DIV_BUFFER_BYTES: usize = DRAWABLE_DIV_BUFFER_WORDS * std::mem::size_of::<u64>();

/// Size in bytes of a mock `Interactivity` stack buffer (`0x450` bytes).
pub const INTERACTIVITY_BUFFER_BYTES: usize = 0x450;

const _: () = assert!(DRAWABLE_DIV_BUFFER_BYTES >= DRAWABLE_DIV_INNER_OFFSET + PHOENIX_DIV_SIZE);
const _: () = assert!(INTERACTIVITY_BUFFER_BYTES >= INTERACTIVITY_ELEMENT_ID_OFFSET + 32);

/// ElementId payload to encode into a mock Phoenix `Interactivity` struct.
#[derive(Debug, Clone, Copy)]
pub enum PhoenixElementId<'a> {
    /// `ElementId::Name(SharedString)` (tag `2`).
    Named(&'a str),
    /// Numbered element ID (tag `5` with `u64` suffix and `SharedString` prefix).
    Numbered(&'a str, u64),
}

/// Writes a `SharedString` at `at` like Discord does: short text inline, longer text counted.
///
/// # Safety
/// `at` must point to at least 24 writable bytes aligned to 8.
unsafe fn write_shared_string(at: *mut u8, text: &str) {
    unsafe { at.cast::<PhoenixSharedString24>().write(make_counted_shared_string_24(text)) };
}

/// Writes a `PhoenixElementId` into a raw `Interactivity` pointer at
/// [`INTERACTIVITY_ELEMENT_ID_OFFSET`].
///
/// # Safety
/// `interactivity` must point to a valid, writable `Interactivity` buffer of at
/// least `INTERACTIVITY_ELEMENT_ID_OFFSET + 40` bytes.
pub unsafe fn write_phoenix_element_id(interactivity: *mut u8, element_id: PhoenixElementId<'_>) {
    unsafe {
        let id = interactivity.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        match element_id {
            PhoenixElementId::Named(name) => {
                id.write(PHOENIX_ELEMENT_ID_TAG_NAME);
                write_shared_string(id.add(8), name);
            }
            PhoenixElementId::Numbered(name, number) => {
                id.write(PHOENIX_ELEMENT_ID_TAG_NUMBERED);
                (id.add(8) as *mut u64).write(number);
                write_shared_string(id.add(16), name);
            }
        }
    }
}

/// Writes a static `ElementId::Name` into a mock `Interactivity` byte buffer at
/// [`INTERACTIVITY_ELEMENT_ID_OFFSET`].
pub fn write_static_element_id_in_interactivity(interactivity: &mut [u8], name: &str) {
    assert!(
        interactivity.len() >= INTERACTIVITY_ELEMENT_ID_OFFSET + 32,
        "interactivity buffer too small for ElementId at offset {INTERACTIVITY_ELEMENT_ID_OFFSET:#x}"
    );
    let base = INTERACTIVITY_ELEMENT_ID_OFFSET;
    interactivity[base] = PHOENIX_ELEMENT_ID_TAG_NAME;
    interactivity[base + 8] = PHOENIX_SHARED_STRING_STATIC_FLAG;
    interactivity[base + 16..base + 24].copy_from_slice(&(name.as_ptr() as usize).to_le_bytes());
    interactivity[base + 24..base + 32].copy_from_slice(&name.len().to_le_bytes());
}

/// Safe builder for invoking `sunrise_div_request_layout_detour` on a mock
/// `Drawable<Div>` backed by [`DRAWABLE_DIV_INNER_OFFSET`] and
/// [`INTERACTIVITY_ELEMENT_ID_OFFSET`].
pub struct DrawableDivLayoutBuilder<'a> {
    host: &'a dyn PhoenixHostOps,
    element_id: PhoenixElementId<'a>,
    passes: usize,
}

impl<'a> DrawableDivLayoutBuilder<'a> {
    /// Creates a new layout builder for a named `ElementId` (1 layout pass).
    pub fn named(host: &'a dyn PhoenixHostOps, name: &'a str) -> Self {
        Self::new(host, PhoenixElementId::Named(name))
    }

    /// Creates a new layout builder for a numbered `ElementId` (1 layout pass).
    pub fn numbered(host: &'a dyn PhoenixHostOps, name: &'a str, number: u64) -> Self {
        Self::new(host, PhoenixElementId::Numbered(name, number))
    }

    /// Creates a new layout builder for an arbitrary [`PhoenixElementId`].
    pub fn new(host: &'a dyn PhoenixHostOps, element_id: PhoenixElementId<'a>) -> Self {
        Self {
            host,
            element_id,
            passes: 1,
        }
    }

    /// Configures how many times `sunrise_div_request_layout_detour` is invoked
    /// on the same `Drawable<Div>` (e.g., `2` to verify idempotency).
    pub fn passes(mut self, passes: usize) -> Self {
        self.passes = passes;
        self
    }

    /// Allocates a mock `Div`, places it into a `Drawable<Div>` buffer at
    /// [`DRAWABLE_DIV_INNER_OFFSET`], invokes `sunrise_div_request_layout_detour`,
    /// reads the resulting child count, and releases the `Div` cleanly.
    pub fn run_layout(self) -> usize {
        let mut div = [0u8; PHOENIX_DIV_SIZE];
        self.host.gpui_div_new(&mut div);
        let mut drawable = [0u64; DRAWABLE_DIV_BUFFER_WORDS];
        let start = drawable.as_mut_ptr() as *mut u8;
        unsafe {
            let interactivity = *(div.as_ptr().add(8) as *const *mut u8);
            write_phoenix_element_id(interactivity, self.element_id);
            let inner = start.add(DRAWABLE_DIV_INNER_OFFSET);
            std::ptr::copy_nonoverlapping(div.as_ptr(), inner, PHOENIX_DIV_SIZE);
            for _ in 0..self.passes {
                sunrise_div_request_layout_detour(
                    start,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
            std::ptr::copy_nonoverlapping(inner, div.as_mut_ptr(), PHOENIX_DIV_SIZE);
        }
        let children = read_div_children(self.host, &div).len();
        let element = self.host.gpui_div_into_any(&mut div);
        self.host.release_any_element(element);
        children
    }
}

/// Safe harness for invoking `sunrise_div_prepaint_detour` and
/// `sunrise_stateful_div_paint_detour` with a mock ready `Drawable<Div>` and
/// `Interactivity` buffer.
pub struct MockPrepaintDiv<'a> {
    id: &'a str,
    bounds: [f32; 4],
}

impl<'a> MockPrepaintDiv<'a> {
    /// Creates a mock ready `Drawable<Div>` with the given static element ID
    /// and `[x, y, width, height]` bounds.
    pub fn new(id: &'a str, bounds: [f32; 4]) -> Self {
        Self { id, bounds }
    }

    fn build_buffers(&self) -> ([u8; INTERACTIVITY_BUFFER_BYTES], [u8; DRAWABLE_DIV_BUFFER_BYTES]) {
        let mut inter = [0u8; INTERACTIVITY_BUFFER_BYTES];
        write_static_element_id_in_interactivity(&mut inter, self.id);
        let mut drawable = [0u8; DRAWABLE_DIV_BUFFER_BYTES];
        drawable[0] = DRAWABLE_DIV_STATE_READY;
        for (i, side) in self.bounds.iter().enumerate() {
            let off = DRAWABLE_DIV_BOUNDS_OFFSET + i * 4;
            drawable[off..off + 4].copy_from_slice(&side.to_le_bytes());
        }
        (inter, drawable)
    }

    /// Invokes `sunrise_div_prepaint_detour` with `app` (may be null).
    pub fn prepaint(&self, app: *mut c_void) {
        let (inter, mut drawable) = self.build_buffers();
        drawable[DRAWABLE_DIV_INTERACTIVITY_OFFSET..DRAWABLE_DIV_INTERACTIVITY_OFFSET + 8]
            .copy_from_slice(&(inter.as_ptr() as usize).to_le_bytes());
        let mut sret = [0u8; 32];
        unsafe {
            sunrise_div_prepaint_detour(
                sret.as_mut_ptr(),
                drawable.as_mut_ptr(),
                std::ptr::null_mut(),
                app,
            );
        }
    }

    /// Invokes `sunrise_stateful_div_paint_detour` with `app` (may be null).
    pub fn stateful_paint(&self, app: *mut c_void) {
        let (inter, mut drawable) = self.build_buffers();
        drawable[DRAWABLE_DIV_INTERACTIVITY_OFFSET..DRAWABLE_DIV_INTERACTIVITY_OFFSET + 8]
            .copy_from_slice(&(inter.as_ptr() as usize).to_le_bytes());
        let mut sret = [0u8; 0x200];
        unsafe {
            sunrise_stateful_div_paint_detour(
                sret.as_mut_ptr(),
                drawable.as_mut_ptr(),
                std::ptr::null_mut(),
                app,
            );
        }
    }
}

/// Shared no-op `Div::request_layout` original-function mock for tests.
pub unsafe extern "C" fn mock_div_request_layout_noop(
    _drawable: *mut u8,
    _win: *mut c_void,
    _app: *mut c_void,
) {
    ffi_guard!("test_support::mock_div_request_layout_noop", {}, fallback => ());
}

/// Shared no-op `Div::prepaint` / `Stateful<Div>::paint` original-function mock for tests.
pub unsafe extern "C" fn mock_div_prepaint_noop(
    sret: *mut u8,
    _drawable: *mut u8,
    _win: *mut c_void,
    _app: *mut c_void,
) -> *mut u8 {
    ffi_guard!("test_support::mock_div_prepaint_noop", { sret }, fallback => sret)
}

/// Shared no-op `App::finish_update` mock for unit tests.
pub unsafe extern "C" fn mock_finish_update_noop(_app: *mut c_void) {
    ffi_guard!("test_support::mock_finish_update_noop", {}, fallback => ());
}

/// Shared no-op `AppRefMut` drop mock for unit tests.
#[cfg(test)]
pub(crate) unsafe extern "C" fn mock_drop_borrow_noop(_guard: *const AppRefMut) {
    ffi_guard!("test_support::mock_drop_borrow_noop", {}, fallback => ());
}

/// Shared `accounts(app)` mock returning `app as usize`.
pub unsafe extern "C" fn mock_accounts_identity(app: *mut c_void) -> usize {
    ffi_guard!("test_support::mock_accounts_identity", { app as usize }, fallback => 0)
}

/// Shared `accounts(app)` mock returning `0` (no accounts).
pub unsafe extern "C" fn mock_accounts_null(_app: *mut c_void) -> usize {
    ffi_guard!("test_support::mock_accounts_null", { 0 }, fallback => 0)
}

/// Shared `first_account(accounts)` mock returning `accounts`.
pub unsafe extern "C" fn mock_first_account_identity(accounts: usize) -> usize {
    ffi_guard!("test_support::mock_first_account_identity", { accounts }, fallback => 0)
}

/// Shared `first_account(accounts)` mock returning `0` (none).
pub unsafe extern "C" fn mock_first_account_null(_accounts: usize) -> usize {
    ffi_guard!("test_support::mock_first_account_null", { 0 }, fallback => 0)
}

/// Shared `account_generation(client)` mock returning `0`.
pub unsafe extern "C" fn mock_generation_zero(_client: usize) -> u64 {
    ffi_guard!("test_support::mock_generation_zero", { 0 }, fallback => 0)
}

/// Returns a default no-op [`AppUpdateBindings`] backed by the shared redraw mocks.
#[cfg(test)]
pub(crate) fn mock_app_update_bindings() -> AppUpdateBindings {
    AppUpdateBindings {
        pending_updates_off: 0,
        finish_update: mock_finish_update_noop,
        drop_borrow: mock_drop_borrow_noop,
    }
}

/// Shared mutex for serializing unit and integration tests that mutate global
/// detour pointers, hook flags, or the shared Phoenix string pool.
pub static GLOBAL_DETOUR_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Acquires [`GLOBAL_DETOUR_TEST_LOCK`] to serialize global detour tests.
pub fn lock_global_detour_tests() -> MutexGuard<'static, ()> {
    GLOBAL_DETOUR_TEST_LOCK.lock()
}

/// RAII guard that swaps an [`AtomicPtr`] to a temporary value and restores
/// the previous pointer on drop.
pub struct AtomicPtrGuard<'a, T> {
    target: &'a AtomicPtr<T>,
    prev: *mut T,
}

impl<'a, T> AtomicPtrGuard<'a, T> {
    /// Swaps `target` to `new_ptr` (`Ordering::AcqRel`) and restores the
    /// previous pointer (`Ordering::Release`) when dropped.
    pub fn swap(target: &'a AtomicPtr<T>, new_ptr: *mut T) -> Self {
        let prev = target.swap(new_ptr, Ordering::AcqRel);
        Self { target, prev }
    }
}

impl<T> Drop for AtomicPtrGuard<'_, T> {
    fn drop(&mut self) {
        self.target.store(self.prev, Ordering::Release);
    }
}

/// RAII guard that swaps an [`AtomicBool`] to a temporary value and restores
/// the previous boolean on drop.
pub struct AtomicBoolGuard<'a> {
    target: &'a AtomicBool,
    prev: bool,
}

impl<'a> AtomicBoolGuard<'a> {
    /// Swaps `target` to `new_val` (`Ordering::AcqRel`) and restores the
    /// previous boolean (`Ordering::Release`) when dropped.
    pub fn swap(target: &'a AtomicBool, new_val: bool) -> Self {
        let prev = target.swap(new_val, Ordering::AcqRel);
        Self { target, prev }
    }
}

impl Drop for AtomicBoolGuard<'_> {
    fn drop(&mut self) {
        self.target.store(self.prev, Ordering::Release);
    }
}

/// RAII guard that replaces a `thread_local!` [`Cell`] value and restores the
/// previous value on drop.
pub struct ThreadLocalCellGuard<T: Copy + 'static> {
    key: &'static LocalKey<Cell<T>>,
    prev: T,
}

impl<T: Copy + 'static> ThreadLocalCellGuard<T> {
    /// Replaces `key`'s value with `new_val` and restores the previous value
    /// when dropped.
    pub fn replace(key: &'static LocalKey<Cell<T>>, new_val: T) -> Self {
        let prev = key.with(|cell| cell.replace(new_val));
        Self { key, prev }
    }
}

impl<T: Copy + 'static> Drop for ThreadLocalCellGuard<T> {
    fn drop(&mut self) {
        self.key.with(|cell| cell.set(self.prev));
    }
}

thread_local! {
    static CAPTURED_FFI_MOCK_PANIC: RefCell<Option<Box<dyn Any + Send + 'static>>> =
        const { RefCell::new(None) };
}

/// Executes an `extern "C"` test mock body inside [`catch_unwind`], storing the
/// first captured panic payload in thread-local state and returning `fallback`
/// across the FFI boundary so Rust 2024 does not abort the test binary.
pub fn catch_ffi_mock_panic<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            CAPTURED_FFI_MOCK_PANIC.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.is_none() {
                    *slot = Some(payload);
                }
            });
            fallback
        }
    }
}

/// Takes any panic payload captured by [`catch_ffi_mock_panic`] on the current thread.
pub fn take_captured_ffi_mock_panic() -> Option<Box<dyn Any + Send + 'static>> {
    CAPTURED_FFI_MOCK_PANIC.with(|slot| slot.borrow_mut().take())
}

/// Resumes unwinding on the Rust side if any `extern "C"` test mock captured a
/// panic on the current thread.
pub fn assert_no_ffi_mock_panic() {
    if let Some(payload) = take_captured_ffi_mock_panic() {
        resume_unwind(payload);
    }
}

/// RAII scope guard that clears any stale captured mock panic on entry and
/// resumes unwinding on drop if an `extern "C"` test mock panicked during the
/// scope (unless the thread is already unwinding to avoid double-panics).
pub struct FfiMockPanicGuard {
    _not_send: PhantomData<*const ()>,
}

impl FfiMockPanicGuard {
    /// Begins a guarded scope for `extern "C"` test mocks on the current thread.
    pub fn new() -> Self {
        let _ = take_captured_ffi_mock_panic();
        Self {
            _not_send: PhantomData,
        }
    }

    /// Explicitly checks for a captured mock panic without waiting for drop.
    pub fn assert_none(&self) {
        assert_no_ffi_mock_panic();
    }
}

impl Default for FfiMockPanicGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FfiMockPanicGuard {
    fn drop(&mut self) {
        let captured = take_captured_ffi_mock_panic();
        if !std::thread::panicking() {
            if let Some(payload) = captured {
                resume_unwind(payload);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panic_message(payload: Box<dyn Any + Send + 'static>) -> String {
        if let Some(msg) = payload.downcast_ref::<&'static str>() {
            (*msg).to_owned()
        } else if let Some(msg) = payload.downcast_ref::<String>() {
            msg.clone()
        } else {
            "<non-string panic payload>".to_owned()
        }
    }

    #[test]
    fn ffi_mock_panic_is_captured_without_aborting_and_resumed_on_rust_side() {
        unsafe extern "C" fn panicking_mock(input: usize) -> usize {
            catch_ffi_mock_panic(usize::MAX, || {
                assert_eq!(input, 42, "mock expected 42");
                input
            })
        }

        // Passing case returns the computed value with no captured panic.
        {
            let _guard = FfiMockPanicGuard::new();
            assert_eq!(unsafe { panicking_mock(42) }, 42);
        }

        // Failing case returns the fallback across FFI without aborting, and
        // FfiMockPanicGuard resumes unwinding on drop with the original message.
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = FfiMockPanicGuard::new();
            let ret = unsafe { panicking_mock(7) };
            assert_eq!(ret, usize::MAX);
        }));
        let err = result.expect_err("guard must resume captured FFI mock panic");
        let msg = panic_message(err);
        assert!(
            msg.contains("mock expected 42"),
            "unexpected panic message: {msg}"
        );
        assert!(
            take_captured_ffi_mock_panic().is_none(),
            "captured panic slot must be drained after resume"
        );
    }

    #[test]
    fn ffi_mock_panic_guard_avoids_double_panic_while_unwinding() {
        unsafe extern "C" fn always_panics() -> u8 {
            catch_ffi_mock_panic(0, || panic!("mock failure"))
        }

        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = FfiMockPanicGuard::new();
            assert_eq!(unsafe { always_panics() }, 0);
            panic!("rust-side failure");
        }));
        let err = result.expect_err("outer panic should unwind cleanly without aborting");
        let msg = panic_message(err);
        assert!(
            msg.contains("rust-side failure"),
            "expected outer panic message, got: {msg}"
        );
        assert!(
            take_captured_ffi_mock_panic().is_none(),
            "stale mock panic must be cleared even when dropping during unwind"
        );
    }

    #[test]
    fn raii_detour_guards_restore_previous_values_on_exit_and_panic() {
        static TEST_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
        static TEST_BOOL: AtomicBool = AtomicBool::new(false);
        thread_local! {
            static TEST_FLAG: Cell<bool> = const { Cell::new(false) };
        }

        let original_ptr = 0x1000 as *mut c_void;
        let swapped_ptr = 0x2000 as *mut c_void;
        TEST_PTR.store(original_ptr, Ordering::Release);
        TEST_BOOL.store(false, Ordering::Release);
        TEST_FLAG.with(|flag| flag.set(false));

        // Normal exit restores all three values.
        {
            let _ptr_guard = AtomicPtrGuard::swap(&TEST_PTR, swapped_ptr);
            let _bool_guard = AtomicBoolGuard::swap(&TEST_BOOL, true);
            let _flag_guard = ThreadLocalCellGuard::replace(&TEST_FLAG, true);

            assert_eq!(TEST_PTR.load(Ordering::Acquire), swapped_ptr);
            assert!(TEST_BOOL.load(Ordering::Acquire));
            assert!(TEST_FLAG.with(Cell::get));
        }
        assert_eq!(TEST_PTR.load(Ordering::Acquire), original_ptr);
        assert!(!TEST_BOOL.load(Ordering::Acquire));
        assert!(!TEST_FLAG.with(Cell::get));

        // Panic unwind also restores all three values.
        let res = catch_unwind(AssertUnwindSafe(|| {
            let _ptr_guard = AtomicPtrGuard::swap(&TEST_PTR, swapped_ptr);
            let _bool_guard = AtomicBoolGuard::swap(&TEST_BOOL, true);
            let _flag_guard = ThreadLocalCellGuard::replace(&TEST_FLAG, true);
            panic!("simulated assertion failure");
        }));
        assert!(res.is_err());
        assert_eq!(TEST_PTR.load(Ordering::Acquire), original_ptr);
        assert!(!TEST_BOOL.load(Ordering::Acquire));
        assert!(!TEST_FLAG.with(Cell::get));
    }
}
