use ab_glyph::{Font, FontRef, ScaleFont};
use dashmap::DashMap;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use slotmap::{DefaultKey, SlotMap};
use std::collections::BTreeMap;
use sunrise_abi::{
    BridgeError, CANONICAL_SLOTS, ColorValue, Edges, ExprValue, IntrinsicSize, NodeId,
    SLOT_CHANNEL_LIST_DECORATOR, SLOT_CHATBAR_BUTTON, SLOT_CONTEXT_MENU, SLOT_HEADERBAR_ACTION,
    SLOT_MEMBER_LIST_DECORATOR, SLOT_MESSAGE_ACCESSORY, SLOT_MESSAGE_AUTHOR, SLOT_MESSAGE_HEADER,
    SLOT_MESSAGE_POPOVER, SLOT_MESSAGE_ROW, SLOT_MESSAGE_TIME, SLOT_PROFILE_BADGE,
    SLOT_SERVER_LIST_ITEM, SLOT_SETTINGS_PAGE, SLOT_USER_AREA_BUTTON, SLOT_USER_AREA_PANEL,
    SLOT_USERNAME_BADGES, ScrollPolicy, SlotCommitBatch, SlotCommitSink, SlotDiagnostics,
    SlotStatus, Snowflake, StyleProps, SunriseCaps, TemplateChildSpec, TemplateDef, TemplateExpr,
    UiNode, UiOp, WidgetType,
};

use crate::d3d11_renderer::ScissorUiBatch;
use crate::dcomp::ClipRectF;
use crate::scope_tree::ScopeTree;
use crate::wndproc::OverlayHitRect;

pub const BOUNDS_TREE_CELL_SIZE: f32 = 64.0;
pub const BOUNDS_TREE_OVERFLOW_ENTRY_SIZE: usize = 24;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundsTreeRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub draw_order: u64,
}

const _: () = assert!(std::mem::size_of::<BoundsTreeRect>() == BOUNDS_TREE_OVERFLOW_ENTRY_SIZE);

#[derive(Debug, Clone, Default)]
pub struct BoundsTreeSnapshot {
    cell_max_order: BTreeMap<(i32, i32), u64>,
    overflow_rects: Vec<BoundsTreeRect>,
    modal_rects: Vec<ClipRectF>,
}

