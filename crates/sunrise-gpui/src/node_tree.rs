//! Nodes of Discord's own UI layer, which sits on top of GPUI.
//!
//! Discord describes most of its interface as a tree of nodes and turns each node into an element
//! while it draws. Most names, like `account-row` or `message-row-<id>`, are only on the node and
//! are gone afterwards. Sunrise looks at a node right before that happens. What it adds is another
//! node with a name of its own, which `div_layout_core` fills once Discord made an element of it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use smallvec::SmallVec;
use sunrise_abi::{
    DisplayValue, FlexDir, JustifyValue, LocatorTable, OFF_NODE_CHILDREN, OFF_NODE_LABELS, OFF_NODE_LABELS_NAME,
    OFF_NODE_RARE, OFF_NODE_RARE_GROUP, OFF_NODE_RARE_ID, OFF_NODE_STYLE, RVA_NODE_OWN_STYLE,
    RVA_NODE_PUSH_CHILD, RVA_NODE_SET_ID, RVA_NODE_SET_NAME, RVA_NODE_V_FLEX, StyleProps,
    TaffyPatch, VisualStylePatch, WidgetType,
};

use crate::decorate::{HOST_PREFIX, global_decorations};
use crate::dom_mutations::{are_dom_mutations_active, mutation_engine};
use crate::redraw::read_at;
use crate::scope_tree::{PHOENIX_SHARED_STRING_ARC_FLAG, PHOENIX_SHARED_STRING_STATIC_FLAG};
use crate::seams::{
    MAX_STYLE_REFINEMENT_SIZE, ManaThemeTokens, STYLE_REFINEMENT_SIZE, StyleRefinementPatcher,
    global_seam_coordinator,
};
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, global_materializer, patch_div_style_with,
    style_props_to_patches,
};

const MIN_VALID_USER_PTR: usize = 0x10000;
const MAX_VALID_USER_PTR: usize = 0x7FFF_FFFE_FFFF;

/// What a node goes by is text, text with a number, or nothing.
const KEY_TEXT: u32 = 0;
const KEY_NONE: u32 = 2;
const KEY_TEXT_OFFSET: usize = 8;

/// The counts of an `Rc` and of an `Arc<str>`.
const COUNTS_SIZE: usize = 0x10;
const MAX_NAME_LEN: usize = 256;

/// Children are 32 bytes each: what they are and up to 24 bytes of content.
const CHILD_SIZE: usize = 0x20;
const CHILD_NODE: u32 = 0;
const CHILD_LEN_OFFSET: usize = 8;
const CHILD_CAPACITY_OFFSET: usize = 0x20;
const MAX_CHILDREN: usize = 1 << 16;

type Node = *mut c_void;
type FnNodeNew = unsafe extern "C" fn() -> Node;
type FnNodeSetText = unsafe extern "C" fn(node: Node, text: *const u8, len: usize) -> Node;
/// Gives a node a style that it does not share with others. Takes where the node keeps it.
type FnNodeOwnStyle = unsafe extern "C" fn(slot: *mut usize) -> *mut c_void;
type FnNodePushChild = unsafe extern "C" fn(node: *mut u8, child: *const NodeChild);

