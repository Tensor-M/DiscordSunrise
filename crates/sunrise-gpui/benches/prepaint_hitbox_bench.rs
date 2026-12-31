//! Wall-clock benchmark for prepaint hitbox recording and frame-end commit
//! across 512 native hitboxes and 4,096 picker elements (static and scrolling).
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench prepaint_hitbox_bench`

use std::hint::black_box;
use std::time::Instant;

use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::prepaint::{
    clear_committed_hitboxes, committed_hitbox_count, list_committed_picker_elements,
    on_prepaint_frame_committed, record_native_hitbox_for_frame, record_picker_element_for_frame,
    set_picker_active_fast,
};

const NATIVE_COUNT: usize = 512;
const PICKER_COUNT: usize = 4096;
const WARMUP_FRAMES: usize = 5;
const MEASURE_FRAMES: usize = 50;

fn median_us(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn bench_native_hitboxes(ids: &[String], scrolling: bool) -> f64 {
    clear_committed_hitboxes();

    let run_frame = |frame: usize| {
        let dy = if scrolling {
            (frame % 64) as f32 * 2.0
        } else {
            0.0
        };
        for (i, id) in ids.iter().enumerate() {
            let y = (i as f32) * 24.0 + dy;
            record_native_hitbox_for_frame(
                black_box(id.as_str()),
                black_box(ClipRectF::new(100.0, y, 320.0, y + 20.0)),
            );
        }
        on_prepaint_frame_committed();
    };

    for frame in 0..WARMUP_FRAMES {
        run_frame(frame);
    }
    assert_eq!(committed_hitbox_count(), NATIVE_COUNT);

    let mut samples_us = Vec::with_capacity(MEASURE_FRAMES);
    for frame in 0..MEASURE_FRAMES {
        let start = Instant::now();
        run_frame(frame + WARMUP_FRAMES);
        samples_us.push(start.elapsed().as_nanos() as f64 / 1_000.0);
    }

    assert_eq!(committed_hitbox_count(), NATIVE_COUNT);
    clear_committed_hitboxes();
    median_us(&mut samples_us)
}

fn bench_picker_elements(ids: &[String], scrolling: bool) -> f64 {
    clear_committed_hitboxes();
    set_picker_active_fast(true);

    let run_frame = |frame: usize| {
        let dy = if scrolling {
            (frame % 64) as f32 * 3.0
        } else {
            0.0
        };
        for (i, id) in ids.iter().enumerate() {
            let y = (i as f32) * 16.0 + dy;
            record_picker_element_for_frame(
                black_box(id.as_str()),
                black_box(ClipRectF::new(40.0, y, 480.0, y + 14.0)),
            );
        }
        on_prepaint_frame_committed();
    };

    for frame in 0..WARMUP_FRAMES {
        run_frame(frame);
    }
    assert_eq!(list_committed_picker_elements().len(), PICKER_COUNT);

    let mut samples_us = Vec::with_capacity(MEASURE_FRAMES);
    for frame in 0..MEASURE_FRAMES {
        let start = Instant::now();
        run_frame(frame + WARMUP_FRAMES);
        samples_us.push(start.elapsed().as_nanos() as f64 / 1_000.0);
    }

    assert_eq!(list_committed_picker_elements().len(), PICKER_COUNT);
    set_picker_active_fast(false);
    clear_committed_hitboxes();
    median_us(&mut samples_us)
}

fn main() {
    let native_ids: Vec<String> = (0..NATIVE_COUNT)
        .map(|i| match i % 3 {
            0 => format!("sunrise-chatbar-bench-btn-{i:04}"),
            1 => format!("sunrise-click-bench-{i:04}"),
            _ => format!("sunrise-plugin-toggle-bench-{i:04}"),
        })
        .collect();

    let picker_ids: Vec<String> = (0..PICKER_COUNT)
        .map(|i| format!("message-list-item-row-{i:04}"))
        .collect();

    let native_static_us = bench_native_hitboxes(&native_ids, false);
    let native_scroll_us = bench_native_hitboxes(&native_ids, true);
    let picker_static_us = bench_picker_elements(&picker_ids, false);
    let picker_scroll_us = bench_picker_elements(&picker_ids, true);

    eprintln!(
        "prepaint_hitbox_bench ({MEASURE_FRAMES} frames):\n  native {NATIVE_COUNT} static:   median {native_static_us:.2} us/frame ({:.1} ns/elem)\n  native {NATIVE_COUNT} scroll:   median {native_scroll_us:.2} us/frame ({:.1} ns/elem)\n  picker {PICKER_COUNT} static:  median {picker_static_us:.2} us/frame ({:.1} ns/elem)\n  picker {PICKER_COUNT} scroll:  median {picker_scroll_us:.2} us/frame ({:.1} ns/elem)",
        native_static_us * 1_000.0 / NATIVE_COUNT as f64,
        native_scroll_us * 1_000.0 / NATIVE_COUNT as f64,
        picker_static_us * 1_000.0 / PICKER_COUNT as f64,
        picker_scroll_us * 1_000.0 / PICKER_COUNT as f64,
    );
}