impl BoundsTreeSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_draw_rect(&mut self, rect: ClipRectF, draw_order: u64) {
        if rect.is_empty() || !rect.left.is_finite() || !rect.top.is_finite() {
            self.overflow_rects.push(BoundsTreeRect {
                x: rect.left,
                y: rect.top,
                w: rect.width(),
                h: rect.height(),
                draw_order,
            });
            return;
        }
        let x0 = (rect.left / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        let x1 = (rect.right / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        let y0 = (rect.top / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        let y1 = (rect.bottom / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let entry = self.cell_max_order.entry((cx, cy)).or_insert(0);
                if draw_order > *entry {
                    *entry = draw_order;
                }
            }
        }
    }

    pub fn set_modal_rects(&mut self, modals: Vec<ClipRectF>) {
        self.modal_rects = modals;
    }

    pub fn is_occluded(&self, rect: ClipRectF, widget_draw_order: u64) -> bool {
        for &modal in &self.modal_rects {
            if !rect.intersect(modal).is_empty() {
                return true;
            }
        }
        let x0 = (rect.left / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        let x1 = (rect.right / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        let y0 = (rect.top / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        let y1 = (rect.bottom / BOUNDS_TREE_CELL_SIZE).floor() as i32;
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                if let Some(&max_order) = self.cell_max_order.get(&(cx, cy)) {
                    if max_order > widget_draw_order {
                        return true;
                    }
                }
            }
        }
        for entry in &self.overflow_rects {
            if entry.draw_order > widget_draw_order {
                let er = ClipRectF::new(entry.x, entry.y, entry.x + entry.w, entry.y + entry.h);
                if !rect.intersect(er).is_empty() {
                    return true;
                }
            }
        }
        false
    }
}

pub trait TemplateEvalContext {
    fn get_meta(&self, key: &str) -> Option<ExprValue>;
    fn get_setting(&self, key: &str) -> Option<ExprValue>;
    fn get_store_field(&self, key: &str) -> Option<ExprValue>;
}

/// Scoped callback that supplies a borrowed [`TemplateEvalContext`] for `(plugin_id, slot_id, target_id)`.
pub type TemplateContextProvider<'a> =
    dyn Fn(&str, &str, u64, &mut dyn FnMut(&dyn TemplateEvalContext)) + 'a;

#[derive(Debug, Default)]
pub struct MapTemplateContext {
    pub meta: BTreeMap<String, ExprValue>,
    pub settings: BTreeMap<String, ExprValue>,
    pub store_fields: BTreeMap<String, ExprValue>,
}

impl TemplateEvalContext for MapTemplateContext {
    fn get_meta(&self, key: &str) -> Option<ExprValue> {
        self.meta.get(key).cloned()
    }

    fn get_setting(&self, key: &str) -> Option<ExprValue> {
        self.settings.get(key).cloned()
    }

    fn get_store_field(&self, key: &str) -> Option<ExprValue> {
        self.store_fields.get(key).cloned()
    }
}

pub fn evaluate_template_expr(expr: &TemplateExpr, ctx: &dyn TemplateEvalContext) -> ExprValue {
    match expr {
        TemplateExpr::Const(v) => v.clone(),
        TemplateExpr::Meta(k) => ctx.get_meta(k).unwrap_or(ExprValue::Null),
        TemplateExpr::Setting(k) => ctx.get_setting(k).unwrap_or(ExprValue::Null),
        TemplateExpr::StoreField(k) => ctx.get_store_field(k).unwrap_or(ExprValue::Null),
        TemplateExpr::Eq(a, b) => {
            let va = evaluate_template_expr(a, ctx);
            let vb = evaluate_template_expr(b, ctx);
            ExprValue::Bool(va == vb)
        }
        TemplateExpr::Gt(a, b) => compare_num(a, b, ctx, |x, y| x > y),
        TemplateExpr::Gte(a, b) => compare_num(a, b, ctx, |x, y| x >= y),
        TemplateExpr::Lt(a, b) => compare_num(a, b, ctx, |x, y| x < y),
        TemplateExpr::And(a, b) => {
            let va = evaluate_template_expr(a, ctx);
            if !va.as_bool() {
                return ExprValue::Bool(false);
            }
            ExprValue::Bool(evaluate_template_expr(b, ctx).as_bool())
        }
        TemplateExpr::Or(a, b) => {
            let va = evaluate_template_expr(a, ctx);
            if va.as_bool() {
                return ExprValue::Bool(true);
            }
            ExprValue::Bool(evaluate_template_expr(b, ctx).as_bool())
        }
        TemplateExpr::Not(inner) => ExprValue::Bool(!evaluate_template_expr(inner, ctx).as_bool()),
        TemplateExpr::Add(a, b) => arith_num(a, b, ctx, |x, y| x + y),
        TemplateExpr::Sub(a, b) => arith_num(a, b, ctx, |x, y| x - y),
        TemplateExpr::Mul(a, b) => arith_num(a, b, ctx, |x, y| x * y),
        TemplateExpr::Div(a, b) => arith_num(a, b, ctx, |x, y| if y.abs() < 1e-12 { 0.0 } else { x / y }),
        TemplateExpr::FormatDecimal {
            value,
            precision,
            suffix,
        } => {
            let num = evaluate_template_expr(value, ctx).as_f64().unwrap_or(0.0);
            let prec = (*precision as usize).min(6);
            ExprValue::Str(format!("{num:.prec$}{suffix}"))
        }
        TemplateExpr::Concat(parts) => {
            let mut out = String::new();
            for p in parts {
                match evaluate_template_expr(p, ctx) {
                    ExprValue::Null => {}
                    ExprValue::Bool(b) => out.push_str(if b { "true" } else { "false" }),
                    ExprValue::Int(i) => out.push_str(&i.to_string()),
                    ExprValue::Float(f) => out.push_str(&f.to_string()),
                    ExprValue::Str(s) => out.push_str(&s),
                }
            }
            ExprValue::Str(out)
        }
    }
}

fn compare_num(
    a: &TemplateExpr,
    b: &TemplateExpr,
    ctx: &dyn TemplateEvalContext,
    cmp: impl FnOnce(f64, f64) -> bool,
) -> ExprValue {
    let va = evaluate_template_expr(a, ctx).as_f64();
    let vb = evaluate_template_expr(b, ctx).as_f64();
    match (va, vb) {
        (Some(x), Some(y)) => ExprValue::Bool(cmp(x, y)),
        _ => ExprValue::Bool(false),
    }
}

fn arith_num(
    a: &TemplateExpr,
    b: &TemplateExpr,
    ctx: &dyn TemplateEvalContext,
    op: impl FnOnce(f64, f64) -> f64,
) -> ExprValue {
    let x = evaluate_template_expr(a, ctx).as_f64().unwrap_or(0.0);
    let y = evaluate_template_expr(b, ctx).as_f64().unwrap_or(0.0);
    ExprValue::Float(op(x, y))
}

pub fn evaluate_template_to_node(
    tpl: &TemplateDef,
    ctx: &dyn TemplateEvalContext,
    node_id: NodeId,
) -> Option<UiNode> {
    if let Some(when_expr) = &tpl.when_expr {
        if !evaluate_template_expr(when_expr, ctx).as_bool() {
            return None;
        }
    }
    let text = tpl
        .badge_text
        .as_ref()
        .map(|e| match evaluate_template_expr(e, ctx) {
            ExprValue::Str(s) => s,
            ExprValue::Int(i) => i.to_string(),
            ExprValue::Float(f) => f.to_string(),
            ExprValue::Bool(b) => b.to_string(),
            ExprValue::Null => String::new(),
        })
        .unwrap_or_default();

    let mut style: StyleProps = tpl.style.clone();
    if let Some(fg_expr) = &tpl.fg_expr {
        if let ExprValue::Str(s) = evaluate_template_expr(fg_expr, ctx) {
            if let Some(rgba) = crate::seams::parse_css_rgba_token(&s) {
                style.fg = Some(ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3]));
            }
        }
    }
    if let Some(bg_expr) = &tpl.bg_expr {
        if let ExprValue::Str(s) = evaluate_template_expr(bg_expr, ctx) {
            if let Some(rgba) = crate::seams::parse_css_rgba_token(&s) {
                style.bg = Some(ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3]));
            }
        }
    }

    Some(UiNode {
        id: node_id,
        widget_type: WidgetType::Badge(text),
        style,
        classes: tpl.classes.clone(),
        on_click: tpl.on_click,
        on_change: None,
        children: Vec::new(),
        ..Default::default()
    })
}

