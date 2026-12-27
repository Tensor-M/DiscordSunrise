//! Dedicated wall-clock benchmark for patching 10,000 styled divs with `patch_buffer_extended`.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench style_patcher_bench`

use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use sunrise_abi::{
    AlignValue, ColorValue, DisplayValue, Edges, FlexDir, JustifyValue, LengthValue, OverflowValue,
    PositionValue, TaffyPatch, VisualStylePatch,
};
use sunrise_gpui::seams::{
    ManaThemeTokens, STYLE_REFINEMENT_SIZE, StyleExtraPatch, StyleRefinementPatcher,
};
use sunrise_gpui::zoom::install_zoom_probe_for_tests;

static MOCK_ZOOM_CALLS: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn mock_zoom_probe(size: u8) -> f32 {
    MOCK_ZOOM_CALLS.fetch_add(1, Ordering::Relaxed);
    f32::from(size) * 1.25
}

fn sample_patches() -> (TaffyPatch, VisualStylePatch, StyleExtraPatch) {
    let px = |v: f32| Some(LengthValue::Px(v));
    let taffy = TaffyPatch {
        display: Some(DisplayValue::Flex),
        position: Some(PositionValue::Relative),
        overflow_x: Some(OverflowValue::Hidden),
        overflow_y: Some(OverflowValue::Scroll),
        flex_direction: Some(FlexDir::Column),
        gap_x: px(6.0),
        gap_y: px(8.0),
        flex_grow: Some(1.0),
        flex_shrink: Some(0.0),
        align_items: Some(AlignValue::Center),
        justify_content: Some(JustifyValue::SpaceBetween),
        aspect_ratio: Some(1.5),
        scrollbar_width: Some(8.0),
        padding: Some([px(8.0), px(12.0), px(8.0), px(12.0)]),
        margin: Some([px(4.0), px(4.0), px(4.0), px(4.0)]),
        inset: Some([px(0.0), px(2.0), px(0.0), px(2.0)]),
        width: px(320.0),
        height: px(48.0),
        min_width: px(120.0),
        min_height: px(32.0),
        max_width: px(640.0),
        max_height: px(120.0),
        ..Default::default()
    };
    let visual = VisualStylePatch {
        background: Some(ColorValue::Rgba(49, 51, 56, 255)),
        border_color: Some(ColorValue::Rgba(88, 101, 242, 255)),
        text_color: Some(ColorValue::Rgba(242, 243, 245, 255)),
        font_size: Some(15.0),
        font_weight: Some(600),
        line_height: Some(20.0),
        font_family: Some("gg sans".to_owned()),
        opacity: Some(0.95),
        corner_radii: Some(Edges::all(8.0)),
        border_widths: Some(Edges::all(1.0)),
        visibility_hidden: Some(false),
        ..Default::default()
    };
    let extra = StyleExtraPatch {
        flex_basis: px(200.0),
        flex_wrap: Some(true),
        flex_reverse: true,
        mouse_cursor: Some(1),
        border_widths_opt: Some([Some(1.0), Some(2.0), Some(1.0), Some(2.0)]),
        max_width_relative_one: true,
        clear_max_width: false,
        text_bg_color: Some(ColorValue::Rgba(30, 31, 34, 255)),
        underline: true,
        strikethrough: true,
        nowrap: true,
        truncate: true,
        max_lines: Some(2),
    };
    (taffy, visual, extra)
}

fn main() {
    install_zoom_probe_for_tests(Some(mock_zoom_probe));

    let patcher = StyleRefinementPatcher::canonical();
    let tokens = ManaThemeTokens::default();
    let (taffy, visual, extra) = sample_patches();
    let mut buf = [0u8; STYLE_REFINEMENT_SIZE];

    // Warmup
    for _ in 0..500 {
        let writes = patcher
            .patch_buffer_extended(
                black_box(&mut buf),
                black_box(&taffy),
                black_box(&visual),
                black_box(&extra),
                black_box(&tokens),
                true,
            )
            .expect("warmup patch should succeed");
        black_box(writes);
    }

    const DIVS: usize = 10_000;
    const ROUNDS: usize = 20;

    MOCK_ZOOM_CALLS.store(0, Ordering::Relaxed);
    let mut best_ns = u128::MAX;
    let mut total_ns = 0u128;
    let mut total_writes = 0usize;

    for _ in 0..ROUNDS {
        let start = Instant::now();
        for _ in 0..DIVS {
            let writes = patcher
                .patch_buffer_extended(
                    black_box(&mut buf),
                    black_box(&taffy),
                    black_box(&visual),
                    black_box(&extra),
                    black_box(&tokens),
                    true,
                )
                .expect("bench patch should succeed");
            total_writes += writes;
        }
        let elapsed_ns = start.elapsed().as_nanos();
        best_ns = best_ns.min(elapsed_ns);
        total_ns += elapsed_ns;
    }

    let zoom_calls = MOCK_ZOOM_CALLS.load(Ordering::Relaxed);
    let total_divs = (DIVS * ROUNDS) as f64;
    let avg_ns_per_div = total_ns as f64 / total_divs;
    let best_ns_per_div = best_ns as f64 / DIVS as f64;
    let divs_per_sec = 1e9 / avg_ns_per_div;
    let best_ms = best_ns as f64 / 1_000_000.0;
    let avg_ms = (total_ns as f64 / ROUNDS as f64) / 1_000_000.0;

    assert!(total_writes > 0, "benchmark must write style fields");
    eprintln!(
        "style_patcher_bench: {DIVS} divs x {ROUNDS} rounds | avg {avg_ms:.3} ms/10k ({avg_ns_per_div:.1} ns/div, {divs_per_sec:.0} divs/s) | best {best_ms:.3} ms/10k ({best_ns_per_div:.1} ns/div) | zoom_calls/div={:.1}",
        zoom_calls as f64 / total_divs
    );

    install_zoom_probe_for_tests(None);
}
