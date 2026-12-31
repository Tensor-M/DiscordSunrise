use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use sunrise_abi::{
    BridgeError, Decoration, DecorationPlace, DecoratorSpec, HandlerId, MAX_DECORATIONS_PER_BATCH,
    MAX_GLOBAL_DECORATORS, NodeId, PluginDecoratorQuotaTracker, Snowflake, UiEvent, UiNode,
    VisualStylePatch, WidgetType,
};

use crate::animations::MotionPass;
use crate::avatar_dots::{DOT_PREFIX, Person};
use crate::interaction::emit_owned_ui_event;
use crate::native_settings::invalidate_phoenix_window;
use crate::node_tree::{
    HostId, NameFilter, NodePlan, Place, StylePatch, can_style_nodes, style_host_div,
};
use crate::redraw::{
    HostView, RedrawSurface, record_surface_view, redraw_views_with_new_sizes, view_being_drawn,
};
use crate::seams::{ManaThemeTokens, StyleRefinementPatcher};
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, patch_div_style_with,
    push_child_into_phoenix_div,
};
use crate::ui_kit::{
    RetainedNode, VnodeContext, materialize_retained_node, vnode_to_retained,
};

pub(crate) const HOST_PREFIX: &str = "snr-";
const MIN_RESTING_HOSTS: usize = 8192;

const MAX_ENTRIES: usize = 1024;
const KEPT_ENTRIES: usize = 768;
const MAX_IDS_PER_REQUEST: usize = 64;
const MAX_VIEWS_PER_ENTRY: usize = 4;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_ID_DIGITS: usize = 15;
const MAX_SHARED_TREES: usize = 1024;
const MAX_PENDING_CHANGES: usize = 1024;

pub(crate) struct HostTree {
    plugin_id: Arc<str>,
    root: NodeId,
    nodes: Vec<UiNode>,
    still: Option<RetainedNode>,
    sizes: Mutex<SmallVec<[(u32, Arc<HostTree>); 2]>>,
}

impl HostTree {
    pub fn new(plugin_id: Arc<str>, root: NodeId, nodes: Vec<UiNode>) -> Self {
        let still = nodes.iter().all(is_still).then(|| still_tree(root, &nodes)).flatten();
        Self {
            plugin_id,
            root,
            nodes,
            still,
            sizes: Mutex::default(),
        }
    }

    fn at_icon_width(&self, width: f32) -> Arc<Self> {
        let mut sizes = self.sizes.lock();
        if let Some((_, tree)) = sizes.iter().find(|(known, _)| *known == width.to_bits()) {
            return tree.clone();
        }
        let mut nodes = self.nodes.clone();
        for node in &mut nodes {
            if matches!(node.widget_type, WidgetType::Icon(_)) {
                node.style.width.get_or_insert(width);
            }
        }
        let tree = Arc::new(Self::new(self.plugin_id.clone(), self.root, nodes));
        sizes.push((width.to_bits(), tree.clone()));
        tree
    }
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Look {
    pub tree: Option<Arc<HostTree>>,
    pub style: Option<Arc<StylePatch>>,
}

impl Look {
    fn is_empty(&self) -> bool {
        self.tree.is_none() && self.style.is_none()
    }
}

impl PartialEq for HostTree {
    fn eq(&self, other: &Self) -> bool {
        (&self.plugin_id, self.root, &self.nodes) == (&other.plugin_id, other.root, &other.nodes)
    }
}

fn is_still(node: &UiNode) -> bool {
    let is_picture = matches!(
        node.widget_type,
        WidgetType::Box
            | WidgetType::Row
            | WidgetType::Column
            | WidgetType::Spacer
            | WidgetType::Divider
            | WidgetType::Text(_)
            | WidgetType::Icon(_)
            | WidgetType::Image { .. }
            | WidgetType::Badge(_)
    );
    is_picture
        && node.on_click.is_none()
        && node.on_change.is_none()
        && node.bind.is_none()
        && !node.disabled
        && node.style.hover.is_none()
        && node.style.focus.is_none()
}

fn still_tree(root: NodeId, nodes: &[UiNode]) -> Option<RetainedNode> {
    let nodes: FxHashMap<NodeId, &UiNode> = nodes.iter().map(|node| (node.id, node)).collect();
    let context = VnodeContext {
        id_prefix: Some(HOST_PREFIX.to_owned()),
        ..Default::default()
    };
    let mut tree = vnode_to_retained(&nodes, root, &context, &mut 0).ok()?;
    drop_ids(&mut tree);
    Some(tree)
}

fn drop_ids(node: &mut RetainedNode) {
    if node.tooltip.is_none() {
        node.id.clear();
    }
    node.children.iter_mut().for_each(drop_ids);
}

enum Change {
    Add(DecoratorSpec),
    Drawn {
        plugin_id: String,
        handler_id: HandlerId,
        drawn: Vec<(Snowflake, Look)>,
    },
    Refresh {
        plugin_id: String,
        handler_id: HandlerId,
        ids: Option<Vec<Snowflake>>,
    },
    Remove {
        plugin_id: String,
        handler_id: HandlerId,
    },
    RemovePlugin(String),
}

struct Entry {
    host: u32,
    look: Look,
    wanted: u32,
    asked: u32,
    asked_at: Option<Instant>,
    views: SmallVec<[HostView; 1]>,
    last_seen: u64,
}

impl Entry {
    fn needs_asking(&self, now: impl FnOnce() -> Instant) -> bool {
        self.asked != self.wanted
            || self
                .asked_at
                .is_some_and(|at| now().saturating_duration_since(at) > ANSWER_TIMEOUT)
    }
}

struct Decorator {
    spec: DecoratorSpec,
    place: Place,
    entries: FxHashMap<Snowflake, Entry>,
    questions: Vec<Snowflake>,
}

#[derive(Default)]
struct State {
    decorators: Vec<Decorator>,
    hosts: FxHashMap<u32, (usize, Snowflake)>,
    next_host: u32,
    resting_hosts: VecDeque<u32>,
    frame: u64,
    outdated: Vec<HostView>,
    on_node: FxHashSet<Box<str>>,
    divs: FxHashSet<usize>,
}

#[derive(Default)]
struct TreePool(FxHashMap<String, Weak<HostTree>>);

type OwnUser = Box<dyn Fn() -> Option<Snowflake> + Send + Sync>;

#[derive(Default)]
struct PendingChanges {
    changes: Vec<Change>,
    quotas: PluginDecoratorQuotaTracker,
}

impl PendingChanges {
    fn is_same_decorator(change: &Change, plugin_id: &str, handler_id: HandlerId) -> bool {
        match change {
            Change::Add(spec) => spec.plugin_id == plugin_id && spec.handler_id == handler_id,
            Change::Drawn {
                plugin_id: p,
                handler_id: h,
                ..
            }
            | Change::Refresh {
                plugin_id: p,
                handler_id: h,
                ..
            }
            | Change::Remove {
                plugin_id: p,
                handler_id: h,
            } => p == plugin_id && *h == handler_id,
            Change::RemovePlugin(_) => false,
        }
    }