fn evaluate_template_children(
    specs: &[TemplateChildSpec],
    ctx: &dyn TemplateEvalContext,
    base_id: NodeId,
    out_nodes: &mut Vec<UiNode>,
) -> Vec<NodeId> {
    let mut ids = Vec::with_capacity(specs.len());
    for (idx, spec) in specs.iter().enumerate() {
        let id = base_id.saturating_add(idx as u32);
        let mut style = spec.style.clone();
        let text_val = spec.text_expr.as_ref().map(|e| match evaluate_template_expr(e, ctx) {
            ExprValue::Str(s) => s,
            ExprValue::Int(i) => i.to_string(),
            ExprValue::Float(f) => f.to_string(),
            ExprValue::Bool(b) => b.to_string(),
            ExprValue::Null => String::new(),
        });
        if let Some(fg_expr) = &spec.fg_expr {
            if let ExprValue::Str(s) = evaluate_template_expr(fg_expr, ctx) {
                if let Some(rgba) = crate::seams::parse_css_rgba_token(&s) {
                    style.fg = Some(ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3]));
                }
            }
        }
        if let Some(bg_expr) = &spec.bg_expr {
            if let ExprValue::Str(s) = evaluate_template_expr(bg_expr, ctx) {
                if let Some(rgba) = crate::seams::parse_css_rgba_token(&s) {
                    style.bg = Some(ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3]));
                }
            }
        }
        let mut widget_type = spec.widget_type.clone();
        if let Some(t) = text_val {
            match &mut widget_type {
                WidgetType::Text(inner) | WidgetType::Badge(inner) | WidgetType::Markdown(inner) => {
                    *inner = t;
                }
                WidgetType::Button { label, .. } => {
                    *label = t;
                }
                _ => {}
            }
        }
        out_nodes.push(UiNode {
            id,
            widget_type,
            style,
            classes: spec.classes.clone(),
            ..Default::default()
        });
        ids.push(id);
    }
    ids
}

