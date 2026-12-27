//! How wide the sidebar is while it shows the DMs. Discord has one function for its width, and
//! tells the profile below it on its own, so rules can give each of them another one.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use crate::dom_mutations::{ElementSelector, GuiMutationOp, GuiMutationRule, mutation_engine};
use crate::ffi_guard::match_inline_element_name;
use crate::redraw::refresh_windows_now;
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
const PROFILE_PART: &[u8] = b"panel";
const CHAT_PART: &[u8] = b"page";
const MAX_PARTS: usize = 16;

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
    if children.len() < 2 || children.len() > MAX_PARTS {
        return;
    }
    let is_chat = |child: &NodeChild| unsafe { is_part(child, CHAT_PART) };
    let Some(chat) = children.iter().position(is_chat) else {
        return;
    };
    let has_profile = |child: &NodeChild| {
        let inside = inside(child).unwrap_or_default();
        inside.len() <= MAX_PARTS
            && std::iter::once(child).chain(inside).any(|part| unsafe { is_part(part, PROFILE_PART) })
    };
    let profile = children.iter().position(has_profile);
    if !IS_ORDER_SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(?profile, chat, parts = children.len(), "profile in front");
    }
    if let Some(profile) = profile.filter(|profile| *profile < chat) {
        children[profile..=chat].rotate_left(1);
    }
}

unsafe fn is_part(child: &NodeChild, name: &[u8]) -> bool {
    let element = child[1] as usize;
    if child[0] as u32 != NAMED_ELEMENT {
        return false;
    }
    unsafe { match_inline_element_name(element, NAMED_ELEMENT_SIZE, name) }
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

    #[test]
    fn the_profile_is_painted_over_the_chat_and_the_others_keep_their_order() {
        let part = |name: &str| {
            let mut element = [0u8; NAMED_ELEMENT_SIZE];
            element[40] = name.len() as u8;
            element[41..41 + name.len()].copy_from_slice(name.as_bytes());
            Box::leak(Box::new(std::array::from_fn::<u64, { NAMED_ELEMENT_SIZE / 8 }, _>(|at| {
                u64::from_le_bytes(element[at * 8..at * 8 + 8].try_into().unwrap())
            }))).as_ptr() as u64
        };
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
    fn is_part_rejects_unaligned_out_of_range_and_wrong_variant_children() {
        use crate::ffi_guard::MAX_VALID_USER_PTR;

        #[repr(C, align(8))]
        struct AlignedElem([u8; NAMED_ELEMENT_SIZE]);

        let mut elem = AlignedElem([0u8; NAMED_ELEMENT_SIZE]);
        elem.0[40] = PROFILE_PART.len() as u8;
        elem.0[41..41 + PROFILE_PART.len()].copy_from_slice(PROFILE_PART);
        let addr = elem.0.as_ptr() as u64;

        // Valid variant-10 aligned element matches.
        assert!(unsafe { is_part(&[u64::from(NAMED_ELEMENT), addr, 0, 0], PROFILE_PART) });
        assert!(!unsafe { is_part(&[u64::from(NAMED_ELEMENT), addr, 0, 0], CHAT_PART) });

        // Wrong variant tag rejected.
        assert!(!unsafe { is_part(&[0, addr, 0, 0], PROFILE_PART) });

        // Unaligned, null, below-MIN, and above-MAX pointers rejected.
        for bad_addr in [0u64, 0x100, addr + 1, (MAX_VALID_USER_PTR + 8) as u64] {
            assert!(!unsafe { is_part(&[u64::from(NAMED_ELEMENT), bad_addr, 0, 0], PROFILE_PART) });
        }
    }

    #[cfg(windows)]
    #[test]
    fn is_part_handles_short_variant10_allocation_before_guard_page() {
        use windows::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc,
            VirtualFree, VirtualProtect,
        };

        const PAGE_SIZE: usize = 4096;
        let base = unsafe {
            VirtualAlloc(
                None,
                PAGE_SIZE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
        } as *mut u8;
        assert!(!base.is_null(), "VirtualAlloc failed");

        let mut old_protect = PAGE_READWRITE;
        let guard_ok = unsafe {
            VirtualProtect(
                base.add(PAGE_SIZE) as *const std::ffi::c_void,
                PAGE_SIZE,
                PAGE_NOACCESS,
                &mut old_protect,
            )
        };
        assert!(guard_ok.is_ok(), "VirtualProtect failed");

        // Short 24-byte variant-10 allocation right before the PAGE_NOACCESS guard page.
        let short_elem = unsafe { base.add(PAGE_SIZE - 24) };
        unsafe {
            std::ptr::write_bytes(short_elem, 0, 24);
            *short_elem.add(8) = PROFILE_PART.len() as u8;
            std::ptr::copy_nonoverlapping(PROFILE_PART.as_ptr(), short_elem.add(9), PROFILE_PART.len());
        }

        let short_child = [u64::from(NAMED_ELEMENT), short_elem as u64, 0, 0];
        assert!(unsafe { is_part(&short_child, PROFILE_PART) });
        assert!(!unsafe { is_part(&short_child, CHAT_PART) });

        let unmapped_child = [u64::from(NAMED_ELEMENT), unsafe { base.add(PAGE_SIZE) } as u64, 0, 0];
        assert!(!unsafe { is_part(&unmapped_child, PROFILE_PART) });

        let _ = unsafe { VirtualFree(base as *mut std::ffi::c_void, 0, MEM_RELEASE) };
    }
}
