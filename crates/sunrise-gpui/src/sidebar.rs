//! How wide the sidebar is while it shows the DMs. Discord has one function for its width, and
//! tells the profile below it on its own, so rules can give each of them another one.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use crate::dom_mutations::{ElementSelector, GuiMutationOp, GuiMutationRule, mutation_engine};
use crate::ffi_guard::{
    MAX_VALID_USER_PTR, PHOENIX_SHARED_STRING_STATIC_TAG, checked_read_at, is_valid_user_addr,
};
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
const PAGE_SIZE: usize = 0x1000;
const PROFILE_PART: &[u8] = b"panel";
const CHAT_PART: &[u8] = b"page";
const MAX_PARTS: usize = 16;

type PageCache = Option<(usize, bool)>;

pub(crate) fn is_profile_wider() -> bool {
    IS_PROFILE_WIDER.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn is_page_readable_os(page_addr: usize) -> bool {
    use windows::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };

    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let queried = unsafe {
        VirtualQuery(
            Some(page_addr as *const c_void),
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if queried == 0 || mbi.State != MEM_COMMIT {
        return false;
    }
    matches!(
        mbi.Protect,
        PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
    )
}

#[cfg(not(windows))]
fn is_page_readable_os(_page_addr: usize) -> bool {
    true
}

fn is_page_readable(page_addr: usize, page_cache: &mut PageCache) -> bool {
    if let Some((cached_page, is_readable)) = *page_cache
        && cached_page == page_addr
    {
        return is_readable;
    }
    let is_readable = is_page_readable_os(page_addr);
    *page_cache = Some((page_addr, is_readable));
    is_readable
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
    let mut page_cache: PageCache = None;
    let Some(chat) = children
        .iter()
        .position(|child| unsafe { is_part(child, CHAT_PART, &mut page_cache) })
    else {
        return;
    };
    let profile = children.iter().position(|child| {
        let inside = inside(child).unwrap_or_default();
        inside.len() <= MAX_PARTS
            && std::iter::once(child)
                .chain(inside)
                .any(|part| unsafe { is_part(part, PROFILE_PART, &mut page_cache) })
    });
    if !IS_ORDER_SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(?profile, chat, parts = children.len(), "profile in front");
    }
    if let Some(profile) = profile.filter(|profile| *profile < chat) {
        children[profile..=chat].rotate_left(1);
    }
}

#[inline]
fn clamped_scan_len(element: usize) -> usize {
    MAX_VALID_USER_PTR
        .saturating_sub(element)
        .saturating_add(1)
        .min(NAMED_ELEMENT_SIZE)
}

unsafe fn scan_inline_name_slots(
    element: usize,
    name: &[u8],
    start_offset: usize,
    end_offset_inclusive: usize,
) -> bool {
    let mut offset = start_offset;
    while offset <= end_offset_inclusive {
        let Some(tag) = (unsafe { checked_read_at::<u8>(element, offset) }) else {
            return false;
        };
        if tag as usize == name.len() {
            let mut matched = true;
            for (i, &expected) in name.iter().enumerate() {
                match unsafe { checked_read_at::<u8>(element, offset + 1 + i) } {
                    Some(byte) if byte == expected => {}
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                return true;
            }
        }
        offset += 8;
    }
    false
}

unsafe fn is_part(child: &NodeChild, name: &[u8], page_cache: &mut PageCache) -> bool {
    if name.is_empty() || name.len() >= PHOENIX_SHARED_STRING_STATIC_TAG as usize {
        return false;
    }
    let element = child[1] as usize;
    if child[0] as u32 != NAMED_ELEMENT || !is_plausible_ptr(element) {
        return false;
    }
    let max_scan = clamped_scan_len(element);
    let name_total = name.len() + 1;
    if max_scan < name_total {
        return false;
    }
    let max_offset = max_scan - name_total;
    let page_rem = PAGE_SIZE - (element & (PAGE_SIZE - 1));

    // A short text is its length and then its letters. Scan all 8-byte aligned slots that fit
    // completely inside the current 4 KiB page first with zero VirtualQuery syscalls.
    let same_page_limit = max_scan.min(page_rem);
    let next_offset = if same_page_limit >= name_total {
        let same_page_max_offset = same_page_limit - name_total;
        if unsafe { scan_inline_name_slots(element, name, 0, same_page_max_offset) } {
            return true;
        }
        ((same_page_max_offset / 8) + 1) * 8
    } else {
        0
    };

    if next_offset > max_offset {
        return false;
    }

    // Remaining slots either straddle the 4 KiB boundary or lie in the next page. Because
    // NAMED_ELEMENT_SIZE (0x168) < PAGE_SIZE (0x1000), a scan can cross at most one page.
    let Some(next_page) = element.checked_add(page_rem) else {
        return false;
    };
    if !is_valid_user_addr(next_page) || !is_page_readable(next_page, page_cache) {
        return false;
    }
    unsafe { scan_inline_name_slots(element, name, next_offset, max_offset) }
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
    fn is_part_rejects_unaligned_out_of_range_and_invalid_names() {
        #[repr(C, align(8))]
        struct AlignedElem([u8; NAMED_ELEMENT_SIZE]);

        let mut elem = AlignedElem([0u8; NAMED_ELEMENT_SIZE]);
        elem.0[40] = PROFILE_PART.len() as u8;
        elem.0[41..41 + PROFILE_PART.len()].copy_from_slice(PROFILE_PART);
        let addr = elem.0.as_ptr() as u64;
        let valid_child = [u64::from(NAMED_ELEMENT), addr, 0, 0];

        // Valid variant-10 aligned element matches and rejects non-matching names.
        assert!(unsafe { is_part(&valid_child, PROFILE_PART, &mut None) });
        assert!(!unsafe { is_part(&valid_child, CHAT_PART, &mut None) });

        // Wrong variant tag rejected.
        assert!(!unsafe { is_part(&[0, addr, 0, 0], PROFILE_PART, &mut None) });

        // Unaligned, null, below-MIN, and above-MAX pointers rejected without reading.
        for bad_addr in [0u64, 0x100, addr + 1, (MAX_VALID_USER_PTR + 1) as u64, (MAX_VALID_USER_PTR + 8) as u64] {
            assert!(!unsafe { is_part(&[u64::from(NAMED_ELEMENT), bad_addr, 0, 0], PROFILE_PART, &mut None) });
        }

        // Empty and oversized (>= PHOENIX_SHARED_STRING_STATIC_TAG) names rejected without reading.
        assert!(!unsafe { is_part(&valid_child, b"", &mut None) });
        let oversized = [b'a'; PHOENIX_SHARED_STRING_STATIC_TAG as usize];
        assert!(!unsafe { is_part(&valid_child, &oversized, &mut None) });
        assert!(!unsafe { is_part(&[u64::from(NAMED_ELEMENT), 0x10000, 0, 0], b"", &mut None) });
        assert!(!unsafe { is_part(&[u64::from(NAMED_ELEMENT), 0x10000, 0, 0], &oversized, &mut None) });
    }

    #[test]
    fn is_part_clamps_near_max_valid_user_ptr_and_matches_short_buffers() {
        // Upper-bound clamping: 8 bytes remain at (MAX_VALID_USER_PTR & !7)..=MAX_VALID_USER_PTR.
        let near_max = MAX_VALID_USER_PTR & !7;
        assert_eq!(clamped_scan_len(near_max), 8);
        assert_eq!(clamped_scan_len(near_max - 8), 16);
        assert_eq!(clamped_scan_len(near_max - NAMED_ELEMENT_SIZE), NAMED_ELEMENT_SIZE);

        // An 8-byte name needs 9 bytes (tag + 8), which exceeds the 8 clamped bytes at near_max,
        // so is_part must return false without dereferencing near_max.
        let near_max_child = [u64::from(NAMED_ELEMENT), near_max as u64, 0, 0];
        assert!(!unsafe { is_part(&near_max_child, b"12345678", &mut None) });

        // Short buffer (16 bytes, far smaller than NAMED_ELEMENT_SIZE) matches at offset 8
        // without constructing a 360-byte slice.
        #[repr(C, align(8))]
        struct ShortBuf([u8; 16]);

        let mut short = ShortBuf([0u8; 16]);
        short.0[8] = PROFILE_PART.len() as u8;
        short.0[9..9 + PROFILE_PART.len()].copy_from_slice(PROFILE_PART);
        let short_child = [u64::from(NAMED_ELEMENT), short.0.as_ptr() as u64, 0, 0];
        assert!(unsafe { is_part(&short_child, PROFILE_PART, &mut None) });

        // Page cache hit returns the cached decision without re-querying.
        let fake_page = 0x2000_0000usize;
        let mut cache: PageCache = Some((fake_page, false));
        assert!(!is_page_readable(fake_page, &mut cache));
        let mut cache_true: PageCache = Some((fake_page, true));
        assert!(is_page_readable(fake_page, &mut cache_true));
    }

    #[cfg(windows)]
    #[test]
    fn is_part_handles_short_variant10_allocation_before_guard_page() {
        use windows::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc,
            VirtualFree, VirtualProtect,
        };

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
                base.add(PAGE_SIZE) as *const c_void,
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
            std::ptr::copy_nonoverlapping(
                PROFILE_PART.as_ptr(),
                short_elem.add(9),
                PROFILE_PART.len(),
            );
            // Place a straddling tag at offset 16 (16 + 1 + 8 = 25 > 24) right before the guard page.
            *short_elem.add(16) = 8;
        }

        let short_child = [u64::from(NAMED_ELEMENT), short_elem as u64, 0, 0];
        let mut cache: PageCache = None;

        // Matches inside the first page with zero VirtualQuery calls (cache stays empty).
        assert!(unsafe { is_part(&short_child, PROFILE_PART, &mut cache) });
        assert_eq!(cache, None);

        // Non-matching scan reaches the guard page boundary, queries it once, caches false,
        // and stops without faulting.
        assert!(!unsafe { is_part(&short_child, CHAT_PART, &mut cache) });
        assert_eq!(cache, Some((unsafe { base.add(PAGE_SIZE) } as usize, false)));

        // Straddling inline name at offset 16 must not read into the guard page.
        assert!(!unsafe { is_part(&short_child, b"longname", &mut cache) });

        // Re-enable read/write on the second page and verify straddling + second-page matches.
        let restore_ok = unsafe {
            VirtualProtect(
                base.add(PAGE_SIZE) as *const c_void,
                PAGE_SIZE,
                PAGE_READWRITE,
                &mut old_protect,
            )
        };
        assert!(restore_ok.is_ok(), "VirtualProtect restore failed");

        unsafe {
            // Complete the straddling name "longname" across the page boundary (offset 16..25).
            std::ptr::copy_nonoverlapping(b"longname".as_ptr(), short_elem.add(17), 8);
            // Place CHAT_PART in the second page (offset 32..37).
            *short_elem.add(32) = CHAT_PART.len() as u8;
            std::ptr::copy_nonoverlapping(
                CHAT_PART.as_ptr(),
                short_elem.add(33),
                CHAT_PART.len(),
            );
        }

        let mut fresh_cache: PageCache = None;
        assert!(unsafe { is_part(&short_child, b"longname", &mut fresh_cache) });
        assert_eq!(fresh_cache, Some((unsafe { base.add(PAGE_SIZE) } as usize, true)));
        assert!(unsafe { is_part(&short_child, CHAT_PART, &mut fresh_cache) });

        let _ = unsafe { VirtualFree(base as *mut c_void, 0, MEM_RELEASE) };
    }
}
