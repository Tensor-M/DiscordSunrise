use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use sunrise_abi::LocatorTable;
use sunrise_gpui::seams::{SeamCoordinator, register_global_seam_coordinator};
use sunrise_gpui::theme_tokens::{
    DEFAULT_MANA_PALETTE_SIZE, FnManaPaletteGetToken, ManaThemeTokens, current_live_tokens_arc,
    install_mana_palette_token_fn, live_base_tokens_arc, native_tokens_for_tests,
    on_theme_frame_committed, record_live_cx_theme, reset_theme_sync_state_for_tests,
    reset_virtual_query_call_count, set_live_palette_ptr_for_tests,
    set_reduced_motion_override_for_tests, sync_live_tokens_if_changed,
    sync_tokens_from_live_palette, virtual_query_call_count,
};

struct CountingAllocator;

thread_local! {
    static COUNT_ALLOCS: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNT_ALLOCS.with(|enabled| {
            if enabled.get() {
                THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        COUNT_ALLOCS.with(|enabled| {
            if enabled.get() {
                THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAllocator = CountingAllocator;

fn measure_allocations<T>(f: impl FnOnce() -> T) -> (T, usize) {
    THREAD_ALLOC_COUNT.with(|c| c.set(0));
    COUNT_ALLOCS.with(|e| e.set(true));
    let out = f();
    COUNT_ALLOCS.with(|e| e.set(false));
    let count = THREAD_ALLOC_COUNT.with(Cell::get);
    (out, count)
}

static THEME_TEST_LOCK: Mutex<()> = Mutex::new(());

const NAMED_QUERY_TOKENS: &[&str] = &[
    "background-base-lower",
    "background-base-low",
    "background-base-lowest",
    "background-mod-subtle",
    "background-surface-high",
    "background-surface-higher",
    "background-surface-highest",
    "interactive-background-hover",
    "modal-background",
    "modal-footer-background",
    "background-scrim",
    "input-background-default",
    "text-default",
    "text-subtle",
    "text-muted",
    "interactive-text-default",
    "interactive-text-hover",
    "border-subtle",
    "border-normal",
    "border-strong",
    "border-focus",
    "control-primary-background-default",
    "control-primary-background-hover",
    "status-positive",
    "status-warning",
    "status-danger",
];

fn slot_index_for_kebab(name: &str) -> Option<usize> {
    if let Some(i) = NAMED_QUERY_TOKENS.iter().position(|&k| k == name) {
        return Some(i);
    }
    native_tokens_for_tests()
        .iter()
        .position(|&(_, kebab, _)| kebab == name)
        .map(|i| NAMED_QUERY_TOKENS.len() + i)
}

fn color_for_slot(slot: usize, seed: u8) -> [u8; 4] {
    [
        ((slot as u8).wrapping_mul(7).wrapping_add(seed)).max(1),
        ((slot as u8).wrapping_mul(13).wrapping_add(31)).max(1),
        ((slot as u8).wrapping_mul(19).wrapping_add(67)).max(1),
        0xFF,
    ]
}

fn fill_mock_palette(buf: &mut [u8], base_offset: usize, seed: u8) {
    let total_slots = NAMED_QUERY_TOKENS.len() + native_tokens_for_tests().len();
    for slot in 0..total_slots {
        let off = base_offset + slot * 4;
        assert!(off + 4 <= buf.len());
        let packed = u32::from_be_bytes(color_for_slot(slot, seed));
        buf[off..off + 4].copy_from_slice(&packed.to_ne_bytes());
    }
}

unsafe extern "C" fn mock_get_token(
    palette: *const c_void,
    name_ptr: *const u8,
    name_len: usize,
) -> *const u32 {
    if palette.is_null() || name_ptr.is_null() {
        return std::ptr::null();
    }
    let name_bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let Ok(name) = std::str::from_utf8(name_bytes) else {
        return std::ptr::null();
    };
    let Some(slot) = slot_index_for_kebab(name) else {
        return std::ptr::null();
    };
    unsafe { (palette as *const u8).add(slot * 4) as *const u32 }
}

unsafe extern "C" fn mock_get_token_plus_10_only(
    palette: *const c_void,
    name_ptr: *const u8,
    name_len: usize,
) -> *const u32 {
    // Only treat the palette as valid if its first u32 has a magic marker (placed at +0x10).
    let first = unsafe { std::ptr::read_unaligned(palette as *const u32) };
    if first == 0 {
        return std::ptr::null();
    }
    unsafe { mock_get_token(palette, name_ptr, name_len) }
}

unsafe extern "C" fn mock_get_token_out_of_bounds(
    palette: *const c_void,
    _name_ptr: *const u8,
    _name_len: usize,
) -> *const u32 {
    unsafe { (palette as *const u8).add(DEFAULT_MANA_PALETTE_SIZE - 2) as *const u32 }
}

#[test]
fn native_tokens_precomputed_kebab_names_are_exact_and_sorted() {
    let entries = native_tokens_for_tests();
    assert_eq!(entries.len(), 138);
    for window in entries.windows(2) {
        assert!(
            window[0].0 < window[1].0,
            "NATIVE_TOKENS must stay strictly sorted: {} >= {}",
            window[0].0,
            window[1].0
        );
    }
    for &(snake, kebab, _) in entries {
        assert_eq!(kebab, snake.replace('_', "-"));
    }
}

#[test]
fn sync_live_tokens_if_changed_coalesces_four_callers_per_frame_and_advances_on_commit() {
    let _guard = THEME_TEST_LOCK.lock().unwrap();
    reset_theme_sync_state_for_tests();
    set_reduced_motion_override_for_tests(Some(false));

    let mut palette_buf = vec![0u8; DEFAULT_MANA_PALETTE_SIZE];
    fill_mock_palette(&mut palette_buf, 0, 10);
    install_mana_palette_token_fn(
        mock_get_token as FnManaPaletteGetToken as *mut c_void,
        Some(DEFAULT_MANA_PALETTE_SIZE),
    );
    set_live_palette_ptr_for_tests(palette_buf.as_ptr() as *const c_void);

    // Initial frame: first call detects hash change and syncs.
    reset_virtual_query_call_count();
    assert!(sync_live_tokens_if_changed());
    assert_eq!(
        virtual_query_call_count(),
        1,
        "initial theme sync should issue only 1 VirtualQuery"
    );

    // Subsequent 3 callers in the same frame are coalesced (0 additional VirtualQueries).
    assert!(!sync_live_tokens_if_changed());
    assert!(!sync_live_tokens_if_changed());
    assert!(!sync_live_tokens_if_changed());
    assert_eq!(virtual_query_call_count(), 1);

    // Advance frame generation: steady-state frame with 4 callers runs exactly 1 probe.
    on_theme_frame_committed();
    reset_virtual_query_call_count();
    assert!(!sync_live_tokens_if_changed());
    assert!(!sync_live_tokens_if_changed());
    assert!(!sync_live_tokens_if_changed());
    assert!(!sync_live_tokens_if_changed());
    assert_eq!(
        virtual_query_call_count(),
        1,
        "four callers in one steady-state frame must invoke VirtualQuery only once"
    );

    // Mutate palette and advance frame: next caller detects change with 1 VirtualQuery.
    fill_mock_palette(&mut palette_buf, 0, 99);
    on_theme_frame_committed();
    reset_virtual_query_call_count();
    assert!(sync_live_tokens_if_changed());
    assert_eq!(virtual_query_call_count(), 1);

    set_reduced_motion_override_for_tests(None);
    reset_theme_sync_state_for_tests();
}

#[test]
fn record_live_cx_theme_force_syncs_when_palette_hash_is_zero() {
    let _guard = THEME_TEST_LOCK.lock().unwrap();
    reset_theme_sync_state_for_tests();
    set_reduced_motion_override_for_tests(Some(false));

    let mut palette_buf = vec![0u8; DEFAULT_MANA_PALETTE_SIZE];
    fill_mock_palette(&mut palette_buf, 0, 42);
    install_mana_palette_token_fn(
        mock_get_token as FnManaPaletteGetToken as *mut c_void,
        Some(DEFAULT_MANA_PALETTE_SIZE),
    );

    // First call in frame 1 before palette pointer is known marks frame 1 as checked,
    // leaving LIVE_PALETTE_HASH == 0.
    assert!(!sync_live_tokens_if_changed());
    assert!(!live_base_tokens_arc().resolved_from_live_palette);

    // Build a cx_theme wrapper (tag = 0 at +0x10, inner palette ptr at +0x18).
    let mut cx_theme = [0usize; 8];
    cx_theme[2] = 0; // tag = 0 => unwrapped = inner
    cx_theme[3] = palette_buf.as_ptr() as usize;

    let recorded = unsafe { record_live_cx_theme(cx_theme.as_ptr() as *const u8) };
    assert!(recorded.is_some());
    assert!(
        live_base_tokens_arc().resolved_from_live_palette,
        "record_live_cx_theme must force-sync when LIVE_PALETTE_HASH == 0 even within the same frame"
    );

    set_reduced_motion_override_for_tests(None);
    reset_theme_sync_state_for_tests();
}

#[test]
fn sync_tokens_from_live_palette_matches_all_26_named_and_138_native_tokens_with_zero_allocs() {
    let _guard = THEME_TEST_LOCK.lock().unwrap();
    reset_theme_sync_state_for_tests();

    let mut palette_buf = vec![0u8; DEFAULT_MANA_PALETTE_SIZE];
    fill_mock_palette(&mut palette_buf, 0, 23);
    install_mana_palette_token_fn(
        mock_get_token as FnManaPaletteGetToken as *mut c_void,
        Some(DEFAULT_MANA_PALETTE_SIZE),
    );

    let mut tokens = ManaThemeTokens::default();
    reset_virtual_query_call_count();
    let (matched, allocs) = measure_allocations(|| unsafe {
        sync_tokens_from_live_palette(palette_buf.as_ptr() as *const c_void, &mut tokens)
    });

    assert_eq!(matched, 26);
    assert!(tokens.resolved_from_live_palette);
    assert_eq!(
        virtual_query_call_count(),
        1,
        "sync_tokens_from_live_palette must validate the palette region only once"
    );
    assert_eq!(
        allocs, 0,
        "sync_tokens_from_live_palette must perform zero heap allocations"
    );

    // Verify all 26 named tokens.
    assert_eq!(tokens.background_base, color_for_slot(0, 23));
    assert_eq!(tokens.background_primary, color_for_slot(0, 23));
    assert_eq!(tokens.background_secondary, color_for_slot(1, 23));
    assert_eq!(tokens.background_tertiary, color_for_slot(2, 23));
    assert_eq!(tokens.surface_card, color_for_slot(3, 23));
    assert_eq!(tokens.background_surface_high, color_for_slot(4, 23));
    assert_eq!(tokens.background_surface_higher, color_for_slot(5, 23));
    assert_eq!(tokens.background_surface_highest, color_for_slot(6, 23));
    assert_eq!(tokens.surface_hover, color_for_slot(7, 23));
    assert_eq!(tokens.modal_background, color_for_slot(8, 23));
    assert_eq!(tokens.modal_footer_background, color_for_slot(9, 23));
    assert_eq!(tokens.background_scrim, color_for_slot(10, 23));
    assert_eq!(tokens.input_background, color_for_slot(11, 23));
    assert_eq!(tokens.channeltextarea_background, color_for_slot(11, 23));
    assert_eq!(tokens.text_normal, color_for_slot(12, 23));
    assert_eq!(tokens.text_secondary, color_for_slot(13, 23));
    assert_eq!(tokens.text_muted, color_for_slot(14, 23));
    assert_eq!(tokens.interactive_text_default, color_for_slot(15, 23));
    assert_eq!(tokens.interactive_normal, color_for_slot(15, 23));
    assert_eq!(tokens.interactive_hover, color_for_slot(16, 23));
    assert_eq!(tokens.border_subtle, color_for_slot(17, 23));
    assert_eq!(tokens.border_normal, color_for_slot(18, 23));
    assert_eq!(tokens.border_strong, color_for_slot(19, 23));
    assert_eq!(tokens.border_focus, color_for_slot(20, 23));
    assert_eq!(tokens.brand_experiment, color_for_slot(21, 23));
    assert_eq!(tokens.brand_hover, color_for_slot(22, 23));
    assert_eq!(tokens.status_positive, color_for_slot(23, 23));
    assert_eq!(tokens.status_warning, color_for_slot(24, 23));
    assert_eq!(tokens.status_danger, color_for_slot(25, 23));

    // Verify all 138 NATIVE_TOKENS.
    for (idx, &(snake, kebab, _)) in native_tokens_for_tests().iter().enumerate() {
        let expected_slot = slot_index_for_kebab(kebab).unwrap();
        let expected = color_for_slot(expected_slot, 23);
        let actual = tokens.native_color_at_for_tests(idx);
        assert_eq!(actual, expected, "mismatch for native token {snake}");
    }

    reset_theme_sync_state_for_tests();
}

#[test]
fn sync_tokens_from_live_palette_plus_10_fallback_uses_at_most_two_virtual_queries() {
    let _guard = THEME_TEST_LOCK.lock().unwrap();
    reset_theme_sync_state_for_tests();

    let mut palette_buf = vec![0u8; DEFAULT_MANA_PALETTE_SIZE + 0x10];
    // Bytes 0..0x10 stay zero so probe on base fails; valid palette starts at +0x10.
    fill_mock_palette(&mut palette_buf, 0x10, 77);
    install_mana_palette_token_fn(
        mock_get_token_plus_10_only as FnManaPaletteGetToken as *mut c_void,
        Some(DEFAULT_MANA_PALETTE_SIZE),
    );

    let mut tokens = ManaThemeTokens::default();
    reset_virtual_query_call_count();
    let (matched, allocs) = measure_allocations(|| unsafe {
        sync_tokens_from_live_palette(palette_buf.as_ptr() as *const c_void, &mut tokens)
    });

    assert_eq!(matched, 26);
    assert_eq!(virtual_query_call_count(), 2);
    assert_eq!(allocs, 0);
    assert_eq!(tokens.background_base, color_for_slot(0, 77));

    reset_theme_sync_state_for_tests();
}

#[test]
fn sync_tokens_from_live_palette_rejects_out_of_bounds_slot_pointers() {
    let _guard = THEME_TEST_LOCK.lock().unwrap();
    reset_theme_sync_state_for_tests();

    let palette_buf = vec![0xFFu8; DEFAULT_MANA_PALETTE_SIZE];
    install_mana_palette_token_fn(
        mock_get_token_out_of_bounds as FnManaPaletteGetToken as *mut c_void,
        Some(DEFAULT_MANA_PALETTE_SIZE),
    );

    let mut tokens = ManaThemeTokens::default();
    let matched = unsafe {
        sync_tokens_from_live_palette(palette_buf.as_ptr() as *const c_void, &mut tokens)
    };
    assert_eq!(matched, 0);
    assert!(!tokens.resolved_from_live_palette);

    reset_theme_sync_state_for_tests();
}

#[test]
fn current_live_tokens_arc_shares_pointer_until_theme_change_or_rebuild() {
    let _guard = THEME_TEST_LOCK.lock().unwrap();
    reset_theme_sync_state_for_tests();
    set_reduced_motion_override_for_tests(Some(false));

    // Before registering a global coordinator, consecutive calls still share the same Arc.
    let a = current_live_tokens_arc();
    let b = current_live_tokens_arc();
    assert!(Arc::ptr_eq(&a, &b));

    let seams = Arc::new(SeamCoordinator::from_locators(&LocatorTable::default()));
    register_global_seam_coordinator(Arc::clone(&seams));

    let s1 = current_live_tokens_arc();
    let s2 = current_live_tokens_arc();
    assert!(Arc::ptr_eq(&s1, &s2));

    // Calling rebuild_theme_tokens publishes a new Arc snapshot.
    seams.rebuild_theme_tokens();
    let s3 = current_live_tokens_arc();
    assert!(!Arc::ptr_eq(&s2, &s3));
    let s4 = current_live_tokens_arc();
    assert!(Arc::ptr_eq(&s3, &s4));

    // Updating user CSS overrides also publishes a new Arc snapshot.
    let mut overrides = BTreeMap::new();
    overrides.insert("--bg-primary".to_owned(), "#112233".to_owned());
    seams.update_theme_tokens(&overrides, None, None);
    let s5 = current_live_tokens_arc();
    assert!(!Arc::ptr_eq(&s4, &s5));
    assert_eq!(s5.background_primary, [0x11, 0x22, 0x33, 0xFF]);

    set_reduced_motion_override_for_tests(None);
    reset_theme_sync_state_for_tests();
}