    fn is_same_plugin(change: &Change, plugin_id: &str) -> bool {
        match change {
            Change::Add(spec) => spec.plugin_id == plugin_id,
            Change::Drawn { plugin_id: p, .. }
            | Change::Refresh { plugin_id: p, .. }
            | Change::Remove { plugin_id: p, .. }
            | Change::RemovePlugin(p) => p == plugin_id,
        }
    }

    fn push_add(&mut self, decorator: DecoratorSpec) -> Result<(), BridgeError> {
        self.quotas
            .check_can_add_with_global_cap(&decorator, MAX_GLOBAL_DECORATORS)?;
        let plugin_id = decorator.plugin_id.clone();
        let handler_id = decorator.handler_id;
        let remaining = self
            .changes
            .iter()
            .filter(|c| !Self::is_same_decorator(c, &plugin_id, handler_id))
            .count();
        if remaining >= MAX_PENDING_CHANGES {
            return Err(BridgeError::QuotaExceeded(format!(
                "pending decorator change queue reached maximum of {MAX_PENDING_CHANGES} entries"
            )));
        }
        self.changes
            .retain(|c| !Self::is_same_decorator(c, &plugin_id, handler_id));
        self.quotas.record_added(&plugin_id, handler_id);
        self.changes.push(Change::Add(decorator));
        Ok(())
    }

