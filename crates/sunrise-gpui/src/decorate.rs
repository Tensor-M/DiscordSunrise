//! What plugins draw on every element of a kind, like all member rows or all messages.
//!
//! Discord draws many rows per frame, so nothing here waits for a plugin. A row gets what is known
//! about its ID. If that is nothing yet, the ID is noted, the plugin is asked in the background,
//! and the view with the row is drawn again once the answer is there. Until a newer answer comes, a
//! row keeps what it had.
//!
//! `state` belongs to Discord's UI thread. Everyone else leaves a [`Change`], which the UI thread
//! picks up when it is free.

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
    Decoration, DecorationPlace, DecoratorSpec, HandlerId, NodeId, Snowflake, UiEvent, UiNode,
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

/// Names of the nodes Sunrise adds start like this. Not with `sunrise-`, because that would make
/// them something to click on.
pub(crate) const HOST_PREFIX: &str = "snr-";
/// Discord can keep a row for a while and draw it again. What it had in it must not turn into
/// something of another row by then.
const MIN_RESTING_HOSTS: usize = 8192;

/// Per decorator. Enough for every row that was on screen for a while.
const MAX_ENTRIES: usize = 2048;
const KEPT_ENTRIES: usize = 1536;
const MAX_IDS_PER_REQUEST: usize = 64;
const MAX_VIEWS_PER_ENTRY: usize = 4;
/// A plugin that failed is asked again after this long.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// IDs from Discord have at least this many digits. Shorter numbers in a name only count things.
const MIN_ID_DIGITS: usize = 15;
const MAX_SHARED_TREES: usize = 1024;

/// What goes into one place, and who drew it.
pub(crate) struct HostTree {
    plugin_id: Arc<str>,
    root: NodeId,
    nodes: Vec<UiNode>,
    /// The tree ready to be drawn, if nothing in it reacts to the pointer. Then it looks the same
    /// in every place.
    still: Option<RetainedNode>,
    /// The same tree for places that say how large its icons are.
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

    /// This tree with icons of that width, except for those that have one of their own.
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

/// What a plugin answered for one ID.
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

/// An ID is only good for following the pointer. Discord's tooltips do that too.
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
    /// Goes up when the plugin says that something changed.
    wanted: u32,
    /// What the plugin was asked for last, and when.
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
    entries: FxHashMap<Snowflake, Entry>,
    /// IDs the plugin has to be asked for.
    questions: Vec<Snowflake>,
}

#[derive(Default)]
struct State {
    decorators: Vec<Decorator>,
    /// Which entry a node of Sunrise belongs to.
    hosts: FxHashMap<u32, (usize, Snowflake)>,
    next_host: u32,
    /// Numbers nobody has anymore, oldest first.
    resting_hosts: VecDeque<u32>,
    frame: u64,
    /// Views in which something changed.
    outdated: Vec<HostView>,
    /// Elements of this frame that were decorated when they were still nodes.
    on_node: FxHashSet<Box<str>>,
    /// Elements of this frame that were decorated as elements.
    divs: FxHashSet<usize>,
}

/// Plugins answer with the same few trees for many rows, so each is kept once.
#[derive(Default)]
struct TreePool(FxHashMap<String, Weak<HostTree>>);

type OwnUser = Box<dyn Fn() -> Option<Snowflake> + Send + Sync>;

#[derive(Default)]
pub struct Decorations {
    is_active: AtomicBool,
    /// Whether someone draws on the dots of avatars.
    wants_dots: AtomicBool,
    own_user: Mutex<Option<OwnUser>>,
    filter: NameFilter,
    has_changes: AtomicBool,
    is_flush_posted: AtomicBool,
    changes: Mutex<Vec<Change>>,
    state: Mutex<State>,
    trees: Mutex<TreePool>,
    drawn: AtomicU64,
    drawn_nanos: AtomicU64,
}

static DECORATIONS: OnceLock<Decorations> = OnceLock::new();

pub fn global_decorations() -> &'static Decorations {
    DECORATIONS.get_or_init(Decorations::default)
}

