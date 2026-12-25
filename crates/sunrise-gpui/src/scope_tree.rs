use dashmap::DashMap;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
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

#[derive(Debug, Clone, Copy, Default)]
struct NodeScalarSyms {
    id_sym: Option<SymbolId>,
    role: Option<SymbolId>,
    label: Option<SymbolId>,
    view_tag: Option<SymbolId>,
    leyline_tag: Option<SymbolId>,
}

#[derive(Default)]
struct EvalScratch {
    roots: Vec<u64>,
    flat_order: Vec<u64>,
    id_to_flat: FxHashMap<u64, u32>,
    children_flat: Vec<u32>,
    children_ranges: Vec<(usize, usize)>,
    class_syms: Vec<SymbolId>,
    class_ranges: Vec<(usize, usize)>,
    data_syms: Vec<(SymbolId, SymbolId)>,
    data_ranges: Vec<(usize, usize)>,
    node_syms: Vec<NodeScalarSyms>,
    sibling_pos: Vec<(u32, u32)>,
    prev_siblings: Vec<Option<u32>>,
    ancestors: SmallVec<[u32; 32]>,
    matched_indices: SmallVec<[u32; 16]>,
    visited: Vec<bool>,
}

impl EvalScratch {
    fn clear(&mut self) {
        self.roots.clear();
        self.flat_order.clear();
        self.id_to_flat.clear();
        self.children_flat.clear();
        self.children_ranges.clear();
        self.class_syms.clear();
        self.class_ranges.clear();
        self.data_syms.clear();
        self.data_ranges.clear();
        self.node_syms.clear();
        self.sibling_pos.clear();
        self.prev_siblings.clear();
        self.ancestors.clear();
        self.matched_indices.clear();
        self.visited.clear();
    }
}

#[derive(Default)]
struct SymbolCache {
    generation: u64,
    entries: FxHashMap<String, Option<SymbolId>>,
}

impl SymbolCache {
    fn reset(&mut self, generation: u64) {
        self.generation = generation;
        self.entries.clear();
    }

