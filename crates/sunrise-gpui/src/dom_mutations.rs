use parking_lot::RwLock;
use regex::Regex;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{DisplayValue, NodeId, StyleProps, TaffyPatch, UiNode, VisualStylePatch};

use crate::scope_tree::{
    PHOENIX_ELEMENT_ID_TAG_NAME, PHOENIX_SHARED_STRING_ARC_FLAG, PHOENIX_SHARED_STRING_STATIC_FLAG,
};
use crate::seams::{ManaThemeTokens, StyleRefinementPatcher, global_seam_coordinator};
use crate::splicer::{
    PHOENIX_ANY_ELEMENT_SIZE, PHOENIX_DIV_CHILDREN_INLINE_CAP, PHOENIX_DIV_CHILDREN_TAG_OFFSET,
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, VNodeMaterializer,
    global_materializer, patch_div_style_with, push_child_into_phoenix_div,
    style_props_to_patches,
};

pub const PHOENIX_DIV_REQUEST_LAYOUT_RVA: u32 = 0x0CF9_45E0;
pub const PHOENIX_DIV_REQUEST_LAYOUT_PROLOGUE: [u8; 16] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
];
pub const PHOENIX_DIV_LAYOUT_CORE_RVA: u32 = 0x0B84_0FC0;
pub const PHOENIX_DIV_LAYOUT_CORE_PROLOGUE: [u8; 16] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x68, 0x48, 0x8D, 0x6C, 0x24, 0x60, 0x48, 0xC7, 0x45,
];
pub const DRAWABLE_DIV_INNER_OFFSET: usize = 0x88;
pub const INTERACTIVITY_ELEMENT_ID_OFFSET: usize = 0x3C8;
const MIN_VALID_USER_PTR: usize = 0x10000;

pub type FnDrawableDivRequestLayout =
    unsafe extern "C" fn(drawable_div: *mut u8, window: *mut c_void, app: *mut c_void);

pub type FnDivLayoutCore =
    unsafe extern "C" fn(window: *mut c_void, elem_id_opt: *const u8, ctx: *mut u8) -> u64;

static GLOBAL_MUTATION_ENGINE: OnceLock<Arc<GuiMutationEngine>> = OnceLock::new();
static ORIG_DIV_REQUEST_LAYOUT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DIV_LAYOUT_CORE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DOM_MUTATIONS_ACTIVE: AtomicBool = AtomicBool::new(false);
static DOM_HAS_NON_EXACT: AtomicBool = AtomicBool::new(false);
static DOM_MUTATION_HITS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub enum ElementSelector {
    Exact(String),
    Prefix(String),
    Suffix(String),
    Contains(String),
    Regex { pattern: String, compiled: Regex },
}

