//! Before-and-after benchmark harness for per-frame theme sync coalescing, single-region
//! validation, precomputed kebab-case token names, and Arc<ManaThemeTokens> sharing.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench theme_sync_bench`

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::hash::Hasher;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use sunrise_abi::LocatorTable;
use sunrise_gpui::seams::{SeamCoordinator, register_global_seam_coordinator};
use sunrise_gpui::theme_tokens::{
    DEFAULT_MANA_PALETTE_SIZE, FnManaPaletteGetToken, ManaThemeTokens, current_live_tokens,
    current_live_tokens_arc, install_mana_palette_token_fn, is_readable_range_for_tests,
    native_tokens_for_tests, on_theme_frame_committed, query_live_palette_token_rgba, reset_theme_sync_state_for_tests,
    reset_virtual_query_call_count, set_live_palette_ptr_for_tests,
    set_reduced_motion_override_for_tests, sync_live_tokens_if_changed,
    sync_tokens_from_live_palette, virtual_query_call_count,
};

struct CountingAllocator;

static COUNT_ENABLED: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT_ENABLED.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNT_ENABLED.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAllocator = CountingAllocator;

fn measure<T>(f: impl FnOnce() -> T) -> (T, usize, usize, u128) {
    reset_virtual_query_call_count();
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    COUNT_ENABLED.store(true, Ordering::Release);
    let start = Instant::now();
    let out = f();
    let elapsed_us = start.elapsed().as_micros();
    COUNT_ENABLED.store(false, Ordering::Release);
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed);
    let vq = virtual_query_call_count();
    (out, vq, allocs, elapsed_us)
}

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

fn fill_palette(buf: &mut [u8], seed: u8) {
    let total = NAMED_QUERY_TOKENS.len() + native_tokens_for_tests().len();
    for slot in 0..total {
        let rgba = [
            ((slot as u8).wrapping_mul(7).wrapping_add(seed)).max(1),
            ((slot as u8).wrapping_mul(11).wrapping_add(19)).max(1),
            ((slot as u8).wrapping_mul(17).wrapping_add(43)).max(1),
            0xFF,
        ];
        let packed = u32::from_be_bytes(rgba);
        buf[slot * 4..slot * 4 + 4].copy_from_slice(&packed.to_ne_bytes());
    }
}

unsafe extern "C" fn mock_get_token(
    palette: *const c_void,
    name_ptr: *const u8,
    name_len: usize,
) -> *const u32 {
    let bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let Ok(name) = std::str::from_utf8(bytes) else {
        return std::ptr::null();
    };
    let Some(slot) = slot_index_for_kebab(name) else {
        return std::ptr::null();
    };
    unsafe { (palette as *const u8).add(slot * 4) as *const u32 }
}

/// Simulates the pre-optimization steady-state frame path: 4 uncoalesced palette probes + hashes
/// plus 2 deep clones of ManaThemeTokens (tick_frame + settings page).
fn simulate_before_frames(frames: usize, palette_buf: &[u8]) -> u64 {
    let mut acc = 0u64;
    for _ in 0..frames {
        // 4 uncoalesced callers: each validates memory via VirtualQuery and hashes 3012 bytes.
        for _ in 0..4 {
            if is_readable_range_for_tests(palette_buf.as_ptr(), palette_buf.len()) {
                let mut hasher = rustc_hash::FxHasher::default();
                hasher.write(palette_buf);
                acc = acc.wrapping_add(hasher.finish());
            }
        }
        // tick_frame + settings page deep-cloning ManaThemeTokens (including custom_overrides BTreeMap).
        let t1 = current_live_tokens();
        let t2 = current_live_tokens();
        acc = acc.wrapping_add(t1.background_primary[0] as u64 + t2.text_normal[0] as u64);
    }
    acc
}

/// Simulates the pre-optimization theme-switch path: per-token query_live_palette_token_rgba
/// (2 VirtualQuery calls per token) and heap-allocated `name.replace('_', "-")` for 138 native tokens.
fn simulate_before_theme_switches(switches: usize, palette_buf: &mut [u8]) -> usize {
    let mut total_matched = 0usize;
    let palette_ptr = palette_buf.as_ptr() as *const c_void;
    for s in 0..switches {
        fill_palette(palette_buf, (s & 0xFF) as u8);
        let _ = unsafe { query_live_palette_token_rgba(palette_ptr, "background-base-lower") };
        for &name in NAMED_QUERY_TOKENS {
            if unsafe { query_live_palette_token_rgba(palette_ptr, name) }.is_some() {
                total_matched += 1;
            }
        }
        for &(snake, _, _) in native_tokens_for_tests() {
            let dashed = snake.replace('_', "-");
            if unsafe { query_live_palette_token_rgba(palette_ptr, &dashed) }.is_some() {
                total_matched += 1;
            }
        }
    }
    total_matched
}