pub fn evaluate_template_tree(
    tpl: &TemplateDef,
    ctx: &dyn TemplateEvalContext,
    root_id: NodeId,
) -> Option<Vec<UiNode>> {
    let mut root = evaluate_template_to_node(tpl, ctx, root_id)?;
    let mut nodes = Vec::with_capacity(1 + tpl.children.len());
    let mut child_nodes = Vec::with_capacity(tpl.children.len());
    let child_ids = evaluate_template_children(
        &tpl.children,
        ctx,
        root_id.saturating_mul(100).saturating_add(1),
        &mut child_nodes,
    );
    if !child_ids.is_empty() {
        root.widget_type = WidgetType::Row;
        root.children = child_ids;
    }
    nodes.push(root);
    nodes.extend(child_nodes);
    Some(nodes)
}

pub fn measure_text_width_px(text: &str, font_size: f32, font_bytes: Option<&[u8]>) -> f32 {
    if let Some(bytes) = font_bytes {
        if let Ok(font) = FontRef::try_from_slice(bytes) {
            let scaled = font.as_scaled(font_size.max(8.0));
            let mut width = 0.0f32;
            for ch in text.chars() {
                width += scaled.h_advance(font.glyph_id(ch));
            }
            return width;
        }
    }
    (text.chars().count() as f32) * (font_size.max(8.0) * 0.58)
}

#[derive(Debug, Clone)]
pub struct MountedSlotTree {
    pub plugin_id: String,
    pub slot_id: String,
    pub target_id: u64,
    pub root: Option<NodeId>,
    pub nodes: BTreeMap<NodeId, UiNode>,
    pub intrinsic_size: IntrinsicSize,
    pub scroll_policy: ScrollPolicy,
}

impl MountedSlotTree {
    pub fn apply_ops(&mut self, ops: &[UiOp]) {
        for op in ops {
            match op {
                UiOp::ReplaceTree { root, nodes } => {
                    self.root = *root;
                    self.nodes.clear();
                    for node in nodes {
                        self.nodes.insert(node.id, node.clone());
                    }
                }
                UiOp::UpsertNode(node) => {
                    self.nodes.insert(node.id, node.clone());
                    if self.root.is_none() {
                        self.root = Some(node.id);
                    }
                }
                UiOp::RemoveNode(id) => {
                    self.nodes.remove(id);
                    if self.root == Some(*id) {
                        self.root = None;
                    }
                }
                UiOp::PatchStyle { id, style } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.style = style.clone();
                    }
                }
                UiOp::SetChildren { id, children } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.children = children.clone();
                    }
                }
            }
        }
    }

    pub fn estimated_gutter(&self) -> Edges {
        let w = self.intrinsic_size.width.unwrap_or_else(|| {
            self.root
                .and_then(|r| self.nodes.get(&r))
                .map(|n| match &n.widget_type {
                    WidgetType::Badge(t) | WidgetType::Text(t) | WidgetType::Markdown(t) => {
                        measure_text_width_px(t, n.style.font_size.unwrap_or(11.0), None) + 14.0
                    }
                    WidgetType::Button { label, .. } => {
                        measure_text_width_px(label, 12.0, None) + 20.0
                    }
                    WidgetType::Checkbox { label, .. } | WidgetType::Radio { label, .. } => {
                        let txt = label.as_deref().unwrap_or("");
                        26.0 + measure_text_width_px(txt, n.style.font_size.unwrap_or(12.0), None)
                    }
                    WidgetType::Progress { .. } | WidgetType::TimeBar { .. } => {
                        n.style.width.unwrap_or(120.0)
                    }
                    WidgetType::Spinner { size } => size.unwrap_or(20.0),
                    _ => n.style.width.unwrap_or(48.0),
                })
                .unwrap_or(0.0)
        });
        let h = self
            .intrinsic_size
            .height
            .or(self.intrinsic_size.min_height)
            .unwrap_or(0.0);
        if self.slot_id == SLOT_MESSAGE_ACCESSORY {
            Edges {
                top: 0.0,
                right: 0.0,
                bottom: h + 4.0,
                left: 0.0,
            }
        } else {
            Edges {
                top: 0.0,
                right: w + 6.0,
                bottom: 0.0,
                left: 0.0,
            }
        }
    }
}