    #[inline]
    fn lookup(&mut self, s: &str, selector_index: &SelectorIndex) -> Option<SymbolId> {
        if let Some(&cached) = self.entries.get(s) {
            return cached;
        }
        let resolved = selector_index.lookup_symbol(s);
        if self.entries.len() < SEAM3_MAX_FRAME_NODES {
            self.entries.insert(s.to_owned(), resolved);
        }
        resolved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameFingerprint {
    node_count: usize,
    stylesheet_generation: u64,
    gutter_generation: u64,
    hash_a: u64,
    hash_b: u64,
}

#[derive(Debug, Clone, Copy)]
struct FrameFingerprintBuilder {
    hash_a: u64,
    hash_b: u64,
}

impl Default for FrameFingerprintBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameFingerprintBuilder {
    const SEED_A: u64 = 0x243f_6a88_85a3_08d3;
    const SEED_B: u64 = 0xcbf2_9ce4_8422_2325;
    const MUL_A: u64 = 0x517c_c1b7_2722_0a95;
    const MUL_B: u64 = 0x0000_0100_0000_01b3;

    const TAG_SYNC: u64 = 1;
    const TAG_SCOPE_DROP: u64 = 2;
    const TAG_METADATA: u64 = 3;
    const TAG_A11Y: u64 = 4;

    #[inline]
    const fn new() -> Self {
        Self {
            hash_a: Self::SEED_A,
            hash_b: Self::SEED_B,
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.hash_a = Self::SEED_A;
        self.hash_b = Self::SEED_B;
    }

    #[inline]
    fn mix_u64(&mut self, v: u64) {
        self.hash_a = (self.hash_a.rotate_left(5) ^ v).wrapping_mul(Self::MUL_A);
        self.hash_b = (self.hash_b ^ v).wrapping_mul(Self::MUL_B);
        self.hash_b ^= self.hash_b >> 29;
    }

    #[inline]
    fn mix_bytes(&mut self, bytes: &[u8]) {
        self.mix_u64(bytes.len() as u64);
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.mix_u64(u64::from_le_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rem.len()].copy_from_slice(rem);
            self.mix_u64(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn mix_str(&mut self, s: &str) {
        self.mix_bytes(s.as_bytes());
    }

    #[inline]
    fn mix_opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(v) => {
                self.mix_u64(1);
                self.mix_str(v);
            }
            None => self.mix_u64(0),
        }
    }

    #[inline]
    fn mix_opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(x) => {
                self.mix_u64(1);
                self.mix_u64(x);
            }
            None => self.mix_u64(0),
        }
    }

    #[inline]
    fn mix_opt_bool(&mut self, v: Option<bool>) {
        match v {
            None => self.mix_u64(0),
            Some(false) => self.mix_u64(1),
            Some(true) => self.mix_u64(2),
        }
    }

    #[inline]
    fn mix_a11y(&mut self, a11y: Option<&A11yMeta>) {
        match a11y {
            Some(meta) => {
                self.mix_u64(1);
                self.mix_opt_str(meta.role.as_deref());
                self.mix_opt_str(meta.label.as_deref());
                self.mix_opt_bool(meta.checked);
                self.mix_opt_bool(meta.disabled);
            }
            None => self.mix_u64(0),
        }
    }

    #[inline]
    fn finish(
        &self,
        node_count: usize,
        stylesheet_generation: u64,
        gutter_generation: u64,
    ) -> FrameFingerprint {
        FrameFingerprint {
            node_count,
            stylesheet_generation,
            gutter_generation,
            hash_a: self.hash_a,
            hash_b: self.hash_b,
        }
    }
}

enum EvalSink<'a> {
    InPlace(&'a mut FxHashMap<u64, ResolvedNodePatch>),
    Report {
        prev_resolved: &'a FxHashMap<u64, ResolvedNodePatch>,
        report: &'a mut TopDownEvalReport,
    },
}

pub struct ScopeTree {
    scope_stack: SmallVec<[ElementScopeFrame; 32]>,
    nodes: FxHashMap<u64, ShadowLayoutNode>,
    insertion_order: Vec<u64>,
    a11y_cache: DashMap<String, A11yMeta>,
    gutter_reservations: FxHashMap<(String, u64), Edges>,
    static_gutter_reservations: FxHashMap<String, Edges>,
    stylesheets: BTreeMap<String, (bool, CompiledStylesheet)>,
    merged_sheet: CompiledStylesheet,
    selector_index: SelectorIndex,
    last_resolved: FxHashMap<u64, ResolvedNodePatch>,
    last_suppressed_nodes: Vec<(u64, bool, Option<u8>)>,
    frame_index: u64,
    eval_count: u64,
    stylesheet_generation: u64,
    gutter_generation: u64,
    frame_fp: FrameFingerprintBuilder,
    last_eval_fingerprint: Option<FrameFingerprint>,
    symbol_cache: SymbolCache,
    scratch: EvalScratch,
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
            a11y_cache: DashMap::new(),
            gutter_reservations: FxHashMap::default(),
            static_gutter_reservations: FxHashMap::default(),
            stylesheets: BTreeMap::new(),
            merged_sheet: empty,
            selector_index,
            last_resolved: FxHashMap::default(),
            last_suppressed_nodes: Vec::new(),
            frame_index: 0,
            eval_count: 0,
            stylesheet_generation: 0,
            gutter_generation: 0,
            frame_fp: FrameFingerprintBuilder::new(),
            last_eval_fingerprint: None,
            symbol_cache: SymbolCache::default(),
            scratch: EvalScratch::default(),
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame_index = self.frame_index.saturating_add(1);
        self.scope_stack.clear();
        self.nodes.clear();
        self.insertion_order.clear();
        self.frame_fp.reset();
    }

    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    pub fn eval_count(&self) -> u64 {
        self.eval_count
    }

