use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use parking_lot::Mutex;
use smallvec::SmallVec;
use sunrise_abi::{
    DisplayValue, FlexDir, JustifyValue, LocatorTable, OFF_NODE_CHILDREN, OFF_NODE_LABELS, OFF_NODE_LABELS_NAME,
    GLOBAL_NAME_LINE, GLOBAL_NAME_LINE_OTHER, OFF_NODE_RARE_LAYOUT,
    OFF_NODE_RARE, OFF_NODE_RARE_GROUP, OFF_NODE_RARE_ID, OFF_NODE_ROLE, OFF_NODE_ROLE_OF_NAMES,
    OFF_NODE_STYLE, OFF_PROFILE_USER, RVA_NODE_OWN, RVA_NODE_OWN_STYLE,
    RVA_NODE_PUSH_CHILD, RVA_NODE_SET_ID, RVA_NODE_SET_NAME, RVA_NODE_V_FLEX, StyleProps,
    TaffyPatch, VisualStylePatch, WidgetType,
};

use crate::avatar_dots::DotSize;
use crate::decorate::{HOST_PREFIX, global_decorations};
use crate::dom_mutations::{are_dom_mutations_active, mutation_engine};
use crate::redraw::read_at;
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

const KEY_TEXT: u32 = 0;
const KEY_NONE: u32 = 2;
const KEY_TEXT_OFFSET: usize = 8;

const COUNTS_SIZE: usize = 0x10;
const MAX_NAME_LEN: usize = 256;

const CHILD_SIZE: usize = 0x20;
const CHILD_NODE: u32 = 0;
const CHILD_LEN_OFFSET: usize = 8;
const CHILD_CAPACITY_OFFSET: usize = 0x20;
const MAX_CHILDREN: usize = 1 << 16;

type Node = *mut c_void;
type FnNodeNew = unsafe extern "C" fn() -> Node;
type FnNodeSetText = unsafe extern "C" fn(node: Node, text: *const u8, len: usize) -> Node;
type FnNodeOwnStyle = unsafe extern "C" fn(slot: *mut usize) -> *mut c_void;
type FnNodeOwn = unsafe extern "C" fn(slot: *mut usize) -> *mut u8;
pub type FnProfileName = unsafe extern "C" fn(
    profile: *const u8,
    app: *mut c_void,
    tag: *mut c_void,
    badges: *mut c_void,
) -> Node;
type FnNodePushChild = unsafe extern "C" fn(node: *mut u8, child: *const NodeChild);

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
    names: Option<NameBindings>,
}

#[derive(Clone, Copy)]
struct NameBindings {
    own: FnNodeOwn,
    role_offset: usize,
    role: u8,
    text_lines: Option<(usize, [usize; 2])>,
}

static BINDINGS: OnceLock<NodeBindings> = OnceLock::new();
static ORIG_RENDER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_RENDER_PLAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PROFILE_NAME: [AtomicPtr<c_void>; 2] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 2];
static PROFILE_USER_OFFSET: AtomicUsize = AtomicUsize::new(0);
static HAS_PROFILE_NAMES: AtomicBool = AtomicBool::new(false);
static PROFILE_NAMES: Mutex<[(usize, u64); 4]> = Mutex::new([(0, 0); 4]);
static IS_BROKEN: AtomicBool = AtomicBool::new(false);
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static VISITS: AtomicU64 = AtomicU64::new(0);
const TIMED_VISITS: u64 = 64;
static TIMED_NANOS: AtomicU64 = AtomicU64::new(0);

