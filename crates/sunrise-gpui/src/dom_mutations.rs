use parking_lot::{Mutex, RwLock};
use regex::Regex;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::cell::Cell;
use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use sunrise_abi::{DisplayValue, NodeId, StyleProps, TaffyPatch, UiNode, VisualStylePatch};

use crate::decorate::{HostTree, fill_host_div, global_decorations};
use crate::ffi_guard::{
    MAX_PHOENIX_SHARED_STRING_LEN, bounded_typed_slice, bounded_typed_slice_mut,
    checked_mut_byte_array, checked_read_at, checked_user_add, is_valid_user_ptr,
    read_phoenix_shared_string, read_phoenix_shared_string_bytes,
};
use crate::narrow::{fill_ruler, is_too_narrow, lay_flat, needed_width};
use crate::node_tree::{HostId, NameFilter, NodePlan, Place, StylePatch, can_style_nodes};
use crate::redraw::{MAIN_WINDOW_ELEMENT, note_main_window};
use crate::scope_tree::PHOENIX_ELEMENT_ID_TAG_NAME;
use crate::seams::{ManaThemeTokens, StyleRefinementPatcher, global_seam_coordinator};
use crate::splicer::{
    PHOENIX_ANY_ELEMENT_SIZE, PHOENIX_DIV_CHILDREN_INLINE_CAP, PHOENIX_DIV_CHILDREN_TAG_OFFSET,
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, VNodeMaterializer,
    global_materializer, patch_div_style_with, push_child_into_phoenix_div,
};

pub const DRAWABLE_DIV_INNER_OFFSET: usize = 0x88;
pub const INTERACTIVITY_ELEMENT_ID_OFFSET: usize = 0x3C8;
/// Discord's element around everything in a window.
const WINDOW_ROOT: &str = "root";

pub type FnDrawableDivRequestLayout =
    unsafe extern "C" fn(drawable_div: *mut u8, window: *mut c_void, app: *mut c_void);

pub type FnDivLayoutCore =
    unsafe extern "C" fn(window: *mut c_void, elem_id_opt: *const u8, ctx: *mut u8) -> u64;