impl ElementSelector {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if let Some(pat) = trimmed.strip_prefix("regex:") {
            if let Ok(re) = Regex::new(pat) {
                return Self::Regex {
                    pattern: pat.to_owned(),
                    compiled: re,
                };
            }
        }
        if let Some(inner) = trimmed
            .strip_prefix("[id^=\"")
            .and_then(|s| s.strip_suffix("\"]"))
        {
            return Self::Prefix(inner.to_owned());
        }
        if let Some(inner) = trimmed
            .strip_prefix("[id$=\"")
            .and_then(|s| s.strip_suffix("\"]"))
        {
            return Self::Suffix(inner.to_owned());
        }
        if let Some(inner) = trimmed
            .strip_prefix("[id*=\"")
            .and_then(|s| s.strip_suffix("\"]"))
        {
            return Self::Contains(inner.to_owned());
        }
        if let Some(inner) = trimmed
            .strip_prefix("[id=\"")
            .and_then(|s| s.strip_suffix("\"]"))
        {
            return Self::Exact(inner.to_owned());
        }
        if let Some(id) = trimmed.strip_prefix('#') {
            if let Some(prefix) = id.strip_suffix('*') {
                return Self::Prefix(prefix.to_owned());
            }
            return Self::Exact(id.to_owned());
        }
        if let Some(prefix) = trimmed.strip_suffix('*') {
            return Self::Prefix(prefix.to_owned());
        }
        Self::Exact(trimmed.to_owned())
    }

    pub fn matches(&self, element_id: &str) -> bool {
        match self {
            Self::Exact(target) => element_id == target,
            Self::Prefix(prefix) => element_id.starts_with(prefix.as_str()),
            Self::Suffix(suffix) => element_id.ends_with(suffix.as_str()),
            Self::Contains(sub) => element_id.contains(sub.as_str()),
            Self::Regex { compiled, .. } => compiled.is_match(element_id),
        }
    }

    pub fn canonical_text(&self) -> String {
        match self {
            Self::Exact(s) => format!("#{s}"),
            Self::Prefix(s) => format!("[id^=\"{s}\"]"),
            Self::Suffix(s) => format!("[id$=\"{s}\"]"),
            Self::Contains(s) => format!("[id*=\"{s}\"]"),
            Self::Regex { pattern, .. } => format!("regex:{pattern}"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum GuiMutationOp {
    Prepend {
        root: NodeId,
        nodes: Vec<UiNode>,
    },
    Append {
        root: NodeId,
        nodes: Vec<UiNode>,
    },
    InsertBefore {
        anchor_child_index: usize,
        root: NodeId,
        nodes: Vec<UiNode>,
    },
    InsertAfter {
        anchor_child_index: usize,
        root: NodeId,
        nodes: Vec<UiNode>,
    },
    ReplaceChildren {
        root: NodeId,
        nodes: Vec<UiNode>,
    },
    Remove,
    Hide,
    PatchStyle {
        style: StyleProps,
    },
}

#[derive(Debug, Clone)]
pub struct GuiMutationRule {
    pub rule_id: String,
    pub plugin_id: String,
    pub selector: ElementSelector,
    pub op: GuiMutationOp,
    pub priority: i32,
    pub enabled: bool,
}

#[derive(Default)]
struct RuleStore {
    by_id: FxHashMap<String, Arc<GuiMutationRule>>,
    exact_index: FxHashMap<String, Vec<Arc<GuiMutationRule>>>,
    non_exact: Vec<Arc<GuiMutationRule>>,
    mutated_divs_this_frame: FxHashSet<usize>,
}

impl RuleStore {
    fn rebuild_indices(&mut self) {
        self.exact_index.clear();
        self.non_exact.clear();
        let mut active_any = false;
        let mut has_non_exact = false;

        let mut sorted: Vec<Arc<GuiMutationRule>> = self
            .by_id
            .values()
            .filter(|r| r.enabled)
            .cloned()
            .collect();
        sorted.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.rule_id.cmp(&b.rule_id)));

        for rule in sorted {
            active_any = true;
            match &rule.selector {
                ElementSelector::Exact(id) => {
                    self.exact_index.entry(id.clone()).or_default().push(rule);
                }
                _ => {
                    has_non_exact = true;
                    self.non_exact.push(rule);
                }
            }
        }
        DOM_MUTATIONS_ACTIVE.store(active_any, Ordering::Release);
        DOM_HAS_NON_EXACT.store(has_non_exact, Ordering::Release);
    }
}

pub struct GuiMutationEngine {
    store: RwLock<RuleStore>,
}

impl Default for GuiMutationEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl GuiMutationEngine {
    pub fn new() -> Self {
        Self {
            store: RwLock::new(RuleStore::default()),
        }
    }

    pub fn register_rule(&self, rule: GuiMutationRule) {
        let mut guard = self.store.write();
        guard.by_id.insert(rule.rule_id.clone(), Arc::new(rule));
        guard.rebuild_indices();
    }

    pub fn unregister_rule(&self, rule_id: &str) -> bool {
        let mut guard = self.store.write();
        let removed = guard.by_id.remove(rule_id).is_some();
        if removed {
            guard.rebuild_indices();
        }
        removed
    }

    pub fn unregister_plugin_rules(&self, plugin_id: &str) -> usize {
        let mut guard = self.store.write();
        let before = guard.by_id.len();
        guard.by_id.retain(|_, r| r.plugin_id != plugin_id);
        let removed = before.saturating_sub(guard.by_id.len());
        if removed > 0 {
            guard.rebuild_indices();
        }
        removed
    }

    pub fn set_rule_enabled(&self, rule_id: &str, enabled: bool) -> bool {
        let mut guard = self.store.write();
        let Some(existing) = guard.by_id.get(rule_id).cloned() else {
            return false;
        };
        let mut updated = (*existing).clone();
        updated.enabled = enabled;
        guard.by_id.insert(rule_id.to_owned(), Arc::new(updated));
        guard.rebuild_indices();
        true
    }

    pub fn rule_count(&self) -> usize {
        self.store.read().by_id.len()
    }

    pub fn list_rules(&self) -> Vec<Arc<GuiMutationRule>> {
        self.store.read().by_id.values().cloned().collect()
    }

    pub fn on_frame_end(&self) {
        if DOM_MUTATIONS_ACTIVE.load(Ordering::Relaxed) {
            if let Some(mut guard) = self.store.try_write() {
                guard.mutated_divs_this_frame.clear();
            }
        }
    }

    pub fn mark_div_mutated(&self, div_addr: usize) -> bool {
        let mut guard = self.store.write();
        if guard.mutated_divs_this_frame.len() > 8192 {
            guard.mutated_divs_this_frame.clear();
        }
        guard.mutated_divs_this_frame.insert(div_addr)
    }

    pub fn match_element_id(&self, element_id: &str) -> SmallVec<[Arc<GuiMutationRule>; 4]> {
        let mut out = SmallVec::new();
        if !DOM_MUTATIONS_ACTIVE.load(Ordering::Relaxed) || element_id.is_empty() {
            return out;
        }
        let Some(guard) = self.store.try_read() else {
            return out;
        };
        if let Some(exact) = guard.exact_index.get(element_id) {
            out.extend(exact.iter().cloned());
        }
        if DOM_HAS_NON_EXACT.load(Ordering::Relaxed) {
            for rule in &guard.non_exact {
                if rule.selector.matches(element_id) {
                    out.push(rule.clone());
                }
            }
        }
        if out.len() > 1 {
            out.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.rule_id.cmp(&b.rule_id)));
        }
        out
    }

    pub fn apply_rules_to_div(
        &self,
        div_buf: &mut [u8; PHOENIX_DIV_SIZE],
        element_id: &str,
        materializer: &VNodeMaterializer,
        patcher: &StyleRefinementPatcher,
        tokens: &ManaThemeTokens,
    ) -> usize {
        self.apply_rules_to_div_live(
            div_buf,
            element_id,
            materializer,
            patcher,
            tokens,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }

    pub fn apply_rules_to_div_live(
        &self,
        div_buf: &mut [u8; PHOENIX_DIV_SIZE],
        element_id: &str,
        materializer: &VNodeMaterializer,
        patcher: &StyleRefinementPatcher,
        tokens: &ManaThemeTokens,
        window: *mut c_void,
        app: *mut c_void,
    ) -> usize {
        let rules = self.match_element_id(element_id);
        if rules.is_empty() {
            return 0;
        }
        let host = materializer.host().as_ref();
        let mut applied = 0usize;

        for rule in &rules {
            let materialize = |nodes: &[UiNode], root: NodeId| {
                let owner = Some(rule.plugin_id.as_str());
                materializer.materialize_tree_live(host, nodes, root, owner, tokens, window, app)
            };
            match &rule.op {
                GuiMutationOp::Append { root, nodes } => {
                    if let Ok(child) =
                        materialize(nodes, *root)
                    {
                        if push_child_into_phoenix_div(host, div_buf, child).is_ok() {
                            applied += 1;
                        } else {
                            materializer.release_element(child);
                        }
                    }
                }
                GuiMutationOp::Prepend { root, nodes } => {
                    if let Ok(child) =
                        materialize(nodes, *root)
                    {
                        if insert_child_into_phoenix_div(host, div_buf, 0, child).is_ok() {
                            applied += 1;
                        } else {
                            materializer.release_element(child);
                        }
                    }
                }
                GuiMutationOp::InsertBefore {
                    anchor_child_index,
                    root,
                    nodes,
                } => {
                    if let Ok(child) =
                        materialize(nodes, *root)
                    {
                        if insert_child_into_phoenix_div(host, div_buf, *anchor_child_index, child)
                            .is_ok()
                        {
                            applied += 1;
                        } else {
                            materializer.release_element(child);
                        }
                    }
                }
                GuiMutationOp::InsertAfter {
                    anchor_child_index,
                    root,
                    nodes,
                } => {
                    if let Ok(child) =
                        materialize(nodes, *root)
                    {
                        let target_idx = anchor_child_index.saturating_add(1);
                        if insert_child_into_phoenix_div(host, div_buf, target_idx, child).is_ok() {
                            applied += 1;
                        } else {
                            materializer.release_element(child);
                        }
                    }
                }
                GuiMutationOp::ReplaceChildren { root, nodes } => {
                    if let Ok(child) =
                        materialize(nodes, *root)
                    {
                        clear_children_of_phoenix_div(host, div_buf);
                        if push_child_into_phoenix_div(host, div_buf, child).is_ok() {
                            applied += 1;
                        } else {
                            materializer.release_element(child);
                        }
                    }
                }
                GuiMutationOp::Remove => {
                    clear_children_of_phoenix_div(host, div_buf);
                    if apply_display_none_to_div(host, div_buf, patcher, tokens) {
                        applied += 1;
                    }
                }
                GuiMutationOp::Hide => {
                    if apply_display_none_to_div(host, div_buf, patcher, tokens) {
                        applied += 1;
                    }
                }
                GuiMutationOp::PatchStyle { style } => {
                    if apply_style_props_to_div(host, div_buf, style, patcher, tokens) {
                        applied += 1;
                    }
                }
            }
        }
        if applied > 0 {
            DOM_MUTATION_HITS.fetch_add(applied as u64, Ordering::Relaxed);
        }
        applied
    }
}