/// The ID in what follows the prefix of a name. If there are several, the last one: messages have
/// their channel in front.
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
        self.is_active.load(Ordering::Relaxed)
    }

    pub(crate) fn filter(&self) -> &NameFilter {
        &self.filter
    }

    /// How often something a plugin drew was put on an element, and how many nanoseconds that
    /// took for one of them.
    pub fn cost(&self) -> (u64, u64) {
        let drawn = self.drawn.load(Ordering::Relaxed);
        (drawn, self.drawn_nanos.load(Ordering::Relaxed) / drawn.max(1))
    }

    /// Whom an avatar shows that only says that it is the user's own.
    pub fn set_own_user(&self, own_user: impl Fn() -> Option<Snowflake> + Send + Sync + 'static) {
        *self.own_user.lock() = Some(Box::new(own_user));
    }

    pub(crate) fn wants_dots(&self) -> bool {
        self.wants_dots.load(Ordering::Relaxed)
    }

    /// For each decorator: what it is for, how many names of that kind were on screen, and on how
    /// many of them the plugin draws something. Tells apart why something is not there.
    pub fn overview(&self) -> Vec<(String, String, usize, usize)> {
        let state = self.state.lock();
        let decorators = state.decorators.iter().map(|decorator| {
            let DecoratorSpec { plugin_id, prefix, .. } = &decorator.spec;
            let drawn = decorator.entries.values().filter(|entry| !entry.look.is_empty());
            (plugin_id.clone(), prefix.clone(), decorator.entries.len(), drawn.count())
        });
        decorators.collect()
    }

    pub fn add(&self, decorator: DecoratorSpec) {
        self.filter.add(&decorator.prefix, false);
        self.is_active.store(true, Ordering::Release);
        if decorator.prefix == DOT_PREFIX {
            self.wants_dots.store(true, Ordering::Release);
        }
        self.change(Change::Add(decorator));
        invalidate_phoenix_window();
    }

    pub fn set_drawn(&self, plugin_id: &str, handler_id: HandlerId, drawn: Vec<Decoration>) {
        let owner: Arc<str> = plugin_id.into();
        let drawn = drawn
            .into_iter()
            .map(|decoration| {
                let tree = decoration.root.map(|root| {
                    self.trees.lock().share(owner.clone(), root, decoration.nodes)
                });
                let style = decoration.style.as_ref().map(|style| Arc::new(StylePatch::new(style)));
                (decoration.id, Look { tree, style })
            })
            .collect();
        self.change(Change::Drawn {
            plugin_id: plugin_id.to_owned(),
            handler_id,
            drawn,
        });
    }

    pub fn refresh(&self, plugin_id: &str, handler_id: HandlerId, ids: Option<Vec<Snowflake>>) {
        self.change(Change::Refresh {
            plugin_id: plugin_id.to_owned(),
            handler_id,
            ids,
        });
    }

    pub fn remove(&self, plugin_id: &str, handler_id: HandlerId) {
        self.change(Change::Remove {
            plugin_id: plugin_id.to_owned(),
            handler_id,
        });
    }

    pub fn remove_plugin(&self, plugin_id: &str) {
        if self.is_active() {
            self.change(Change::RemovePlugin(plugin_id.to_owned()));
        }
    }

    fn change(&self, change: Change) {
        self.changes.lock().push(change);
        self.has_changes.store(true, Ordering::Release);
        self.post_flush();
    }

    /// Has the UI thread run [`Self::flush`] once it is done with what it is doing.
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

    /// Takes in what changed, asks the plugins what is missing, and has Discord draw again where
    /// something is new. Runs on the UI thread, between frames.
    pub fn flush(&self) {
        let (questions, outdated) = {
            let mut state = self.state.lock();
            self.apply_changes(&mut state);
            (state.take_questions(), std::mem::take(&mut state.outdated))
        };
        for (plugin_id, handler_id, ids) in questions {
            // As text, because JavaScript would round the IDs.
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
        // If someone is adding a change right now, the next frame is soon enough.
        let Some(mut changes) = self.changes.try_lock() else {
            return;
        };
        let changes = {
            self.has_changes.store(false, Ordering::Release);
            std::mem::take(&mut *changes)
        };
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
                let place = match state.decorators[index].spec.place {
                    DecorationPlace::End => Place::End,
                    DecorationPlace::Name => Place::AfterName,
                };
                let host = (HostId::Decoration(host), place);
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

    /// What to draw on an element that never was a node, or whose node had another name. Empty the
    /// second time in a frame.
    pub(crate) fn plan_div(
        &self,
        name: &str,
        div_addr: usize,
        window: *mut c_void,
    ) -> SmallVec<[(HostId, Look); 2]> {
        let mut found = SmallVec::new();
        if !self.is_active() {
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
            if state.divs.contains(&div_addr) || (was_node && can_style_nodes()) {
                break;
            }
            if let Some((host, mut look)) = state.see(index, id, window, &mut is_asking) {
                if was_node {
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

    /// What to draw on the dot of this person's avatar.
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

    /// The row with this ID is being drawn. Returns what is known about it, and the number of the
    /// node to add if there is something to put in it.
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
                self.decorators.push(Decorator {
                    spec,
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
                    // The rows that are still on screen ask for themselves.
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
    /// Returns the hosts of the entries that are gone.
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

/// Fills the box that a node of Sunrise became.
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
    // The same tree can be on many rows, so its own numbers are not enough to tell them apart.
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
}