/// Turns a node into an element. `flag` and the ones after `node` are Discord's own.
pub type FnNodeRender = unsafe extern "C" fn(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    flag: u32,
    limits: *mut c_void,
    path: *mut c_void,
    scope: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement;

/// The same for a node without anything special about it.
pub type FnNodeRenderPlain = unsafe extern "C" fn(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    limits: *mut c_void,
    path: *mut c_void,
    scope: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement;

#[repr(C)]
struct NodeChild {
    kind: u64,
    node: Node,
    rest: [u64; 2],
}

const _: () = assert!(std::mem::size_of::<NodeChild>() == CHILD_SIZE);

#[derive(Debug, Clone, Copy)]
struct NodeLayout {
    labels: usize,
    rare: usize,
    children: usize,
    label: usize,
    group: usize,
    id: usize,
}

#[derive(Clone, Copy)]
struct NodeBindings {
    layout: NodeLayout,
    new: FnNodeNew,
    set_key: FnNodeSetText,
    set_name: FnNodeSetText,
    push_child: FnNodePushChild,
    style: Option<(usize, FnNodeOwnStyle)>,
}

static BINDINGS: OnceLock<NodeBindings> = OnceLock::new();
static ORIG_RENDER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_RENDER_PLAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// A node did not look like one. Nothing is drawn on nodes from then on.
static IS_BROKEN: AtomicBool = AtomicBool::new(false);
/// The node that is being turned into an element. One renderer can hand it on to the other.
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static VISITS: AtomicU64 = AtomicU64::new(0);
/// Reading the clock takes longer than most visits, so only some are timed.
const TIMED_VISITS: u64 = 64;
static TIMED_NANOS: AtomicU64 = AtomicU64::new(0);

pub fn install_nodes_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) {
    if module_base < MIN_VALID_USER_PTR {
        return;
    }
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| wrap(module_base + rva as usize))
    };
    let bindings = || {
        let layout = NodeLayout {
            labels: locators.offset(OFF_NODE_LABELS)?,
            rare: locators.offset(OFF_NODE_RARE)?,
            children: locators.offset(OFF_NODE_CHILDREN)?,
            label: locators.offset(OFF_NODE_LABELS_NAME)?,
            group: locators.offset(OFF_NODE_RARE_GROUP)?,
            id: locators.offset(OFF_NODE_RARE_ID)?,
        };
        Some(unsafe {
            NodeBindings {
                layout,
                style: locators
                    .offset(OFF_NODE_STYLE)
                    .zip(function(RVA_NODE_OWN_STYLE))
                    .map(|(slot, own)| (slot, std::mem::transmute::<usize, FnNodeOwnStyle>(own))),
                new: std::mem::transmute::<usize, FnNodeNew>(function(RVA_NODE_V_FLEX)?),
                set_key: std::mem::transmute::<usize, FnNodeSetText>(function(RVA_NODE_SET_ID)?),
                set_name: std::mem::transmute::<usize, FnNodeSetText>(function(RVA_NODE_SET_NAME)?),
                push_child: std::mem::transmute::<usize, FnNodePushChild>(function(
                    RVA_NODE_PUSH_CHILD,
                )?),
            }
        })
    };
    if let Some(bindings) = bindings() {
        let _ = BINDINGS.set(bindings);
    }
}

pub fn node_render_hook_target() -> *const c_void {
    sunrise_node_render_detour as *const c_void
}

pub fn node_render_plain_hook_target() -> *const c_void {
    sunrise_node_render_plain_detour as *const c_void
}

pub fn install_node_render_orig_ptr(orig: *mut c_void) {
    ORIG_RENDER.store(orig, Ordering::Release);
}

pub fn install_node_render_plain_orig_ptr(orig: *mut c_void) {
    ORIG_RENDER_PLAIN.store(orig, Ordering::Release);
}

/// Whether Sunrise can draw on nodes in this Discord.
pub fn can_draw_on_nodes() -> bool {
    BINDINGS.get().is_some()
        && !IS_BROKEN.load(Ordering::Relaxed)
        && !ORIG_RENDER.load(Ordering::Acquire).is_null()
}

pub fn trust_nodes_again_for_tests() {
    IS_BROKEN.store(false, Ordering::Release);
}

/// Which names somebody asked for, by how they start. Discord names thousands of nodes per frame,
/// and nearly all of them stop here. It can say yes too often, never no by mistake.
#[derive(Default)]
pub(crate) struct NameFilter([AtomicU64; 4]);

impl NameFilter {
    const START: usize = 4;

    fn slot(name: &[u8]) -> (usize, u64) {
        let mut start = [0; Self::START];
        let len = name.len().min(Self::START);
        start[..len].copy_from_slice(&name[..len]);
        let hash = u32::from_le_bytes(start).wrapping_mul(0x9E37_79B9) >> 24;
        ((hash >> 6) as usize, 1 << (hash & 63))
    }