const QUARANTINED_GLOBAL: u8 = 1 << 0;
const QUARANTINED_MESSAGE_SLOTS: u8 = 1 << 1;
const QUARANTINED_LEYLINE_MENU_COPY: u8 = 1 << 2;
const QUARANTINED_SETTINGS_SIDEBAR: u8 = 1 << 3;
const QUARANTINED_SHELL_SLOTS: u8 = 1 << 4;
const QUARANTINED_NATIVE_DIV_SPLICE: u8 = 1 << 5;

#[derive(Clone, Copy)]
struct SlotStatusSnapshot {
    caps: SunriseCaps,
    quarantined_mask: u8,
}

impl SlotStatusSnapshot {
    fn from_registry(registry: &SlotRegistry) -> Self {
        let caps = *registry.caps.read();
        let quarantined = registry.quarantined.read();
        let mut quarantined_mask = 0u8;
        for q in quarantined.iter() {
            match q.as_str() {
                "gpui_div_new" | "gpui_div_into_any" => quarantined_mask |= QUARANTINED_GLOBAL,
                "message_slots" => quarantined_mask |= QUARANTINED_MESSAGE_SLOTS,
                "leyline_menu_copy" => quarantined_mask |= QUARANTINED_LEYLINE_MENU_COPY,
                "settings_sidebar" => quarantined_mask |= QUARANTINED_SETTINGS_SIDEBAR,
                "shell_slots" => quarantined_mask |= QUARANTINED_SHELL_SLOTS,
                "native_div_splice" => quarantined_mask |= QUARANTINED_NATIVE_DIV_SPLICE,
                _ => {}
            }
        }
        Self {
            caps,
            quarantined_mask,
        }
    }

    fn slot_native_requirement(slot_id: &str) -> (SunriseCaps, &'static str, u8) {
        match slot_id {
            SLOT_MESSAGE_TIME
            | SLOT_USERNAME_BADGES
            | SLOT_MESSAGE_HEADER
            | SLOT_MESSAGE_AUTHOR
            | SLOT_MESSAGE_ACCESSORY
            | SLOT_MESSAGE_ROW
            | SLOT_MESSAGE_POPOVER => (
                SunriseCaps::NATIVE_DIV_SPLICE | SunriseCaps::MESSAGE_SLOTS,
                "message_slots",
                QUARANTINED_MESSAGE_SLOTS,
            ),
            SLOT_CONTEXT_MENU => (
                SunriseCaps::LEYLINE_MENUS,
                "leyline_menu_copy",
                QUARANTINED_LEYLINE_MENU_COPY,
            ),
            SLOT_SETTINGS_PAGE => (
                SunriseCaps::NATIVE_DIV_SPLICE | SunriseCaps::SETTINGS_PAGE,
                "settings_sidebar",
                QUARANTINED_SETTINGS_SIDEBAR,
            ),
            SLOT_MEMBER_LIST_DECORATOR
            | SLOT_CHANNEL_LIST_DECORATOR
            | SLOT_CHATBAR_BUTTON
            | SLOT_HEADERBAR_ACTION
            | SLOT_USER_AREA_PANEL
            | SLOT_USER_AREA_BUTTON
            | SLOT_SERVER_LIST_ITEM
            | SLOT_PROFILE_BADGE => (
                SunriseCaps::NATIVE_DIV_SPLICE | SunriseCaps::SHELL_SLOTS,
                "shell_slots",
                QUARANTINED_SHELL_SLOTS,
            ),
            _ => (
                SunriseCaps::NATIVE_DIV_SPLICE,
                "native_div_splice",
                QUARANTINED_NATIVE_DIV_SPLICE,
            ),
        }
    }

    fn classify(self, slot_id: &str) -> SlotStatus {
        let (required, _, hook_bit) = Self::slot_native_requirement(slot_id);
        let is_q = (self.quarantined_mask & (QUARANTINED_GLOBAL | hook_bit)) != 0;
        if self.caps.contains(required) && !is_q {
            SlotStatus::ActiveNative
        } else if self.caps.contains(SunriseCaps::OVERLAY_DCOMP) {
            SlotStatus::DegradedOverlay
        } else {
            SlotStatus::Unavailable
        }
    }