pub fn install_nodes_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) {
    if module_base < MIN_VALID_USER_PTR {
        return;
    }
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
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
                names: locators
                    .offset(OFF_NODE_ROLE)
                    .zip(locators.offset(OFF_NODE_ROLE_OF_NAMES))
                    .zip(function(RVA_NODE_OWN))
                    .map(|((role_offset, role), own)| NameBindings {
                        own: std::mem::transmute::<usize, FnNodeOwn>(own),
                        role_offset,
                        role: role as u8,
                        text_lines: locators
                            .offset(OFF_NODE_RARE_LAYOUT)
                            .zip(locators.global(GLOBAL_NAME_LINE))
                            .zip(locators.global(GLOBAL_NAME_LINE_OTHER))
                            .map(|((offset, one), other)| {
                                (offset, [one, other].map(|rva| module_base + rva as usize))
                            }),
                    }),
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
    if let Some(offset) = locators.offset(OFF_PROFILE_USER) {
        PROFILE_USER_OFFSET.store(offset, Ordering::Release);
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

pub fn profile_name_hook_targets() -> [*const c_void; 2] {
    [
        sunrise_profile_name_detour::<0> as *const c_void,
        sunrise_profile_name_detour::<1> as *const c_void,
    ]
}

pub fn install_profile_name_orig_ptr(which: usize, orig: *mut c_void) {
    ORIG_PROFILE_NAME[which].store(orig, Ordering::Release);
}

pub(crate) unsafe fn user_of_profile(profile: *const u8) -> u64 {
    let offset = PROFILE_USER_OFFSET.load(Ordering::Acquire);
    if offset != 0 && is_plausible_ptr(profile as usize) {
        unsafe { read_at(profile as usize, offset) }
    } else {
        0
    }
}

pub unsafe extern "C" fn sunrise_profile_name_detour<const WHICH: usize>(
    profile: *const u8,
    app: *mut c_void,
    tag: *mut c_void,
    badges: *mut c_void,
) -> *mut c_void {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_profile_name_detour",
        {
        let orig = ORIG_PROFILE_NAME[WHICH].load(Ordering::Acquire);
        if orig.is_null() {
            return std::ptr::null_mut();
        }
        let user = unsafe { user_of_profile(profile) };
        let orig: FnProfileName = unsafe { std::mem::transmute(orig) };
        let node = unsafe { orig(profile, app, tag, badges) };
        done.set(Some(node));
        if user != 0 && !node.is_null() {
            let mut known = PROFILE_NAMES.lock();
            known.rotate_right(1);
            known[0] = (node as usize + COUNTS_SIZE, user);
            HAS_PROFILE_NAMES.store(true, Ordering::Relaxed);
        }
        node
    },
        fallback => done.get().unwrap_or(std::ptr::null_mut())
    )
}

fn is_profile_name(node: usize) -> bool {
    HAS_PROFILE_NAMES.load(Ordering::Relaxed)
        && PROFILE_NAMES.lock().iter().any(|(at, _)| *at == node)
}

#[inline(never)]
fn profile_name(node: usize) -> Option<String> {
    let mut known = PROFILE_NAMES.lock();
    let (at, user) = known.iter_mut().find(|(at, _)| *at == node)?;
    *at = 0;
    let name = format!("{PROFILE_PREFIX}{user}");
    HAS_PROFILE_NAMES.store(known.iter().any(|(at, _)| *at != 0), Ordering::Relaxed);
    Some(name)
}

pub(crate) fn on_frame_end() {
    if HAS_PROFILE_NAMES.swap(false, Ordering::Relaxed) {
        *PROFILE_NAMES.lock() = [(0, 0); 4];
    }
}

pub fn can_draw_on_nodes() -> bool {
    BINDINGS.get().is_some()
        && !IS_BROKEN.load(Ordering::Relaxed)
        && !ORIG_RENDER.load(Ordering::Acquire).is_null()
}

pub fn trust_nodes_again_for_tests() {
    IS_BROKEN.store(false, Ordering::Release);
}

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

    pub fn may_have(&self, name: &[u8]) -> bool {
        let (word, bit) = Self::slot(name);
        self.0[word].load(Ordering::Relaxed) & bit != 0
    }
}

pub fn node_cost() -> (u64, u64) {
    let visits = VISITS.load(Ordering::Relaxed);
    let timed = visits / TIMED_VISITS;
    (visits, TIMED_NANOS.load(Ordering::Relaxed) / timed.max(1))
}

pub(crate) fn can_style_nodes() -> bool {
    BINDINGS.get().is_some_and(|bindings| bindings.style.is_some())
}

#[derive(Debug, PartialEq)]
pub(crate) struct StylePatch {
    taffy: TaffyPatch,
    visual: VisualStylePatch,
}

impl StylePatch {
    pub fn new(style: &StyleProps) -> Self {
        let (mut taffy, visual) = style_props_to_patches(style, &WidgetType::Box);
        taffy.display = None;
        Self { taffy, visual }
    }

    pub fn of(taffy: &TaffyPatch, visual: &VisualStylePatch) -> Self {
        Self { taffy: taffy.clone(), visual: visual.clone() }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    End,
    At(usize),
    AfterName,
    Before(Arc<str>),
    BeforeChild {
        names: Arc<[String]>,
        without: Option<Arc<str>>,
    },
}

#[derive(Default)]
pub(crate) struct NodePlan {
    pub hosts: SmallVec<[(HostId, Place); 4]>,
    pub styles: SmallVec<[Arc<StylePatch>; 2]>,
    pub is_hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HostId {
    Rule(u32),
    Ruler(u32),
    Decoration(u32),
    Dot { host: u32, size: DotSize },
}

pub(crate) struct HostName {
    text: [u8; 24],
    len: usize,
}

impl HostId {
    const RULE: u8 = b'r';
    const RULER: u8 = b'w';
    const DECORATION: u8 = b'd';
    const DOT: u8 = b's';
    const DOT_SIZES: u32 = 16;