pub fn register_global_mutation_engine(engine: Arc<GuiMutationEngine>) {
    let _ = GLOBAL_MUTATION_ENGINE.set(engine);
}

pub fn global_mutation_engine() -> Option<Arc<GuiMutationEngine>> {
    GLOBAL_MUTATION_ENGINE.get().cloned()
}

pub fn are_dom_mutations_active() -> bool {
    DOM_MUTATIONS_ACTIVE.load(Ordering::Relaxed)
}

pub fn dom_mutation_hits() -> u64 {
    DOM_MUTATION_HITS.load(Ordering::Relaxed)
}

pub fn div_request_layout_hook_target() -> *const c_void {
    sunrise_div_request_layout_detour as *const c_void
}

pub fn install_div_request_layout_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_DIV_REQUEST_LAYOUT.store(orig, Ordering::Release);
    }
}

pub unsafe fn verify_div_request_layout_prologue(module_base: usize) -> bool {
    if module_base < MIN_VALID_USER_PTR {
        return false;
    }
    let addr = module_base.saturating_add(PHOENIX_DIV_REQUEST_LAYOUT_RVA as usize);
    let bytes = unsafe {
        std::slice::from_raw_parts(
            addr as *const u8,
            PHOENIX_DIV_REQUEST_LAYOUT_PROLOGUE.len(),
        )
    };
    bytes == PHOENIX_DIV_REQUEST_LAYOUT_PROLOGUE
}