    pub fn upsert_stylesheet(&mut self, sheet: CompiledStylesheet) {
        self.stylesheets.insert(sheet.id.clone(), (true, sheet));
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
        self.stylesheet_generation = self.stylesheet_generation.wrapping_add(1);
        self.symbol_cache.reset(self.stylesheet_generation);
        self.last_eval_fingerprint = None;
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
        self.frame_fp.mix_u64(FrameFingerprintBuilder::TAG_SYNC);
        self.frame_fp.mix_u64(node_id);
        self.frame_fp.mix_u64(children.len() as u64);
        for &child_id in children {
            self.frame_fp.mix_u64(child_id);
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

        if let Some(node) = self.nodes.get_mut(&owner_node_id) {
            if node.owner_element_id.is_none() {
                let parsed = parse_snowflake_element_id(&frame.element_id);
                let snowflake = extract_trailing_snowflake(&frame.element_id);
                node.slot_id = parsed.map(|(slot, _)| slot);
                node.snowflake = snowflake;
                node.owner_element_id = Some(frame.element_id);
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
                self.frame_fp
                    .mix_u64(FrameFingerprintBuilder::TAG_SCOPE_DROP);
                self.frame_fp.mix_u64(owner_node_id);
                self.frame_fp.mix_opt_str(node.owner_element_id.as_deref());
                self.frame_fp.mix_opt_str(node.slot_id);
                self.frame_fp.mix_opt_u64(node.snowflake);
                self.frame_fp.mix_a11y(node.a11y.as_ref());
                self.frame_fp.mix_u64(node.state_mask as u64);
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
        let mut matched_count = 0u64;
        let mut matched_xor_ids = 0u64;
        let mut matched_xor_masks = 0u64;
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
                matched_count += 1;
                matched_xor_ids ^= node.node_id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
                matched_xor_masks ^=
                    (node.node_id ^ (node.state_mask as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
            }
        }
        if matched_count > 0 {
            self.frame_fp.mix_u64(FrameFingerprintBuilder::TAG_A11Y);
            self.frame_fp.mix_str(&key);
            self.frame_fp.mix_a11y(Some(&meta));
            self.frame_fp.mix_u64(matched_count);
            self.frame_fp.mix_u64(matched_xor_ids);
            self.frame_fp.mix_u64(matched_xor_masks);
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
        if let Some(node) = self.nodes.get_mut(&node_id) {
            node.view_tag = view_tag;
            node.leyline_tag = leyline_tag;
            node.classes = classes;
            node.data_attrs = data_attrs;
            node.state_mask |= state_mask;

            self.frame_fp.mix_u64(FrameFingerprintBuilder::TAG_METADATA);
            self.frame_fp.mix_u64(node_id);
            self.frame_fp.mix_opt_str(node.view_tag.as_deref());
            self.frame_fp.mix_opt_str(node.leyline_tag.as_deref());
            self.frame_fp.mix_u64(node.classes.len() as u64);
            for c in &node.classes {
                self.frame_fp.mix_str(c);
            }
            self.frame_fp.mix_u64(node.data_attrs.len() as u64);
            for (k, v) in &node.data_attrs {
                self.frame_fp.mix_str(k);
                self.frame_fp.mix_str(v);
            }
            self.frame_fp.mix_u64(node.state_mask as u64);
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
        self.gutter_generation = self.gutter_generation.wrapping_add(1);
        self.last_eval_fingerprint = None;
    }

    pub fn clear_overlay_gutters(&mut self) {
        self.gutter_reservations.clear();
        self.static_gutter_reservations.clear();
        self.gutter_generation = self.gutter_generation.wrapping_add(1);
        self.last_eval_fingerprint = None;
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

    #[inline]
    fn current_frame_fingerprint(&self) -> FrameFingerprint {
        self.frame_fp.finish(
            self.nodes.len(),
            self.stylesheet_generation,
            self.gutter_generation,
        )
    }

    fn clear_previous_suppressed_on_nodes(&mut self) {
        for &(node_id, _, _) in &self.last_suppressed_nodes {
            if let Some(node) = self.nodes.get_mut(&node_id) {
                node.hitbox_suppressed = false;
            }
        }
        self.last_suppressed_nodes.clear();
    }

    fn rebuild_and_apply_suppressed_to_nodes(&mut self) {
        self.clear_previous_suppressed_on_nodes();
        for (&node_id, resolved) in &self.last_resolved {
            if resolved.suppress_hitbox || resolved.display_none_byte.is_some() {
                self.last_suppressed_nodes.push((
                    node_id,
                    resolved.suppress_hitbox,
                    resolved.display_none_byte,
                ));
                if let Some(node) = self.nodes.get_mut(&node_id) {
                    node.hitbox_suppressed = resolved.suppress_hitbox;
                    if let Some(disp) = resolved.display_none_byte {
                        node.geometry.display_byte = disp;
                        node.geometry.bounds = ClipRectF::new(0.0, 0.0, 0.0, 0.0);
                    }
                }
            }
        }
    }

    fn reapply_last_resolved_to_nodes(&mut self) {
        for &(node_id, suppress_hitbox, display_none_byte) in &self.last_suppressed_nodes {
            if let Some(node) = self.nodes.get_mut(&node_id) {
                node.hitbox_suppressed = suppress_hitbox;
                if let Some(disp) = display_none_byte {
                    node.geometry.display_byte = disp;
                    node.geometry.bounds = ClipRectF::new(0.0, 0.0, 0.0, 0.0);
                }
            }
        }
    }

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
                Self::collect_preorder(child, nodes, flat_order, id_to_flat);
            }
        }
    }

    fn prepare_eval_scratch(&mut self) {
        let Self {
            nodes,
            insertion_order,
            selector_index,
            symbol_cache,
            scratch,
            ..
        } = self;

        scratch.clear();
        for &id in insertion_order.iter() {
            if nodes.get(&id).map(|n| n.parent.is_none()).unwrap_or(false) {
                scratch.roots.push(id);
            }
        }

        let node_count = nodes.len();
        if scratch.flat_order.capacity() < node_count {
            scratch
                .flat_order
                .reserve(node_count - scratch.flat_order.len());
        }
        if scratch.id_to_flat.capacity() < node_count {
            scratch
                .id_to_flat
                .reserve(node_count - scratch.id_to_flat.len());
        }

        for &root in &scratch.roots {
            Self::collect_preorder(root, nodes, &mut scratch.flat_order, &mut scratch.id_to_flat);
        }
        for &node_id in insertion_order.iter() {
            Self::collect_preorder(
                node_id,
                nodes,
                &mut scratch.flat_order,
                &mut scratch.id_to_flat,
            );
        }

        let flat_len = scratch.flat_order.len();
        scratch.sibling_pos.resize(flat_len, (1, 1));
        scratch.prev_siblings.resize(flat_len, None);
        scratch.visited.resize(flat_len, false);

        let has_rules = selector_index.rule_count() > 0;

        for (flat_idx, &node_id) in scratch.flat_order.iter().enumerate() {
            let node = &nodes[&node_id];

            let child_start = scratch.children_flat.len();
            for c in &node.children {
                if let Some(&child_flat) = scratch.id_to_flat.get(c) {
                    scratch.children_flat.push(child_flat);
                }
            }
            let child_end = scratch.children_flat.len();
            let count = (child_end - child_start) as u32;
            for pos in 0..(child_end - child_start) {
                let child_flat = scratch.children_flat[child_start + pos];
                scratch.sibling_pos[child_flat as usize] = ((pos as u32) + 1, count);
                if pos > 0 {
                    scratch.prev_siblings[child_flat as usize] =
                        Some(scratch.children_flat[child_start + pos - 1]);
                }
            }
            scratch.children_ranges.push((child_start, child_end));

            let class_start = scratch.class_syms.len();
            if has_rules {
                for c in &node.classes {
                    if let Some(sym) = symbol_cache.lookup(c, selector_index) {
                        scratch.class_syms.push(sym);
                    }
                }
            }
            let class_end = scratch.class_syms.len();
            scratch.class_ranges.push((class_start, class_end));

            let data_start = scratch.data_syms.len();
            if has_rules {
                for (k, v) in &node.data_attrs {
                    if let (Some(ks), Some(vs)) = (
                        symbol_cache.lookup(k, selector_index),
                        symbol_cache.lookup(v, selector_index),
                    ) {
                        scratch.data_syms.push((ks, vs));
                    }
                }
            }
            let data_end = scratch.data_syms.len();
            scratch.data_ranges.push((data_start, data_end));

            let scalar_syms = if has_rules {
                let id_str = node.owner_element_id.as_deref().unwrap_or("");
                let id_sym = if id_str.is_empty() {
                    None
                } else {
                    symbol_cache.lookup(id_str, selector_index)
                };
                let role = node
                    .a11y
                    .as_ref()
                    .and_then(|a| a.role.as_deref())
                    .and_then(|r| symbol_cache.lookup(r, selector_index));
                let label = node
                    .a11y
                    .as_ref()
                    .and_then(|a| a.label.as_deref())
                    .and_then(|l| symbol_cache.lookup(l, selector_index));
                let view_tag = node
                    .view_tag
                    .as_deref()
                    .and_then(|v| symbol_cache.lookup(v, selector_index));
                let leyline_tag = node
                    .leyline_tag
                    .as_deref()
                    .and_then(|l| symbol_cache.lookup(l, selector_index));
                NodeScalarSyms {
                    id_sym,
                    role,
                    label,
                    view_tag,
                    leyline_tag,
                }
            } else {
                NodeScalarSyms::default()
            };
            scratch.node_syms.push(scalar_syms);

            if node.parent.is_none() {
                scratch.sibling_pos[flat_idx] = (1, 1);
            }
        }
    }

    pub fn evaluate_top_down_in_place(&mut self) {
        if self.nodes.is_empty() || !self.has_active_rules_or_gutters() {
            return;
        }
        let fp = self.current_frame_fingerprint();
        if self.last_eval_fingerprint == Some(fp) {
            self.reapply_last_resolved_to_nodes();
            return;
        }

        self.eval_count = self.eval_count.saturating_add(1);
        self.prepare_eval_scratch();
        self.last_resolved.clear();

        let Self {
            nodes,
            gutter_reservations,
            static_gutter_reservations,
            selector_index,
            last_resolved,
            scratch,
            ..
        } = self;

        let match_nodes: Vec<MatchNode<'_>> = scratch
            .flat_order
            .iter()
            .enumerate()
            .map(|(flat_idx, &node_id)| {
                let node = &nodes[&node_id];
                let syms = scratch.node_syms[flat_idx];
                let (c_start, c_end) = scratch.class_ranges[flat_idx];
                let (d_start, d_end) = scratch.data_ranges[flat_idx];
                let (ch_start, ch_end) = scratch.children_ranges[flat_idx];
                MatchNode {
                    id_sym: syms.id_sym,
                    id_str: node.owner_element_id.as_deref().unwrap_or(""),
                    classes: &scratch.class_syms[c_start..c_end],
                    role: syms.role,
                    label: syms.label,
                    view_tag: syms.view_tag,
                    leyline_tag: syms.leyline_tag,
                    data_attrs: &scratch.data_syms[d_start..d_end],
                    state_flags: node.state_mask,
                    sibling_index: scratch.sibling_pos[flat_idx].0,
                    sibling_count: scratch.sibling_pos[flat_idx].1,
                    children: &scratch.children_flat[ch_start..ch_end],
                }
            })
            .collect();

        let mut sink = EvalSink::InPlace(last_resolved);
        for &root_node_id in &scratch.roots {
            if let Some(&root_flat) = scratch.id_to_flat.get(&root_node_id) {
                Self::walk_eval_subtree(
                    nodes,
                    selector_index,
                    gutter_reservations,
                    static_gutter_reservations,
                    root_flat,
                    &scratch.flat_order,
                    &match_nodes,
                    &scratch.prev_siblings,
                    &mut scratch.ancestors,
                    &mut scratch.matched_indices,
                    &mut scratch.visited,
                    &mut sink,
                );
            }
        }
        for flat_idx in 0..scratch.flat_order.len() {
            if !scratch.visited[flat_idx] {
                Self::walk_eval_subtree(
                    nodes,
                    selector_index,
                    gutter_reservations,
                    static_gutter_reservations,
                    flat_idx as u32,
                    &scratch.flat_order,
                    &match_nodes,
                    &scratch.prev_siblings,
                    &mut scratch.ancestors,
                    &mut scratch.matched_indices,
                    &mut scratch.visited,
                    &mut sink,
                );
            }
        }

        self.rebuild_and_apply_suppressed_to_nodes();
        self.last_eval_fingerprint = Some(fp);
    }

    pub fn evaluate_top_down_before_compute(&mut self) -> TopDownEvalReport {
        if self.nodes.is_empty() || !self.has_active_rules_or_gutters() {
            return TopDownEvalReport::default();
        }
        let fp = self.current_frame_fingerprint();
        if self.last_eval_fingerprint == Some(fp) {
            self.reapply_last_resolved_to_nodes();
            let suppressed_hitboxes = self
                .last_suppressed_nodes
                .iter()
                .filter_map(|&(id, suppress, _)| suppress.then_some(id))
                .collect();
            return TopDownEvalReport {
                evaluated_nodes: 0,
                matched_nodes: self.last_resolved.len(),
                suppressed_hitboxes,
                dirty_nodes: Vec::new(),
                resolved: self.last_resolved.clone(),
            };
        }

        self.eval_count = self.eval_count.saturating_add(1);
        self.prepare_eval_scratch();

        let mut report = TopDownEvalReport {
            resolved: FxHashMap::with_capacity_and_hasher(
                self.last_resolved.len(),
                Default::default(),
            ),
            ..TopDownEvalReport::default()
        };
        {
            let Self {
                nodes,
                gutter_reservations,
                static_gutter_reservations,
                selector_index,
                last_resolved,
                scratch,
                ..
            } = self;

            let match_nodes: Vec<MatchNode<'_>> = scratch
                .flat_order
                .iter()
                .enumerate()
                .map(|(flat_idx, &node_id)| {
                    let node = &nodes[&node_id];
                    let syms = scratch.node_syms[flat_idx];
                    let (c_start, c_end) = scratch.class_ranges[flat_idx];
                    let (d_start, d_end) = scratch.data_ranges[flat_idx];
                    let (ch_start, ch_end) = scratch.children_ranges[flat_idx];
                    MatchNode {
                        id_sym: syms.id_sym,
                        id_str: node.owner_element_id.as_deref().unwrap_or(""),
                        classes: &scratch.class_syms[c_start..c_end],
                        role: syms.role,
                        label: syms.label,
                        view_tag: syms.view_tag,
                        leyline_tag: syms.leyline_tag,
                        data_attrs: &scratch.data_syms[d_start..d_end],
                        state_flags: node.state_mask,
                        sibling_index: scratch.sibling_pos[flat_idx].0,
                        sibling_count: scratch.sibling_pos[flat_idx].1,
                        children: &scratch.children_flat[ch_start..ch_end],
                    }
                })
                .collect();

            let mut sink = EvalSink::Report {
                prev_resolved: last_resolved,
                report: &mut report,
            };
            for &root_node_id in &scratch.roots {
                if let Some(&root_flat) = scratch.id_to_flat.get(&root_node_id) {
                    Self::walk_eval_subtree(
                        nodes,
                        selector_index,
                        gutter_reservations,
                        static_gutter_reservations,
                        root_flat,
                        &scratch.flat_order,
                        &match_nodes,
                        &scratch.prev_siblings,
                        &mut scratch.ancestors,
                        &mut scratch.matched_indices,
                        &mut scratch.visited,
                        &mut sink,
                    );
                }
            }
            for flat_idx in 0..scratch.flat_order.len() {
                if !scratch.visited[flat_idx] {
                    Self::walk_eval_subtree(
                        nodes,
                        selector_index,
                        gutter_reservations,
                        static_gutter_reservations,
                        flat_idx as u32,
                        &scratch.flat_order,
                        &match_nodes,
                        &scratch.prev_siblings,
                        &mut scratch.ancestors,
                        &mut scratch.matched_indices,
                        &mut scratch.visited,
                        &mut sink,
                    );
                }
            }
        }

        self.last_resolved = report.resolved.clone();
        self.rebuild_and_apply_suppressed_to_nodes();
        self.last_eval_fingerprint = Some(fp);
        report
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_eval_subtree(
        nodes: &FxHashMap<u64, ShadowLayoutNode>,
        selector_index: &SelectorIndex,
        gutter_reservations: &FxHashMap<(String, u64), Edges>,
        static_gutter_reservations: &FxHashMap<String, Edges>,
        flat_idx: u32,
        flat_order: &[u64],
        match_nodes: &[MatchNode<'_>],
        prev_siblings: &[Option<u32>],
        ancestors: &mut SmallVec<[u32; 32]>,
        matched_indices: &mut SmallVec<[u32; 16]>,
        visited: &mut [bool],
        sink: &mut EvalSink<'_>,
    ) {
        if visited[flat_idx as usize] {
            return;
        }
        visited[flat_idx as usize] = true;
        if let EvalSink::Report { report, .. } = sink {
            report.evaluated_nodes += 1;
        }

        let node_id = flat_order[flat_idx as usize];
        let node = &nodes[&node_id];

        selector_index.match_node_in_tree(
            match_nodes,
            ancestors,
            prev_siblings[flat_idx as usize],
            flat_idx,
            matched_indices,
        );

        let (mut taffy, visual, effect) = selector_index.resolve_cascade(matched_indices);
        let gutter =
            Self::lookup_gutter_for_node_maps(gutter_reservations, static_gutter_reservations, node);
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
            match sink {
                EvalSink::InPlace(target) => {
                    target.insert(node_id, patch);
                }
                EvalSink::Report {
                    prev_resolved,
                    report,
                } => {
                    report.matched_nodes += 1;
                    if suppress_hitbox {
                        report.suppressed_hitboxes.push(node_id);
                    }
                    let changed = prev_resolved
                        .get(&node_id)
                        .map(|prev| prev.taffy != patch.taffy)
                        .unwrap_or(!patch.taffy.is_empty());
                    if changed {
                        report.dirty_nodes.push(node_id);
                    }
                    report.resolved.insert(node_id, patch);
                }
            }
        } else if let EvalSink::Report {
            prev_resolved,
            report,
        } = sink
        {
            if prev_resolved
                .get(&node_id)
                .map(|prev| !prev.taffy.is_empty())
                .unwrap_or(false)
            {
                report.dirty_nodes.push(node_id);
            }
        }

        ancestors.push(flat_idx);
        for &child_flat in match_nodes[flat_idx as usize].children {
            Self::walk_eval_subtree(
                nodes,
                selector_index,
                gutter_reservations,
                static_gutter_reservations,
                child_flat,
                flat_order,
                match_nodes,
                prev_siblings,
                ancestors,
                matched_indices,
                visited,
                sink,
            );
        }
        ancestors.pop();
    }

    fn lookup_gutter_for_node_maps(
        gutter_reservations: &FxHashMap<(String, u64), Edges>,
        static_gutter_reservations: &FxHashMap<String, Edges>,
        node: &ShadowLayoutNode,
    ) -> Edges {
        if let (Some(slot), Some(sf)) = (node.slot_id, node.snowflake) {
            if let Some(&edges) = gutter_reservations.get(&(slot.to_owned(), sf)) {
                return edges;
            }
        }
        if let Some(slot) = node.slot_id {
            if let Some(&edges) = static_gutter_reservations.get(slot) {
                return edges;
            }
        }
        if let Some(id) = node.owner_element_id.as_deref() {
            if let Some(&edges) = static_gutter_reservations.get(id) {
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
        self.nodes.values().find(|n| {
            if n.hitbox_suppressed {
                return false;
            }
            match snowflake {
                Some(sf) => n.slot_id == Some(slot_id) && n.snowflake == Some(sf),
                None => {
                    n.slot_id == Some(slot_id)
                        || n.owner_element_id.as_deref() == Some(slot_id)
                        || n.view_tag.as_deref() == Some(slot_id)
                }
            }
        })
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
                            guard.evaluate_top_down_in_place();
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