    pub fn name(self) -> HostName {
        let (kind, number) = match self {
            Self::Rule(number) => (Self::RULE, number),
            Self::Ruler(number) => (Self::RULER, number),
            Self::Decoration(number) => (Self::DECORATION, number),
            Self::Dot { host, size } => {
                let host = host.wrapping_mul(Self::DOT_SIZES);
                (Self::DOT, host.wrapping_add(size.number().into()))
            }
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
            Self::DOT => Some(Self::Dot {
                host: number / Self::DOT_SIZES,
                size: DotSize::new((number % Self::DOT_SIZES) as u8)?,
            }),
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

pub(crate) unsafe fn shared_text<'a>(at: usize) -> Option<&'a [u8]> {
    unsafe { crate::ffi_guard::read_phoenix_shared_string_bytes(at as *const u8, MAX_NAME_LEN) }
}

#[derive(Clone, Copy)]
struct NodeRef<'a> {
    at: usize,
    layout: &'a NodeLayout,
}

impl<'a> NodeRef<'a> {
    unsafe fn check(node: *const u8, layout: &'a NodeLayout) -> Option<Self> {
        unsafe { Self::check_with_children(node, layout) }.map(|(this, _)| this)
    }

    unsafe fn check_with_children(
        node: *const u8,
        layout: &'a NodeLayout,
    ) -> Option<(Self, (usize, usize))> {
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
        };
        if !is_node {
            return None;
        }
        let children = unsafe { this.children() }?;
        Some((this, children))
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

    unsafe fn names(self) -> impl Iterator<Item = (&'a [u8], bool)> {
        let mut places = [None; 4];
        unsafe {
            if read_at::<u32>(self.at, 0) == KEY_TEXT {
                places[0] = Some((self.at + KEY_TEXT_OFFSET, false));
            }
            let rare = self.part(self.layout.rare);
            if rare != 0 {
                places[1] = Some((rare + self.layout.id, true));
                places[2] = Some((rare + self.layout.group, false));
            }
            let labels = self.part(self.layout.labels);
            if labels != 0 {
                places[3] = Some((labels + self.layout.label, false));
            }
        }
        places.into_iter().flatten().filter_map(|(at, is_element_name)| {
            unsafe { shared_text(at) }.map(|name| (name, is_element_name))
        })
    }

    unsafe fn wanted_names(self) -> SmallVec<[(&'a str, bool); 4]> {
        let rules = mutation_engine().filter(|engine| engine.has_rules());
        let decorations = global_decorations();
        unsafe { self.names() }
            .filter(|(name, _)| {
                rules.is_some_and(|engine| engine.filter().may_have(name))
                    || decorations.filter().may_have(name)
            })
            .filter_map(|(name, is_element_name)| {
                std::str::from_utf8(name).ok().map(|name| (name, is_element_name))
            })
            .collect()
    }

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

    unsafe fn add_host(self, bindings: &NodeBindings, id: HostId, place: &Place) {
        if let Place::BeforeChild { names, without } = place {
            let find = |name: &str| unsafe { self.child_with(name.as_bytes()) };
            if without.as_deref().and_then(find).is_none() {
                let index = names.iter().find_map(|name| find(name));
                unsafe { self.add_host(bindings, id, &index.map_or(Place::End, Place::At)) };
            }
            return;
        }
        let found = match place {
            Place::End | Place::At(_) | Place::BeforeChild { .. } => None,
            Place::AfterName => Some(unsafe { self.after_name(bindings) }),
            Place::Before(name) => Some(unsafe { self.before(bindings, name.as_bytes()) }),
        };
        if let Some(found) = found {
            return match found {
                Some((parent, index)) => unsafe {
                    parent.add_host(bindings, id, &Place::At(index));
                },
                None if *place != Place::AfterName || unsafe { self.is_row(bindings) } => unsafe {
                    self.add_host(bindings, id, &Place::End);
                },
                None => {}
            };
        }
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
            (bindings.set_key)(host, name.as_ptr(), name.len());
            (bindings.set_name)(host, name.as_ptr(), name.len());
            let slot = Self { at: host as usize + COUNTS_SIZE, layout: self.layout };
            slot.change_style(bindings, see_through());
            let child = NodeChild {
                kind: CHILD_NODE.into(),
                node: host,
                rest: [0; 2],
            };
            (bindings.push_child)(self.at as *mut u8, &child);
        }
        let &Place::At(index) = place else {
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

pub(crate) unsafe fn add_to_node(node: *mut c_void, id: HostId) {
    let Some(bindings) = BINDINGS.get() else {
        return;
    };
    let node = (node as usize).wrapping_add(COUNTS_SIZE) as *const u8;
    if let Some(node) = unsafe { NodeRef::check(node, &bindings.layout) } {
        unsafe { node.add_host(bindings, id, &Place::End) };
    }
}

const MAX_NAME_DEPTH: usize = 12;
const MAX_SEARCHED_NODES: usize = 256;
const AUTHOR_LABEL: &[u8] = b"message-author-";
const PROFILE_NAME_KEY: &[u8] = b"profile-name";
const AFTER_NAME_IN_TEXT: usize = 2;
pub(crate) const PROFILE_PREFIX: &str = "profile-card-";

type NamePath = SmallVec<[usize; MAX_NAME_DEPTH]>;

impl<'a> NodeRef<'a> {
    unsafe fn child_slot(self, index: usize) -> Option<usize> {
        let (start, len) = unsafe { self.children() }?;
        let child = start + index * CHILD_SIZE;
        (index < len && unsafe { read_at::<u32>(child, 0) } == CHILD_NODE).then_some(child + 8)
    }

    unsafe fn child(self, index: usize) -> Option<Self> {
        let node: usize = unsafe { read_at(self.child_slot(index)?, 0) };
        unsafe { Self::check((node + COUNTS_SIZE) as *const u8, self.layout) }
    }

    unsafe fn is_name(self, names: &NameBindings) -> bool {
        unsafe {
            if read_at::<u8>(self.at, names.role_offset) == names.role {
                return true;
            }
            let has_key = |key: &[u8]| {
                read_at::<u32>(self.at, 0) == KEY_TEXT
                    && shared_text(self.at + KEY_TEXT_OFFSET) == Some(key)
            };
            let labels = self.part(self.layout.labels);
            has_key(PROFILE_NAME_KEY)
                || (labels != 0
                    && shared_text(labels + self.layout.label)
                        .is_some_and(|label| label.starts_with(AUTHOR_LABEL)))
        }
    }

    unsafe fn is_text_line(self, names: &NameBindings) -> bool {
        let Some((offset, layouts)) = names.text_lines else {
            return false;
        };
        unsafe {
            let rare = self.part(self.layout.rare);
            if rare == 0 {
                return false;
            }
            let [state, layout]: [usize; 2] = read_at(rare, offset - size_of::<usize>());
            state != 0
                && layouts.contains(&layout)
                && self.children().is_some_and(|(_, len)| len >= AFTER_NAME_IN_TEXT)
        }
    }

    unsafe fn find_name(self, names: &NameBindings, path: &mut NamePath, left: &mut usize) -> bool {
        let count = unsafe { self.children() }.map_or(0, |(_, len)| len);
        for index in 0..count {
            let Some(child) = (unsafe { self.child(index) }) else {
                continue;
            };
            let Some(rest) = left.checked_sub(1) else {
                return false;
            };
            *left = rest;
            path.push(index);
            let is_found = unsafe {
                child.is_text_line(names)
                    || child.is_name(names)
                    || (path.len() < MAX_NAME_DEPTH && child.find_name(names, path, left))
            };
            if is_found {
                return true;
            }
            path.pop();
        }
        false
    }

    unsafe fn is_row(self, bindings: &NodeBindings) -> bool {
        const FLEX: u8 = 1;
        const COLUMN: u8 = 1;
        let Some((style_slot, _)) = bindings.style else {
            return false;
        };
        let style: usize = unsafe { read_at(self.at, style_slot) };
        let Some(seams) = global_seam_coordinator().filter(|_| is_plausible_ptr(style)) else {
            return false;
        };
        let Some(patcher) = seams.style_patcher.try_read() else {
            return false;
        };
        let field = |name: &str| -> Option<u8> {
            let offset = patcher.map().field(name)?;
            Some(unsafe { read_at(style + COUNTS_SIZE, offset) })
        };
        field("display") == Some(FLEX) && field("flex_direction") != Some(COLUMN)
    }

    unsafe fn find_child(self, name: &[u8], path: &mut NamePath, left: &mut usize) -> bool {
        let count = unsafe { self.children() }.map_or(0, |(_, len)| len);
        for index in 0..count {
            let Some(child) = (unsafe { self.child(index) }) else {
                continue;
            };
            let Some(rest) = left.checked_sub(1) else {
                return false;
            };
            *left = rest;
            path.push(index);
            let is_found = unsafe {
                child.names().any(|(own, _)| own == name)
                    || (path.len() < MAX_NAME_DEPTH && child.find_child(name, path, left))
            };
            if is_found {
                return true;
            }
            path.pop();
        }
        false
    }

    unsafe fn child_with(self, name: &[u8]) -> Option<usize> {
        let mut path = NamePath::new();
        let mut left = MAX_SEARCHED_NODES;
        let is_found = unsafe { self.find_child(name, &mut path, &mut left) };
        is_found.then(|| path[0])
    }

    unsafe fn own_parent(self, names: &NameBindings, path: &[usize]) -> Option<Self> {
        let mut parent = self;
        for &index in path {
            let own = unsafe { (names.own)(parent.child_slot(index)? as *mut usize) };
            parent = unsafe { Self::check(own, self.layout) }?;
        }
        Some(parent)
    }

    #[inline(never)]
    unsafe fn before(self, bindings: &NodeBindings, name: &[u8]) -> Option<(Self, usize)> {
        let names = bindings.names.as_ref()?;
        let mut path = NamePath::new();
        let mut left = MAX_SEARCHED_NODES;
        if !unsafe { self.find_child(name, &mut path, &mut left) } {
            return None;
        }
        let index = path.pop()?;
        Some((unsafe { self.own_parent(names, &path) }?, index))
    }

    #[inline(never)]
    unsafe fn after_name(self, bindings: &NodeBindings) -> Option<(Self, usize)> {
        let names = bindings.names.as_ref()?;
        if unsafe { self.is_text_line(names) } {
            return Some((self, AFTER_NAME_IN_TEXT));
        }
        let mut path = NamePath::new();
        let mut left = MAX_SEARCHED_NODES;
        if !unsafe { self.find_name(names, &mut path, &mut left) } {
            return None;
        }
        let mut around = self;
        let mut line = None;
        for (depth, &index) in path.iter().enumerate() {
            if unsafe { around.is_row(bindings) } {
                line = Some((depth, index + 1));
            }
            around = unsafe { around.child(index) }?;
        }
        if unsafe { around.is_text_line(names) } {
            line = Some((path.len(), AFTER_NAME_IN_TEXT));
        }
        let (depth, place) = line?;
        Some((unsafe { self.own_parent(names, &path[..depth]) }?, place))
    }
}

impl NodeRef<'_> {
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
        let Some(content) = (unsafe { style_content_slice_mut(style, size) }) else {
            return;
        };
        for patch in styles {
            let _ = patcher.patch_buffer(content, &patch.taffy, &patch.visual, &tokens, true);
        }
    }
}

unsafe fn style_content_slice_mut<'a>(style: usize, size: usize) -> Option<&'a mut [u8]> {
    let content = crate::ffi_guard::checked_user_add(style, COUNTS_SIZE)?;
    unsafe {
        crate::ffi_guard::bounded_typed_slice_mut::<u8>(
            content as *mut u8,
            size,
            MAX_STYLE_REFINEMENT_SIZE,
        )
    }
}

struct Visit {
    before: Option<usize>,
    is_inside_parent: bool,
    is_hidden: bool,
}

impl Drop for Visit {
    fn drop(&mut self) {
        if let Some(before) = self.before {
            CURRENT.store(before, Ordering::Relaxed);
        }
        if self.is_inside_parent {
            if let Some(engine) = mutation_engine() {
                engine.leave_parent();
            }
        }
    }
}

#[inline]
unsafe fn enter_node(node: *mut u8, window: *mut c_void) -> Option<Visit> {
    if !are_dom_mutations_active() || IS_BROKEN.load(Ordering::Relaxed) {
        return None;
    }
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
    let Some((this, (start, len))) =
        (unsafe { NodeRef::check_with_children(node, &bindings.layout) })
    else {
        IS_BROKEN.store(true, Ordering::Release);
        tracing::warn!("Discord's interface is not built as expected, plugins cannot draw on it");
        return None;
    };
    if crate::sidebar::is_profile_wider() && (2..=crate::sidebar::MAX_PARTS).contains(&len) {
        unsafe {
            let children = std::slice::from_raw_parts_mut(start as *mut [u64; CHILD_SIZE / 8], len);
            crate::sidebar::bring_profile_forward(children, |child| {
                let node = (child[0] as u32 == CHILD_NODE).then_some(child[1] as usize)?;
                let (_, (start, len)) = NodeRef::check_with_children(
                    node.wrapping_add(COUNTS_SIZE) as *const u8,
                    this.layout,
                )?;
                (len <= crate::sidebar::MAX_PARTS)
                    .then(|| std::slice::from_raw_parts(start as *const [u64; CHILD_SIZE / 8], len))
            });
        }
    }
    if unsafe { this.has_no_name() } && !is_profile_name(this.at) {
        return None;
    }
    unsafe { visit_named_node(this, bindings, window) }
}

#[inline(never)]
unsafe fn visit_named_node(
    this: NodeRef<'_>,
    bindings: &NodeBindings,
    window: *mut c_void,
) -> Option<Visit> {
    let profile = is_profile_name(this.at).then(|| profile_name(this.at)).flatten();
    let mut names = unsafe { this.wanted_names() };
    names.extend(profile.as_deref().map(|name| (name, false)));
    if names.is_empty() || CURRENT.load(Ordering::Relaxed) == this.at {
        return None;
    }
    let mut plan = NodePlan::default();
    let is_inside_parent = mutation_engine()
        .filter(|engine| engine.has_rules())
        .is_some_and(|engine| engine.plan_node(&names, &mut plan));
    let mut visit = Visit {
        before: None,
        is_inside_parent,
        is_hidden: false,
    };
    global_decorations().plan_node(&names, window, &mut plan);
    for (id, place) in &plan.hosts {
        unsafe { this.add_host(bindings, *id, place) };
    }
    if !plan.styles.is_empty() {
        unsafe { this.change_style(bindings, &plan.styles) };
    }
    let before = CURRENT.load(Ordering::Relaxed);
    CURRENT.store(this.at, Ordering::Relaxed);
    visit.before = Some(before);
    visit.is_hidden = plan.is_hidden;
    Some(visit)
}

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

fn see_through() -> &'static [Arc<StylePatch>] {
    static STYLE: OnceLock<[Arc<StylePatch>; 1]> = OnceLock::new();
    STYLE.get_or_init(|| {
        let style = StyleProps { opacity: Some(0.0), ..Default::default() };
        [Arc::new(StylePatch::new(&style))]
    })
}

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
    let visual = VisualStylePatch { opacity: Some(1.0), ..Default::default() };
    patch_div_style_with(host, div, patcher, tokens, &taffy, &visual, None);
}

#[inline]
unsafe fn render_with_visit(
    out: *mut PhoenixAnyElement,
    visit: Visit,
    make_hidden: impl FnOnce() -> Option<PhoenixAnyElement>,
    render: impl FnOnce() -> *mut PhoenixAnyElement,
) -> *mut PhoenixAnyElement {
    let hidden = if visit.is_hidden
        && crate::ffi_guard::checked_aligned_user_ptr::<PhoenixAnyElement>(out as usize).is_some()
    {
        make_hidden()
    } else {
        None
    };
    match hidden {
        Some(element) => {
            unsafe { out.write(element) };
            out
        }
        None => render(),
    }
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
    unsafe { render_with_visit(out, visit, hidden_element, render) }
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
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_node_render_detour",
        {
            let orig = ORIG_RENDER.load(Ordering::Acquire);
            if orig.is_null() {
                return out;
            }
            unsafe {
                let orig: FnNodeRender = std::mem::transmute(orig);
                crate::seams::note_gpui_app(app);
                render_node(out, node, window, || {
                    let result = orig(out, node, flag, limits, path, scope, window, app);
                    done.set(Some(result));
                    result
                })
            }
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig = ORIG_RENDER.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnNodeRender = unsafe { std::mem::transmute(orig) };
                unsafe { orig(out, node, flag, limits, path, scope, window, app) }
            } else {
                out
            }
        })
    )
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
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_node_render_plain_detour",
        {
            let orig = ORIG_RENDER_PLAIN.load(Ordering::Acquire);
            if orig.is_null() {
                return out;
            }
            unsafe {
                let orig: FnNodeRenderPlain = std::mem::transmute(orig);
                render_node(out, node, window, || {
                    let result = orig(out, node, limits, path, scope, window, app);
                    done.set(Some(result));
                    result
                })
            }
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig = ORIG_RENDER_PLAIN.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnNodeRenderPlain = unsafe { std::mem::transmute(orig) };
                unsafe { orig(out, node, limits, path, scope, window, app) }
            } else {
                out
            }
        })
    )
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

    #[test]
    fn visit_drop_restores_current_and_parent_scope_after_panic() {
        use crate::dom_mutations::{
            ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule,
            register_global_mutation_engine,
        };

        register_global_mutation_engine(Arc::new(GuiMutationEngine::new()));
        let engine = mutation_engine().expect("global mutation engine registered");
        let plugin_id = "node_tree_visit_drop_test";
        engine.register_rule(GuiMutationRule {
            rule_id: "hide-child-inside-parent".to_owned(),
            plugin_id: plugin_id.to_owned(),
            selector: ElementSelector::parse("#visit-drop-parent #visit-drop-child"),
            op: GuiMutationOp::Hide,
            priority: 0,
            enabled: true,
        }).unwrap();

        let saved_current = CURRENT.load(Ordering::Relaxed);

        // Case 1: Panic inside render_with_visit after CURRENT was updated and parent pushed.
        let mut plan = NodePlan::default();
        assert!(engine.plan_node(&[("visit-drop-parent", true)], &mut plan));
        let mut inside_plan = NodePlan::default();
        engine.plan_node(&[("visit-drop-child", true)], &mut inside_plan);
        assert!(inside_plan.is_hidden);

        let before_addr = 0x1111_0000usize;
        let current_addr = 0x2222_0000usize;
        CURRENT.store(current_addr, Ordering::Relaxed);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let visit = Visit {
                before: Some(before_addr),
                is_inside_parent: true,
                is_hidden: false,
            };
            let _ = unsafe {
                render_with_visit(
                    std::ptr::null_mut(),
                    visit,
                    || None,
                    || -> *mut PhoenixAnyElement { panic!("simulated render panic") },
                )
            };
        }));
        assert!(panicked.is_err());
        assert_eq!(CURRENT.load(Ordering::Relaxed), before_addr);

        let mut after_plan = NodePlan::default();
        engine.plan_node(&[("visit-drop-child", true)], &mut after_plan);
        assert!(
            !after_plan.is_hidden,
            "parent scope should have been popped on unwind"
        );

        // Case 2: Panic after plan_node pushed a parent scope but before CURRENT was updated.
        let mut plan = NodePlan::default();
        assert!(engine.plan_node(&[("visit-drop-parent", true)], &mut plan));
        CURRENT.store(current_addr, Ordering::Relaxed);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _visit = Visit {
                before: None,
                is_inside_parent: true,
                is_hidden: false,
            };
            panic!("simulated visit_named_node panic");
        }));
        assert!(panicked.is_err());
        assert_eq!(
            CURRENT.load(Ordering::Relaxed),
            current_addr,
            "Visit with before=None must not overwrite CURRENT"
        );
        let mut after_plan = NodePlan::default();
        engine.plan_node(&[("visit-drop-child", true)], &mut after_plan);
        assert!(
            !after_plan.is_hidden,
            "parent scope should still be popped when before=None"
        );

        CURRENT.store(saved_current, Ordering::Relaxed);
        engine.unregister_plugin_rules(plugin_id);
    }

    #[test]
    fn render_with_visit_rejects_invalid_or_misaligned_out_without_calling_hidden() {
        let mut aligned_buf = [0u64; 8];
        let misaligned_out =
            ((aligned_buf.as_mut_ptr() as usize) + 1) as *mut PhoenixAnyElement;
        let below_min_out = (MIN_VALID_USER_PTR - 8) as *mut PhoenixAnyElement;
        let end_overflow_out =
            ((MAX_VALID_USER_PTR - 8) & !7) as *mut PhoenixAnyElement;

        for invalid_out in [
            std::ptr::null_mut(),
            misaligned_out,
            below_min_out,
            end_overflow_out,
        ] {
            let hidden_called = Cell::new(false);
            let render_called = Cell::new(false);
            let sentinel = aligned_buf.as_mut_ptr() as *mut PhoenixAnyElement;
            let visit = Visit {
                before: None,
                is_inside_parent: false,
                is_hidden: true,
            };
            let result = unsafe {
                render_with_visit(
                    invalid_out,
                    visit,
                    || {
                        hidden_called.set(true);
                        Some(PhoenixAnyElement {
                            arena_token: 1,
                            element_ptr: 2,
                            vtable_ptr: 3,
                            reserved: 0,
                        })
                    },
                    || {
                        render_called.set(true);
                        sentinel
                    },
                )
            };
            assert!(
                !hidden_called.get(),
                "hidden_element must not be called for invalid out {invalid_out:?}"
            );
            assert!(
                render_called.get(),
                "render fallback must run for invalid out {invalid_out:?}"
            );
            assert_eq!(result, sentinel);
        }

        // Valid aligned output pointer receives the hidden element and skips render().
        let mut valid_out = PhoenixAnyElement::empty();
        let expected = PhoenixAnyElement {
            arena_token: 0x10,
            element_ptr: 0x20,
            vtable_ptr: 0x30,
            reserved: 0,
        };
        let render_called = Cell::new(false);
        let visit = Visit {
            before: None,
            is_inside_parent: false,
            is_hidden: true,
        };
        let result = unsafe {
            render_with_visit(
                &mut valid_out,
                visit,
                || Some(expected),
                || {
                    render_called.set(true);
                    std::ptr::null_mut()
                },
            )
        };
        assert!(!render_called.get());
        assert_eq!(result, &mut valid_out as *mut PhoenixAnyElement);
        assert_eq!(valid_out, expected);
    }

    #[test]
    fn shared_text_rejects_boundary_overflow_and_invalid_addresses() {
        use crate::ffi_guard::{
            PHOENIX_SHARED_STRING_ARC_TAG, PHOENIX_SHARED_STRING_STATIC_TAG,
        };

        // Invalid / header-straddling base addresses are rejected without dereferencing.
        assert_eq!(unsafe { shared_text(0) }, None);
        assert_eq!(unsafe { shared_text(MAX_VALID_USER_PTR) }, None);
        assert_eq!(unsafe { shared_text(MAX_VALID_USER_PTR - 22) }, None);
        assert_eq!(unsafe { shared_text(MAX_VALID_USER_PTR + 1) }, None);

        // Valid inline string.
        let mut inline_str = [0u8; 24];
        inline_str[0] = 5;
        inline_str[1..6].copy_from_slice(b"hello");
        assert_eq!(
            unsafe { shared_text(inline_str.as_ptr() as usize) },
            Some(&b"hello"[..])
        );

        // Static string whose end address overflows MAX_VALID_USER_PTR must be rejected.
        let mut static_overflow = [0u8; 24];
        static_overflow[0] = PHOENIX_SHARED_STRING_STATIC_TAG;
        static_overflow[8..16].copy_from_slice(&(MAX_VALID_USER_PTR - 4).to_le_bytes());
        static_overflow[16..24].copy_from_slice(&16usize.to_le_bytes());
        assert_eq!(
            unsafe { shared_text(static_overflow.as_ptr() as usize) },
            None
        );

        // Arc string whose data start (arc_ptr + COUNTS_SIZE) overflows MAX_VALID_USER_PTR.
        let mut arc_overflow = [0u8; 24];
        arc_overflow[0] = PHOENIX_SHARED_STRING_ARC_TAG;
        arc_overflow[8..16].copy_from_slice(&(MAX_VALID_USER_PTR - 8).to_le_bytes());
        arc_overflow[16..24].copy_from_slice(&4usize.to_le_bytes());
        assert_eq!(unsafe { shared_text(arc_overflow.as_ptr() as usize) }, None);

        // Static string exceeding MAX_NAME_LEN must be rejected.
        let long_buf = [b'a'; MAX_NAME_LEN + 1];
        let mut too_long = [0u8; 24];
        too_long[0] = PHOENIX_SHARED_STRING_STATIC_TAG;
        too_long[8..16].copy_from_slice(&(long_buf.as_ptr() as usize).to_le_bytes());
        too_long[16..24].copy_from_slice(&(MAX_NAME_LEN + 1).to_le_bytes());
        assert_eq!(unsafe { shared_text(too_long.as_ptr() as usize) }, None);
    }

    #[test]
    fn change_style_slice_rejects_boundary_overflow() {
        // Valid allocation with ArcInner header + style payload.
        let mut buf = vec![0u8; COUNTS_SIZE + STYLE_REFINEMENT_SIZE];
        let slice = unsafe { style_content_slice_mut(buf.as_mut_ptr() as usize, STYLE_REFINEMENT_SIZE) }
            .expect("valid style buffer should produce a mutable slice");
        assert_eq!(slice.len(), STYLE_REFINEMENT_SIZE);
        slice[0] = 0xAB;
        assert_eq!(buf[COUNTS_SIZE], 0xAB);

        // style + COUNTS_SIZE crosses MAX_VALID_USER_PTR.
        assert!(
            unsafe { style_content_slice_mut(MAX_VALID_USER_PTR - 8, STYLE_REFINEMENT_SIZE) }
                .is_none()
        );

        // style + COUNTS_SIZE is in bounds, but style + COUNTS_SIZE + size - 1 exceeds MAX_VALID_USER_PTR.
        assert!(
            unsafe {
                style_content_slice_mut(
                    MAX_VALID_USER_PTR - COUNTS_SIZE - 16,
                    STYLE_REFINEMENT_SIZE,
                )
            }
            .is_none()
        );

        // Zero size or size > MAX_STYLE_REFINEMENT_SIZE must be rejected.
        assert!(unsafe { style_content_slice_mut(buf.as_mut_ptr() as usize, 0) }.is_none());
        assert!(
            unsafe {
                style_content_slice_mut(
                    buf.as_mut_ptr() as usize,
                    MAX_STYLE_REFINEMENT_SIZE + 1,
                )
            }
            .is_none()
        );
    }
}