    fn push_drawn(
        &mut self,
        plugin_id: String,
        handler_id: HandlerId,
        mut drawn: Vec<(Snowflake, Look)>,
    ) {
        for change in self.changes.iter_mut().rev() {
            match change {
                Change::RemovePlugin(p) if *p == plugin_id => break,
                Change::Add(spec)
                    if spec.plugin_id == plugin_id && spec.handler_id == handler_id =>
                {
                    break;
                }
                Change::Remove {
                    plugin_id: p,
                    handler_id: h,
                } if *p == plugin_id && *h == handler_id => break,
                Change::Drawn {
                    plugin_id: p,
                    handler_id: h,
                    drawn: existing,
                } if *p == plugin_id && *h == handler_id => {
                    for (id, look) in drawn {
                        if let Some((_, prev_look)) =
                            existing.iter_mut().find(|(prev_id, _)| *prev_id == id)
                        {
                            *prev_look = look;
                        } else if existing.len() < MAX_DECORATIONS_PER_BATCH {
                            existing.push((id, look));
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        if self.changes.len() >= MAX_PENDING_CHANGES {
            return;
        }
        drawn.truncate(MAX_DECORATIONS_PER_BATCH);
        self.changes.push(Change::Drawn {
            plugin_id,
            handler_id,
            drawn,
        });
    }

    fn push_refresh(
        &mut self,
        plugin_id: String,
        handler_id: HandlerId,
        ids: Option<Vec<Snowflake>>,
    ) {
        for change in self.changes.iter_mut().rev() {
            match change {
                Change::RemovePlugin(p) if *p == plugin_id => break,
                Change::Add(spec)
                    if spec.plugin_id == plugin_id && spec.handler_id == handler_id =>
                {
                    break;
                }
                Change::Remove {
                    plugin_id: p,
                    handler_id: h,
                } if *p == plugin_id && *h == handler_id => break,
                Change::Refresh {
                    plugin_id: p,
                    handler_id: h,
                    ids: existing,
                } if *p == plugin_id && *h == handler_id => {
                    match (existing, ids) {
                        (existing, None) => *existing = None,
                        (None, Some(_)) => {}
                        (Some(existing_ids), Some(new_ids)) => {
                            for id in new_ids {
                                if !existing_ids.contains(&id)
                                    && existing_ids.len() < MAX_DECORATIONS_PER_BATCH
                                {
                                    existing_ids.push(id);
                                }
                            }
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        if self.changes.len() >= MAX_PENDING_CHANGES {
            return;
        }
        let ids = ids.map(|mut ids| {
            ids.truncate(MAX_DECORATIONS_PER_BATCH);
            ids
        });
        self.changes.push(Change::Refresh {
            plugin_id,
            handler_id,
            ids,
        });
    }

    fn push_remove(&mut self, plugin_id: String, handler_id: HandlerId) {
        self.quotas.record_removed(&plugin_id, handler_id);
        self.changes
            .retain(|c| !Self::is_same_decorator(c, &plugin_id, handler_id));
        self.changes.push(Change::Remove {
            plugin_id,
            handler_id,
        });
    }

    fn push_remove_plugin(&mut self, plugin_id: String) {
        self.quotas.clear_active(&plugin_id);
        self.changes.retain(|c| !Self::is_same_plugin(c, &plugin_id));
        self.changes.push(Change::RemovePlugin(plugin_id));
    }
}

#[derive(Default)]
pub struct Decorations {
    is_active: AtomicBool,
    wants_dots: AtomicBool,
    own_user: Mutex<Option<OwnUser>>,
    filter: NameFilter,
    has_changes: AtomicBool,
    is_flush_posted: AtomicBool,
    pending: Mutex<PendingChanges>,
    state: Mutex<State>,
    trees: Mutex<TreePool>,
    drawn: AtomicU64,
    drawn_nanos: AtomicU64,
}

static DECORATIONS: OnceLock<Decorations> = OnceLock::new();

pub fn global_decorations() -> &'static Decorations {
    DECORATIONS.get_or_init(Decorations::default)
}

fn id_in(rest: &str) -> Option<Snowflake> {
    let mut found = None;
    for part in rest.split('-') {
        if part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        if found.is_none() || part.len() >= MIN_ID_DIGITS {
            found = Some(part.parse().ok()?);
        }
    }
    found
}

impl Decorations {
    pub fn is_active(&self) -> bool {
        self.is_active.load(Ordering::Acquire)
    }

    pub(crate) fn filter(&self) -> &NameFilter {
        &self.filter
    }

    pub fn cost(&self) -> (u64, u64) {
        let drawn = self.drawn.load(Ordering::Relaxed);
        (drawn, self.drawn_nanos.load(Ordering::Relaxed) / drawn.max(1))
    }

    pub fn set_own_user(&self, own_user: impl Fn() -> Option<Snowflake> + Send + Sync + 'static) {
        *self.own_user.lock() = Some(Box::new(own_user));
    }

    pub(crate) fn wants_dots(&self) -> bool {
        self.wants_dots.load(Ordering::Relaxed)
    }

    pub fn overview(&self) -> Vec<(String, String, usize, usize)> {
        let state = self.state.lock();
        let decorators = state.decorators.iter().map(|decorator| {
            let DecoratorSpec { plugin_id, prefix, .. } = &decorator.spec;
            let drawn = decorator.entries.values().filter(|entry| !entry.look.is_empty());
            (plugin_id.clone(), prefix.clone(), decorator.entries.len(), drawn.count())
        });
        decorators.collect()
    }

    pub fn add(&self, decorator: DecoratorSpec) -> Result<(), BridgeError> {
        let prefix = decorator.prefix.clone();
        let is_dots = prefix == DOT_PREFIX;
        {
            let mut pending = self.pending.lock();
            pending.push_add(decorator)?;
            self.filter.add(&prefix, false);
            self.is_active.store(true, Ordering::Release);
            if is_dots {
                self.wants_dots.store(true, Ordering::Release);
            }
            self.has_changes.store(true, Ordering::Release);
        }
        self.post_flush();
        invalidate_phoenix_window();
        Ok(())
    }

    pub fn set_drawn(&self, plugin_id: &str, handler_id: HandlerId, drawn: Vec<Decoration>) {
        let owner: Arc<str> = plugin_id.into();
        let drawn = drawn
            .into_iter()
            .take(MAX_DECORATIONS_PER_BATCH)
            .map(|decoration| {
                let tree = decoration.root.map(|root| {
                    self.trees.lock().share(owner.clone(), root, decoration.nodes)
                });
                let style = decoration.style.as_ref().map(|style| Arc::new(StylePatch::new(style)));
                (decoration.id, Look { tree, style })
            })
            .collect();
        {
            let mut pending = self.pending.lock();
            pending.push_drawn(plugin_id.to_owned(), handler_id, drawn);
            self.has_changes.store(true, Ordering::Release);
        }
        self.post_flush();
    }

    pub fn refresh(&self, plugin_id: &str, handler_id: HandlerId, ids: Option<Vec<Snowflake>>) {
        {
            let mut pending = self.pending.lock();
            pending.push_refresh(plugin_id.to_owned(), handler_id, ids);
            self.has_changes.store(true, Ordering::Release);
        }
        self.post_flush();
    }

    pub fn remove(&self, plugin_id: &str, handler_id: HandlerId) {
        {
            let mut pending = self.pending.lock();
            pending.push_remove(plugin_id.to_owned(), handler_id);
            self.has_changes.store(true, Ordering::Release);
        }
        self.post_flush();
    }

    pub fn remove_plugin(&self, plugin_id: &str) {
        let should_flush = {
            let mut pending = self.pending.lock();
            let had_tracked = pending.quotas.active_count(plugin_id) > 0;
            if self.is_active() || had_tracked {
                pending.push_remove_plugin(plugin_id.to_owned());
                self.has_changes.store(true, Ordering::Release);
                true
            } else {
                pending.quotas.clear_active(plugin_id);
                false
            }
        };
        if should_flush {
            self.post_flush();
        }
    }

    fn post_flush(&self) {
        if self.is_flush_posted.swap(true, Ordering::AcqRel) {
            return;
        }
        let is_posted = crate::wndproc::subclassed_hwnd().is_some_and(|hwnd| {
            crate::wndproc::post_ui_thread_task(hwnd, |_| {
                let decorations = global_decorations();
                decorations.is_flush_posted.store(false, Ordering::Release);
                decorations.flush();
            })
        });
        if !is_posted {
            self.is_flush_posted.store(false, Ordering::Release);
        }
    }

    pub fn flush(&self) {
        let (questions, outdated) = {
            let mut state = self.state.lock();
            self.apply_changes(&mut state);
            (state.take_questions(), std::mem::take(&mut state.outdated))
        };
        for (plugin_id, handler_id, ids) in questions {
            let ids: Vec<String> = ids.iter().map(Snowflake::to_string).collect();
            let event = UiEvent::Submit(serde_json::json!(ids).to_string());
            emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, event);
        }
        redraw_views_with_new_sizes(&outdated);
    }

    fn apply_changes(&self, state: &mut State) {
        if !self.has_changes.load(Ordering::Acquire) {
            return;
        }
        let Some(mut pending) = self.pending.try_lock() else {
            return;
        };
        let changes = {
            self.has_changes.store(false, Ordering::Release);
            std::mem::take(&mut pending.changes)
        };
        drop(pending);
        for change in changes {
            state.apply(change);
        }
        self.filter.clear();
        for decorator in &state.decorators {
            self.filter.add(&decorator.spec.prefix, false);
        }
        self.is_active
            .store(!state.decorators.is_empty(), Ordering::Release);
        let wants_dots = state.decorators.iter().any(Decorator::is_for_dots);
        self.wants_dots.store(wants_dots, Ordering::Release);
    }

    pub fn on_frame_end(&self) {
        if let Some(mut state) = self.state.try_lock() {
            state.frame += 1;
            state.on_node.clear();
            state.divs.clear();
        }
    }

    pub(crate) fn plan_node(
        &self,
        names: &[(&str, bool)],
        window: *mut c_void,
        plan: &mut NodePlan,
    ) {
        if !self.is_active() {
            return;
        }
        let Some(mut state) = self.state.try_lock() else {
            return;
        };
        self.apply_changes(&mut state);
        let mut is_asking = false;
        for &(name, is_element_name) in names {
            for index in 0..state.decorators.len() {
                let Some(id) = state.decorators[index].id_of(name) else {
                    continue;
                };
                let seen = state.see(index, id, window, &mut is_asking);
                if is_element_name {
                    state.on_node.insert(name.into());
                }
                let Some((host, look)) = seen else {
                    continue;
                };
                let host = (HostId::Decoration(host), state.decorators[index].place.clone());
                if look.tree.is_some() && !plan.hosts.contains(&host) {
                    plan.hosts.push(host);
                }
                plan.styles.extend(look.style);
            }
        }
        drop(state);
        if is_asking {
            self.post_flush();
        }
    }

    pub(crate) fn plan_div(
        &self,
        name: &str,
        div_addr: usize,
        window: *mut c_void,
    ) -> SmallVec<[(HostId, Look); 2]> {
        let mut found = SmallVec::new();
        if !self.is_active() || !self.filter.may_have(name.as_bytes()) {
            return found;
        }
        let Some(mut state) = self.state.try_lock() else {
            return found;
        };
        self.apply_changes(&mut state);
        let mut is_asking = false;
        for index in 0..state.decorators.len() {
            let Some(id) = state.decorators[index].id_of(name) else {
                continue;
            };
            let was_node = state.on_node.contains(name);
            if was_node && can_style_nodes() {
                break;
            }
            // Discord may draw it again without a new frame, and what is added must not be there twice.
            let has_addition = state.divs.contains(&div_addr);
            if let Some((host, mut look)) = state.see(index, id, window, &mut is_asking) {
                if was_node || has_addition {
                    look.tree = None;
                }
                found.push((HostId::Decoration(host), look));
            }
        }
        if !found.is_empty() {
            state.divs.insert(div_addr);
        }
        drop(state);
        if is_asking {
            self.post_flush();
        }
        found
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn plan_div_for_tests(
        &self,
        name: &str,
        div_addr: usize,
        window: *mut c_void,
    ) -> usize {
        self.plan_div(name, div_addr, window).len()
    }

    pub(crate) fn plan_dot(
        &self,
        person: Person,
        window: *mut c_void,
    ) -> Option<(u32, Arc<HostTree>)> {
        let id = match person {
            Person::Id(id) => id,
            Person::Own => self.own_user.lock().as_ref()?()?,
        };
        let mut state = self.state.try_lock()?;
        self.apply_changes(&mut state);
        let mut is_asking = false;
        let mut found = None;
        for index in 0..state.decorators.len() {
            if !state.decorators[index].is_for_dots() {
                continue;
            }
            let seen = state.see(index, id, window, &mut is_asking);
            let drawn = seen.and_then(|(host, look)| Some((host, look.tree?)));
            found = found.or(drawn);
        }
        drop(state);
        if is_asking {
            self.post_flush();
        }
        found
    }

    pub(crate) fn tree(&self, host: u32) -> Option<Arc<HostTree>> {
        let state = self.state.try_lock()?;
        let (index, id) = state.hosts.get(&host)?;
        state.decorators.get(*index)?.entries.get(id)?.look.tree.clone()
    }

    pub(crate) fn count_drawn(&self, started: Instant) {
        self.drawn.fetch_add(1, Ordering::Relaxed);
        let nanos = started.elapsed().as_nanos() as u64;
        self.drawn_nanos.fetch_add(nanos, Ordering::Relaxed);
    }
}

impl Decorator {
    fn id_of(&self, name: &str) -> Option<Snowflake> {
        name.strip_prefix(self.spec.prefix.as_str()).and_then(id_in)
    }

    fn is_for_dots(&self) -> bool {
        self.spec.prefix == DOT_PREFIX
    }

    fn is(&self, plugin_id: &str, handler_id: HandlerId) -> bool {
        self.spec.handler_id == handler_id && self.spec.plugin_id == plugin_id
    }
}

impl State {
    fn find(&mut self, plugin_id: &str, handler_id: HandlerId) -> Option<&mut Decorator> {
        self.decorators
            .iter_mut()
            .find(|decorator| decorator.is(plugin_id, handler_id))
    }

    fn see(
        &mut self,
        index: usize,
        id: Snowflake,
        window: *mut c_void,
        is_asking: &mut bool,
    ) -> Option<(u32, Look)> {
        let view = view_being_drawn(window);
        let decorator = &mut self.decorators[index];
        if !decorator.entries.contains_key(&id) {
            if decorator.entries.len() >= MAX_ENTRIES {
                for host in decorator.forget_oldest() {
                    self.hosts.remove(&host);
                    self.resting_hosts.push_back(host);
                }
            }
            let host = if self.resting_hosts.len() > MIN_RESTING_HOSTS {
                self.resting_hosts.pop_front()
            } else {
                None
            };
            let host = host.unwrap_or_else(|| {
                self.next_host += 1;
                self.next_host
            });
            self.hosts.insert(host, (index, id));
            decorator.entries.insert(
                id,
                Entry {
                    host,
                    look: Look::default(),
                    wanted: 1,
                    asked: 0,
                    asked_at: None,
                    views: SmallVec::new(),
                    last_seen: self.frame,
                },
            );
        }
        let entry = decorator.entries.get_mut(&id)?;
        entry.last_seen = self.frame;
        if let Some(view) = view.filter(|view| entry.views.last() != Some(view)) {
            entry.views.retain(|seen| *seen != view);
            if entry.views.len() >= MAX_VIEWS_PER_ENTRY {
                entry.views.remove(0);
            }
            entry.views.push(view);
        }
        if entry.needs_asking(Instant::now) {
            entry.asked = entry.wanted;
            entry.asked_at = Some(Instant::now());
            decorator.questions.push(id);
        }
        *is_asking |= !decorator.questions.is_empty();
        (!entry.look.is_empty()).then(|| (entry.host, entry.look.clone()))
    }

    fn apply(&mut self, change: Change) {
        match change {
            Change::Add(spec) => {
                self.remove_where(|decorator| decorator.is(&spec.plugin_id, spec.handler_id));
                let place = match &spec.place {
                    DecorationPlace::End => Place::End,
                    DecorationPlace::Name => Place::AfterName,
                    DecorationPlace::Before { names, without } => Place::BeforeChild {
                        names: names.as_slice().into(),
                        without: without.as_deref().map(Arc::from),
                    },
                };
                self.decorators.push(Decorator {
                    spec,
                    place,
                    entries: FxHashMap::default(),
                    questions: Vec::new(),
                });
            }
            Change::Drawn {
                plugin_id,
                handler_id,
                drawn,
            } => {
                let Some(decorator) = self.find(&plugin_id, handler_id) else {
                    return;
                };
                let mut outdated = Vec::new();
                for (id, look) in drawn {
                    let Some(entry) = decorator.entries.get_mut(&id) else {
                        continue;
                    };
                    entry.asked_at = None;
                    if entry.look != look {
                        entry.look = look;
                        outdated.extend_from_slice(&entry.views);
                    }
                }
                self.mark_outdated(outdated);
            }
            Change::Refresh {
                plugin_id,
                handler_id,
                ids,
            } => {
                let Some(decorator) = self.find(&plugin_id, handler_id) else {
                    return;
                };
                let mut outdated = Vec::new();
                match ids {
                    Some(ids) => {
                        for id in ids {
                            let Some(entry) = decorator.entries.get_mut(&id) else {
                                continue;
                            };
                            entry.wanted = entry.wanted.wrapping_add(1);
                            entry.asked = entry.wanted;
                            entry.asked_at = Some(Instant::now());
                            if !decorator.questions.contains(&id) {
                                decorator.questions.push(id);
                            }
                        }
                    }
                    None => {
                        for entry in decorator.entries.values_mut() {
                            entry.wanted = entry.wanted.wrapping_add(1);
                            outdated.extend_from_slice(&entry.views);
                        }
                    }
                }
                self.mark_outdated(outdated);
            }
            Change::Remove {
                plugin_id,
                handler_id,
            } => self.remove_where(|decorator| decorator.is(&plugin_id, handler_id)),
            Change::RemovePlugin(plugin_id) => {
                self.remove_where(|decorator| decorator.spec.plugin_id == plugin_id);
            }
        }
    }

    fn remove_where(&mut self, is_removed: impl Fn(&Decorator) -> bool) {
        let before = self.decorators.len();
        let mut outdated = Vec::new();
        self.decorators.retain(|decorator| {
            let is_removed = is_removed(decorator);
            if is_removed {
                let views = decorator.entries.values().flat_map(|entry| &entry.views);
                outdated.extend(views.copied());
            }
            !is_removed
        });
        if self.decorators.len() == before {
            return;
        }
        let had = std::mem::take(&mut self.hosts);
        self.hosts = self
            .decorators
            .iter()
            .enumerate()
            .flat_map(|(index, decorator)| {
                let entries = decorator.entries.iter();
                entries.map(move |(id, entry)| (entry.host, (index, *id)))
            })
            .collect();
        let freed = had.into_keys().filter(|host| !self.hosts.contains_key(host));
        self.resting_hosts.extend(freed);
        self.mark_outdated(outdated);
    }

    fn mark_outdated(&mut self, views: Vec<HostView>) {
        for view in views {
            if !self.outdated.contains(&view) {
                self.outdated.push(view);
            }
        }
    }

    fn take_questions(&mut self) -> Vec<(String, HandlerId, Vec<Snowflake>)> {
        self.decorators
            .iter_mut()
            .flat_map(|decorator| {
                let ids = std::mem::take(&mut decorator.questions);
                ids.chunks(MAX_IDS_PER_REQUEST)
                    .map(|ids| {
                        let spec = &decorator.spec;
                        (spec.plugin_id.clone(), spec.handler_id, ids.to_vec())
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

impl Decorator {
    fn forget_oldest(&mut self) -> Vec<u32> {
        let mut seen: Vec<u64> = self.entries.values().map(|entry| entry.last_seen).collect();
        let kept_from = seen.len() - KEPT_ENTRIES;
        let (_, &mut oldest_kept, _) = seen.select_nth_unstable(kept_from);
        let mut freed = Vec::new();
        self.entries.retain(|_, entry| {
            let is_kept = entry.last_seen > oldest_kept;
            if !is_kept {
                freed.push(entry.host);
            }
            is_kept
        });
        freed
    }
}

impl TreePool {
    fn share(&mut self, plugin_id: Arc<str>, root: NodeId, nodes: Vec<UiNode>) -> Arc<HostTree> {
        let Ok(content) = serde_json::to_string(&(&*plugin_id, root, &nodes)) else {
            return Arc::new(HostTree::new(plugin_id, root, nodes));
        };
        if let Some(shared) = self.0.get(&content).and_then(Weak::upgrade) {
            return shared;
        }
        if self.0.len() >= MAX_SHARED_TREES {
            self.0.retain(|_, tree| tree.strong_count() > 0);
        }
        let shared = Arc::new(HostTree::new(plugin_id, root, nodes));
        if self.0.len() < MAX_SHARED_TREES {
            self.0.insert(content, Arc::downgrade(&shared));
        }
        shared
    }
}

pub(crate) fn fill_host_div(
    host: &dyn PhoenixHostOps,
    div: &mut [u8; PHOENIX_DIV_SIZE],
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    id: HostId,
    tree: &HostTree,
    window: *mut c_void,
    app: *mut c_void,
) -> bool {
    style_host_div(host, div, patcher, tokens);
    let mut sized = None;
    if let HostId::Dot { size, .. } = id {
        let visual = VisualStylePatch::default();
        patch_div_style_with(host, div, patcher, tokens, &size.style(), &visual, None);
        sized = Some(tree.at_icon_width(size.width()));
    }
    let tree = sized.as_deref().unwrap_or(tree);
    let Some(element) = materialize_tree(host, patcher, tokens, id, tree, window, app) else {
        return false;
    };
    if push_child_into_phoenix_div(host, div, element).is_err() {
        host.release_any_element(element);
        return false;
    }
    true
}

fn materialize_tree(
    host: &dyn PhoenixHostOps,
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    id: HostId,
    tree: &HostTree,
    window: *mut c_void,
    app: *mut c_void,
) -> Option<PhoenixAnyElement> {
    if let Some(still) = &tree.still {
        return materialize_retained_node(host, patcher, tokens, still, window, app).ok();
    }
    let nodes: FxHashMap<NodeId, &UiNode> = tree.nodes.iter().map(|node| (node.id, node)).collect();
    let prefix = match id {
        HostId::Rule(number) | HostId::Ruler(number) => format!("sunrise-vnode-r{number}"),
        HostId::Decoration(number) => format!("sunrise-vnode-d{number}"),
        HostId::Dot { host, size } => format!("sunrise-vnode-s{host}-{}", size.number()),
    };
    let pass = MotionPass::begin(&prefix, window);
    record_surface_view(RedrawSurface::PluginSlots, window);
    let context = VnodeContext {
        id_prefix: Some(prefix),
        plugin_id: Some(tree.plugin_id.to_string()),
        ..Default::default()
    };
    let mut visited = 0;
    let retained = vnode_to_retained(&nodes, tree.root, &context, &mut visited).ok()?;
    let element =
        materialize_retained_node(host, patcher, tokens, &retained, window, app).ok()?;
    pass.complete();
    Some(element)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_is_the_last_long_number_of_a_name() {
        assert_eq!(id_in("55"), Some(55));
        assert_eq!(id_in("100000000000000001-2"), Some(100_000_000_000_000_001));
        assert_eq!(
            id_in("100000000000000001-200000000000000002"),
            Some(200_000_000_000_000_002)
        );
        for not_an_id in ["", "-", "55-", "content-55", "+5", "99999999999999999999999"] {
            assert_eq!(id_in(not_an_id), None, "{not_an_id}");
        }
    }

    #[test]
    fn non_matching_plan_div_skips_state_lock_and_leaves_has_changes_true() {
        let decorations = Decorations::default();
        decorations
            .add(DecoratorSpec {
                plugin_id: "test".to_owned(),
                handler_id: 1,
                prefix: "message-username-".to_owned(),
                place: DecorationPlace::End,
            })
            .unwrap();

        let non_matching = "unrelated-sidebar-item";
        assert!(
            !decorations.filter().may_have(non_matching.as_bytes()),
            "test fixture must not collide with NameFilter slot"
        );
        assert!(decorations.has_changes.load(Ordering::Acquire));

        let found = decorations.plan_div(non_matching, 0x1000, std::ptr::null_mut());
        assert!(found.is_empty());
        assert!(
            decorations.has_changes.load(Ordering::Acquire),
            "non-matching plan_div must return before locking state and calling apply_changes"
        );

        // Matching div passes NameFilter, applies pending changes, and registers the entry.
        let matching = "message-username-123456789012345";
        let _ = decorations.plan_div(matching, 0x2000, std::ptr::null_mut());
        assert!(!decorations.has_changes.load(Ordering::Acquire));

        // Once drawn, plan_div returns the decoration for matching names while still skipping misses.
        decorations.set_drawn(
            "test",
            1,
            vec![Decoration {
                id: 123_456_789_012_345,
                style: Some(sunrise_abi::StyleProps::default()),
                ..Default::default()
            }],
        );
        assert!(decorations.has_changes.load(Ordering::Acquire));
        assert!(decorations.plan_div(non_matching, 0x1001, std::ptr::null_mut()).is_empty());
        assert!(decorations.has_changes.load(Ordering::Acquire));

        let found = decorations.plan_div(matching, 0x2001, std::ptr::null_mut());
        assert_eq!(found.len(), 1);
        assert!(!decorations.has_changes.load(Ordering::Acquire));
    }

    #[test]
    fn short_prefix_decorator_falls_back_safely_in_plan_div() {
        let decorations = Decorations::default();
        decorations
            .add(DecoratorSpec {
                plugin_id: "test".to_owned(),
                handler_id: 2,
                prefix: "dm-".to_owned(),
                place: DecorationPlace::End,
            })
            .unwrap();

        assert!(decorations.filter().may_have(b"dm-123456789012345"));
        assert!(decorations.filter().may_have(b"unrelated-sidebar-item"));

        let _ = decorations.plan_div("dm-123456789012345", 0x3000, std::ptr::null_mut());
        assert!(!decorations.has_changes.load(Ordering::Acquire));

        decorations.set_drawn(
            "test",
            2,
            vec![Decoration {
                id: 123_456_789_012_345,
                style: Some(sunrise_abi::StyleProps::default()),
                ..Default::default()
            }],
        );
        assert_eq!(
            decorations
                .plan_div("dm-123456789012345", 0x3001, std::ptr::null_mut())
                .len(),
            1
        );
        assert!(
            decorations
                .plan_div("unrelated-sidebar-item", 0x3002, std::ptr::null_mut())
                .is_empty()
        );
    }

    #[test]
    fn enforces_per_plugin_global_quotas_and_coalesces_pending_changes() {
        use sunrise_abi::MAX_DECORATORS_PER_PLUGIN;

        let decorations = Decorations::default();

        // Register MAX_DECORATORS_PER_PLUGIN distinct decorators for plugin-a.
        for i in 1..=(MAX_DECORATORS_PER_PLUGIN as HandlerId) {
            decorations
                .add(DecoratorSpec {
                    plugin_id: "plugin-a".to_owned(),
                    handler_id: i,
                    prefix: format!("msg-{i}-"),
                    place: DecorationPlace::End,
                })
                .unwrap();
        }

        // Updating an existing handler_id must succeed and coalesce pending Change::Add entries.
        for _ in 0..32 {
            decorations
                .add(DecoratorSpec {
                    plugin_id: "plugin-a".to_owned(),
                    handler_id: 1,
                    prefix: "msg-1-updated-".to_owned(),
                    place: DecorationPlace::End,
                })
                .unwrap();
        }
        assert_eq!(decorations.pending.lock().changes.len(), MAX_DECORATORS_PER_PLUGIN);

        // Registering a 17th distinct handler_id for plugin-a must fail with QuotaExceeded.
        let err = decorations
            .add(DecoratorSpec {
                plugin_id: "plugin-a".to_owned(),
                handler_id: 999,
                prefix: "msg-overflow-".to_owned(),
                place: DecorationPlace::End,
            })
            .expect_err("17th decorator should fail");
        assert!(matches!(err, BridgeError::QuotaExceeded(_)));

        // Removing a decorator frees its slot.
        decorations.remove("plugin-a", 1);
        decorations
            .add(DecoratorSpec {
                plugin_id: "plugin-a".to_owned(),
                handler_id: 999,
                prefix: "msg-999-".to_owned(),
                place: DecorationPlace::End,
            })
            .unwrap();

        // Rapid set_drawn and refresh calls coalesce per (plugin_id, handler_id).
        decorations.flush();
        for n in 0..64u64 {
            decorations.set_drawn(
                "plugin-a",
                999,
                vec![Decoration {
                    id: 100_000_000_000_000_000 + n,
                    style: Some(sunrise_abi::StyleProps::default()),
                    ..Default::default()
                }],
            );
            decorations.refresh("plugin-a", 999, Some(vec![100_000_000_000_000_000 + n]));
        }
        assert_eq!(decorations.pending.lock().changes.len(), 2);

        // remove_plugin clears all active slots for plugin-a.
        decorations.remove_plugin("plugin-a");
        assert_eq!(decorations.pending.lock().quotas.active_count("plugin-a"), 0);

        // Global cap (MAX_GLOBAL_DECORATORS = 256) rejects excess across plugins.
        let plugins_needed = MAX_GLOBAL_DECORATORS / MAX_DECORATORS_PER_PLUGIN;
        for p in 0..plugins_needed {
            for h in 1..=(MAX_DECORATORS_PER_PLUGIN as HandlerId) {
                decorations
                    .add(DecoratorSpec {
                        plugin_id: format!("plug-{p}"),
                        handler_id: h,
                        prefix: format!("p{p}-h{h}-"),
                        place: DecorationPlace::End,
                    })
                    .unwrap();
            }
        }
        let global_err = decorations
            .add(DecoratorSpec {
                plugin_id: "plug-overflow".to_owned(),
                handler_id: 1,
                prefix: "overflow-".to_owned(),
                place: DecorationPlace::End,
            })
            .expect_err("257th global decorator should fail");
        assert!(matches!(global_err, BridgeError::QuotaExceeded(_)));
    }
}
