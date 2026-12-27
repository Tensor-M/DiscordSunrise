use dashmap::DashMap;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{
    A11yMeta, CompiledStylesheet, DisplayValue, Edges, EffectPatch, LengthValue, SymbolId,
    TaffyPatch, VisualStylePatch, parse_snowflake_element_id,
};
use sunrise_css::{MatchNode, SelectorIndex, merge_stylesheets, state_flags};

use crate::dcomp::ClipRectF;

pub type FnElemIdPush = unsafe extern "C" fn(*mut u8, *const u8);
pub type FnElemIdGuardDrop = unsafe extern "C" fn(*mut u8);
pub type FnTaffyNodeStyle =
    unsafe extern "C" fn(*mut u8, u64, *const u8, f32, f32, *const u64, usize) -> u64;
pub type FnTaffyComputeChildLayout =
    unsafe extern "C" fn(*mut u8, *mut u8, *mut u8, u64, *const u8) -> *mut u8;

static GLOBAL_SCOPE_TREE: OnceLock<Arc<RwLock<ScopeTree>>> = OnceLock::new();
static ORIG_ELEM_ID_PUSH: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_ELEM_ID_GUARD_DROP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_TAFFY_NODE_STYLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_TAFFY_COMPUTE_CHILD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SEAM3_ACTIVE: AtomicBool = AtomicBool::new(false);
static SEAM3_FRAME_EVALUATED: AtomicBool = AtomicBool::new(false);
static SEAM3_PENDING_RESET: AtomicBool = AtomicBool::new(false);
static SEAM3_EVAL_COUNT: AtomicU64 = AtomicU64::new(0);
const SEAM3_MAX_FRAME_NODES: usize = 16_384;

pub fn set_seam3_active(active: bool) {
    SEAM3_ACTIVE.store(active, Ordering::Release);
    if !active {
        SEAM3_FRAME_EVALUATED.store(false, Ordering::Release);
    }
}

pub fn is_seam3_active() -> bool {
    SEAM3_ACTIVE.load(Ordering::Relaxed)
}

pub fn on_seam3_frame_committed() {
    if SEAM3_ACTIVE.load(Ordering::Relaxed) {
        SEAM3_FRAME_EVALUATED.store(false, Ordering::Release);
        SEAM3_PENDING_RESET.store(true, Ordering::Release);
    }
}

pub fn seam3_eval_count() -> u64 {
    SEAM3_EVAL_COUNT.load(Ordering::Relaxed)
}