fn main() {
    const FRAMES: usize = 10_000;
    const SWITCHES: usize = 1_000;

    reset_theme_sync_state_for_tests();
    set_reduced_motion_override_for_tests(Some(false));

    let seams = Arc::new(SeamCoordinator::from_locators(&LocatorTable::default()));
    let mut overrides = BTreeMap::new();
    for i in 0..16 {
        overrides.insert(format!("--custom-token-{i:02}"), "#334455".to_owned());
    }
    seams.update_theme_tokens(&overrides, None, None);
    register_global_seam_coordinator(Arc::clone(&seams));

    let mut palette_buf = vec![0u8; DEFAULT_MANA_PALETTE_SIZE];
    fill_palette(&mut palette_buf, 1);
    install_mana_palette_token_fn(
        mock_get_token as FnManaPaletteGetToken as *mut c_void,
        Some(DEFAULT_MANA_PALETTE_SIZE),
    );
    set_live_palette_ptr_for_tests(palette_buf.as_ptr() as *const c_void);
    let _ = sync_live_tokens_if_changed();
    on_theme_frame_committed();

    // 1. 10,000 simulated steady-state frames: BEFORE vs AFTER.
    let (before_acc, before_frame_vq, before_frame_allocs, before_frame_us) =
        measure(|| simulate_before_frames(FRAMES, &palette_buf));

    let (after_acc, after_frame_vq, after_frame_allocs, after_frame_us) = measure(|| {
        let mut acc = 0u64;
        for _ in 0..FRAMES {
            // 4 UI callers per frame: tick_frame, GuiMutationEngine::sync_colors, chatbar, settings.
            let _ = sync_live_tokens_if_changed();
            let _ = sync_live_tokens_if_changed();
            let _ = sync_live_tokens_if_changed();
            let _ = sync_live_tokens_if_changed();
            // tick_frame + settings page Arc clones.
            let t1 = Arc::clone(&seams.theme_tokens.read());
            let t2 = current_live_tokens_arc();
            acc = acc.wrapping_add(t1.background_primary[0] as u64 + t2.text_normal[0] as u64);
            on_theme_frame_committed();
        }
        acc
    });
    black_box((before_acc, after_acc));

    // 2. 1,000 simulated theme switches: BEFORE vs AFTER.
    let (before_matched, before_sw_vq, before_sw_allocs, before_sw_us) =
        measure(|| simulate_before_theme_switches(SWITCHES, &mut palette_buf));

    let (after_matched, after_sw_vq, after_sw_allocs, after_sw_us) = measure(|| {
        let mut total = 0usize;
        let mut tokens = ManaThemeTokens::default();
        for s in 0..SWITCHES {
            fill_palette(&mut palette_buf, (s & 0xFF) as u8);
            total += unsafe {
                sync_tokens_from_live_palette(palette_buf.as_ptr() as *const c_void, &mut tokens)
            };
        }
        total
    });
    black_box((before_matched, after_matched));

    eprintln!(
        "theme_sync_bench ({FRAMES} steady-state frames, 4 callers/frame + 2 token reads/frame):"
    );
    eprintln!(
        "  BEFORE: VirtualQuery={before_frame_vq}, allocs={before_frame_allocs}, elapsed={before_frame_us} us"
    );
    eprintln!(
        "  AFTER:  VirtualQuery={after_frame_vq}, allocs={after_frame_allocs}, elapsed={after_frame_us} us"
    );
    eprintln!("theme_sync_bench ({SWITCHES} simulated theme switches):");
    eprintln!(
        "  BEFORE: VirtualQuery={before_sw_vq}, allocs={before_sw_allocs}, elapsed={before_sw_us} us"
    );
    eprintln!(
        "  AFTER:  VirtualQuery={after_sw_vq}, allocs={after_sw_allocs}, elapsed={after_sw_us} us"
    );

    assert_eq!(after_frame_vq, FRAMES);
    assert_eq!(after_frame_allocs, 0);
    assert_eq!(after_sw_vq, SWITCHES);
    assert_eq!(after_sw_allocs, 0);
}