pub unsafe fn read_phoenix_element_id_borrowed<'a>(elem_ptr: *const u8) -> Option<&'a str> {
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
        return std::str::from_utf8(bytes).ok();
    }
    if s_tag == PHOENIX_SHARED_STRING_STATIC_FLAG {
        let str_ptr = unsafe { *(elem_ptr.add(16) as *const *const u8) };
        let str_len = unsafe { *(elem_ptr.add(24) as *const usize) };
        if (str_ptr as usize) < MIN_VALID_USER_PTR || str_len == 0 || str_len > 4096 {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(str_ptr, str_len) };
        return std::str::from_utf8(bytes).ok();
    }
    if s_tag == PHOENIX_SHARED_STRING_ARC_FLAG {
        let arc_ptr = unsafe { *(elem_ptr.add(16) as *const *const u8) };
        let str_len = unsafe { *(elem_ptr.add(24) as *const usize) };
        if (arc_ptr as usize) < MIN_VALID_USER_PTR || str_len == 0 || str_len > 4096 {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(arc_ptr.add(16), str_len) };
        return std::str::from_utf8(bytes).ok();
    }
    None
}

pub fn div_layout_core_hook_target() -> *const c_void {
    sunrise_div_layout_core_detour as *const c_void
}

pub fn install_div_layout_core_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_DIV_LAYOUT_CORE.store(orig, Ordering::Release);
    }
}

pub fn clear_div_layout_core_orig_ptr() {
    ORIG_DIV_LAYOUT_CORE.store(std::ptr::null_mut(), Ordering::Release);
}

pub fn is_div_layout_core_hook_installed() -> bool {
    !ORIG_DIV_LAYOUT_CORE.load(Ordering::Acquire).is_null()
}

