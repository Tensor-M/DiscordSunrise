//! How wide the sidebar is while it shows the DMs. Discord has one function for its width, and
//! tells the profile below it on its own, so rules can give each of them another one.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use crate::dom_mutations::{ElementSelector, GuiMutationOp, GuiMutationRule, mutation_engine};
use crate::redraw::{is_plausible_ptr, refresh_windows_now};
use crate::wndproc::{post_ui_thread_task_after, subclassed_hwnd};

/// Together with the servers.
const SIDEBAR: &str = "dm-sidebar";
const PROFILE: &str = "dm-profile";
const LIST: &str = "sidebar-nav";
const DM_LIST: &str = "dm-list-box";
const RETRY: Duration = Duration::from_millis(16);
const MAX_TRIES: u32 = 30;

type FnSidebarWidth = unsafe extern "C" fn(workspace: *const u8, app: *mut c_void) -> f32;
type FnProfileWidth =
    unsafe extern "C" fn(view: usize, generation: usize, app: *mut c_void, width: *const f32) -> usize;

static ORIG_SIDEBAR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PROFILE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static IS_DM_LIST_OPEN: AtomicBool = AtomicBool::new(false);
static DISCORDS_WIDTH: Mutex<Option<f32>> = Mutex::new(None);
static IS_PROFILE_WIDER: AtomicBool = AtomicBool::new(false);
static IS_REDRAW_PLANNED: AtomicBool = AtomicBool::new(false);
static IS_ORDER_SAID: AtomicBool = AtomicBool::new(false);
static NAME_OFFSET: AtomicUsize = AtomicUsize::new(usize::MAX);

thread_local! {
    static HAS_DM_LIST: Cell<bool> = const { Cell::new(false) };
}

pub fn sidebar_width_hook_target() -> *const c_void {
    sunrise_sidebar_width_detour as *const c_void
}

pub fn profile_width_hook_target() -> *const c_void {
    sunrise_profile_width_detour as *const c_void
}

pub fn install_sidebar_width_orig_ptr(orig: *mut c_void) {
    ORIG_SIDEBAR.store(orig, Ordering::Release);
}

pub fn install_profile_width_orig_ptr(orig: *mut c_void) {
    ORIG_PROFILE.store(orig, Ordering::Release);
}

#[doc(hidden)]
pub fn open_dm_list_for_tests(is_open: bool) {
    IS_DM_LIST_OPEN.store(is_open, Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn reset_name_offset_for_tests() {
    NAME_OFFSET.store(usize::MAX, Ordering::Relaxed);
}

fn width_from_rules(name: &str) -> Option<f32> {
    if !IS_DM_LIST_OPEN.load(Ordering::Relaxed) {
        return None;
    }
    let rules = mutation_engine()?.match_element_id(name);
    rules.iter().rev().find_map(|rule| match &rule.op {
        GuiMutationOp::PatchStyle { style } => style.width.filter(|width| width.is_finite() && *width >= 0.0),
        _ => None,
    })
}

pub unsafe extern "C" fn sunrise_sidebar_width_detour(workspace: *const u8, app: *mut c_void) -> f32 {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_sidebar_width_detour",
        {
            let orig = ORIG_SIDEBAR.load(Ordering::Acquire);
            if orig.is_null() {
                return 0.0;
            }
            let orig: FnSidebarWidth = unsafe { std::mem::transmute(orig) };
            let width = unsafe { orig(workspace, app) };
            done.set(Some(width));
            *DISCORDS_WIDTH.lock() = Some(width);
            width_from_rules(SIDEBAR).unwrap_or(width)
        },
        fallback => done.get().unwrap_or(0.0)
    )
}

pub unsafe extern "C" fn sunrise_profile_width_detour(
    view: usize,
    generation: usize,
    app: *mut c_void,
    width: *const f32,
) -> usize {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_profile_width_detour",
        {
            let orig = ORIG_PROFILE.load(Ordering::Acquire);
            if orig.is_null() {
                return 0;
            }
            let orig: FnProfileWidth = unsafe { std::mem::transmute(orig) };
            let own = width_from_rules(PROFILE)
                .or_else(|| width_from_rules(SIDEBAR).and(*DISCORDS_WIDTH.lock()));
            IS_PROFILE_WIDER.store(own.is_some(), Ordering::Relaxed);
            let width = own.as_ref().map_or(width, std::ptr::from_ref);
            let result = unsafe { orig(view, generation, app, width) };
            done.set(Some(result));
            result
        },
        fallback => done.get().unwrap_or(0)
    )
}

