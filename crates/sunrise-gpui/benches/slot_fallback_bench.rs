//! Wall-clock benchmark for `SlotRegistry::build_overlay_fallback_batches` across
//! 1,200 scope nodes, 60 mounted trees, and 24 multi-child templates.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench slot_fallback_bench`

use std::time::Instant;

use sunrise_abi::{
    ExprValue, IntrinsicSize, SLOT_MESSAGE_ACCESSORY, SLOT_MESSAGE_AUTHOR, SLOT_MESSAGE_TIME,
    SLOT_USERNAME_BADGES, ScrollPolicy, SlotCommitBatch, SlotCommitSink, StyleProps, SunriseCaps,
    TemplateChildSpec, TemplateDef, TemplateExpr, UiNode, UiOp, WidgetType,
};
use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::scope_tree::{ScopeTree, TaffyGeometrySnapshot};
use sunrise_gpui::slots::{
    BoundsTreeSnapshot, MapTemplateContext, SlotRegistry, TemplateEvalContext,
};

fn median_us(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn main() {
    let registry = SlotRegistry::new(SunriseCaps::OVERLAY_DCOMP, Vec::new());

    // Mount 60 degraded slot trees targeting message-content / message-time anchors.
    for i in 0..60u64 {
        let sf = 10_000 + i;
        let slot_id = if i % 2 == 0 {
            SLOT_MESSAGE_ACCESSORY
        } else {
            SLOT_MESSAGE_TIME
        };
        registry
            .commit_slot_batch(SlotCommitBatch {
                plugin_id: format!("mounted-plugin-{i:02}"),
                slot_id: slot_id.to_owned(),
                target_id: sf,
                ops: vec![UiOp::ReplaceTree {
                    root: Some(1),
                    nodes: vec![UiNode {
                        id: 1,
                        widget_type: WidgetType::Badge(format!("tag-{i}")),
                        style: StyleProps::default(),
                        classes: Vec::new(),
                        on_click: Some(i as u32 + 1),
                        on_change: None,
                        children: Vec::new(),
                        ..Default::default()
                    }],
                }],
                intrinsic_size: IntrinsicSize {
                    width: Some(72.0),
                    height: Some(20.0),
                    min_height: None,
                },
                scroll_policy: ScrollPolicy::Reserve,
            })
            .expect("commit mounted tree");
    }

    // Mount 24 multi-child templates spread across 4 degraded slots.
    let template_slots = [
        SLOT_MESSAGE_TIME,
        SLOT_MESSAGE_ACCESSORY,
        SLOT_MESSAGE_AUTHOR,
        SLOT_USERNAME_BADGES,
    ];
    for i in 0..24usize {
        let slot_id = template_slots[i % template_slots.len()];
        registry
            .mount_template(TemplateDef {
                plugin_id: format!("tpl-plugin-{i:02}"),
                slot_id: slot_id.to_owned(),
                when_expr: Some(TemplateExpr::Gt(
                    Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                    Box::new(TemplateExpr::Const(ExprValue::Int(0))),
                )),
                badge_text: Some(TemplateExpr::Const(ExprValue::Str(format!("root-{i}")))),
                fg_expr: Some(TemplateExpr::Const(ExprValue::Str("#23a55a".to_owned()))),
                bg_expr: None,
                classes: vec!["tpl-root".to_owned()],
                style: StyleProps {
                    font_size: Some(11.0),
                    ..Default::default()
                },
                on_click: Some(100 + i as u32),
                children: vec![
                    TemplateChildSpec {
                        widget_type: WidgetType::Badge(String::new()),
                        text_expr: Some(TemplateExpr::Concat(vec![
                            TemplateExpr::Const(ExprValue::Str("+".to_owned())),
                            TemplateExpr::FormatDecimal {
                                value: Box::new(TemplateExpr::Div(
                                    Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                                    Box::new(TemplateExpr::Const(ExprValue::Float(1000.0))),
                                )),
                                precision: 2,
                                suffix: "s".to_owned(),
                            },
                        ])),
                        fg_expr: Some(TemplateExpr::Const(ExprValue::Str("#ffffff".to_owned()))),
                        bg_expr: Some(TemplateExpr::Const(ExprValue::Str("#5865f2".to_owned()))),
                        classes: vec!["child-badge".to_owned()],
                        style: StyleProps::default(),
                    },
                    TemplateChildSpec {
                        widget_type: WidgetType::Text(String::new()),
                        text_expr: Some(TemplateExpr::Setting("label".to_owned())),
                        fg_expr: Some(TemplateExpr::Const(ExprValue::Str("#dbdee1".to_owned()))),
                        bg_expr: None,
                        classes: vec!["child-text".to_owned()],
                        style: StyleProps::default(),
                    },
                    TemplateChildSpec {
                        widget_type: WidgetType::Badge(String::new()),
                        text_expr: Some(TemplateExpr::Const(ExprValue::Str("ok".to_owned()))),
                        fg_expr: None,
                        bg_expr: Some(TemplateExpr::Const(ExprValue::Str("#2b2d31".to_owned()))),
                        classes: vec!["child-pill".to_owned()],
                        style: StyleProps::default(),
                    },
                ],
                ..Default::default()
            })
            .expect("mount template");
    }

    // Build a ScopeTree with 1,200 nodes (120 slot anchors + 1,080 non-slot layout nodes).
    let mut scope_tree = ScopeTree::new();
    scope_tree.begin_frame();
    let content_mask = ClipRectF::new(0.0, 48.0, 1280.0, 720.0);
    for i in 0..1_200u64 {
        let node_id = i + 1;
        let elem_id = if i < 60 {
            format!("message-content-{}", 10_000 + i)
        } else if i < 120 {
            format!("message-time-{}", 10_000 + (i - 60))
        } else {
            format!("layout-node-{i}")
        };
        let top = 60.0 + ((i % 20) as f32) * 28.0;
        let bounds = ClipRectF::new(120.0, top, 280.0, top + 20.0);
        scope_tree.on_scope_push(elem_id);
        scope_tree.on_taffy_node_sync(
            node_id,
            &[],
            TaffyGeometrySnapshot::with_bounds(120.0, top, 160.0, 20.0),
        );
        scope_tree.on_scope_drop();
        scope_tree.set_node_bounds_and_mask(node_id, bounds, content_mask);
    }

    let bounds_tree = BoundsTreeSnapshot::new();
    let mut ctx = MapTemplateContext::default();
    ctx.meta
        .insert("latency_ms".to_owned(), ExprValue::Int(2450));
    ctx.settings
        .insert("label".to_owned(), ExprValue::Str("bench".to_owned()));
    let provider =
        |_plugin: &str, _slot: &str, _sf: u64, eval: &mut dyn FnMut(&dyn TemplateEvalContext)| {
            eval(&ctx);
        };

    // Warmup
    let (warm_batches, warm_hits) =
        registry.build_overlay_fallback_batches(&mut scope_tree, &bounds_tree, &provider);
    assert!(!warm_batches.is_empty(), "benchmark must emit fallback batches");
    assert_eq!(warm_batches.len(), warm_hits.len());

    const ITERATIONS: usize = 50;
    let mut samples_us = Vec::with_capacity(ITERATIONS);
    let mut total_batches = 0usize;
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        let (batches, _) =
            registry.build_overlay_fallback_batches(&mut scope_tree, &bounds_tree, &provider);
        samples_us.push(start.elapsed().as_secs_f64() * 1_000_000.0);
        total_batches += batches.len();
    }
    let median = median_us(&mut samples_us);
    eprintln!(
        "slot_fallback_bench: {ITERATIONS} frames, median {median:.1} us/frame ({total_batches} total batches)"
    );
}