    /// Lets this name through, or every name that starts like this.
    pub fn add(&self, start: &str, is_whole_name: bool) {
        if !is_whole_name && start.len() < Self::START {
            for word in &self.0 {
                word.store(u64::MAX, Ordering::Relaxed);
            }
            return;
        }
        let (word, bit) = Self::slot(start.as_bytes());
        self.0[word].fetch_or(bit, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        for word in &self.0 {
            word.store(0, Ordering::Relaxed);
        }
    }

    fn may_have(&self, name: &[u8]) -> bool {
        let (word, bit) = Self::slot(name);
        self.0[word].load(Ordering::Relaxed) & bit != 0
    }
}

/// How many nodes Discord drew while a plugin had something to add somewhere, and how many
/// nanoseconds that took for one of them.
pub fn node_cost() -> (u64, u64) {
    let visits = VISITS.load(Ordering::Relaxed);
    let timed = visits / TIMED_VISITS;
    (visits, TIMED_NANOS.load(Ordering::Relaxed) / timed.max(1))
}

/// Whether the look of a node can be changed. The look of an element always can.
pub(crate) fn can_style_nodes() -> bool {
    BINDINGS.get().is_some_and(|bindings| bindings.style.is_some())
}

/// A change to how an element looks.
#[derive(Debug, PartialEq)]
pub(crate) struct StylePatch {
    taffy: TaffyPatch,
    visual: VisualStylePatch,
}

impl StylePatch {
    pub fn new(style: &StyleProps) -> Self {
        let (mut taffy, visual) = style_props_to_patches(style, &WidgetType::Box);
        // Only hiding may change this.
        taffy.display = None;
        Self { taffy, visual }
    }

    pub fn apply_to_div(
        &self,
        host: &dyn PhoenixHostOps,
        div: &mut [u8; PHOENIX_DIV_SIZE],
        patcher: &StyleRefinementPatcher,
        tokens: &ManaThemeTokens,
    ) -> bool {
        patch_div_style_with(host, div, patcher, tokens, &self.taffy, &self.visual, None)
    }
}

/// Where Sunrise puts something among the children of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    End,
    /// Before the child with this number.
    At(usize),
}

/// What to do with one node.
#[derive(Default)]
pub(crate) struct NodePlan {
    pub hosts: SmallVec<[(HostId, Place); 4]>,
    pub styles: SmallVec<[Arc<StylePatch>; 2]>,
    pub is_hidden: bool,
}

/// The name of a node that Sunrise adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HostId {
    Rule(u32),
    /// Shows how wide the node is that a rule adds to.
    Ruler(u32),
    Decoration(u32),
}

pub(crate) struct HostName {
    text: [u8; 24],
    len: usize,
}

impl HostId {
    const RULE: u8 = b'r';
    const RULER: u8 = b'w';
    const DECORATION: u8 = b'd';

    pub fn name(self) -> HostName {
        let (kind, number) = match self {
            Self::Rule(number) => (Self::RULE, number),
            Self::Ruler(number) => (Self::RULER, number),
            Self::Decoration(number) => (Self::DECORATION, number),
        };
        let mut text = [0; 24];
        let prefix = HOST_PREFIX.len();
        text[..prefix].copy_from_slice(HOST_PREFIX.as_bytes());
        text[prefix] = kind;
        let mut digits = [0; 10];
        let mut at = digits.len();
        let mut rest = number;
        loop {
            at -= 1;
            digits[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        let len = prefix + 1 + digits.len() - at;
        text[prefix + 1..len].copy_from_slice(&digits[at..]);
        HostName { text, len }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let rest = name.strip_prefix(HOST_PREFIX)?;
        let number = rest.get(1..)?.parse().ok()?;
        match rest.as_bytes()[0] {
            Self::RULE => Some(Self::Rule(number)),
            Self::RULER => Some(Self::Ruler(number)),
            Self::DECORATION => Some(Self::Decoration(number)),
            _ => None,
        }
    }
}

impl HostName {
    fn bytes(&self) -> &[u8] {
        &self.text[..self.len]
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.bytes()).unwrap_or_default()
    }
}

fn is_plausible_ptr(addr: usize) -> bool {
    (MIN_VALID_USER_PTR..=MAX_VALID_USER_PTR).contains(&addr) && addr % 8 == 0
}

/// Text the way GPUI keeps it: in place if it is short, else borrowed or counted.
unsafe fn shared_text<'a>(at: usize) -> Option<&'a [u8]> {
    let tag: u8 = unsafe { read_at(at, 0) };
    let (start, len) = match tag {
        PHOENIX_SHARED_STRING_STATIC_FLAG | PHOENIX_SHARED_STRING_ARC_FLAG => {
            let start: usize = unsafe { read_at(at, 8) };
            let len: usize = unsafe { read_at(at, 16) };
            if !(MIN_VALID_USER_PTR..=MAX_VALID_USER_PTR).contains(&start) {
                return None;
            }
            let counts = if tag == PHOENIX_SHARED_STRING_ARC_FLAG {
                COUNTS_SIZE
            } else {
                0
            };
            (start + counts, len)
        }
        _ if tag < PHOENIX_SHARED_STRING_STATIC_FLAG => (at + 1, tag.into()),
        _ => return None,
    };
    (len != 0 && len <= MAX_NAME_LEN)
        .then(|| unsafe { std::slice::from_raw_parts(start as *const u8, len) })
}

/// A node that looks like one.
#[derive(Clone, Copy)]
struct NodeRef<'a> {
    at: usize,
    layout: &'a NodeLayout,
}