static GLOBAL_MUTATION_ENGINE: OnceLock<Arc<GuiMutationEngine>> = OnceLock::new();
static ORIG_DIV_REQUEST_LAYOUT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DIV_LAYOUT_CORE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DOM_MUTATIONS_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub enum ElementSelector {
    Exact(String),
    Prefix(String),
    Suffix(String),
    Contains(String),
    Regex { pattern: String, compiled: Regex },
    Within { parents: Vec<String>, target: String },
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
            return Self::exact(id);
        }
        if let Some(prefix) = trimmed.strip_suffix('*') {
            return Self::Prefix(prefix.to_owned());
        }
        Self::exact(trimmed)
    }

    pub fn exact(name: &str) -> Self {
        let mut names: Vec<String> = name
            .split_whitespace()
            .map(|part| part.strip_prefix('#').unwrap_or(part).to_owned())
            .collect();
        match names.pop() {
            Some(target) if !names.is_empty() => Self::Within {
                parents: names,
                target,
            },
            _ => Self::Exact(name.to_owned()),
        }
    }

    pub fn matches(&self, element_id: &str) -> bool {
        match self {
            Self::Exact(target) => element_id == target,
            Self::Prefix(prefix) => element_id.starts_with(prefix.as_str()),
            Self::Suffix(suffix) => element_id.ends_with(suffix.as_str()),
            Self::Contains(sub) => element_id.contains(sub.as_str()),
            Self::Regex { compiled, .. } => compiled.is_match(element_id),
            Self::Within { .. } => false,
        }
    }

    fn let_through(&self, filter: &NameFilter) {
        match self {
            Self::Exact(name) => filter.add(name, true),
            Self::Within { parents, target } => {
                filter.add(target, true);
                for parent in parents {
                    filter.add(parent, true);
                }
            }
            Self::Prefix(prefix) => filter.add(prefix, false),
            Self::Suffix(_) | Self::Contains(_) | Self::Regex { .. } => filter.add("", false),
        }
    }

    pub fn canonical_text(&self) -> String {
        match self {
            Self::Exact(s) => format!("#{s}"),
            Self::Prefix(s) => format!("[id^=\"{s}\"]"),
            Self::Suffix(s) => format!("[id$=\"{s}\"]"),
            Self::Contains(s) => format!("[id*=\"{s}\"]"),
            Self::Regex { pattern, .. } => format!("regex:{pattern}"),
            Self::Within { parents, target } => {
                let parents: String = parents.iter().map(|name| format!("#{name} ")).collect();
                format!("{parents}#{target}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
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
    /// Before the first thing inside with this name, or at the end if there is none.
    InsertBeforeName {
        name: Arc<str>,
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
    Restyle {
        taffy: TaffyPatch,
        visual: VisualStylePatch,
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

impl GuiMutationOp {
    pub(crate) fn addition(&self) -> Option<(NodeId, &[UiNode], Place)> {
        match self {
            Self::Prepend { root, nodes } => Some((*root, nodes, Place::At(0))),
            Self::Append { root, nodes } => Some((*root, nodes, Place::End)),
            Self::InsertBefore {
                anchor_child_index,
                root,
                nodes,
            } => Some((*root, nodes, Place::At(*anchor_child_index))),
            Self::InsertAfter {
                anchor_child_index,
                root,
                nodes,
            } => Some((*root, nodes, Place::At(anchor_child_index.saturating_add(1)))),
            Self::InsertBeforeName { name, root, nodes } => {
                Some((*root, nodes, Place::Before(name.clone())))
            }
            Self::ReplaceChildren { .. }
            | Self::Remove
            | Self::Hide
            | Self::PatchStyle { .. }
            | Self::Restyle { .. } => None,
        }
    }

    fn works_on_nodes(&self) -> bool {
        match self {
            Self::Hide => true,
            Self::PatchStyle { .. } | Self::Restyle { .. } => can_style_nodes(),
            _ => self.addition().is_some(),
        }
    }
}

struct IndexedRule {
    rule: Arc<GuiMutationRule>,
    host: u32,
    parents: SmallVec<[u32; 2]>,
    style: Option<Arc<StylePatch>>,
    is_measured: bool,
}

#[derive(Default)]
struct RuleIndex {
    rules: Vec<IndexedRule>,
    by_name: FxHashMap<String, SmallVec<[usize; 2]>>,
    by_pattern: Vec<usize>,
}

impl RuleIndex {
    fn find(&self, name: &str) -> SmallVec<[usize; 4]> {
        let mut found = SmallVec::new();
        if let Some(exact) = self.by_name.get(name) {
            found.extend_from_slice(exact);
        }
        let by_pattern = self.by_pattern.iter().copied();
        found.extend(by_pattern.filter(|&at| self.rules[at].rule.selector.matches(name)));
        found.sort_unstable();
        found
    }
}

#[derive(Default)]
struct Drawing {
    version: u64,
    index: RuleIndex,
    hosts: FxHashMap<(String, String), u32>,
    trees: FxHashMap<u32, (Arc<GuiMutationRule>, Arc<HostTree>)>,
    next_host: u32,
    parent_names: FxHashMap<String, u32>,
    parents: Vec<SmallVec<[u32; 2]>>,
    mutated_divs: FxHashSet<usize>,
    on_node: FxHashSet<Box<str>>,
}

impl Drawing {
    fn rebuild(&mut self, rules: &FxHashMap<(String, String), Arc<GuiMutationRule>>) {
        let mut sorted: Vec<&Arc<GuiMutationRule>> =
            rules.values().filter(|rule| rule.enabled).collect();
        sorted.sort_by(|a, b| {
            (a.priority, &a.rule_id, &a.plugin_id).cmp(&(b.priority, &b.rule_id, &b.plugin_id))
        });
        let mut index = RuleIndex::default();
        let mut old_trees = std::mem::take(&mut self.trees);
        self.hosts.retain(|key, _| rules.contains_key(key));
        for (at, rule) in sorted.into_iter().enumerate() {
            let host = *self
                .hosts
                .entry((rule.plugin_id.clone(), rule.rule_id.clone()))
                .or_insert_with(|| {
                    self.next_host = self.next_host.wrapping_add(1);
                    self.next_host
                });
            if let Some((root, nodes, _)) = rule.op.addition() {
                let old = old_trees.remove(&host).filter(|(old, _)| Arc::ptr_eq(old, rule));
                let tree = old.unwrap_or_else(|| {
                    let owner = rule.plugin_id.as_str().into();
                    (rule.clone(), Arc::new(HostTree::new(owner, root, nodes.to_vec())))
                });
                self.trees.insert(host, tree);
            }
            let mut parents = SmallVec::new();
            match &rule.selector {
                ElementSelector::Exact(name) => {
                    index.by_name.entry(name.clone()).or_default().push(at);
                }
                ElementSelector::Within {
                    parents: names,
                    target,
                } => {
                    for name in names {
                        let next = self.parent_names.len() as u32;
                        parents.push(*self.parent_names.entry(name.clone()).or_insert(next));
                    }
                    index.by_name.entry(target.clone()).or_default().push(at);
                }
                ElementSelector::Prefix(_)
                | ElementSelector::Suffix(_)
                | ElementSelector::Contains(_)
                | ElementSelector::Regex { .. } => index.by_pattern.push(at),
            }
            let style = match &rule.op {
                GuiMutationOp::PatchStyle { style } => Some(Arc::new(StylePatch::new(style))),
                GuiMutationOp::Restyle { taffy, visual } => {
                    Some(Arc::new(StylePatch::of(taffy, visual)))
                }
                _ => None,
            };
            index.rules.push(IndexedRule {
                rule: rule.clone(),
                host,
                parents,
                style,
                is_measured: needed_width(rule).is_some(),
            });
        }
        self.index = index;
    }

    fn is_inside(&self, parents: &[u32]) -> bool {
        let mut around = self.parents.iter();
        parents
            .iter()
            .all(|parent| around.any(|names| names.contains(parent)))
    }
}

pub struct GuiMutationEngine {
    rules: RwLock<FxHashMap<(String, String), Arc<GuiMutationRule>>>,
    version: AtomicU64,
    has_rules: AtomicBool,
    filter: NameFilter,
    has_colors: AtomicBool,
    drawing: Mutex<Drawing>,
    draws: Mutex<FxHashMap<(String, String), Draws>>,
}

/// How often a rule matched a node, and how its addition's drawing went.
#[derive(Default)]
struct Draws {
    matched: u32,
    drawn: u32,
    hidden: u32,
    failed: u32,
}

impl Default for GuiMutationEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl GuiMutationEngine {
    pub fn new() -> Self {
        Self {
            rules: RwLock::new(FxHashMap::default()),
            version: AtomicU64::new(0),
            has_rules: AtomicBool::new(false),
            filter: NameFilter::default(),
            has_colors: AtomicBool::new(false),
            drawing: Mutex::new(Drawing::default()),
            draws: Mutex::default(),
        }
    }

    fn change<T>(
        &self,
        change: impl FnOnce(&mut FxHashMap<(String, String), Arc<GuiMutationRule>>) -> T,
    ) -> T {
        let mut rules = self.rules.write();
        let result = change(&mut rules);
        let has_rules = rules.values().any(|rule| rule.enabled);
        if !has_rules {
            self.filter.clear();
        }
        for rule in rules.values().filter(|rule| rule.enabled) {
            rule.selector.let_through(&self.filter);
        }
        self.has_rules.store(has_rules, Ordering::Release);
        DOM_MUTATIONS_ACTIVE.store(has_rules, Ordering::Release);
        self.version.fetch_add(1, Ordering::Release);
        result
    }

    pub fn register_rule(&self, rule: GuiMutationRule) {
        let rule = Arc::new(rule);
        self.change(|rules| {
            rules.insert((rule.plugin_id.clone(), rule.rule_id.clone()), rule.clone())
        });
        crate::sidebar::rule_changed(&rule);
    }

    pub fn unregister_rule(&self, plugin_id: &str, rule_id: &str) -> bool {
        let key = (plugin_id.to_owned(), rule_id.to_owned());
        let removed = self.change(|rules| rules.remove(&key));
        if let Some(rule) = removed {
            self.draws.lock().remove(&key);
            crate::sidebar::rule_changed(&rule);
            true
        } else {
            false
        }
    }

    pub fn unregister_plugin_rules(&self, plugin_id: &str) -> usize {
        let removed: Vec<Arc<GuiMutationRule>> = self.change(|rules| {
            let is_removed = |rule: &Arc<GuiMutationRule>| rule.plugin_id == plugin_id;
            let removed = rules.values().filter(|rule| is_removed(rule)).cloned().collect();
            rules.retain(|_, rule| !is_removed(rule));
            removed
        });
        self.draws.lock().retain(|(pid, _), _| pid != plugin_id);
        removed.iter().for_each(|rule| crate::sidebar::rule_changed(rule));
        removed.len()
    }

    pub(crate) fn replace_plugin_rules(&self, plugin_id: &str, new: Vec<GuiMutationRule>) -> bool {
        let old = self.rules.read();
        let is_same = |rule: &GuiMutationRule| {
            old.get(&(rule.plugin_id.clone(), rule.rule_id.clone())).is_some_and(|old| {
                (old.priority, &old.op, old.selector.canonical_text())
                    == (rule.priority, &rule.op, rule.selector.canonical_text())
            })
        };
        let count = old.values().filter(|rule| rule.plugin_id == plugin_id).count();
        if count == new.len() && new.iter().all(is_same) {
            return false;
        }
        drop(old);
        let new: Vec<Arc<GuiMutationRule>> = new.into_iter().map(Arc::new).collect();
        let mut changed = self.change(|rules| {
            let is_old = |rule: &Arc<GuiMutationRule>| rule.plugin_id == plugin_id;
            let old: Vec<_> = rules.values().filter(|rule| is_old(rule)).cloned().collect();
            rules.retain(|_, rule| !is_old(rule));
            rules.extend(new.iter().map(|rule| {
                ((rule.plugin_id.clone(), rule.rule_id.clone()), rule.clone())
            }));
            old
        });
        self.draws.lock().retain(|(pid, _), _| pid != plugin_id);
        changed.extend(new);
        changed.iter().for_each(|rule| crate::sidebar::rule_changed(rule));
        true
    }

    pub fn set_rule_enabled(&self, plugin_id: &str, rule_id: &str, enabled: bool) -> bool {
        let key = (plugin_id.to_owned(), rule_id.to_owned());
        let changed = self.change(|rules| {
            let Some(rule) = rules.get_mut(&key) else {
                return None;
            };
            Arc::make_mut(rule).enabled = enabled;
            Some(rule.clone())
        });
        changed.is_some_and(|rule| {
            crate::sidebar::rule_changed(&rule);
            true
        })
    }

    pub fn rule_count(&self) -> usize {
        self.rules.read().len()
    }

    /// Every addition and how its drawing went, for the diagnostics report.
    pub fn overview(&self) -> Vec<(Arc<GuiMutationRule>, String)> {
        let draws = self.draws.lock();
        let mut rules = self.list_rules();
        rules.sort_by(|a, b| (&a.plugin_id, &a.rule_id).cmp(&(&b.plugin_id, &b.rule_id)));
        rules
            .into_iter()
            .map(|rule| {
                let key = (rule.plugin_id.clone(), rule.rule_id.clone());
                let counts = match draws.get(&key) {
                    Some(Draws { matched, drawn, hidden, failed }) => {
                        format!("matched {matched}, drawn {drawn}, no room {hidden}, failed {failed}")
                    }
                    None => "never asked for".to_owned(),
                };
                (rule, counts)
            })
            .collect()
    }

    fn count_match(&self, plugin_id: &str, rule_id: &str) {
        if let Some(mut draws) = self.draws.try_lock() {
            let key = (plugin_id.to_owned(), rule_id.to_owned());
            if let Some(entry) = draws.get_mut(&key) {
                entry.matched = entry.matched.wrapping_add(1);
            } else {
                draws.insert(key, Draws { matched: 1, ..Draws::default() });
            }
        }
    }

    fn count_draw(&self, host: u32, count: impl FnOnce(&mut Draws)) {
        if let Some((rule, _)) = self.tree(host) {
            let key = (rule.plugin_id.clone(), rule.rule_id.clone());
            count(self.draws.lock().entry(key).or_default());
        }
    }

    pub fn list_rules(&self) -> Vec<Arc<GuiMutationRule>> {
        self.rules.read().values().cloned().collect()
    }

    pub(crate) fn has_rules(&self) -> bool {
        self.has_rules.load(Ordering::Acquire)
    }

    pub(crate) fn filter(&self) -> &NameFilter {
        &self.filter
    }

    fn drawing(&self) -> Option<parking_lot::MutexGuard<'_, Drawing>> {
        let mut drawing = self.drawing.try_lock()?;
        let version = self.version.load(Ordering::Acquire);
        if drawing.version != version {
            if let Some(rules) = self.rules.try_read() {
                drawing.rebuild(&rules);
                drawing.version = version;
            }
        }
        Some(drawing)
    }

    pub(crate) fn sync_colors(&self) {
        if !self.has_colors.swap(true, Ordering::Relaxed) {
            crate::theme_tokens::sync_live_tokens_if_changed();
        }
    }

    pub fn on_frame_end(&self) {
        self.has_colors.store(false, Ordering::Relaxed);
        crate::node_tree::on_frame_end();
        crate::avatar_dots::on_frame_end();
        if let Some(mut drawing) = self.drawing.try_lock() {
            drawing.mutated_divs.clear();
            drawing.on_node.clear();
            drawing.parents.clear();
        }
    }

    pub fn match_element_id(&self, element_id: &str) -> SmallVec<[Arc<GuiMutationRule>; 4]> {
        if !self.has_rules()
            || element_id.is_empty()
            || !self.filter.may_have(element_id.as_bytes())
        {
            return SmallVec::new();
        }
        let Some(drawing) = self.drawing() else {
            return SmallVec::new();
        };
        drawing.matching(element_id)
    }

    fn take_rules_for_div(
        &self,
        name: &str,
        div_addr: usize,
    ) -> SmallVec<[Arc<GuiMutationRule>; 4]> {
        if !self.has_rules() || !self.filter.may_have(name.as_bytes()) {
            return SmallVec::new();
        }
        let Some(mut drawing) = self.drawing() else {
            return SmallVec::new();
        };
        let mut rules = drawing.matching(name);
        if drawing.on_node.contains(name) {
            rules.retain(|rule| !rule.op.works_on_nodes());
        }
        // Discord also draws without a new frame, at addresses it used before. What is added must
        // not be there twice, but a look has to be there every time.
        if !rules.is_empty() && !drawing.mutated_divs.insert(div_addr) {
            rules.retain(|rule| {
                matches!(
                    rule.op,
                    GuiMutationOp::Hide
                        | GuiMutationOp::PatchStyle { .. }
                        | GuiMutationOp::Restyle { .. }
                )
            });
        }
        rules
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_rules_for_div_for_tests(
        &self,
        name: &str,
        div_addr: usize,
    ) -> SmallVec<[Arc<GuiMutationRule>; 4]> {
        self.take_rules_for_div(name, div_addr)
    }

    pub(crate) fn plan_node(&self, names: &[(&str, bool)], plan: &mut NodePlan) -> bool {
        let Some(mut drawing) = self.drawing() else {
            return false;
        };
        let drawing = &mut *drawing;
        let mut as_parent: SmallVec<[u32; 2]> = SmallVec::new();
        for &(name, is_element_name) in names {
            as_parent.extend(drawing.parent_names.get(name).copied());
            for at in drawing.index.find(name) {
                let IndexedRule {
                    rule,
                    host,
                    parents,
                    style,
                    is_measured,
                } = &drawing.index.rules[at];
                if !rule.op.works_on_nodes() || !drawing.is_inside(parents) {
                    continue;
                }
                if is_element_name {
                    drawing.on_node.insert(name.into());
                }
                match rule.op.addition() {
                    Some((_, _, place)) => {
                        let ruler = (HostId::Ruler(*host), Place::End);
                        let host = (HostId::Rule(*host), place);
                        if !plan.hosts.contains(&host) {
                            plan.hosts.extend(is_measured.then_some(ruler));
                            plan.hosts.push(host);
                            self.count_match(&rule.plugin_id, &rule.rule_id);
                        }
                    }
                    None => match style {
                        Some(style) => {
                            if !plan.styles.iter().any(|known| Arc::ptr_eq(known, style)) {
                                plan.styles.push(style.clone());
                                self.count_match(&rule.plugin_id, &rule.rule_id);
                            }
                        }
                        None => {
                            plan.is_hidden = true;
                            self.count_match(&rule.plugin_id, &rule.rule_id);
                        }
                    },
                }
            }
        }
        if as_parent.is_empty() {
            return false;
        }
        drawing.parents.push(as_parent);
        true
    }

    pub(crate) fn leave_parent(&self) {
        if let Some(mut drawing) = self.drawing.try_lock() {
            drawing.parents.pop();
        }
    }

    fn tree(&self, host: u32) -> Option<(Arc<GuiMutationRule>, Arc<HostTree>)> {
        self.drawing()?.trees.get(&host).cloned()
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
        apply_rules(&rules, div_buf, materializer, patcher, tokens, window, app)
    }
}

impl Drawing {
    fn matching(&self, name: &str) -> SmallVec<[Arc<GuiMutationRule>; 4]> {
        self.index
            .find(name)
            .into_iter()
            .map(|at| &self.index.rules[at].rule)
            .filter(|rule| !matches!(rule.selector, ElementSelector::Within { .. }))
            .cloned()
            .collect()
    }
}

fn apply_rules(
    rules: &[Arc<GuiMutationRule>],
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    materializer: &VNodeMaterializer,
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    window: *mut c_void,
    app: *mut c_void,
) -> usize {
    let host = materializer.host().as_ref();
    let mut applied = 0usize;

    for rule in rules {
        if needed_width(rule).is_some() {
            let mut place = [0; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut place);
            fill_ruler(host, &mut place, patcher, tokens, rule, window);
            let place = host.gpui_div_into_any(&mut place);
            if push_child_into_phoenix_div(host, div_buf, place).is_err() {
                host.release_any_element(place);
            }
            if is_too_narrow(rule, window) {
                continue;
            }
        }
        let materialize = |nodes: &[UiNode], root: NodeId| {
            let owner = Some(rule.plugin_id.as_str());
            materializer.materialize_tree_live(host, nodes, root, owner, tokens, window, app)
        };
        match &rule.op {
            GuiMutationOp::Append { root, nodes }
            | GuiMutationOp::InsertBeforeName { root, nodes, .. } => {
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
            GuiMutationOp::Restyle { taffy, visual } => {
                if patch_div_style_refinement(host, div_buf, taffy, visual, patcher, tokens) {
                    applied += 1;
                }
            }
        }
    }
    applied
}

pub fn register_global_mutation_engine(engine: Arc<GuiMutationEngine>) {
    let _ = GLOBAL_MUTATION_ENGINE.set(engine);
}

pub fn global_mutation_engine() -> Option<Arc<GuiMutationEngine>> {
    GLOBAL_MUTATION_ENGINE.get().cloned()
}

pub(crate) fn mutation_engine() -> Option<&'static GuiMutationEngine> {
    GLOBAL_MUTATION_ENGINE.get().map(Arc::as_ref)
}

pub fn are_dom_mutations_active() -> bool {
    DOM_MUTATIONS_ACTIVE.load(Ordering::Relaxed)
        || global_decorations().is_active()
        || crate::native_settings::is_window_dialog_shown()
}

pub fn div_request_layout_hook_target() -> *const c_void {
    sunrise_div_request_layout_detour as *const c_void
}

pub fn install_div_request_layout_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_DIV_REQUEST_LAYOUT.store(orig, Ordering::Release);
    }
}

pub unsafe fn read_phoenix_element_id_borrowed<'a>(elem_ptr: *const u8) -> Option<&'a str> {
    let base = elem_ptr as usize;
    let tag = unsafe { checked_read_at::<u8>(base, 0) }?;
    if tag != PHOENIX_ELEMENT_ID_TAG_NAME {
        return None;
    }
    let str_addr = base.checked_add(8)?;
    unsafe { read_phoenix_shared_string(str_addr as *const u8) }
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

unsafe fn numbered_name(elem_ptr: *const u8) -> Option<String> {
    const NAME_AND_NUMBER: u8 = 5;
    let base = elem_ptr as usize;
    if (unsafe { checked_read_at::<u8>(base, 0) }) != Some(NAME_AND_NUMBER) {
        return None;
    }
    let name_addr = base.checked_add(16)?;
    let name = unsafe {
        read_phoenix_shared_string_bytes(name_addr as *const u8, MAX_PHOENIX_SHARED_STRING_LEN)
    }?;
    let number = unsafe { checked_read_at::<u64>(base, 8) }?;
    let mut start = [0; 4];
    let mut rest = &mut start[..];
    let _ = rest.write_all(name).and_then(|()| write!(rest, "-{number}"));
    let len = 4 - rest.len();
    let start = &start[..len];
    let is_wanted = mutation_engine().is_some_and(|engine| engine.filter().may_have(start))
        || global_decorations().filter().may_have(start);
    let name = std::str::from_utf8(name).ok().filter(|_| is_wanted)?;
    Some(format!("{name}-{number}"))
}

unsafe fn draw_on_div(div_ptr: *mut u8, name: &str, window: *mut c_void, app: *mut c_void) {
    unsafe { draw_additions_on_div(div_ptr, name, window, app) };
    if name == MAIN_WINDOW_ELEMENT {
        note_main_window(window);
    }
    if name == WINDOW_ROOT && crate::native_settings::is_window_dialog_in(window) {
        if let (Some(materializer), Some(div)) = (
            global_materializer(),
            unsafe { checked_mut_byte_array::<PHOENIX_DIV_SIZE>(div_ptr) },
        ) {
            let host = materializer.host().as_ref();
            crate::native_settings::draw_window_dialog(host, div, window, app);
        }
    }
}

fn may_have_div_additions(
    name: &str,
    engine: Option<&GuiMutationEngine>,
    decorations: &crate::decorate::Decorations,
) -> bool {
    let name_bytes = name.as_bytes();
    engine.is_some_and(|engine| engine.has_rules() && engine.filter().may_have(name_bytes))
        || (decorations.is_active() && decorations.filter().may_have(name_bytes))
}

unsafe fn draw_additions_on_div(
    div_ptr: *mut u8,
    name: &str,
    window: *mut c_void,
    app: *mut c_void,
) {
    let added = HostId::parse(name);
    let decorations = global_decorations();
    let engine = mutation_engine();
    if added.is_none() && !may_have_div_additions(name, engine, decorations) {
        return;
    }
    let (Some(engine), Some(materializer), Some(seams)) = (
        engine,
        global_materializer(),
        global_seam_coordinator(),
    ) else {
        return;
    };
    let (rules, decorated) = match added {
        Some(_) => Default::default(),
        None => (
            engine.take_rules_for_div(name, div_ptr as usize),
            decorations.plan_div(name, div_ptr as usize, window),
        ),
    };
    if added.is_none() && rules.is_empty() && decorated.is_empty() {
        return;
    }
    engine.sync_colors();
    let (Some(patcher), Some(tokens)) =
        (seams.style_patcher.try_read(), seams.theme_tokens.try_read())
    else {
        return;
    };
    let Some(div_buf) = (unsafe { checked_mut_byte_array::<PHOENIX_DIV_SIZE>(div_ptr) }) else {
        return;
    };
    let host = materializer.host().as_ref();
    if let Some(id) = added {
        if !read_div_children(host, div_buf).is_empty() {
            return;
        }
        let tree = match id {
            HostId::Rule(number) => engine.tree(number).and_then(|(rule, tree)| {
                if is_too_narrow(&rule, window) {
                    // Without this, the row leaves a gap for it.
                    lay_flat(host, div_buf, &patcher, &tokens);
                    engine.count_draw(number, |draws| draws.hidden = draws.hidden.wrapping_add(1));
                    return None;
                }
                Some(tree)
            }),
            HostId::Ruler(number) => {
                if let Some((rule, _)) = engine.tree(number) {
                    fill_ruler(host, div_buf, &patcher, &tokens, &rule, window);
                }
                None
            }
            HostId::Decoration(host) | HostId::Dot { host, .. } => decorations.tree(host),
        };
        let started = Instant::now();
        crate::zoom::note_zoom();
        if let Some(tree) = tree {
            let is_drawn = fill_host_div(host, div_buf, &patcher, &tokens, id, &tree, window, app);
            if is_drawn {
                decorations.count_drawn(started);
            }
            if let HostId::Rule(number) = id {
                engine.count_draw(number, |draws| {
                    let count = if is_drawn { &mut draws.drawn } else { &mut draws.failed };
                    *count = count.wrapping_add(1);
                });
            }
        }
        return;
    }
    apply_rules(&rules, div_buf, &materializer, &patcher, &tokens, window, app);
    for (id, look) in decorated {
        let started = Instant::now();
        if let Some(style) = &look.style {
            style.apply_to_div(host, div_buf, &patcher, &tokens);
        }
        let Some(tree) = &look.tree else {
            continue;
        };
        let mut added = [0; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut added);
        host.gpui_div_set_id_str(&mut added, id.name().as_str());
        let is_filled =
            fill_host_div(host, &mut added, &patcher, &tokens, id, tree, window, app);
        let element = host.gpui_div_into_any(&mut added);
        if is_filled && push_child_into_phoenix_div(host, div_buf, element).is_ok() {
            decorations.count_drawn(started);
        } else {
            host.release_any_element(element);
        }
    }
}

pub unsafe extern "C" fn sunrise_div_layout_core_detour(
    window: *mut c_void,
    elem_id_opt: *const u8,
    ctx: *mut u8,
) -> u64 {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_div_layout_core_detour",
        {
            let sunrise_page = crate::native_settings::is_sunrise_settings_page_active();
            let dom_active = are_dom_mutations_active();
            let has_sunrise_boxes =
                sunrise_page || crate::native_settings::is_window_dialog_shown();
            // Until its content is laid out.
            let mut in_sidebar = None;
            const LAYOUT_CTX_APP_OFFSET: usize = 0x20;
            const LAYOUT_CTX_MIN_SPAN: usize =
                LAYOUT_CTX_APP_OFFSET + std::mem::size_of::<*mut c_void>();
            let ctx_addr = ctx as usize;
            if (sunrise_page || dom_active)
                && checked_user_add(ctx_addr, LAYOUT_CTX_MIN_SPAN - 1).is_some()
            {
                if let (Some(div_ptr), Some(app_ptr)) = (
                    unsafe { checked_read_at::<*mut u8>(ctx_addr, 0) },
                    unsafe { checked_read_at::<*mut c_void>(ctx_addr, LAYOUT_CTX_APP_OFFSET) },
                ) {
                    if let Some(inter_ptr) =
                        unsafe { checked_read_at::<*const u8>(div_ptr as usize, 8) }
                    {
                        let elem_id_from_inter = checked_user_add(
                            inter_ptr as usize,
                            INTERACTIVITY_ELEMENT_ID_OFFSET,
                        );
                        let id_opt = elem_id_from_inter
                            .and_then(|addr| unsafe {
                                read_phoenix_element_id_borrowed(addr as *const u8)
                            })
                            .or_else(|| {
                                is_valid_user_ptr(elem_id_opt)
                                    .then(|| unsafe {
                                        read_phoenix_element_id_borrowed(elem_id_opt)
                                    })
                                    .flatten()
                            });

                        if let Some(id_str) = id_opt {
                            if sunrise_page
                                && id_str
                                    .contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID)
                            {
                                if let Some(div_buf) =
                                    unsafe { checked_mut_byte_array::<PHOENIX_DIV_SIZE>(div_ptr) }
                                {
                                    unsafe {
                                        crate::native_settings::populate_sunrise_native_page_div(
                                            div_buf, window, app_ptr,
                                        );
                                    }
                                }
                            } else if sunrise_page
                                && (id_str == "us-page"
                                    || id_str.contains("us-panel-room")
                                    || id_str.contains("user-settings-content-anchor"))
                            {
                                if let Some(div_buf) =
                                    unsafe { checked_mut_byte_array::<PHOENIX_DIV_SIZE>(div_ptr) }
                                {
                                    unsafe {
                                        crate::native_settings::neutralize_settings_frame_div(
                                            div_buf,
                                        );
                                    }
                                }
                            } else if dom_active {
                                unsafe { draw_on_div(div_ptr, id_str, window, app_ptr) };
                            }
                            in_sidebar = Some(crate::sidebar::enter(id_str));
                        } else if dom_active {
                            if let Some(elem_id_addr) = elem_id_from_inter {
                                if let Some(name) =
                                    unsafe { numbered_name(elem_id_addr as *const u8) }
                                {
                                    unsafe { draw_on_div(div_ptr, &name, window, app_ptr) };
                                }
                            }
                        }
                        if let Some(name) = in_sidebar.as_ref().and_then(|it| it.also_named) {
                            unsafe { draw_on_div(div_ptr, name, window, app_ptr) };
                        }
                    }
                }
            }

            let orig_raw = ORIG_DIV_LAYOUT_CORE.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDivLayoutCore = unsafe { std::mem::transmute(orig_raw) };
                let div_ptr = if has_sunrise_boxes && is_valid_user_ptr(ctx) {
                    unsafe { checked_read_at::<*const u8>(ctx as usize, 0) }
                        .unwrap_or(std::ptr::null())
                } else {
                    std::ptr::null()
                };
                let out = unsafe { orig(window, elem_id_opt, ctx) };
                done.set(Some(out));
                if crate::smooth_scroll::has_boxes() {
                    if let Some(inter_ptr) =
                        unsafe { checked_read_at::<*const u8>(div_ptr as usize, 8) }
                    {
                        if is_valid_user_ptr(inter_ptr) {
                            unsafe { crate::smooth_scroll::place_box(inter_ptr, window) };
                        }
                    }
                }
                return out;
            }
            0
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig_raw = ORIG_DIV_LAYOUT_CORE.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDivLayoutCore = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(window, elem_id_opt, ctx) }
            } else {
                0
            }
        })
    )
}