/// An element whose content is laid out until this is dropped.
pub(crate) struct Inside {
    is_list: bool,
    /// What it is also called while the DMs are open.
    pub also_named: Option<&'static str>,
}

pub(crate) fn enter(name: &str) -> Inside {
    match name {
        LIST => HAS_DM_LIST.set(false),
        DM_LIST => HAS_DM_LIST.set(true),
        _ => {}
    }
    let also_named = match name {
        "composer-area" => Some("dm-composer-area"),
        "channel-sidebar-resize" => Some("dm-sidebar-resize"),
        _ => None,
    };
    Inside {
        is_list: name == LIST,
        also_named: also_named.filter(|_| IS_DM_LIST_OPEN.load(Ordering::Relaxed)),
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        if !self.is_list {
            return;
        }
        let is_open = HAS_DM_LIST.get();
        if IS_DM_LIST_OPEN.swap(is_open, Ordering::Relaxed) == is_open {
            return;
        }
        redraw_everything();
    }
}

/// Discord keeps what it drew of each part, and a new width changes all of them.
fn redraw_everything() {
    if !IS_REDRAW_PLANNED.swap(true, Ordering::AcqRel) {
        redraw_after(Duration::ZERO, MAX_TRIES);
    }
}

fn redraw_after(delay: Duration, tries: u32) {
    let is_planned = subclassed_hwnd().is_some_and(|hwnd| {
        post_ui_thread_task_after(hwnd, delay, move |_| {
            IS_REDRAW_PLANNED.store(false, Ordering::Release);
            // Discord is busy with its windows.
            if !refresh_windows_now() && tries > 0 && !IS_REDRAW_PLANNED.swap(true, Ordering::AcqRel) {
                redraw_after(RETRY, tries - 1);
            }
        })
    });
    if !is_planned {
        IS_REDRAW_PLANNED.store(false, Ordering::Release);
    }
}

/// For every rule that is added or removed.
pub(crate) fn rule_changed(rule: &GuiMutationRule) {
    if matches!(&rule.selector, ElementSelector::Exact(name) if name == SIDEBAR || name == PROFILE) {
        redraw_everything();
    }
}

/// A child of a node that is an element of its own. Discord gives the parts of its window a name.
pub(crate) type NodeChild = [u64; 4];
const NAMED_ELEMENT: u32 = 10;
const NAMED_ELEMENT_SIZE: usize = 0x168;
const NAMED_ELEMENT_WORDS: usize = NAMED_ELEMENT_SIZE / 8;
const PROFILE_PART: PartPattern = PartPattern::new(b"panel");
const CHAT_PART: PartPattern = PartPattern::new(b"page");
pub(crate) const MAX_PARTS: usize = 16;

#[derive(Clone, Copy)]
struct PartPattern {
    value: u64,
    mask: u64,
}

impl PartPattern {
    const fn new(name: &[u8]) -> Self {
        assert!(name.len() < 8);
        let mut bytes = [0u8; 8];
        bytes[0] = name.len() as u8;
        let mut i = 0;
        while i < name.len() {
            bytes[i + 1] = name[i];
            i += 1;
        }
        let bits = (name.len() + 1) * 8;
        let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
        Self {
            value: u64::from_le_bytes(bytes),
            mask,
        }
    }

    #[inline(always)]
    const fn matches(self, word: u64) -> bool {
        (word & self.mask) == self.value
    }
}

pub(crate) fn is_profile_wider() -> bool {
    IS_PROFILE_WIDER.load(Ordering::Relaxed)
}