impl<'a> NodeRef<'a> {
    unsafe fn check(node: *const u8, layout: &'a NodeLayout) -> Option<Self> {
        let at = node as usize;
        if !is_plausible_ptr(at) {
            return None;
        }
        let this = Self { at, layout };
        let is_part = |part: usize| part == 0 || is_plausible_ptr(part);
        let is_node = unsafe {
            read_at::<u32>(at, 0) <= KEY_NONE
                && is_part(this.part(layout.labels))
                && is_part(this.part(layout.rare))
                && this.children().is_some()
        };
        is_node.then_some(this)
    }

    unsafe fn part(self, offset: usize) -> usize {
        unsafe { read_at(self.at, offset) }
    }

    unsafe fn has_no_name(self) -> bool {
        unsafe {
            read_at::<u32>(self.at, 0) != KEY_TEXT
                && self.part(self.layout.rare) == 0
                && self.part(self.layout.labels) == 0
        }
    }

    /// The names of a node that somebody may have asked for, and whether its element will have
    /// that name too.
    unsafe fn wanted_names(self) -> SmallVec<[(&'a str, bool); 4]> {
        let mut names = SmallVec::new();
        let rules = mutation_engine().filter(|engine| engine.has_rules());
        let decorations = global_decorations();
        let mut add = |at: usize, is_element_name: bool| {
            let Some(name) = (unsafe { shared_text(at) }) else {
                return;
            };
            let is_wanted = rules.is_some_and(|engine| engine.filter().may_have(name))
                || decorations.filter().may_have(name);
            if is_wanted {
                names.extend(std::str::from_utf8(name).ok().map(|name| (name, is_element_name)));
            }
        };
        unsafe {
            if read_at::<u32>(self.at, 0) == KEY_TEXT {
                add(self.at + KEY_TEXT_OFFSET, false);
            }
            let rare = self.part(self.layout.rare);
            if rare != 0 {
                add(rare + self.layout.id, true);
                add(rare + self.layout.group, false);
            }
            let labels = self.part(self.layout.labels);
            if labels != 0 {
                add(labels + self.layout.label, false);
            }
        }
        names
    }

    /// Where the children start, and how many there are.
    unsafe fn children(self) -> Option<(usize, usize)> {
        let list = self.at + self.layout.children;
        let capacity: usize = unsafe { read_at(list, CHILD_CAPACITY_OFFSET) };
        if capacity < 2 {
            return Some((list, capacity));
        }
        let start: usize = unsafe { read_at(list, 0) };
        let len: usize = unsafe { read_at(list, CHILD_LEN_OFFSET) };
        (capacity <= MAX_CHILDREN && len <= capacity && is_plausible_ptr(start))
            .then_some((start, len))
    }

    /// Discord sometimes draws a copy of a node, with everything that is in it.
    unsafe fn has_host(self, name: &[u8]) -> bool {
        let Some((start, len)) = (unsafe { self.children() }) else {
            return false;
        };
        (0..len).rev().any(|index| unsafe {
            let child = start + index * CHILD_SIZE;
            if read_at::<u32>(child, 0) != CHILD_NODE {
                return false;
            }
            let node: usize = read_at(child, 8);
            if !is_plausible_ptr(node) {
                return false;
            }
            let rare: usize = read_at(node + COUNTS_SIZE, self.layout.rare);
            is_plausible_ptr(rare)
                && shared_text(rare + self.layout.id).is_some_and(|id| id == name)
        })
    }

    unsafe fn add_host(self, bindings: &NodeBindings, id: HostId, place: Place) {
        let name = id.name();
        let name = name.bytes();
        if unsafe { self.has_host(name) } {
            return;
        }
        unsafe {
            let host = (bindings.new)();
            if !is_plausible_ptr(host as usize) {
                return;
            }
            // Only a node with a key of its own gets its ID onto the element.
            (bindings.set_key)(host, name.as_ptr(), name.len());
            (bindings.set_name)(host, name.as_ptr(), name.len());
            let child = NodeChild {
                kind: CHILD_NODE.into(),
                node: host,
                rest: [0; 2],
            };
            (bindings.push_child)(self.at as *mut u8, &child);
        }
        let Place::At(index) = place else {
            return;
        };
        if let Some((start, len)) = unsafe { self.children() } {
            let children =
                unsafe { std::slice::from_raw_parts_mut(start as *mut [u8; CHILD_SIZE], len) };
            if index < len {
                children[index..].rotate_right(1);
            }
        }
    }
}

impl NodeRef<'_> {
    /// Discord made the node for this frame, so nothing has to be undone later.
    #[inline(never)]
    unsafe fn change_style(self, bindings: &NodeBindings, styles: &[Arc<StylePatch>]) {
        let Some((slot, own_style)) = bindings.style else {
            return;
        };
        let (Some(materializer), Some(seams)) = (global_materializer(), global_seam_coordinator())
        else {
            return;
        };
        let slot = (self.at + slot) as *mut usize;
        let is_own = |style: usize| unsafe {
            is_plausible_ptr(style)
                && read_at::<[usize; 2]>(style, 0) == [1, 1]
        };
        let mut style = unsafe { slot.read() };
        if !is_own(style) {
            if style != 0 && !is_plausible_ptr(style) {
                return;
            }
            unsafe { own_style(slot) };
            style = unsafe { slot.read() };
            if !is_own(style) {
                return;
            }
        }
        if let Some(engine) = mutation_engine() {
            engine.sync_colors();
        }
        let (Some(patcher), Some(tokens)) =
            (seams.style_patcher.try_read(), seams.theme_tokens.try_read())
        else {
            return;
        };
        let size = materializer
            .host()
            .style_size()
            .clamp(STYLE_REFINEMENT_SIZE, MAX_STYLE_REFINEMENT_SIZE);
        let content = (style + COUNTS_SIZE) as *mut u8;
        let content = unsafe { std::slice::from_raw_parts_mut(content, size) };
        for patch in styles {
            let _ = patcher.patch_buffer(content, &patch.taffy, &patch.visual, &tokens, true);
        }
    }
}