    fn classify_with_reason(self, slot_id: &str) -> (SlotStatus, Option<String>) {
        let (required, hook_name, hook_bit) = Self::slot_native_requirement(slot_id);
        let is_q = (self.quarantined_mask & (QUARANTINED_GLOBAL | hook_bit)) != 0;
        if self.caps.contains(required) && !is_q {
            return (SlotStatus::ActiveNative, None);
        }

        if self.caps.contains(SunriseCaps::OVERLAY_DCOMP) {
            let reason = if is_q {
                format!("hook '{hook_name}' quarantined; degraded to OverlayLayer")
            } else {
                format!("missing native cap {:?}; degraded to OverlayLayer", required)
            };
            (SlotStatus::DegradedOverlay, Some(reason))
        } else {
            (
                SlotStatus::Unavailable,
                Some("both native splice and OVERLAY_DCOMP unavailable".to_owned()),
            )
        }
    }
}

pub struct SlotRegistry {
    caps: RwLock<SunriseCaps>,
    quarantined: RwLock<Vec<String>>,
    arena: RwLock<SlotMap<DefaultKey, MountedSlotTree>>,
    index: DashMap<(String, String, u64), DefaultKey>,
    templates: RwLock<FxHashMap<String, Vec<TemplateDef>>>,
}

impl SlotRegistry {
    pub fn new(caps: SunriseCaps, quarantined: Vec<String>) -> Self {
        Self {
            caps: RwLock::new(caps),
            quarantined: RwLock::new(quarantined),
            arena: RwLock::new(SlotMap::new()),
            index: DashMap::new(),
            templates: RwLock::new(FxHashMap::default()),
        }
    }

    pub fn set_caps(&self, caps: SunriseCaps) {
        *self.caps.write() = caps;
    }

    pub fn set_quarantined(&self, quarantined: Vec<String>) {
        *self.quarantined.write() = quarantined;
    }

    pub fn caps(&self) -> SunriseCaps {
        *self.caps.read()
    }