pub unsafe extern "C" fn sunrise_div_request_layout_detour(
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_div_request_layout_detour",
        {
            crate::seams::note_gpui_app(app);
            if are_dom_mutations_active() {
                if let Some(div_addr) =
                    checked_user_add(drawable_div as usize, DRAWABLE_DIV_INNER_OFFSET)
                {
                    if let Some(inter_ptr) = unsafe { checked_read_at::<*const u8>(div_addr, 8) } {
                        if let Some(elem_id_addr) = checked_user_add(
                            inter_ptr as usize,
                            INTERACTIVITY_ELEMENT_ID_OFFSET,
                        ) {
                            let div_ptr = div_addr as *mut u8;
                            let elem_id_ptr = elem_id_addr as *const u8;
                            unsafe {
                                if let Some(id_str) = read_phoenix_element_id_borrowed(elem_id_ptr)
                                {
                                    draw_on_div(div_ptr, id_str, window, app);
                                } else if let Some(name) = numbered_name(elem_id_ptr) {
                                    draw_on_div(div_ptr, &name, window, app);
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
        },
        fallback => {
            let orig_raw = ORIG_DIV_REQUEST_LAYOUT.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDrawableDivRequestLayout = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(drawable_div, window, app) };
            }
        },
    )
}

const MAX_SPILLED_DIV_CHILDREN: usize = 4096;

#[inline]
fn div_children_offset_valid(off: usize) -> bool {
    off.checked_add(PHOENIX_DIV_CHILDREN_INLINE_CAP * PHOENIX_ANY_ELEMENT_SIZE)
        .is_some_and(|end| end <= PHOENIX_DIV_SIZE)
}

pub fn read_div_children(
    host: &dyn PhoenixHostOps,
    div_buf: &[u8; PHOENIX_DIV_SIZE],
) -> Vec<PhoenixAnyElement> {
    let off = host.div_children_offset();
    if !div_children_offset_valid(off) {
        return Vec::new();
    }
    unsafe {
        let base = div_buf.as_ptr().add(off);
        let tag = std::ptr::read_unaligned(
            div_buf.as_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *const usize,
        );
        if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let mut out = Vec::with_capacity(tag);
            for i in 0..tag {
                out.push(std::ptr::read_unaligned(
                    base.add(i * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement,
                ));
            }
            out
        } else {
            let ptr = std::ptr::read_unaligned(base as *const *const PhoenixAnyElement);
            let len = std::ptr::read_unaligned(base.add(8) as *const usize);
            if len > tag {
                return Vec::new();
            }
            let Some(slice) = bounded_typed_slice(ptr, len, MAX_SPILLED_DIV_CHILDREN) else {
                return Vec::new();
            };
            slice.to_vec()
        }
    }
}

pub fn insert_child_into_phoenix_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    index: usize,
    child: PhoenixAnyElement,
) -> Result<(), crate::error::GpuiError> {
    let off = host.div_children_offset();
    if !div_children_offset_valid(off) {
        return Err(crate::error::GpuiError::Slot(format!(
            "invalid div_children_offset {off}"
        )));
    }
    push_child_into_phoenix_div(host, div_buf, child)?;
    unsafe {
        let base = div_buf.as_mut_ptr().add(off);
        let tag = std::ptr::read_unaligned(
            div_buf.as_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *const usize,
        );
        if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let len = tag;
            let clamped = index.min(len.saturating_sub(1));
            if clamped < len.saturating_sub(1) {
                let last = std::ptr::read_unaligned(
                    base.add((len - 1) * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement,
                );
                for i in (clamped..len - 1).rev() {
                    let elem = std::ptr::read_unaligned(
                        base.add(i * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement,
                    );
                    std::ptr::write_unaligned(
                        base.add((i + 1) * PHOENIX_ANY_ELEMENT_SIZE) as *mut PhoenixAnyElement,
                        elem,
                    );
                }
                std::ptr::write_unaligned(
                    base.add(clamped * PHOENIX_ANY_ELEMENT_SIZE) as *mut PhoenixAnyElement,
                    last,
                );
            }
        } else {
            let ptr = std::ptr::read_unaligned(base as *const *mut PhoenixAnyElement);
            let len = std::ptr::read_unaligned(base.add(8) as *const usize);
            if len > 1 && len <= tag {
                let clamped = index.min(len - 1);
                if clamped < len - 1 {
                    if let Some(slice) =
                        bounded_typed_slice_mut(ptr, len, MAX_SPILLED_DIV_CHILDREN)
                    {
                        slice[clamped..len].rotate_right(1);
                    }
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
    if !div_children_offset_valid(off) {
        return;
    }
    unsafe {
        let base = div_buf.as_mut_ptr().add(off);
        let tag_ptr =
            div_buf.as_mut_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *mut usize;
        let tag = std::ptr::read_unaligned(tag_ptr);
        if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
            for i in 0..tag {
                let elem = std::ptr::read_unaligned(
                    base.add(i * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement,
                );
                host.release_any_element(elem);
            }
            std::ptr::write_unaligned(tag_ptr, 0);
        } else {
            let ptr = std::ptr::read_unaligned(base as *const *mut PhoenixAnyElement);
            let len = std::ptr::read_unaligned(base.add(8) as *const usize);
            if len <= tag {
                if let Some(slice) = bounded_typed_slice(ptr, tag, MAX_SPILLED_DIV_CHILDREN) {
                    for &elem in &slice[..len] {
                        host.release_any_element(elem);
                    }
                    host.tracking_dealloc(
                        ptr as *mut u8,
                        tag * PHOENIX_ANY_ELEMENT_SIZE,
                        std::mem::align_of::<PhoenixAnyElement>(),
                    );
                }
            }
            std::ptr::write_unaligned(base as *mut usize, 0);
            std::ptr::write_unaligned(base.add(8) as *mut usize, 0);
            std::ptr::write_unaligned(tag_ptr, 0);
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
    StylePatch::new(style).apply_to_div(host, div_buf, patcher, tokens)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_stays_when_discord_draws_again_without_a_new_frame() {
        let engine = GuiMutationEngine::new();
        let taken = |op: GuiMutationOp| {
            engine.register_rule(GuiMutationRule {
                rule_id: "test".to_owned(),
                plugin_id: "test".to_owned(),
                selector: ElementSelector::parse("#dm-avatar-7"),
                op,
                priority: 0,
                enabled: true,
            });
            engine.on_frame_end();
            [(); 3].map(|()| engine.take_rules_for_div("dm-avatar-7", 0x1000).len())
        };
        assert_eq!(taken(GuiMutationOp::Hide), [1, 1, 1]);
        assert_eq!(taken(GuiMutationOp::PatchStyle { style: StyleProps::default() }), [1, 1, 1]);
        assert_eq!(taken(GuiMutationOp::Append { root: 1, nodes: Vec::new() }), [1, 0, 0]);
    }

    #[test]
    fn overview_distinguishes_unmatched_rules_from_matched_but_undrawn_hosts() {
        let engine = GuiMutationEngine::new();
        engine.register_rule(GuiMutationRule {
            rule_id: "seen".to_owned(),
            plugin_id: "test".to_owned(),
            selector: ElementSelector::parse("#account-row"),
            op: GuiMutationOp::Append { root: 1, nodes: Vec::new() },
            priority: 0,
            enabled: true,
        });
        engine.register_rule(GuiMutationRule {
            rule_id: "unseen".to_owned(),
            plugin_id: "test".to_owned(),
            selector: ElementSelector::parse("#missing-row"),
            op: GuiMutationOp::Append { root: 1, nodes: Vec::new() },
            priority: 0,
            enabled: true,
        });
        let mut plan = NodePlan::default();
        engine.plan_node(&[("account-row", true)], &mut plan);
        let mut plan = NodePlan::default();
        engine.plan_node(&[("account-row", true)], &mut plan);
        let summary: Vec<(String, String)> = engine
            .overview()
            .into_iter()
            .map(|(rule, counts)| (rule.rule_id.clone(), counts))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("seen".to_owned(), "matched 2, drawn 0, no room 0, failed 0".to_owned()),
                ("unseen".to_owned(), "never asked for".to_owned()),
            ]
        );
    }

    #[test]
    fn element_id_and_numbered_name_reject_invalid_pointers_and_unknown_tags() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, PHOENIX_SHARED_STRING_STATIC_TAG};

        // Valid inline element ID.
        let mut elem = [0u8; 40];
        elem[0] = PHOENIX_ELEMENT_ID_TAG_NAME;
        elem[8] = 4;
        elem[9..13].copy_from_slice(b"chat");
        assert_eq!(
            unsafe { read_phoenix_element_id_borrowed(elem.as_ptr()) },
            Some("chat")
        );

        // Unknown string tag (42) must be rejected without dereferencing.
        elem[8] = 42;
        elem[16..24].copy_from_slice(&0xDEAD_BEEFusize.to_le_bytes());
        elem[24..32].copy_from_slice(&16usize.to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_element_id_borrowed(elem.as_ptr()) },
            None
        );

        // Oversized static string length rejected.
        elem[8] = PHOENIX_SHARED_STRING_STATIC_TAG;
        elem[16..24].copy_from_slice(&(b"hello".as_ptr() as usize).to_le_bytes());
        elem[24..32].copy_from_slice(&(MAX_PHOENIX_SHARED_STRING_LEN + 1).to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_element_id_borrowed(elem.as_ptr()) },
            None
        );

        // Null, below MIN, above MAX, and overflowing pointers rejected for both readers.
        for bad_ptr in [
            std::ptr::null::<u8>(),
            0x100 as *const u8,
            (MAX_VALID_USER_PTR + 1) as *const u8,
            usize::MAX as *const u8,
        ] {
            assert_eq!(unsafe { read_phoenix_element_id_borrowed(bad_ptr) }, None);
            assert_eq!(unsafe { numbered_name(bad_ptr) }, None);
        }
    }

    #[test]
    fn a_short_name_with_a_number_is_found_by_the_start_of_both() {
        let mut elem = [0u8; 40];
        elem[0] = 5;
        elem[8..16].copy_from_slice(&1_300_000_000_000_000_007u64.to_le_bytes());
        elem[16] = 3;
        elem[17..20].copy_from_slice(b"msg");
        global_decorations().filter().add("msg-", false);
        assert_eq!(
            unsafe { numbered_name(elem.as_ptr()) }.as_deref(),
            Some("msg-1300000000000000007")
        );
    }

    #[test]
    fn div_children_helpers_reject_bad_offset_unaligned_and_oversized_spilled_ptrs() {
        use crate::splicer::{PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, SimulatedPhoenixHostOps};

        // Invalid host div_children_offset is rejected by all three helpers.
        let bad_host = SimulatedPhoenixHostOps::new(PHOENIX_DIV_SIZE);
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        assert!(read_div_children(&bad_host, &div_buf).is_empty());
        assert!(
            insert_child_into_phoenix_div(&bad_host, &mut div_buf, 0, PhoenixAnyElement::empty())
                .is_err()
        );
        clear_children_of_phoenix_div(&bad_host, &mut div_buf);

        // Unaligned spilled pointer is rejected by read_div_children and clear_children_of_phoenix_div.
        let host = SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
        let off = PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET;
        let mut raw_backing = [PhoenixAnyElement::empty(); 5];
        let unaligned_ptr = unsafe { raw_backing.as_mut_ptr().byte_add(1) as usize };
        assert_ne!(unaligned_ptr % std::mem::align_of::<PhoenixAnyElement>(), 0);

        div_buf.fill(0);
        unsafe {
            std::ptr::write_unaligned(div_buf.as_mut_ptr().add(off) as *mut usize, unaligned_ptr);
            std::ptr::write_unaligned(div_buf.as_mut_ptr().add(off + 8) as *mut usize, 2usize);
            std::ptr::write_unaligned(
                div_buf.as_mut_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *mut usize,
                4usize,
            );
        }
        assert!(read_div_children(&host, &div_buf).is_empty());
        clear_children_of_phoenix_div(&host, &mut div_buf);
        assert_eq!(host.released_count(), 0);
    }

    fn rule_for(rule_id: &str, selector: &str) -> GuiMutationRule {
        GuiMutationRule {
            rule_id: rule_id.to_owned(),
            plugin_id: "test".to_owned(),
            selector: ElementSelector::parse(selector),
            op: GuiMutationOp::Hide,
            priority: 0,
            enabled: true,
        }
    }

    #[test]
    fn non_matching_div_skips_drawing_lock_and_rebuild_in_take_rules_and_match_element_id() {
        let engine = GuiMutationEngine::new();
        engine.register_rule(rule_for("exact", "#channel-header-bar"));

        let non_matching = "unrelated-sidebar-item";
        assert!(
            !engine.filter().may_have(non_matching.as_bytes()),
            "test fixture must not collide with NameFilter slot"
        );
        assert_eq!(engine.drawing.lock().version, 0);

        assert!(engine.take_rules_for_div(non_matching, 0x1000).is_empty());
        assert_eq!(
            engine.drawing.lock().version,
            0,
            "non-matching take_rules_for_div must return before locking/rebuilding drawing"
        );

        assert!(engine.match_element_id(non_matching).is_empty());
        assert_eq!(
            engine.drawing.lock().version,
            0,
            "non-matching match_element_id must return before locking/rebuilding drawing"
        );

        // Matching name passes NameFilter and rebuilds drawing.
        assert_eq!(engine.take_rules_for_div("channel-header-bar", 0x2000).len(), 1);
        assert_eq!(engine.drawing.lock().version, 1);
        assert_eq!(engine.match_element_id("channel-header-bar").len(), 1);
    }

    #[test]
    fn name_filter_handles_all_selector_kinds_with_no_false_negatives() {
        // Long prefix (>= 4 bytes): filters out non-matching names before locking.
        let engine = GuiMutationEngine::new();
        engine.register_rule(rule_for("prefix", r#"[id^="message-item-"]"#));
        let miss = "guild-sidebar-row";
        assert!(!engine.filter().may_have(miss.as_bytes()));
        assert!(engine.take_rules_for_div(miss, 0x1000).is_empty());
        assert_eq!(engine.drawing.lock().version, 0);
        assert_eq!(engine.take_rules_for_div("message-item-42", 0x1001).len(), 1);
        assert_eq!(engine.match_element_id("message-item-99").len(), 1);

        // Short prefix (< 4 bytes), suffix, contains, and regex set all filter bits
        // and fall back safely to full matching.
        let cases = [
            ("short-prefix", r#"[id^="dm-"]"#, "dm-12345", "channel-12345"),
            ("suffix", r#"[id$="-actions"]"#, "msg-actions", "msg-body"),
            ("contains", r#"[id*="avatar"]"#, "user-avatar-1", "user-banner-1"),
            ("regex", r"regex:^voice-\d+$", "voice-42", "voice-abc"),
        ];
        for (id, selector, matching, non_matching) in cases {
            let engine = GuiMutationEngine::new();
            engine.register_rule(rule_for(id, selector));
            assert!(
                engine.filter().may_have(matching.as_bytes()),
                "{id}: matching name must pass NameFilter"
            );
            assert_eq!(
                engine.take_rules_for_div(matching, 0x2000).len(),
                1,
                "{id}: take_rules_for_div must match {matching}"
            );
            assert_eq!(
                engine.match_element_id(matching).len(),
                1,
                "{id}: match_element_id must match {matching}"
            );
            assert!(
                engine.take_rules_for_div(non_matching, 0x2001).is_empty(),
                "{id}: take_rules_for_div must not match {non_matching}"
            );
            assert!(
                engine.match_element_id(non_matching).is_empty(),
                "{id}: match_element_id must not match {non_matching}"
            );
        }
    }

    #[test]
    fn draw_additions_prefilter_short_circuits_non_matching_names() {
        use sunrise_abi::{DecorationPlace, DecoratorSpec};

        let engine = GuiMutationEngine::new();
        let decorations = crate::decorate::Decorations::default();

        assert!(!may_have_div_additions("anything", Some(&engine), &decorations));

        engine.register_rule(rule_for("exact", "#channel-header-bar"));
        assert!(may_have_div_additions("channel-header-bar", Some(&engine), &decorations));
        assert!(!may_have_div_additions("unrelated-sidebar-item", Some(&engine), &decorations));

        decorations.add(DecoratorSpec {
            plugin_id: "test".to_owned(),
            handler_id: 1,
            prefix: "message-username-".to_owned(),
            place: DecorationPlace::End,
        });
        assert!(may_have_div_additions(
            "message-username-123456789012345",
            Some(&engine),
            &decorations
        ));
        assert!(!may_have_div_additions("unrelated-sidebar-item", Some(&engine), &decorations));
        assert!(HostId::parse("snr-r1").is_some());
    }

    #[test]
    fn layout_detours_fail_closed_on_invalid_pointers_and_forward_to_trampolines() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};
        use std::sync::atomic::AtomicUsize;

        static DETOUR_TEST_LOCK: Mutex<()> = Mutex::new(());
        static LAYOUT_CORE_CALLS: AtomicUsize = AtomicUsize::new(0);
        static REQUEST_LAYOUT_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn stub_layout_core(
            _window: *mut c_void,
            _elem_id_opt: *const u8,
            _ctx: *mut u8,
        ) -> u64 {
            LAYOUT_CORE_CALLS.fetch_add(1, Ordering::SeqCst);
            0xCAFE_BABE
        }

        unsafe extern "C" fn stub_request_layout(
            _drawable_div: *mut u8,
            _window: *mut c_void,
            _app: *mut c_void,
        ) {
            REQUEST_LAYOUT_CALLS.fetch_add(1, Ordering::SeqCst);
        }

        let _guard = DETOUR_TEST_LOCK.lock();
        let prev_active = DOM_MUTATIONS_ACTIVE.swap(true, Ordering::SeqCst);
        let prev_core = ORIG_DIV_LAYOUT_CORE.swap(
            stub_layout_core as *const () as *mut c_void,
            Ordering::SeqCst,
        );
        let prev_req = ORIG_DIV_REQUEST_LAYOUT.swap(
            stub_request_layout as *const () as *mut c_void,
            Ordering::SeqCst,
        );
        LAYOUT_CORE_CALLS.store(0, Ordering::SeqCst);
        REQUEST_LAYOUT_CALLS.store(0, Ordering::SeqCst);

        let bad_ctx_ptrs: [*mut u8; 6] = [
            std::ptr::null_mut(),
            (MIN_VALID_USER_PTR - 1) as *mut u8,
            (MAX_VALID_USER_PTR + 1) as *mut u8,
            usize::MAX as *mut u8,
            (MAX_VALID_USER_PTR - 8) as *mut u8,
            (MAX_VALID_USER_PTR - 0x20) as *mut u8,
        ];

        for bad in bad_ctx_ptrs {
            let ret = unsafe {
                sunrise_div_layout_core_detour(std::ptr::null_mut(), bad as *const u8, bad)
            };
            assert_eq!(ret, 0xCAFE_BABE);
        }
        assert_eq!(LAYOUT_CORE_CALLS.load(Ordering::SeqCst), bad_ctx_ptrs.len());

        let bad_drawable_ptrs: [*mut u8; 7] = [
            std::ptr::null_mut(),
            (MIN_VALID_USER_PTR - 1) as *mut u8,
            (MAX_VALID_USER_PTR + 1) as *mut u8,
            usize::MAX as *mut u8,
            (MAX_VALID_USER_PTR - 8) as *mut u8,
            (MAX_VALID_USER_PTR - DRAWABLE_DIV_INNER_OFFSET + 1) as *mut u8,
            (MAX_VALID_USER_PTR - DRAWABLE_DIV_INNER_OFFSET) as *mut u8,
        ];

        for bad in bad_drawable_ptrs {
            unsafe {
                sunrise_div_request_layout_detour(
                    bad,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                draw_on_div(bad, "root", std::ptr::null_mut(), std::ptr::null_mut());
                draw_additions_on_div(bad, "snr-r1", std::ptr::null_mut(), std::ptr::null_mut());
            }
        }
        assert_eq!(
            REQUEST_LAYOUT_CALLS.load(Ordering::SeqCst),
            bad_drawable_ptrs.len()
        );

        // Valid misaligned ctx/div/drawable_div buffers should be read via unaligned
        // checked_read_at without UB and still forward to the original trampolines.
        let mut inter_backing = vec![0u8; INTERACTIVITY_ELEMENT_ID_OFFSET + 41];
        let inter_unaligned = unsafe { inter_backing.as_mut_ptr().add(1) };
        unsafe {
            let elem = inter_unaligned.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
            *elem = PHOENIX_ELEMENT_ID_TAG_NAME;
            *elem.add(8) = 4;
            std::ptr::copy_nonoverlapping(b"chat".as_ptr(), elem.add(9), 4);
        }

        let mut div_backing = vec![0u8; PHOENIX_DIV_SIZE + 1];
        let div_unaligned = unsafe { div_backing.as_mut_ptr().add(1) };
        unsafe {
            std::ptr::write_unaligned(
                div_unaligned.add(8) as *mut *const u8,
                inter_unaligned as *const u8,
            );
        }

        let mut ctx_backing = [0u8; 0x31];
        let ctx_unaligned = unsafe { ctx_backing.as_mut_ptr().add(1) };
        unsafe {
            std::ptr::write_unaligned(ctx_unaligned as *mut *mut u8, div_unaligned);
            std::ptr::write_unaligned(
                ctx_unaligned.add(0x20) as *mut *mut c_void,
                std::ptr::null_mut(),
            );
        }

        let ret = unsafe {
            sunrise_div_layout_core_detour(
                std::ptr::null_mut(),
                std::ptr::null(),
                ctx_unaligned,
            )
        };
        assert_eq!(ret, 0xCAFE_BABE);
        assert_eq!(
            LAYOUT_CORE_CALLS.load(Ordering::SeqCst),
            bad_ctx_ptrs.len() + 1
        );

        let mut drawable_backing = vec![0u8; DRAWABLE_DIV_INNER_OFFSET + PHOENIX_DIV_SIZE + 1];
        let drawable_unaligned = unsafe { drawable_backing.as_mut_ptr().add(1) };
        unsafe {
            let inner = drawable_unaligned.add(DRAWABLE_DIV_INNER_OFFSET);
            std::ptr::write_unaligned(
                inner.add(8) as *mut *const u8,
                inter_unaligned as *const u8,
            );
            sunrise_div_request_layout_detour(
                drawable_unaligned,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(
            REQUEST_LAYOUT_CALLS.load(Ordering::SeqCst),
            bad_drawable_ptrs.len() + 1
        );

        ORIG_DIV_LAYOUT_CORE.store(prev_core, Ordering::SeqCst);
        ORIG_DIV_REQUEST_LAYOUT.store(prev_req, Ordering::SeqCst);
        DOM_MUTATIONS_ACTIVE.store(prev_active, Ordering::SeqCst);
    }
}