struct Visit {
    before: usize,
    is_inside_parent: bool,
    is_hidden: bool,
}

/// None if there is nothing to do for this node.
#[inline]
unsafe fn enter_node(node: *mut u8, window: *mut c_void) -> Option<Visit> {
    if !are_dom_mutations_active() || IS_BROKEN.load(Ordering::Relaxed) {
        return None;
    }
    // Only the UI thread counts, so this does not have to be one step.
    let visits = VISITS.load(Ordering::Relaxed) + 1;
    VISITS.store(visits, Ordering::Relaxed);
    if visits % TIMED_VISITS != 0 {
        return unsafe { visit_node(node, window) };
    }
    let started = Instant::now();
    let visit = unsafe { visit_node(node, window) };
    TIMED_NANOS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    visit
}

#[inline]
unsafe fn visit_node(node: *mut u8, window: *mut c_void) -> Option<Visit> {
    let bindings = BINDINGS.get()?;
    let Some(this) = (unsafe { NodeRef::check(node, &bindings.layout) }) else {
        IS_BROKEN.store(true, Ordering::Release);
        tracing::warn!("Discord's interface is not built as expected, plugins cannot draw on it");
        return None;
    };
    if unsafe { this.has_no_name() } {
        return None;
    }
    unsafe { visit_named_node(this, bindings, window) }
}

/// Nodes are drawn inside each other, so what this needs must not stay on the stack.
#[inline(never)]
unsafe fn visit_named_node(
    this: NodeRef<'_>,
    bindings: &NodeBindings,
    window: *mut c_void,
) -> Option<Visit> {
    let names = unsafe { this.wanted_names() };
    if names.is_empty() || CURRENT.load(Ordering::Relaxed) == this.at {
        return None;
    }
    let mut plan = NodePlan::default();
    let mut is_inside_parent = false;
    if let Some(engine) = mutation_engine().filter(|engine| engine.has_rules()) {
        is_inside_parent = engine.plan_node(&names, &mut plan);
    }
    global_decorations().plan_node(&names, window, &mut plan);
    for &(id, place) in &plan.hosts {
        unsafe { this.add_host(bindings, id, place) };
    }
    if !plan.styles.is_empty() {
        unsafe { this.change_style(bindings, &plan.styles) };
    }
    let before = CURRENT.load(Ordering::Relaxed);
    CURRENT.store(this.at, Ordering::Relaxed);
    Some(Visit {
        before,
        is_inside_parent,
        is_hidden: plan.is_hidden,
    })
}

