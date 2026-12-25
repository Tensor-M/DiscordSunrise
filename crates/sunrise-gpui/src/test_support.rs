//! Shared Phoenix test harnesses and FFI mock stubs.
//!
//! Compiled only under `#[cfg(test)]` or when the opt-in `test-support` feature
//! is enabled (via `[dev-dependencies]`), so production `sunrise_core.dll` and
//! `sunrise.exe` binaries contain zero test scaffolding.

use std::ffi::c_void;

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

/// Writes a static `SharedString` (`[tag=24, ptr, len]`) at `at`.
///
/// # Safety
/// `at` must point to at least 24 writable bytes, and `text` must remain live
/// for as long as any detour reads the encoded `SharedString`.
unsafe fn write_static_shared_string(at: *mut u8, text: &str) {
    unsafe {
        at.write(PHOENIX_SHARED_STRING_STATIC_FLAG);
        (at.add(8) as *mut *const u8).write(text.as_ptr());
        (at.add(16) as *mut usize).write(text.len());
    }
}

/// Writes a `PhoenixElementId` into a raw `Interactivity` pointer at
/// [`INTERACTIVITY_ELEMENT_ID_OFFSET`].
///
/// # Safety
/// `interactivity` must point to a valid, writable `Interactivity` buffer of at
/// least `INTERACTIVITY_ELEMENT_ID_OFFSET + 40` bytes, and any string slice in
/// `element_id` must outlive reads of the buffer.
pub unsafe fn write_phoenix_element_id(interactivity: *mut u8, element_id: PhoenixElementId<'_>) {
    unsafe {
        let id = interactivity.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        match element_id {
            PhoenixElementId::Named(name) => {
                id.write(PHOENIX_ELEMENT_ID_TAG_NAME);
                write_static_shared_string(id.add(8), name);
            }
            PhoenixElementId::Numbered(name, number) => {
                id.write(PHOENIX_ELEMENT_ID_TAG_NUMBERED);
                (id.add(8) as *mut u64).write(number);
                write_static_shared_string(id.add(16), name);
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
