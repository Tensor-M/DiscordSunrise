//! Dedicated wall-clock benchmark for rendering 100 overlay nodes with 100 custom theme overrides.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench overlay_renderer_bench`

use std::time::Instant;

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use sunrise_abi::{ColorValue, StyleProps, UiNode, WidgetType};
use sunrise_gpui::d3d11_renderer::{ScissorUiBatch, render_scissor_ui_batches_in_egui};
use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::seams::ManaThemeTokens;

fn main() {
    let mut tokens = ManaThemeTokens::default();
    for i in 0..100u8 {
        tokens.custom_overrides.insert(
            format!("custom_override_{i:03}"),
            [
                i.wrapping_mul(2),
                100u8.wrapping_add(i),
                200u8.wrapping_sub(i),
                255,
            ],
        );
    }

    let mut nodes = Vec::with_capacity(100);
    let child_ids: Vec<u32> = (2..=100).collect();
    nodes.push(UiNode {
        id: 1,
        widget_type: WidgetType::Column,
        style: StyleProps {
            bg: Some(ColorValue::Token("background_primary".to_owned())),
            fg: Some(ColorValue::Token("text_normal".to_owned())),
            ..Default::default()
        },
        children: child_ids,
        ..Default::default()
    });
    for i in 0..99u32 {
        nodes.push(UiNode {
            id: i + 2,
            widget_type: WidgetType::Badge(format!("node-{i}")),
            style: StyleProps {
                fg: Some(ColorValue::Token(format!("custom_override_{:03}", i % 100))),
                bg: Some(ColorValue::Token(format!(
                    "custom_override_{:03}",
                    (i + 50) % 100
                ))),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    assert_eq!(nodes.len(), 100);

    let batches = [ScissorUiBatch {
        slot_id: "bench-slot".to_owned(),
        target_id: 1,
        anchor_bounds: ClipRectF::new(0.0, 0.0, 800.0, 600.0),
        content_mask: ClipRectF::new(0.0, 0.0, 800.0, 600.0),
        root: 1,
        nodes,
    }];

    let ctx = Context::default();
    let make_input = |time: f64| RawInput {
        time: Some(time),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
        ..Default::default()
    };

    // Warmup frame
    let _ = ctx.run(make_input(0.0), |ctx| {
        let mut on_event = |_, _| {};
        render_scissor_ui_batches_in_egui(ctx, &batches, &tokens, &mut on_event);
    });

    const ITERATIONS: u32 = 50;
    let start = Instant::now();
    let mut total_shapes = 0usize;
    for i in 0..ITERATIONS {
        let out = ctx.run(make_input(1.0 + f64::from(i) * 0.016), |ctx| {
            let mut on_event = |_, _| {};
            render_scissor_ui_batches_in_egui(ctx, &batches, &tokens, &mut on_event);
        });
        total_shapes += out.shapes.len();
    }
    let elapsed = start.elapsed();
    let avg_us = elapsed.as_secs_f64() * 1_000_000.0 / f64::from(ITERATIONS);
    assert!(total_shapes > 0, "benchmark frames must emit shapes");
    eprintln!(
        "overlay_renderer_bench: {ITERATIONS} frames in {elapsed:?} ({avg_us:.1} us/frame, {total_shapes} shapes)"
    );
}