pub const PHOENIX_ELEMENT_ID_SIZE: usize = 40;
pub const PHOENIX_ELEMENT_ID_TAG_NAME: u8 = 2;
pub const PHOENIX_SHARED_STRING_STATIC_FLAG: u8 = 24;
pub const PHOENIX_SHARED_STRING_ARC_FLAG: u8 = 25;
pub const PHOENIX_INLINE_STACK_CAP: usize = 32;
pub const PHOENIX_TAFFY_DISPLAY_NONE_BYTE: u8 = 4;
const MIN_VALID_USER_PTR: usize = 0x10000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaffyGeometrySnapshot {
    pub bounds: ClipRectF,
    pub margin: Edges,
    pub border: Edges,
    pub padding: Edges,
    pub display_byte: u8,
    pub flex_direction: Option<String>,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

impl TaffyGeometrySnapshot {
    pub fn with_bounds(left: f32, top: f32, width: f32, height: f32) -> Self {
        Self {
            bounds: ClipRectF::new(left, top, left + width, top + height),
            margin: Edges::default(),
            border: Edges::default(),
            padding: Edges::default(),
            display_byte: 2,
            flex_direction: None,
            width: Some(width),
            height: Some(height),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ElementScopeFrame {
    pub element_id: String,
    pub global_path: String,
    pub last_node: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ShadowLayoutNode {
    pub node_id: u64,
    pub parent: Option<u64>,
    pub children: Vec<u64>,
    pub owner_element_id: Option<String>,
    pub global_element_path: Option<String>,
    pub slot_id: Option<&'static str>,
    pub snowflake: Option<u64>,
    pub classes: Vec<String>,
    pub view_tag: Option<String>,
    pub leyline_tag: Option<String>,
    pub data_attrs: Vec<(String, String)>,
    pub a11y: Option<A11yMeta>,
    pub state_mask: u8,
    pub geometry: TaffyGeometrySnapshot,
    pub content_mask: ClipRectF,
    pub hitbox_suppressed: bool,
}

impl ShadowLayoutNode {
    pub fn new(node_id: u64) -> Self {
        Self {
            node_id,
            parent: None,
            children: Vec::new(),
            owner_element_id: None,
            global_element_path: None,
            slot_id: None,
            snowflake: None,
            classes: Vec::new(),
            view_tag: None,
            leyline_tag: None,
            data_attrs: Vec::new(),
            a11y: None,
            state_mask: state_flags::NONE,
            geometry: TaffyGeometrySnapshot::default(),
            content_mask: ClipRectF::new(0.0, 0.0, 1920.0, 1080.0),
            hitbox_suppressed: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedNodePatch {
    pub node_id: u64,
    pub matched_rule_count: usize,
    pub taffy: TaffyPatch,
    pub visual: VisualStylePatch,
    pub effect: EffectPatch,
    pub gutter_reserve: Edges,
    pub suppress_hitbox: bool,
    pub display_none_byte: Option<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct TopDownEvalReport {
    pub evaluated_nodes: usize,
    pub matched_nodes: usize,
    pub suppressed_hitboxes: Vec<u64>,
    pub dirty_nodes: Vec<u64>,
    pub resolved: FxHashMap<u64, ResolvedNodePatch>,
}

pub fn extract_trailing_snowflake(element_id: &str) -> Option<u64> {
    if let Some((_, sf)) = parse_snowflake_element_id(element_id) {
        return Some(sf);
    }
    let idx = element_id.rfind('-')?;
    let suffix = &element_id[idx + 1..];
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<u64>().ok()
}

pub unsafe fn read_phoenix_element_id(elem_ptr: *const u8) -> Option<String> {
    if (elem_ptr as usize) < MIN_VALID_USER_PTR {
        return None;
    }
    let tag = unsafe { *elem_ptr };
    if tag != PHOENIX_ELEMENT_ID_TAG_NAME {
        return None;
    }
    let s_tag = unsafe { *elem_ptr.add(8) };
    if s_tag < PHOENIX_SHARED_STRING_STATIC_FLAG {
        let len = s_tag as usize;
        if len == 0 {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(elem_ptr.add(9), len) };
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    if s_tag == PHOENIX_SHARED_STRING_STATIC_FLAG {
        let str_ptr = unsafe { *(elem_ptr.add(16) as *const *const u8) };
        let str_len = unsafe { *(elem_ptr.add(24) as *const usize) };
        if (str_ptr as usize) < MIN_VALID_USER_PTR || str_len == 0 || str_len > 4096 {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(str_ptr, str_len) };
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    if s_tag == PHOENIX_SHARED_STRING_ARC_FLAG {
        let arc_ptr = unsafe { *(elem_ptr.add(16) as *const *const u8) };
        let str_len = unsafe { *(elem_ptr.add(24) as *const usize) };
        if (arc_ptr as usize) < MIN_VALID_USER_PTR || str_len == 0 || str_len > 4096 {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(arc_ptr.add(16), str_len) };
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    None
}

pub unsafe fn read_window_element_id_stack(
    window_ptr: *const u8,
    elem_stack_offset: usize,
) -> Vec<String> {
    if window_ptr.is_null() || elem_stack_offset == 0 {
        return Vec::new();
    }
    let stack_base = unsafe { window_ptr.add(elem_stack_offset) };
    let len_tag = unsafe { *(stack_base.add(0x500) as *const usize) };
    let (data_ptr, count) = if len_tag <= PHOENIX_INLINE_STACK_CAP {
        (stack_base, len_tag)
    } else {
        let spilled_ptr = unsafe { *(stack_base as *const *const u8) };
        let spilled_len = unsafe { *(stack_base.add(8) as *const usize) };
        (spilled_ptr, spilled_len.min(256))
    };
    if data_ptr.is_null() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let entry = unsafe { data_ptr.add(i * PHOENIX_ELEMENT_ID_SIZE) };
        if let Some(id) = unsafe { read_phoenix_element_id(entry) } {
            out.push(id);
        }
    }
    out
}

pub struct ScopeTree {
    scope_stack: SmallVec<[ElementScopeFrame; 32]>,
    nodes: FxHashMap<u64, ShadowLayoutNode>,
    insertion_order: Vec<u64>,
    slot_snowflake_anchors: FxHashMap<&'static str, FxHashMap<u64, SmallVec<[u64; 2]>>>,
    static_slot_anchors: FxHashMap<Cow<'static, str>, SmallVec<[u64; 2]>>,
    a11y_cache: DashMap<String, A11yMeta>,
    gutter_reservations: FxHashMap<(String, u64), Edges>,
    static_gutter_reservations: FxHashMap<String, Edges>,
    stylesheets: BTreeMap<String, (bool, CompiledStylesheet)>,
    merged_sheet: CompiledStylesheet,
    selector_index: SelectorIndex,
    last_resolved: FxHashMap<u64, ResolvedNodePatch>,
    frame_index: u64,
    eval_count: u64,
    selector_index_rebuild_count: u64,
}

impl Default for ScopeTree {
    fn default() -> Self {
        Self::new()
    }
}

impl ScopeTree {
    pub fn new() -> Self {
        let empty = CompiledStylesheet::default();
        let selector_index = SelectorIndex::build(&empty);
        Self {
            scope_stack: SmallVec::new(),
            nodes: FxHashMap::default(),
            insertion_order: Vec::new(),
            slot_snowflake_anchors: FxHashMap::default(),
            static_slot_anchors: FxHashMap::default(),
            a11y_cache: DashMap::new(),
            gutter_reservations: FxHashMap::default(),
            static_gutter_reservations: FxHashMap::default(),
            stylesheets: BTreeMap::new(),
            merged_sheet: empty,
            selector_index,
            last_resolved: FxHashMap::default(),
            frame_index: 0,
            eval_count: 0,
            selector_index_rebuild_count: 0,
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame_index = self.frame_index.saturating_add(1);
        self.scope_stack.clear();
        self.nodes.clear();
        self.insertion_order.clear();
        self.slot_snowflake_anchors.clear();
        self.static_slot_anchors.clear();
    }

    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    pub fn eval_count(&self) -> u64 {
        self.eval_count
    }

    pub fn selector_index_rebuild_count(&self) -> u64 {
        self.selector_index_rebuild_count
    }

    pub fn upsert_stylesheet(&mut self, sheet: CompiledStylesheet) {
        self.upsert_stylesheet_with_enabled(sheet, true);
    }

    pub fn upsert_stylesheet_with_enabled(
        &mut self,
        sheet: CompiledStylesheet,
        enabled: bool,
    ) -> bool {
        let prev_enabled = self
            .stylesheets
            .insert(sheet.id.clone(), (enabled, sheet))
            .map(|(was_enabled, _)| was_enabled)
            .unwrap_or(false);
        if enabled || prev_enabled {
            self.rebuild_selector_index();
        }
        prev_enabled
    }

    pub fn upsert_stylesheets(&mut self, sheets: Vec<CompiledStylesheet>) {
        if sheets.is_empty() {
            return;
        }
        for sheet in sheets {
            self.stylesheets.insert(sheet.id.clone(), (true, sheet));
        }
        self.rebuild_selector_index();
    }

    pub fn remove_stylesheet(&mut self, stylesheet_id: &str) {
        self.stylesheets.remove(stylesheet_id);
        self.rebuild_selector_index();
    }

    pub fn set_stylesheet_enabled(&mut self, stylesheet_id: &str, enabled: bool) {
        if let Some(entry) = self.stylesheets.get_mut(stylesheet_id) {
            entry.0 = enabled;
            self.rebuild_selector_index();
        }
    }

    pub fn list_stylesheet_ids(&self) -> Vec<String> {
        self.stylesheets.keys().cloned().collect()
    }

    pub fn merged_stylesheet(&self) -> &CompiledStylesheet {
        &self.merged_sheet
    }

    fn rebuild_selector_index(&mut self) {
        self.selector_index_rebuild_count = self.selector_index_rebuild_count.saturating_add(1);
        let active: Vec<CompiledStylesheet> = self
            .stylesheets
            .values()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, sheet)| sheet.clone())
            .collect();
        self.merged_sheet = if active.is_empty() {
            CompiledStylesheet::default()
        } else {
            merge_stylesheets(&active, "sunrise-merged")
        };
        self.selector_index = SelectorIndex::build(&self.merged_sheet);
    }

    pub fn has_active_gutters(&self) -> bool {
        !self.gutter_reservations.is_empty() || !self.static_gutter_reservations.is_empty()
    }

    pub fn has_active_rules_or_gutters(&self) -> bool {
        self.selector_index.rule_count() > 0 || self.has_active_gutters()
    }

    pub fn on_scope_push(&mut self, element_id: impl Into<String>) {
        if self.nodes.len() >= SEAM3_MAX_FRAME_NODES {
            self.begin_frame();
        }
        let element_id = element_id.into();
        let global_path = if self.a11y_cache.is_empty() {
            String::new()
        } else if let Some(parent) = self.scope_stack.last() {
            let parent_prefix = if parent.global_path.is_empty() {
                parent.element_id.as_str()
            } else {
                parent.global_path.as_str()
            };
            format!("{parent_prefix}/{element_id}")
        } else {
            element_id.clone()
        };
        self.scope_stack.push(ElementScopeFrame {
            element_id,
            global_path,
            last_node: None,
        });
    }

    pub fn on_taffy_node_sync(
        &mut self,
        node_id: u64,
        children: &[u64],
        geometry: TaffyGeometrySnapshot,
    ) {
        if self.nodes.len() >= SEAM3_MAX_FRAME_NODES {
            self.begin_frame();
        }
        let is_new = !self.nodes.contains_key(&node_id);
        if is_new {
            self.insertion_order.push(node_id);
        }
        {
            let entry = self
                .nodes
                .entry(node_id)
                .or_insert_with(|| ShadowLayoutNode::new(node_id));
            entry.children.clear();
            entry.children.extend_from_slice(children);
            entry.geometry = geometry;
        }
        for &child_id in children {
            let child = self
                .nodes
                .entry(child_id)
                .or_insert_with(|| ShadowLayoutNode::new(child_id));
            child.parent = Some(node_id);
        }
        if let Some(top) = self.scope_stack.last_mut() {
            top.last_node = Some(node_id);
        }
    }

    pub fn on_scope_drop(&mut self) -> Option<u64> {
        let frame = self.scope_stack.pop()?;
        let owner_node_id = frame.last_node?;
        let cached_a11y = self
            .a11y_cache
            .get(&frame.global_path)
            .or_else(|| self.a11y_cache.get(&frame.element_id))
            .map(|v| v.clone());

        let mut indexed: Option<(Option<&'static str>, Option<u64>, String)> = None;
        if let Some(node) = self.nodes.get_mut(&owner_node_id) {
            if node.owner_element_id.is_none() {
                let parsed = parse_snowflake_element_id(&frame.element_id);
                let snowflake = extract_trailing_snowflake(&frame.element_id);
                let slot_id = parsed.map(|(slot, _)| slot);
                node.slot_id = slot_id;
                node.snowflake = snowflake;
                node.owner_element_id = Some(frame.element_id.clone());
                node.global_element_path = Some(frame.global_path);
                if node.a11y.is_none() {
                    node.a11y = cached_a11y;
                }
                if let Some(a11y) = &node.a11y {
                    if a11y.checked == Some(true) {
                        node.state_mask |= state_flags::CHECKED;
                    }
                    if a11y.disabled == Some(true) {
                        node.state_mask |= state_flags::DISABLED;
                    }
                }
                indexed = Some((slot_id, snowflake, frame.element_id));
            }
        }
        if let Some((slot_id, snowflake, owner_element_id)) = indexed {
            if let Some(slot) = slot_id {
                if let Some(sf) = snowflake {
                    push_unique_node_id(
                        self.slot_snowflake_anchors
                            .entry(slot)
                            .or_default()
                            .entry(sf)
                            .or_default(),
                        owner_node_id,
                    );
                }
                push_unique_node_id(
                    self.static_slot_anchors
                        .entry(Cow::Borrowed(slot))
                        .or_default(),
                    owner_node_id,
                );
            }
            if slot_id != Some(owner_element_id.as_str()) {
                push_unique_node_id(
                    self.static_slot_anchors
                        .entry(Cow::Owned(owner_element_id))
                        .or_default(),
                    owner_node_id,
                );
            }
        }
        Some(owner_node_id)
    }

    pub fn on_scope_drop_to_depth(&mut self, saved_depth: usize) {
        while self.scope_stack.len() > saved_depth {
            self.on_scope_drop();
        }
    }

    pub fn cache_a11y_meta(&mut self, global_element_id: impl Into<String>, meta: A11yMeta) {
        let key = global_element_id.into();
        self.a11y_cache.insert(key.clone(), meta.clone());
        for node in self.nodes.values_mut() {
            let matches = node.global_element_path.as_deref() == Some(key.as_str())
                || node.owner_element_id.as_deref() == Some(key.as_str());
            if matches {
                node.a11y = Some(meta.clone());
                if meta.checked == Some(true) {
                    node.state_mask |= state_flags::CHECKED;
                }
                if meta.disabled == Some(true) {
                    node.state_mask |= state_flags::DISABLED;
                }
            }
        }
    }

    pub fn get_cached_a11y(&self, global_element_id: &str) -> Option<A11yMeta> {
        self.a11y_cache.get(global_element_id).map(|v| v.clone())
    }

    pub fn set_node_metadata(
        &mut self,
        node_id: u64,
        view_tag: Option<String>,
        leyline_tag: Option<String>,
        classes: Vec<String>,
        data_attrs: Vec<(String, String)>,
        state_mask: u8,
    ) {
        let mut stale_view_tag: Option<String> = None;
        let mut added_view_tag: Option<String> = None;
        if let Some(node) = self.nodes.get_mut(&node_id) {
            let prev_view_tag = node.view_tag.take();
            if prev_view_tag.as_deref() != view_tag.as_deref() {
                if let Some(prev) = prev_view_tag {
                    let still_matches = node.slot_id == Some(prev.as_str())
                        || node.owner_element_id.as_deref() == Some(prev.as_str());
                    if !still_matches {
                        stale_view_tag = Some(prev);
                    }
                }
                if let Some(ref next) = view_tag {
                    added_view_tag = Some(next.clone());
                }
            }
            node.view_tag = view_tag;
            node.leyline_tag = leyline_tag;
            node.classes = classes;
            node.data_attrs = data_attrs;
            node.state_mask |= state_mask;
        }
        if let Some(prev) = stale_view_tag {
            if let Some(list) = self.static_slot_anchors.get_mut(prev.as_str()) {
                list.retain(|id| *id != node_id);
                if list.is_empty() {
                    self.static_slot_anchors.remove(prev.as_str());
                }
            }
        }
        if let Some(next) = added_view_tag {
            push_unique_node_id(
                self.static_slot_anchors
                    .entry(Cow::Owned(next))
                    .or_default(),
                node_id,
            );
        }
    }

    pub fn set_node_bounds_and_mask(
        &mut self,
        node_id: u64,
        bounds: ClipRectF,
        content_mask: ClipRectF,
    ) {
        if let Some(node) = self.nodes.get_mut(&node_id) {
            node.geometry.bounds = bounds;
            node.content_mask = content_mask;
        }
    }

    pub fn reserve_overlay_gutter(&mut self, slot_id: &str, snowflake: u64, edges: Edges) {
        if snowflake == 0 {
            self.static_gutter_reservations
                .insert(slot_id.to_owned(), edges);
        } else {
            self.gutter_reservations
                .insert((slot_id.to_owned(), snowflake), edges);
        }
    }

    pub fn clear_overlay_gutters(&mut self) {
        self.gutter_reservations.clear();
        self.static_gutter_reservations.clear();
    }

    pub fn node(&self, node_id: u64) -> Option<&ShadowLayoutNode> {
        self.nodes.get(&node_id)
    }

    pub fn nodes(&self) -> &FxHashMap<u64, ShadowLayoutNode> {
        &self.nodes
    }

    pub fn last_resolved_patch(&self, node_id: u64) -> Option<&ResolvedNodePatch> {
        self.last_resolved.get(&node_id)
    }

    pub fn roots(&self) -> Vec<u64> {
        self.insertion_order
            .iter()
            .copied()
            .filter(|id| self.nodes.get(id).map(|n| n.parent.is_none()).unwrap_or(false))
            .collect()
    }

    pub fn evaluate_top_down_before_compute(&mut self) -> TopDownEvalReport {
        if self.nodes.is_empty() || !self.has_active_rules_or_gutters() {
            return TopDownEvalReport::default();
        }
        self.eval_count = self.eval_count.saturating_add(1);
        let roots = self.roots();
        let mut flat_order: Vec<u64> = Vec::with_capacity(self.nodes.len());
        let mut id_to_flat: FxHashMap<u64, u32> =
            FxHashMap::with_capacity_and_hasher(self.nodes.len(), Default::default());

        fn collect_preorder(
            node_id: u64,
            nodes: &FxHashMap<u64, ShadowLayoutNode>,
            flat_order: &mut Vec<u64>,
            id_to_flat: &mut FxHashMap<u64, u32>,
        ) {
            if id_to_flat.contains_key(&node_id) {
                return;
            }
            let idx = flat_order.len() as u32;
            id_to_flat.insert(node_id, idx);
            flat_order.push(node_id);
            if let Some(node) = nodes.get(&node_id) {
                for &child in &node.children {
                    collect_preorder(child, nodes, flat_order, id_to_flat);
                }
            }
        }

        for root in &roots {
            collect_preorder(*root, &self.nodes, &mut flat_order, &mut id_to_flat);
        }
        for &node_id in &self.insertion_order {
            collect_preorder(node_id, &self.nodes, &mut flat_order, &mut id_to_flat);
        }

        let mut children_flat: Vec<Vec<u32>> = Vec::with_capacity(flat_order.len());
        let mut class_syms: Vec<Vec<SymbolId>> = Vec::with_capacity(flat_order.len());
        let mut data_syms: Vec<Vec<(SymbolId, SymbolId)>> = Vec::with_capacity(flat_order.len());
        let mut sibling_pos: Vec<(u32, u32)> = vec![(1, 1); flat_order.len()];
        let mut prev_siblings: Vec<Option<u32>> = vec![None; flat_order.len()];

        for (flat_idx, &node_id) in flat_order.iter().enumerate() {
            let node = &self.nodes[&node_id];
            let mapped_children: Vec<u32> = node
                .children
                .iter()
                .filter_map(|c| id_to_flat.get(c).copied())
                .collect();
            let count = mapped_children.len() as u32;
            for (pos, &child_flat) in mapped_children.iter().enumerate() {
                sibling_pos[child_flat as usize] = ((pos as u32) + 1, count);
                if pos > 0 {
                    prev_siblings[child_flat as usize] = Some(mapped_children[pos - 1]);
                }
            }
            children_flat.push(mapped_children);

            let c_syms: Vec<SymbolId> = node
                .classes
                .iter()
                .filter_map(|c| self.selector_index.lookup_symbol(c))
                .collect();
            class_syms.push(c_syms);

            let d_syms: Vec<(SymbolId, SymbolId)> = node
                .data_attrs
                .iter()
                .filter_map(|(k, v)| {
                    Some((
                        self.selector_index.lookup_symbol(k)?,
                        self.selector_index.lookup_symbol(v)?,
                    ))
                })
                .collect();
            data_syms.push(d_syms);

            if node.parent.is_none() {
                sibling_pos[flat_idx] = (1, 1);
            }
        }

        let match_nodes: Vec<MatchNode<'_>> = flat_order
            .iter()
            .enumerate()
            .map(|(flat_idx, &node_id)| {
                let node = &self.nodes[&node_id];
                let id_str = node.owner_element_id.as_deref().unwrap_or("");
                let id_sym = if id_str.is_empty() {
                    None
                } else {
                    self.selector_index.lookup_symbol(id_str)
                };
                let role = node
                    .a11y
                    .as_ref()
                    .and_then(|a| a.role.as_deref())
                    .and_then(|r| self.selector_index.lookup_symbol(r));
                let label = node
                    .a11y
                    .as_ref()
                    .and_then(|a| a.label.as_deref())
                    .and_then(|l| self.selector_index.lookup_symbol(l));
                let view_tag = node
                    .view_tag
                    .as_deref()
                    .and_then(|v| self.selector_index.lookup_symbol(v));
                let leyline_tag = node
                    .leyline_tag
                    .as_deref()
                    .and_then(|l| self.selector_index.lookup_symbol(l));

                MatchNode {
                    id_sym,
                    id_str,
                    classes: &class_syms[flat_idx],
                    role,
                    label,
                    view_tag,
                    leyline_tag,
                    data_attrs: &data_syms[flat_idx],
                    state_flags: node.state_mask,
                    sibling_index: sibling_pos[flat_idx].0,
                    sibling_count: sibling_pos[flat_idx].1,
                    children: &children_flat[flat_idx],
                }
            })
            .collect();

        let mut report = TopDownEvalReport::default();
        let mut ancestors: SmallVec<[u32; 32]> = SmallVec::new();
        let mut matched_indices: SmallVec<[u32; 16]> = SmallVec::new();
        let mut visited = vec![false; flat_order.len()];

        for root_node_id in &roots {
            if let Some(&root_flat) = id_to_flat.get(root_node_id) {
                self.walk_eval_subtree(
                    root_flat,
                    &flat_order,
                    &match_nodes,
                    &prev_siblings,
                    &mut ancestors,
                    &mut matched_indices,
                    &mut visited,
                    &mut report,
                );
            }
        }
        for flat_idx in 0..flat_order.len() {
            if !visited[flat_idx] {
                self.walk_eval_subtree(
                    flat_idx as u32,
                    &flat_order,
                    &match_nodes,
                    &prev_siblings,
                    &mut ancestors,
                    &mut matched_indices,
                    &mut visited,
                    &mut report,
                );
            }
        }

        for (&node_id, resolved) in &report.resolved {
            if let Some(node) = self.nodes.get_mut(&node_id) {
                node.hitbox_suppressed = resolved.suppress_hitbox;
                if let Some(disp) = resolved.display_none_byte {
                    node.geometry.display_byte = disp;
                    node.geometry.bounds = ClipRectF::new(0.0, 0.0, 0.0, 0.0);
                }
            }
        }

        self.last_resolved = report.resolved.clone();
        report
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_eval_subtree(
        &self,
        flat_idx: u32,
        flat_order: &[u64],
        match_nodes: &[MatchNode<'_>],
        prev_siblings: &[Option<u32>],
        ancestors: &mut SmallVec<[u32; 32]>,
        matched_indices: &mut SmallVec<[u32; 16]>,
        visited: &mut [bool],
        report: &mut TopDownEvalReport,
    ) {
        if visited[flat_idx as usize] {
            return;
        }
        visited[flat_idx as usize] = true;
        report.evaluated_nodes += 1;

        let node_id = flat_order[flat_idx as usize];
        let node = &self.nodes[&node_id];

        self.selector_index.match_node_in_tree(
            match_nodes,
            ancestors,
            prev_siblings[flat_idx as usize],
            flat_idx,
            matched_indices,
        );

        let (mut taffy, visual, effect) = self.selector_index.resolve_cascade(matched_indices);
        let gutter = self.lookup_gutter_for_node(node);
        apply_gutter_to_taffy(&mut taffy, gutter);

        let suppress_hitbox = taffy.display == Some(DisplayValue::None);
        let display_none_byte = if suppress_hitbox {
            Some(PHOENIX_TAFFY_DISPLAY_NONE_BYTE)
        } else {
            None
        };

        let has_any = !matched_indices.is_empty()
            || !taffy.is_empty()
            || !visual.is_empty()
            || !effect.is_empty();

        if has_any {
            report.matched_nodes += 1;
            let patch = ResolvedNodePatch {
                node_id,
                matched_rule_count: matched_indices.len(),
                taffy,
                visual,
                effect,
                gutter_reserve: gutter,
                suppress_hitbox,
                display_none_byte,
            };
            if suppress_hitbox {
                report.suppressed_hitboxes.push(node_id);
            }
            let changed = self
                .last_resolved
                .get(&node_id)
                .map(|prev| prev.taffy != patch.taffy)
                .unwrap_or(!patch.taffy.is_empty());
            if changed {
                report.dirty_nodes.push(node_id);
            }
            report.resolved.insert(node_id, patch);
        } else if self
            .last_resolved
            .get(&node_id)
            .map(|prev| !prev.taffy.is_empty())
            .unwrap_or(false)
        {
            report.dirty_nodes.push(node_id);
        }

        ancestors.push(flat_idx);
        for &child_flat in match_nodes[flat_idx as usize].children {
            self.walk_eval_subtree(
                child_flat,
                flat_order,
                match_nodes,
                prev_siblings,
                ancestors,
                matched_indices,
                visited,
                report,
            );
        }
        ancestors.pop();
    }

    fn lookup_gutter_for_node(&self, node: &ShadowLayoutNode) -> Edges {
        if let (Some(slot), Some(sf)) = (node.slot_id, node.snowflake) {
            if let Some(&edges) = self.gutter_reservations.get(&(slot.to_owned(), sf)) {
                return edges;
            }
        }
        if let Some(slot) = node.slot_id {
            if let Some(&edges) = self.static_gutter_reservations.get(slot) {
                return edges;
            }
        }
        if let Some(id) = node.owner_element_id.as_deref() {
            if let Some(&edges) = self.static_gutter_reservations.get(id) {
                return edges;
            }
        }
        Edges::default()
    }

    pub fn hit_test_deepest(&self, x: f32, y: f32) -> Option<&ShadowLayoutNode> {
        let mut best: Option<(usize, f32, &ShadowLayoutNode)> = None;
        for node in self.nodes.values() {
            if node.hitbox_suppressed || node.geometry.display_byte == PHOENIX_TAFFY_DISPLAY_NONE_BYTE
            {
                continue;
            }
            let b = node.geometry.bounds;
            if b.is_empty() || x < b.left || x > b.right || y < b.top || y > b.bottom {
                continue;
            }
            let depth = self.node_depth(node.node_id);
            let area = b.width() * b.height();
            let take = match best {
                None => true,
                Some((best_depth, best_area, _)) => {
                    depth > best_depth || (depth == best_depth && area < best_area)
                }
            };
            if take {
                best = Some((depth, area, node));
            }
        }
        best.map(|(_, _, n)| n)
    }

    pub fn node_depth(&self, mut node_id: u64) -> usize {
        let mut depth = 0usize;
        while let Some(parent) = self.nodes.get(&node_id).and_then(|n| n.parent) {
            depth += 1;
            node_id = parent;
            if depth > 128 {
                break;
            }
        }
        depth
    }

    pub fn sibling_index_1based(&self, node_id: u64) -> Option<usize> {
        let parent_id = self.nodes.get(&node_id)?.parent?;
        let parent = self.nodes.get(&parent_id)?;
        parent
            .children
            .iter()
            .position(|&c| c == node_id)
            .map(|i| i + 1)
    }

    pub fn find_anchor_by_slot(
        &self,
        slot_id: &str,
        snowflake: Option<u64>,
    ) -> Option<&ShadowLayoutNode> {
        match snowflake {
            Some(sf) => {
                let candidates = self.slot_snowflake_anchors.get(slot_id)?.get(&sf)?;
                for &node_id in candidates {
                    if let Some(node) = self.nodes.get(&node_id) {
                        if !node.hitbox_suppressed
                            && node.slot_id == Some(slot_id)
                            && node.snowflake == Some(sf)
                        {
                            return Some(node);
                        }
                    }
                }
                None
            }
            None => {
                let candidates = self.static_slot_anchors.get(slot_id)?;
                for &node_id in candidates {
                    if let Some(node) = self.nodes.get(&node_id) {
                        if !node.hitbox_suppressed
                            && (node.slot_id == Some(slot_id)
                                || node.owner_element_id.as_deref() == Some(slot_id)
                                || node.view_tag.as_deref() == Some(slot_id))
                        {
                            return Some(node);
                        }
                    }
                }
                None
            }
        }
    }

    pub(crate) fn collect_snowflake_anchors_for_slot(
        &self,
        slot_id: &str,
        out: &mut Vec<(u64, ClipRectF, ClipRectF)>,
    ) {
        out.clear();
        let Some(by_sf) = self.slot_snowflake_anchors.get(slot_id) else {
            return;
        };
        for (&sf, node_ids) in by_sf {
            for &node_id in node_ids {
                if let Some(node) = self.nodes.get(&node_id) {
                    if !node.hitbox_suppressed {
                        out.push((sf, node.geometry.bounds, node.content_mask));
                    }
                }
            }
        }
    }
}

fn push_unique_node_id(list: &mut SmallVec<[u64; 2]>, node_id: u64) {
    if !list.contains(&node_id) {
        list.push(node_id);
    }
}

fn apply_gutter_to_taffy(taffy: &mut TaffyPatch, gutter: Edges) {
    if gutter.top == 0.0 && gutter.right == 0.0 && gutter.bottom == 0.0 && gutter.left == 0.0 {
        return;
    }
    let mut margin = taffy.margin.unwrap_or([None; 4]);
    let add_edge = |slot: &mut Option<LengthValue>, extra: f32| {
        if extra <= 0.0 {
            return;
        }
        *slot = match *slot {
            Some(LengthValue::Px(v)) => Some(LengthValue::Px(v + extra)),
            Some(LengthValue::Calc { percent, px }) => Some(LengthValue::Calc {
                percent,
                px: px + extra,
            }),
            _ => Some(LengthValue::Px(extra)),
        };
    };
    add_edge(&mut margin[0], gutter.top);
    add_edge(&mut margin[1], gutter.right);
    add_edge(&mut margin[2], gutter.bottom);
    add_edge(&mut margin[3], gutter.left);
    taffy.margin = Some(margin);
}

pub fn register_global_scope_tree(tree: Arc<RwLock<ScopeTree>>) {
    let _ = GLOBAL_SCOPE_TREE.set(tree);
}

pub struct Seam3HookTargets {
    pub elem_id_push: *const c_void,
    pub elem_id_guard_drop: *const c_void,
    pub taffy_node_style: *const c_void,
    pub taffy_compute_child_layout: *const c_void,
}

pub fn seam3_hook_targets() -> Seam3HookTargets {
    Seam3HookTargets {
        elem_id_push: sunrise_elem_id_push_detour as *const c_void,
        elem_id_guard_drop: sunrise_elem_id_guard_drop_detour as *const c_void,
        taffy_node_style: sunrise_taffy_node_style_detour as *const c_void,
        taffy_compute_child_layout: sunrise_taffy_compute_child_layout_detour as *const c_void,
    }
}

pub fn install_seam3_orig_ptrs(
    elem_id_push: *mut c_void,
    elem_id_guard_drop: *mut c_void,
    taffy_node_style: *mut c_void,
    taffy_compute_child_layout: *mut c_void,
) {
    if !elem_id_push.is_null() {
        ORIG_ELEM_ID_PUSH.store(elem_id_push, Ordering::Release);
    }
    if !elem_id_guard_drop.is_null() {
        ORIG_ELEM_ID_GUARD_DROP.store(elem_id_guard_drop, Ordering::Release);
    }
    if !taffy_node_style.is_null() {
        ORIG_TAFFY_NODE_STYLE.store(taffy_node_style, Ordering::Release);
    }
    if !taffy_compute_child_layout.is_null() {
        ORIG_TAFFY_COMPUTE_CHILD.store(taffy_compute_child_layout, Ordering::Release);
    }
}

pub unsafe extern "C" fn sunrise_elem_id_push_detour(stack: *mut u8, elem_id: *const u8) {
    sunrise_abi::ffi_guard!(
        "sunrise_elem_id_push_detour",
        {
            if SEAM3_ACTIVE.load(Ordering::Relaxed) {
                if let Some(tree) = GLOBAL_SCOPE_TREE.get() {
                    if let Some(name) = unsafe { read_phoenix_element_id(elem_id) } {
                        if let Some(mut guard) = tree.try_write() {
                            if SEAM3_PENDING_RESET.swap(false, Ordering::AcqRel) {
                                guard.begin_frame();
                            }
                            guard.on_scope_push(name);
                        }
                    }
                }
            }
            let orig_raw = ORIG_ELEM_ID_PUSH.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnElemIdPush = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(stack, elem_id) };
            }
        },
        fallback => {
            let orig_raw = ORIG_ELEM_ID_PUSH.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnElemIdPush = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(stack, elem_id) };
            }
        },
    )
}

pub unsafe extern "C" fn sunrise_elem_id_guard_drop_detour(guard: *mut u8) {
    sunrise_abi::ffi_guard!(
        "sunrise_elem_id_guard_drop_detour",
        {
            if SEAM3_ACTIVE.load(Ordering::Relaxed) {
                if let Some(tree) = GLOBAL_SCOPE_TREE.get() {
                    if let Some(mut tree_guard) = tree.try_write() {
                        if !guard.is_null() {
                            let saved_depth = unsafe { *(guard.add(8) as *const usize) };
                            tree_guard.on_scope_drop_to_depth(saved_depth);
                        } else {
                            tree_guard.on_scope_drop();
                        }
                    }
                }
            }
            let orig_raw = ORIG_ELEM_ID_GUARD_DROP.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnElemIdGuardDrop = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(guard) };
            }
        },
        fallback => {
            let orig_raw = ORIG_ELEM_ID_GUARD_DROP.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnElemIdGuardDrop = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(guard) };
            }
        },
    )
}

pub unsafe extern "C" fn sunrise_taffy_node_style_detour(
    engine: *mut u8,
    key: u64,
    style: *const u8,
    rem_size: f32,
    scale_factor: f32,
    children_ptr: *const u64,
    children_len: usize,
) -> u64 {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_taffy_node_style_detour",
        {
        let orig_raw = ORIG_TAFFY_NODE_STYLE.load(Ordering::Acquire);
        let node_id = if !orig_raw.is_null() {
            let orig: FnTaffyNodeStyle = unsafe { std::mem::transmute(orig_raw) };
            unsafe { orig(engine, key, style, rem_size, scale_factor, children_ptr, children_len) }
        } else {
            key
        };
        done.set(Some(node_id));
        if SEAM3_ACTIVE.load(Ordering::Relaxed) {
            if let Some(tree) = GLOBAL_SCOPE_TREE.get() {
                let children =
                    if !children_ptr.is_null() && children_len > 0 && children_len < 65_536 {
                        unsafe { std::slice::from_raw_parts(children_ptr, children_len) }
                    } else {
                        &[]
                    };
                if let Some(mut guard) = tree.try_write() {
                    if SEAM3_PENDING_RESET.swap(false, Ordering::AcqRel) {
                        guard.begin_frame();
                    }
                    guard.on_taffy_node_sync(node_id, children, TaffyGeometrySnapshot::default());
                }
            }
        }
        node_id
    },
        fallback => done.get().unwrap_or(key)
    )
}

pub unsafe extern "C" fn sunrise_taffy_compute_child_layout_detour(
    out_layout: *mut u8,
    ctx_arg: *mut u8,
    taffy_tree_ref: *mut u8,
    node_id: u64,
    inputs: *const u8,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_taffy_compute_child_layout_detour",
        {
            if SEAM3_ACTIVE.load(Ordering::Relaxed)
                && !SEAM3_FRAME_EVALUATED.swap(true, Ordering::AcqRel)
            {
                if let Some(tree) = GLOBAL_SCOPE_TREE.get() {
                    if let Some(mut guard) = tree.try_write() {
                        if !guard.nodes().is_empty() && guard.has_active_rules_or_gutters() {
                            SEAM3_EVAL_COUNT.fetch_add(1, Ordering::Relaxed);
                            let _ = guard.evaluate_top_down_before_compute();
                        }
                    }
                }
            }
            let orig_raw = ORIG_TAFFY_COMPUTE_CHILD.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnTaffyComputeChildLayout = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(out_layout, ctx_arg, taffy_tree_ref, node_id, inputs) };
            }
            out_layout
        },
        fallback => {
            let orig_raw = ORIG_TAFFY_COMPUTE_CHILD.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnTaffyComputeChildLayout = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out_layout, ctx_arg, taffy_tree_ref, node_id, inputs) }
            } else {
                out_layout
            }
        },
    )
}