    pub fn templates_for_slot(&self, slot_id: &str) -> Vec<TemplateDef> {
        self.templates
            .read()
            .get(slot_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn mounted_trees_for_target(&self, slot_id: &str, target_id: u64) -> Vec<MountedSlotTree> {
        let arena = self.arena.read();
        arena
            .values()
            .filter(|t| t.slot_id == slot_id && (t.target_id == target_id || t.target_id == 0))
            .cloned()
            .collect()
    }

    pub fn has_degraded_overlay_work(&self) -> bool {
        let status_snapshot = SlotStatusSnapshot::from_registry(self);
        let is_degraded =
            |slot_id: &str| status_snapshot.classify(slot_id) == SlotStatus::DegradedOverlay;
        if self.arena.read().values().any(|tree| is_degraded(&tree.slot_id)) {
            return true;
        }
        self.templates.read().keys().any(|slot_id| is_degraded(slot_id))
    }

    pub fn build_overlay_fallback_batches(
        &self,
        scope_tree: &mut ScopeTree,
        bounds_tree: &BoundsTreeSnapshot,
        template_ctx_provider: &TemplateContextProvider<'_>,
    ) -> (Vec<ScissorUiBatch>, Vec<OverlayHitRect>) {
        let status_snapshot = SlotStatusSnapshot::from_registry(self);
        if !status_snapshot.caps.contains(SunriseCaps::OVERLAY_DCOMP) {
            return (Vec::new(), Vec::new());
        }

        let mut batches = Vec::new();
        let mut hit_rects = Vec::new();
        {
            let arena = self.arena.read();

            for tree in arena.values() {
                if status_snapshot.classify(&tree.slot_id) != SlotStatus::DegradedOverlay {
                    continue;
                }
                let Some(root) = tree.root else {
                    continue;
                };
                let snowflake = if tree.target_id == 0 {
                    None
                } else {
                    Some(tree.target_id)
                };
                let gutter = tree.estimated_gutter();
                scope_tree.reserve_overlay_gutter(&tree.slot_id, tree.target_id, gutter);

                let Some(anchor) = scope_tree.find_anchor_by_slot(&tree.slot_id, snowflake) else {
                    continue;
                };
                let widget_bounds =
                    compute_overlay_widget_rect(anchor.geometry.bounds, &tree.slot_id, gutter);
                let clipped = widget_bounds.intersect(anchor.content_mask);
                if clipped.is_empty() {
                    continue;
                }
                let occluded = bounds_tree.is_occluded(clipped, 100);
                if occluded {
                    continue;
                }
                let handler_id = tree.nodes.get(&root).and_then(|n| n.on_click);
                hit_rects.push(OverlayHitRect {
                    slot_id: tree.slot_id.clone(),
                    target_id: tree.target_id,
                    rect: clipped,
                    z_order: 100,
                    occluded: false,
                    handler_id,
                });
                batches.push(ScissorUiBatch {
                    slot_id: tree.slot_id.clone(),
                    target_id: tree.target_id,
                    anchor_bounds: widget_bounds,
                    content_mask: anchor.content_mask,
                    root,
                    nodes: tree.nodes.values().cloned().collect(),
                });
            }
        }

        let templates = self.templates.read();
        if templates.is_empty() {
            return (batches, hit_rects);
        }

        let anchors: Vec<(&'static str, u64, ClipRectF, ClipRectF)> = scope_tree
            .nodes()
            .values()
            .filter_map(|n| {
                let slot = n.slot_id?;
                let sf = n.snowflake?;
                if n.hitbox_suppressed {
                    return None;
                }
                Some((slot, sf, n.geometry.bounds, n.content_mask))
            })
            .collect();

        for (slot_id, sf, anchor_bounds, content_mask) in anchors {
            let Some(slot_templates) = templates.get(slot_id) else {
                continue;
            };
            if status_snapshot.classify(slot_id) != SlotStatus::DegradedOverlay {
                continue;
            }
            for tpl in slot_templates {
                let mut evaluated = None;
                template_ctx_provider(&tpl.plugin_id, slot_id, sf, &mut |ctx| {
                    evaluated = evaluate_template_tree(tpl, ctx, 1);
                });
                if let Some(nodes) = evaluated {
                    let root_node = &nodes[0];
                    let width = tpl
                        .intrinsic_size
                        .and_then(|s| s.width)
                        .unwrap_or_else(|| match &root_node.widget_type {
                            WidgetType::Badge(text) => {
                                measure_text_width_px(
                                    text,
                                    root_node.style.font_size.unwrap_or(11.0),
                                    None,
                                ) + 14.0
                            }
                            _ => 48.0 + (tpl.children.len() as f32) * 28.0,
                        });
                    let gutter = Edges {
                        top: 0.0,
                        right: width + 6.0,
                        bottom: 0.0,
                        left: 0.0,
                    };
                    scope_tree.reserve_overlay_gutter(slot_id, sf, gutter);
                    let widget_bounds =
                        compute_overlay_widget_rect(anchor_bounds, slot_id, gutter);
                    let clipped = widget_bounds.intersect(content_mask);
                    if clipped.is_empty() || bounds_tree.is_occluded(clipped, 100) {
                        continue;
                    }
                    hit_rects.push(OverlayHitRect {
                        slot_id: slot_id.to_owned(),
                        target_id: sf,
                        rect: clipped,
                        z_order: 100,
                        occluded: false,
                        handler_id: root_node.on_click,
                    });
                    batches.push(ScissorUiBatch {
                        slot_id: slot_id.to_owned(),
                        target_id: sf,
                        anchor_bounds: widget_bounds,
                        content_mask,
                        root: 1,
                        nodes,
                    });
                }
            }
        }

        (batches, hit_rects)
    }
}

impl SlotCommitSink for SlotRegistry {
    fn commit_slot_batch(&self, batch: SlotCommitBatch) -> Result<(), BridgeError> {
        if batch.slot_id.is_empty() || batch.plugin_id.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "slot_id and plugin_id must be non-empty".to_owned(),
            ));
        }
        let key_tuple = (
            batch.plugin_id.clone(),
            batch.slot_id.clone(),
            batch.target_id,
        );
        let mut arena = self.arena.write();
        if let Some(existing_key) = self.index.get(&key_tuple).map(|k| *k) {
            if let Some(tree) = arena.get_mut(existing_key) {
                tree.intrinsic_size = batch.intrinsic_size;
                tree.scroll_policy = batch.scroll_policy;
                tree.apply_ops(&batch.ops);
                return Ok(());
            }
        }
        let mut tree = MountedSlotTree {
            plugin_id: batch.plugin_id,
            slot_id: batch.slot_id,
            target_id: batch.target_id,
            root: None,
            nodes: BTreeMap::new(),
            intrinsic_size: batch.intrinsic_size,
            scroll_policy: batch.scroll_policy,
        };
        tree.apply_ops(&batch.ops);
        let slot_key = arena.insert(tree);
        self.index.insert(key_tuple, slot_key);
        Ok(())
    }