pub unsafe extern "C" fn sunrise_div_layout_core_detour(
    window: *mut c_void,
    elem_id_opt: *const u8,
    ctx: *mut u8,
) -> u64 {
    let sunrise_page = crate::native_settings::is_sunrise_settings_page_active();
    let dom_active = DOM_MUTATIONS_ACTIVE.load(Ordering::Relaxed);
    if (sunrise_page || dom_active) && (ctx as usize) >= MIN_VALID_USER_PTR {
        let div_ptr = unsafe { *(ctx as *const *mut u8) };
        let app_ptr = unsafe { *(ctx.add(0x20) as *const *mut c_void) };
        if (div_ptr as usize) >= MIN_VALID_USER_PTR {
            let inter_ptr = unsafe { *(div_ptr.add(8) as *const *const u8) };
            let id_opt = if (inter_ptr as usize) >= MIN_VALID_USER_PTR {
                unsafe { read_phoenix_element_id_borrowed(inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET)) }
            } else {
                None
            }
            .or_else(|| {
                if (elem_id_opt as usize) >= MIN_VALID_USER_PTR {
                    unsafe { read_phoenix_element_id_borrowed(elem_id_opt) }
                } else {
                    None
                }
            });

            if let Some(id_str) = id_opt {
                if sunrise_page
                    && id_str.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID)
                {
                    let div_buf = unsafe { &mut *(div_ptr as *mut [u8; PHOENIX_DIV_SIZE]) };
                    unsafe {
                        crate::native_settings::populate_sunrise_native_page_div(
                            div_buf, window, app_ptr,
                        );
                    }
                } else if sunrise_page
                    && (id_str == "us-page"
                        || id_str.contains("us-panel-room")
                        || id_str.contains("user-settings-content-anchor"))
                {
                    let div_buf = unsafe { &mut *(div_ptr as *mut [u8; PHOENIX_DIV_SIZE]) };
                    unsafe {
                        crate::native_settings::neutralize_settings_frame_div(div_buf);
                    }
                } else if dom_active {
                    if let (Some(engine), Some(mat), Some(seams)) = (
                        global_mutation_engine(),
                        global_materializer(),
                        global_seam_coordinator(),
                    ) {
                        if !engine.match_element_id(id_str).is_empty()
                            && engine.mark_div_mutated(div_ptr as usize)
                        {
                            crate::theme_tokens::sync_live_tokens_if_changed();
                            if let (Some(patcher), Some(tokens)) =
                                (seams.style_patcher.try_read(), seams.theme_tokens.try_read())
                            {
                                let div_buf =
                                    unsafe { &mut *(div_ptr as *mut [u8; PHOENIX_DIV_SIZE]) };
                                let _ = engine.apply_rules_to_div_live(
                                    div_buf,
                                    id_str,
                                    mat.as_ref(),
                                    &patcher,
                                    &tokens,
                                    window,
                                    app_ptr,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    let orig_raw = ORIG_DIV_LAYOUT_CORE.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnDivLayoutCore = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { orig(window, elem_id_opt, ctx) };
    }
    0
}

pub unsafe extern "C" fn sunrise_div_request_layout_detour(
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    if DOM_MUTATIONS_ACTIVE.load(Ordering::Relaxed)
        && (drawable_div as usize) >= MIN_VALID_USER_PTR
    {
        let div_ptr = unsafe { drawable_div.add(DRAWABLE_DIV_INNER_OFFSET) };
        let inter_ptr = unsafe { *(div_ptr.add(8) as *const *const u8) };
        if (inter_ptr as usize) >= MIN_VALID_USER_PTR {
            let elem_id_ptr = unsafe { inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET) };
            if let Some(id_str) = unsafe { read_phoenix_element_id_borrowed(elem_id_ptr) } {
                if let (Some(engine), Some(mat), Some(seams)) = (
                    global_mutation_engine(),
                    global_materializer(),
                    global_seam_coordinator(),
                ) {
                    if !engine.match_element_id(id_str).is_empty()
                        && engine.mark_div_mutated(div_ptr as usize)
                    {
                        crate::theme_tokens::sync_live_tokens_if_changed();
                        if let (Some(patcher), Some(tokens)) =
                            (seams.style_patcher.try_read(), seams.theme_tokens.try_read())
                        {
                            let div_buf = unsafe { &mut *(div_ptr as *mut [u8; PHOENIX_DIV_SIZE]) };
                            let _ = engine.apply_rules_to_div_live(
                                div_buf,
                                id_str,
                                mat.as_ref(),
                                &patcher,
                                &tokens,
                                window,
                                app,
                            );
                        }
                    }
                }
            }
        }
    }
    let orig_raw = ORIG_DIV_REQUEST_LAYOUT.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnDrawableDivRequestLayout = unsafe { std::mem::transmute(orig_raw) };
        unsafe { orig(drawable_div, window, app) };
    }
}

pub fn read_div_children(
    host: &dyn PhoenixHostOps,
    div_buf: &[u8; PHOENIX_DIV_SIZE],
) -> Vec<PhoenixAnyElement> {
    let off = host.div_children_offset();
    unsafe {
        let base = div_buf.as_ptr().add(off);
        let tag = *(div_buf.as_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *const usize);
        if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let mut out = Vec::with_capacity(tag);
            for i in 0..tag {
                out.push(*(base.add(i * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement));
            }
            out
        } else {
            let ptr = *(base as *const *const PhoenixAnyElement);
            let len = *(base.add(8) as *const usize);
            if ptr.is_null() || len > 4096 {
                return Vec::new();
            }
            std::slice::from_raw_parts(ptr, len).to_vec()
        }
    }
}

pub fn insert_child_into_phoenix_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    index: usize,
    child: PhoenixAnyElement,
) -> Result<(), crate::error::GpuiError> {
    push_child_into_phoenix_div(host, div_buf, child)?;
    let off = host.div_children_offset();
    unsafe {
        let base = div_buf.as_mut_ptr().add(off);
        let tag = *(div_buf.as_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *const usize);
        if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let len = tag;
            let clamped = index.min(len.saturating_sub(1));
            if clamped < len.saturating_sub(1) {
                let slice = std::slice::from_raw_parts_mut(base as *mut PhoenixAnyElement, len);
                slice[clamped..len].rotate_right(1);
            }
        } else {
            let ptr = *(base as *const *mut PhoenixAnyElement);
            let len = *(base.add(8) as *const usize);
            if !ptr.is_null() && len > 1 {
                let clamped = index.min(len - 1);
                if clamped < len - 1 {
                    let slice = std::slice::from_raw_parts_mut(ptr, len);
                    slice[clamped..len].rotate_right(1);
                }
            }
        }
    }
    Ok(())
}

pub fn clear_children_of_phoenix_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
) {
    let off = host.div_children_offset();
    unsafe {
        let base = div_buf.as_mut_ptr().add(off);
        let tag_ptr =
            div_buf.as_mut_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *mut usize;
        let tag = *tag_ptr;
        if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
            for i in 0..tag {
                let elem =
                    *(base.add(i * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement);
                host.release_any_element(elem);
            }
            *tag_ptr = 0;
        } else {
            let ptr = *(base as *const *mut PhoenixAnyElement);
            let len = *(base.add(8) as *const usize);
            if !ptr.is_null() {
                for i in 0..len {
                    host.release_any_element(*ptr.add(i));
                }
                host.tracking_dealloc(ptr as *mut u8, tag * PHOENIX_ANY_ELEMENT_SIZE, 8);
            }
            *(base as *mut usize) = 0;
            *(base.add(8) as *mut usize) = 0;
            *tag_ptr = 0;
        }
    }
}

fn apply_display_none_to_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
) -> bool {
    let taffy = TaffyPatch {
        display: Some(DisplayValue::None),
        ..Default::default()
    };
    let visual = VisualStylePatch::default();
    patch_div_style_refinement(host, div_buf, &taffy, &visual, patcher, tokens)
}

fn apply_style_props_to_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    style: &StyleProps,
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
) -> bool {
    let (mut taffy, visual) = style_props_to_patches(style, &sunrise_abi::WidgetType::Box);
    taffy.display = None;
    patch_div_style_refinement(host, div_buf, &taffy, &visual, patcher, tokens)
}

fn patch_div_style_refinement(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    taffy: &TaffyPatch,
    visual: &VisualStylePatch,
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
) -> bool {
    patch_div_style_with(host, div_buf, patcher, tokens, taffy, visual, None)
}