fn leave_node(visit: &Visit) {
    CURRENT.store(visit.before, Ordering::Relaxed);
    if visit.is_inside_parent {
        if let Some(engine) = mutation_engine() {
            engine.leave_parent();
        }
    }
}

/// An element that takes no room.
#[inline(never)]
fn hidden_element() -> Option<PhoenixAnyElement> {
    let materializer = global_materializer()?;
    let seams = global_seam_coordinator()?;
    let patcher = seams.style_patcher.try_read()?;
    let tokens = seams.theme_tokens.try_read()?;
    let host = materializer.host().as_ref();
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    let taffy = TaffyPatch {
        display: Some(DisplayValue::None),
        ..Default::default()
    };
    patch_div_style_with(
        host,
        &mut div,
        &patcher,
        &tokens,
        &taffy,
        &VisualStylePatch::default(),
        None,
    );
    let element = host.gpui_div_into_any(&mut div);
    element.is_valid().then_some(element)
}

/// The box Sunrise's node became. What a plugin draws goes in here, as wide as the place allows.
/// Discord stretches the box to the height of a row, so the content goes in the middle of it.
pub(crate) fn style_host_div(
    host: &dyn PhoenixHostOps,
    div: &mut [u8; PHOENIX_DIV_SIZE],
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
) {
    let taffy = TaffyPatch {
        display: Some(DisplayValue::Flex),
        flex_direction: Some(FlexDir::Column),
        justify_content: Some(JustifyValue::Center),
        flex_shrink: Some(0.0),
        ..Default::default()
    };
    patch_div_style_with(host, div, patcher, tokens, &taffy, &VisualStylePatch::default(), None);
}

unsafe fn render_node(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    window: *mut c_void,
    render: impl FnOnce() -> *mut PhoenixAnyElement,
) -> *mut PhoenixAnyElement {
    let Some(visit) = (unsafe { enter_node(node, window) }) else {
        return render();
    };
    // Discord lets go of the node itself, whether it was drawn or not.
    let hidden = visit.is_hidden.then(hidden_element).flatten();
    let result = match hidden {
        Some(element) => {
            unsafe { out.write(element) };
            out
        }
        None => render(),
    };
    leave_node(&visit);
    result
}

pub unsafe extern "C" fn sunrise_node_render_detour(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    flag: u32,
    limits: *mut c_void,
    path: *mut c_void,
    scope: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement {
    let orig = ORIG_RENDER.load(Ordering::Acquire);
    if orig.is_null() {
        return out;
    }
    unsafe {
        let orig: FnNodeRender = std::mem::transmute(orig);
        render_node(out, node, window, || {
            orig(out, node, flag, limits, path, scope, window, app)
        })
    }
}

pub unsafe extern "C" fn sunrise_node_render_plain_detour(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    limits: *mut c_void,
    path: *mut c_void,
    scope: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement {
    let orig = ORIG_RENDER_PLAIN.load(Ordering::Acquire);
    if orig.is_null() {
        return out;
    }
    unsafe {
        let orig: FnNodeRenderPlain = std::mem::transmute(orig);
        render_node(out, node, window, || {
            orig(out, node, limits, path, scope, window, app)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_never_stops_a_name_somebody_asked_for() {
        let filter = NameFilter::default();
        filter.add("buttons", true);
        filter.add("mb", true);
        filter.add("member-row-", false);
        for wanted in ["buttons", "mb", "member-row-5"] {
            assert!(filter.may_have(wanted.as_bytes()), "{wanted}");
        }
        assert!(!filter.may_have(b"control"));
        filter.add("us", false);
        assert!(filter.may_have(b"control"));
        filter.clear();
        assert!(!filter.may_have(b"buttons"));
    }

    #[test]
    fn hosts_are_found_by_their_name() {
        for id in [HostId::Rule(0), HostId::Decoration(7), HostId::Rule(u32::MAX)] {
            let name = id.name();
            assert_eq!(HostId::parse(name.as_str()), Some(id));
        }
        for other in ["snr-", "snr-r", "snr-x5", "snr-r5x", "member-row-5"] {
            assert_eq!(HostId::parse(other), None, "{other}");
        }
    }
}