    fn mount_template(&self, template: TemplateDef) -> Result<(), BridgeError> {
        if template.slot_id.is_empty() || template.plugin_id.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "template slot_id and plugin_id must be non-empty".to_owned(),
            ));
        }
        let mut guard = self.templates.write();
        let list = guard.entry(template.slot_id.clone()).or_default();
        list.retain(|t| t.plugin_id != template.plugin_id);
        list.push(template);
        Ok(())
    }

    fn unmount_plugin_slots(&self, plugin_id: &str) -> Result<(), BridgeError> {
        let mut keys_to_remove = Vec::new();
        for entry in self.index.iter() {
            if entry.key().0 == plugin_id {
                keys_to_remove.push((entry.key().clone(), *entry.value()));
            }
        }
        let mut arena = self.arena.write();
        for (k, slot_key) in keys_to_remove {
            self.index.remove(&k);
            arena.remove(slot_key);
        }
        drop(arena);
        self.templates.write().retain(|_, list| {
            list.retain(|t| t.plugin_id != plugin_id);
            !list.is_empty()
        });
        Ok(())
    }

    fn unmount_slot_target(
        &self,
        plugin_id: &str,
        slot_id: &str,
        target_id: Option<Snowflake>,
    ) -> Result<(), BridgeError> {
        let mut keys_to_remove = Vec::new();
        for entry in self.index.iter() {
            let (pid, sid, tid) = entry.key();
            if pid == plugin_id && sid == slot_id && target_id.map(|want| want == *tid).unwrap_or(true) {
                keys_to_remove.push((entry.key().clone(), *entry.value()));
            }
        }
        let mut arena = self.arena.write();
        for (k, slot_key) in keys_to_remove {
            self.index.remove(&k);
            arena.remove(slot_key);
        }
        drop(arena);
        if target_id.is_none() {
            let mut templates = self.templates.write();
            if let Some(list) = templates.get_mut(slot_id) {
                list.retain(|t| t.plugin_id != plugin_id);
                if list.is_empty() {
                    templates.remove(slot_id);
                }
            }
        }
        Ok(())
    }

    fn slot_status(&self, slot_id: &str) -> SlotStatus {
        SlotStatusSnapshot::from_registry(self).classify(slot_id)
    }

    fn slot_diagnostics(&self) -> Vec<SlotDiagnostics> {
        let status_snapshot = SlotStatusSnapshot::from_registry(self);
        let arena = self.arena.read();
        let templates = self.templates.read();
        CANONICAL_SLOTS
            .iter()
            .map(|&slot_id| {
                let (status, fallback_reason) = status_snapshot.classify_with_reason(slot_id);
                let mut plugins = std::collections::BTreeSet::new();
                let mut active_nodes = 0usize;
                for tree in arena.values() {
                    if tree.slot_id == slot_id {
                        plugins.insert(tree.plugin_id.as_str());
                        active_nodes += tree.nodes.len();
                    }
                }
                if let Some(slot_templates) = templates.get(slot_id) {
                    for tpl in slot_templates {
                        plugins.insert(tpl.plugin_id.as_str());
                        active_nodes += 1;
                    }
                }
                SlotDiagnostics {
                    slot_id: slot_id.to_owned(),
                    status,
                    mounted_plugins: plugins.len(),
                    active_nodes,
                    fallback_reason,
                }
            })
            .collect()
    }
}

fn compute_overlay_widget_rect(anchor: ClipRectF, slot_id: &str, gutter: Edges) -> ClipRectF {
    if slot_id == SLOT_MESSAGE_ACCESSORY {
        let h = gutter.bottom.max(20.0);
        ClipRectF::new(anchor.left, anchor.bottom + 2.0, anchor.right, anchor.bottom + 2.0 + h)
    } else {
        let w = gutter.right.max(40.0);
        let h = anchor.height().max(18.0);
        ClipRectF::new(anchor.right + 4.0, anchor.top, anchor.right + 4.0 + w, anchor.top + h)
    }
}