/// Discord paints the chat over the profile, which nobody sees while the profile is as wide as the
/// sidebar. It is in a box that is placed on its own, so that can be the last one without moving
/// anything. `inside` gives the children of a child that is a node.
pub(crate) unsafe fn bring_profile_forward<'a>(
    children: &mut [NodeChild],
    inside: impl Fn(&NodeChild) -> Option<&'a [NodeChild]>,
) {
    if !(2..=MAX_PARTS).contains(&children.len()) {
        return;
    }
    let Some((chat, chat_offset)) = children
        .iter()
        .enumerate()
        .find_map(|(index, child)| unsafe { find_part_offset(child, CHAT_PART) }.map(|offset| (index, offset)))
    else {
        return;
    };
    if chat == 0 {
        return;
    }
    let find_profile = |child: &NodeChild| -> Option<usize> {
        if child[0] as u32 == NAMED_ELEMENT {
            return unsafe { find_part_offset(child, PROFILE_PART) };
        }
        let inner = inside(child)?;
        (inner.len() <= MAX_PARTS)
            .then(|| inner.iter().find_map(|part| unsafe { find_part_offset(part, PROFILE_PART) }))
            .flatten()
    };
    let found_profile = children[..chat]
        .iter()
        .enumerate()
        .find_map(|(index, child)| find_profile(child).map(|offset| (index, offset)));
    let profile = found_profile.map(|(index, _)| index);
    if let Some((_, profile_offset)) = found_profile
        && profile_offset == chat_offset
    {
        let _ = NAME_OFFSET.compare_exchange(
            usize::MAX,
            chat_offset,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
    if !IS_ORDER_SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(?profile, chat, parts = children.len(), "profile in front");
    }
    if let Some(profile) = profile {
        children[profile..=chat].rotate_left(1);
    }
}

#[inline]
unsafe fn read_named_word(element: usize, word_index: usize) -> u64 {
    u64::from_le(unsafe { (element as *const u64).add(word_index).read_unaligned() })
}

#[inline]
unsafe fn find_part_offset(child: &NodeChild, pattern: PartPattern) -> Option<usize> {
    let element = child[1] as usize;
    if child[0] as u32 != NAMED_ELEMENT || !is_plausible_ptr(element) {
        return None;
    }
    let cached = NAME_OFFSET.load(Ordering::Relaxed);
    if cached < NAMED_ELEMENT_WORDS {
        let word = unsafe { read_named_word(element, cached) };
        return pattern.matches(word).then_some(cached);
    }
    // A short text is its length and then its letters, stored in an 8-byte-aligned slot.
    for word_index in 0..NAMED_ELEMENT_WORDS {
        let word = unsafe { read_named_word(element, word_index) };
        if pattern.matches(word) {
            return Some(word_index);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(list: &str) {
        let _nav = enter(LIST);
        drop(enter(list));
    }

    #[test]
    fn some_elements_have_another_name_while_the_dms_are_open() {
        open(DM_LIST);
        assert_eq!(enter("composer-area").also_named, Some("dm-composer-area"));
        assert_eq!(enter("composer").also_named, None);
        open("guild-channels");
        assert_eq!(enter("composer-area").also_named, None);
    }

    static OFFSET_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn make_part_at(offset: usize, name: &str) -> u64 {
        let mut element = [0u8; NAMED_ELEMENT_SIZE];
        element[offset] = name.len() as u8;
        element[offset + 1..offset + 1 + name.len()].copy_from_slice(name.as_bytes());
        Box::leak(Box::new(std::array::from_fn::<u64, NAMED_ELEMENT_WORDS, _>(|at| {
            u64::from_le_bytes(element[at * 8..at * 8 + 8].try_into().unwrap())
        })))
        .as_ptr() as u64
    }

    #[test]
    fn the_profile_is_painted_over_the_chat_and_the_others_keep_their_order() {
        let _guard = OFFSET_TEST_LOCK.lock();
        reset_name_offset_for_tests();
        let part = |name: &str| make_part_at(40, name);
        let [list, handle, panel, page, layer] = ["list", "handle", "panel", "page", "devtools"].map(part);
        let child = |element: u64| [u64::from(NAMED_ELEMENT), element, 0, 0];
        let boxed: &'static [NodeChild] = Box::leak(vec![child(panel)].into_boxed_slice());
        let profile = [0, 1, 0, 0];
        let order = |mut children: Vec<NodeChild>| {
            let inside = |child: &NodeChild| (child[1] == 1).then_some(&*boxed);
            unsafe { bring_profile_forward(&mut children, inside) };
            children.iter().map(|child| child[1]).collect::<Vec<_>>()
        };
        assert_eq!(order(vec![child(list), child(handle), profile, child(page)]), [list, handle, page, 1]);
        assert_eq!(order([list, handle, panel, page, layer].map(child).to_vec()), [list, handle, page, panel, layer]);
        assert_eq!(order([page, panel].map(child).to_vec()), [page, panel]);
        assert_eq!(order([list, panel].map(child).to_vec()), [list, panel], "no chat");
        assert_eq!(order(vec![[0, panel, 0, 0], child(page)]), [panel, page], "not an element");
    }

    #[test]
    fn cached_offset_reads_only_confirmed_word_and_narrows_profile_scan_before_chat() {
        let _guard = OFFSET_TEST_LOCK.lock();
        reset_name_offset_for_tests();
        let child = |element: u64| [u64::from(NAMED_ELEMENT), element, 0, 0];

        // Mismatched offsets between "panel" (40) and "page" (48) must rotate via fallback
        // without locking the cache.
        let panel_mismatched = make_part_at(40, "panel");
        let page_mismatched = make_part_at(48, "page");
        let mut mismatched = [child(panel_mismatched), child(page_mismatched)];
        unsafe { bring_profile_forward(&mut mismatched, |_| None) };
        assert_eq!(NAME_OFFSET.load(Ordering::Relaxed), usize::MAX);
        assert_eq!([mismatched[0][1], mismatched[1][1]], [page_mismatched, panel_mismatched]);

        // Matching offsets (byte 40 == word 5) lock the cache to word 5.
        let panel_40 = make_part_at(40, "panel");
        let page_40 = make_part_at(40, "page");
        let mut matched = [child(panel_40), child(page_40)];
        unsafe { bring_profile_forward(&mut matched, |_| None) };
        assert_eq!(NAME_OFFSET.load(Ordering::Relaxed), 5);
        assert_eq!([matched[0][1], matched[1][1]], [page_40, panel_40]);

        // With word 5 cached, an element placing "page"/"panel" at byte 48 (word 6) is NOT
        // matched (proving O(1) single-word lookup at the cached offset).
        let panel_48 = make_part_at(48, "panel");
        let page_48 = make_part_at(48, "page");
        let mut wrong_offset = [child(panel_48), child(page_48)];
        unsafe { bring_profile_forward(&mut wrong_offset, |_| None) };
        assert_eq!([wrong_offset[0][1], wrong_offset[1][1]], [panel_48, page_48]);

        // When chat == 0, bring_profile_forward returns early without calling `inside`.
        let wrapper_after = [0, 2, 0, 0];
        let mut chat_first = [child(page_40), wrapper_after];
        let visited_wrappers = std::cell::RefCell::new(Vec::new());
        unsafe {
            bring_profile_forward(&mut chat_first, |c| {
                visited_wrappers.borrow_mut().push(c[1]);
                None
            });
        }
        assert!(visited_wrappers.borrow().is_empty(), "chat == 0 must return early");

        // When chat > 0, `inside` is only called for non-NAMED_ELEMENT siblings strictly before chat.
        let wrapper_before = [0, 1, 0, 0];
        let list_40 = make_part_at(40, "list");
        let mut mixed = [child(list_40), wrapper_before, child(page_40), wrapper_after];
        unsafe {
            bring_profile_forward(&mut mixed, |c| {
                visited_wrappers.borrow_mut().push(c[1]);
                None
            });
        }
        assert_eq!(
            *visited_wrappers.borrow(),
            vec![1],
            "only wrappers before chat should be inspected"
        );
    }

    #[test]
    fn benchmark_non_matching_named_element_containers() {
        let _guard = OFFSET_TEST_LOCK.lock();
        reset_name_offset_for_tests();
        let child = |element: u64| [u64::from(NAMED_ELEMENT), element, 0, 0];
        let mut warmup = [make_part_at(40, "panel"), make_part_at(40, "page")].map(child);
        unsafe { bring_profile_forward(&mut warmup, |_| None) };
        assert_eq!(NAME_OFFSET.load(Ordering::Relaxed), 5);

        let names = ["list", "handle", "header", "content", "footer", "toolbar", "badge", "avatar"];
        let mut containers: Vec<[NodeChild; 8]> = (0..64)
            .map(|_| names.map(|n| child(make_part_at(40, n))))
            .collect();

        let rounds = 200usize;
        let samples = 5usize;
        let mut ns_per_call = Vec::with_capacity(samples);
        for _ in 0..samples {
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                for children in &mut containers {
                    unsafe { bring_profile_forward(std::hint::black_box(children.as_mut_slice()), |_| None) };
                }
            }
            let total_calls = (rounds * containers.len()) as f64;
            ns_per_call.push(start.elapsed().as_nanos() as f64 / total_calls);
        }
        ns_per_call.sort_by(|a, b| a.total_cmp(b));
        let median = ns_per_call[samples / 2];
        eprintln!("bring_profile_forward non-matching batch (8 NAMED_ELEMENT children): median {median:.1} ns/call");
    }
}
