use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sunrise_abi::HandlerId;

use crate::chatbar::are_chatbar_buttons_active;
use crate::dcomp::ClipRectF;
use crate::dom_mutations::{
    INTERACTIVITY_ELEMENT_ID_OFFSET, are_dom_mutations_active, read_phoenix_element_id_borrowed,
};
use crate::native_settings::is_sunrise_settings_page_active;

pub const PHOENIX_DIV_PREPAINT_RVA: u32 = 0x0CF9_40D0;
pub const PHOENIX_STATEFUL_DIV_PAINT_RVA: u32 = 0x0CF9_07C0;
pub const PHOENIX_DIV_PREPAINT_PROLOGUE: [u8; 16] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xE0, 0x01, 0x00,
];
pub const PHOENIX_STATEFUL_DIV_PAINT_PROLOGUE: [u8; 16] = PHOENIX_DIV_PREPAINT_PROLOGUE;
pub const DRAWABLE_DIV_STATE_READY: u8 = 3;
pub const DRAWABLE_DIV_BOUNDS_OFFSET: usize = 0x28;
pub const DRAWABLE_DIV_INTERACTIVITY_OFFSET: usize = 0x90;

const MIN_VALID_USER_PTR: usize = 0x10000;
const MAX_TRACKED_HITBOXES: usize = 512;
const MAX_TRACKED_PICKER_ELEMENTS: usize = 4096;
const STALE_ENTRY_FRAME_WINDOW: u64 = 120;
const STALE_SETTINGS_FRAME_WINDOW: u64 = 1;
const STALE_SLOT_FRAME_WINDOW: u64 = 30;
const SETTINGS_ABSENT_FRAMES: u32 = 3;
/// A frame with at least this many elements re-rendered more than one small view.
const MIN_FULL_FRAME_DIVS: u32 = 96;
const CHAT_CHECK_TIMEOUT: Duration = Duration::from_secs(1);
/// While the pointer rests on a Sunrise button in the chat and Discord redraws around it.
const CHAT_RECHECK_INTERVAL: Duration = Duration::from_millis(250);
const SETTINGS_ABSENT_AFTER_PROBE: Duration = Duration::from_millis(200);

pub type FnDrawableDivPrepaint = unsafe extern "C" fn(
    sret: *mut u8,
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8;

#[derive(Debug, Clone, PartialEq)]
pub struct NativeHitboxEntry {
    pub element_id: String,
    pub rect: ClipRectF,
}

struct Hitbox {
    /// Only what can be seen of the element.
    rect: ClipRectF,
    generation: u64,
    /// Painted after, so on top of, whatever covers the chat.
    is_over_cover: bool,
}

/// Waiting for a frame in which Phoenix renders everything.
struct ChatCheck {
    sent: Instant,
    /// The frame painted before we asked has not been committed yet.
    is_old_frame_due: bool,
}

#[derive(Default)]
struct PrepaintFrameStore {
    hitboxes: FxHashMap<String, Hitbox>,
    close_hitboxes: FxHashMap<String, (ClipRectF, u64)>,
    picker_elements: FxHashMap<String, (ClipRectF, u64)>,
    frame_gen: u64,
    settings_frame_gen: u64,
    chatbar_frame_gen: u64,
    slot_frame_gen: u64,
    close_frame_gen: u64,
    saw_any_div: bool,
    saw_settings_div: bool,
    saw_chatbar_div: bool,
    saw_slot_div: bool,
    saw_close_div: bool,
    settings_modal_ever_seen: bool,
    settings_modal_absent_frames: u32,
    settings_probe_sent: Option<Instant>,
    /// Discord's settings or a dialog are open on top of the chat.
    is_chat_covered: bool,
    is_pointer_in_chat: bool,
    chat_check: Option<ChatCheck>,
    chat_checked_at: Option<Instant>,
}

impl PrepaintFrameStore {
    fn is_chat_check_running(&self) -> bool {
        self.chat_check
            .as_ref()
            .is_some_and(|check| check.sent.elapsed() < CHAT_CHECK_TIMEOUT)
    }

    /// Nothing in the chat can be clicked through what is on top of it.
    fn is_covered(&self, hitbox: &Hitbox) -> bool {
        self.is_chat_covered && !hitbox.is_over_cover
    }
}

/// Which part of Phoenix a hitbox was painted in. Each part re-renders on its own, so each ages
/// its hitboxes on its own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HitboxGroup {
    Settings,
    Chatbar,
    Slot,
}

fn hitbox_group(id: &str) -> HitboxGroup {
    if id.starts_with("sunrise-chatbar-") {
        HitboxGroup::Chatbar
    } else if id.starts_with("sunrise-vnode-") || id.starts_with("sunrise-click-") {
        HitboxGroup::Slot
    } else {
        HitboxGroup::Settings
    }
}

pub(crate) fn is_settings_page_element(id: &str) -> bool {
    hitbox_group(id) == HitboxGroup::Settings
}

static ORIG_DIV_PREPAINT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_STATEFUL_DIV_PAINT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PICKER_ACTIVE_FAST: AtomicBool = AtomicBool::new(false);
static PREPAINT_RECORDED_HITS: AtomicU64 = AtomicU64::new(0);
static PAINTED_DIVS: AtomicU32 = AtomicU32::new(0);
/// Also counts elements without an id.
static ALL_PAINTED_DIVS: AtomicU32 = AtomicU32::new(0);
static SETTINGS_DIV_SEEN: AtomicBool = AtomicBool::new(false);
static COVER_SEEN: AtomicBool = AtomicBool::new(false);
static CHAT_CHECK_POSTED: AtomicBool = AtomicBool::new(false);
static PREPAINT_STORE: OnceLock<RwLock<PrepaintFrameStore>> = OnceLock::new();
static PLUGIN_CLICK_CALLBACK: Mutex<Option<Arc<dyn Fn(HandlerId) + Send + Sync>>> =
    Mutex::new(None);

fn store() -> &'static RwLock<PrepaintFrameStore> {
    PREPAINT_STORE.get_or_init(|| RwLock::new(PrepaintFrameStore::default()))
}

pub fn div_prepaint_hook_target() -> *const c_void {
    sunrise_div_prepaint_detour as *const c_void
}

pub fn install_div_prepaint_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_DIV_PREPAINT.store(orig, Ordering::Release);
    }
}

pub fn stateful_div_paint_hook_target() -> *const c_void {
    sunrise_stateful_div_paint_detour as *const c_void
}

pub fn install_stateful_div_paint_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_STATEFUL_DIV_PAINT.store(orig, Ordering::Release);
    }
}

pub fn is_stateful_div_paint_hook_installed() -> bool {
    !ORIG_STATEFUL_DIV_PAINT.load(Ordering::Acquire).is_null()
}

pub fn set_picker_active_fast(active: bool) {
    let prev = PICKER_ACTIVE_FAST.swap(active, Ordering::AcqRel);
    if prev && !active {
        if let Some(mut guard) = store().try_write() {
            guard.picker_elements.clear();
        }
    }
}

pub fn is_picker_active_fast() -> bool {
    PICKER_ACTIVE_FAST.load(Ordering::Relaxed)
}

pub fn prepaint_recorded_hits() -> u64 {
    PREPAINT_RECORDED_HITS.load(Ordering::Relaxed)
}

pub fn register_plugin_click_callback(cb: impl Fn(HandlerId) + Send + Sync + 'static) {
    *PLUGIN_CLICK_CALLBACK.lock() = Some(Arc::new(cb));
}

pub fn dispatch_plugin_click_handler(handler_id: HandlerId) -> bool {
    let callback = PLUGIN_CLICK_CALLBACK.lock().clone();
    if let Some(cb) = callback {
        cb(handler_id);
        return true;
    }
    false
}

pub unsafe fn verify_div_prepaint_prologue(module_base: usize) -> bool {
    if module_base < MIN_VALID_USER_PTR {
        return false;
    }
    let addr = module_base.saturating_add(PHOENIX_DIV_PREPAINT_RVA as usize);
    let bytes = unsafe {
        std::slice::from_raw_parts(addr as *const u8, PHOENIX_DIV_PREPAINT_PROLOGUE.len())
    };
    bytes == PHOENIX_DIV_PREPAINT_PROLOGUE
}

pub fn record_native_hitbox_for_frame(element_id: &str, rect: ClipRectF) {
    if element_id.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID)
        || element_id == "sunrise-markdown-readme"
        || element_id == "sunrise-chatbar-strip"
    {
        return;
    }
    {
        let mut guard = store().write();
        guard.saw_any_div = true;
        let gen_id = match hitbox_group(element_id) {
            HitboxGroup::Chatbar => {
                guard.saw_chatbar_div = true;
                guard.chatbar_frame_gen
            }
            HitboxGroup::Slot => {
                guard.saw_slot_div = true;
                guard.slot_frame_gen
            }
            HitboxGroup::Settings => {
                guard.saw_settings_div = true;
                guard.settings_frame_gen
            }
        };
        if is_legacy_settings_union_row_id(element_id) {
            if let Some(existing) = guard.hitboxes.get_mut(element_id) {
                if existing.generation == gen_id {
                    existing.rect = ClipRectF::new(
                        existing.rect.left.min(rect.left),
                        existing.rect.top.min(rect.top),
                        existing.rect.right.max(rect.right),
                        existing.rect.bottom.max(rect.bottom),
                    );
                    return;
                }
            }
        }
        if guard.hitboxes.len() < MAX_TRACKED_HITBOXES || guard.hitboxes.contains_key(element_id) {
            let hitbox = Hitbox {
                rect,
                generation: gen_id,
                is_over_cover: COVER_SEEN.load(Ordering::Relaxed),
            };
            guard.hitboxes.insert(element_id.to_owned(), hitbox);
        }
    }
}

pub fn record_settings_close_hitbox_for_frame(element_id: &str, rect: ClipRectF) {
    {
        let mut guard = store().write();
        guard.saw_any_div = true;
        guard.saw_close_div = true;
        let gen_id = guard.close_frame_gen;
        if guard.close_hitboxes.len() < 16 || guard.close_hitboxes.contains_key(element_id) {
            guard
                .close_hitboxes
                .insert(element_id.to_owned(), (rect, gen_id));
        }
    }
}

pub fn record_picker_element_for_frame(element_id: &str, rect: ClipRectF) {
    if let Some(mut guard) = store().try_write() {
        guard.saw_any_div = true;
        let gen_id = guard.frame_gen;
        if guard.picker_elements.len() < MAX_TRACKED_PICKER_ELEMENTS
            || guard.picker_elements.contains_key(element_id)
        {
            guard
                .picker_elements
                .insert(element_id.to_owned(), (rect, gen_id));
        }
    }
}

pub fn reset_settings_modal_tracking() {
    SETTINGS_DIV_SEEN.store(false, Ordering::Relaxed);
    let mut guard = store().write();
    guard.settings_modal_ever_seen = false;
    guard.settings_modal_absent_frames = 0;
    guard.settings_probe_sent = None;
}

/// Runs for every element with an id, so it stays off the lock.
pub fn note_settings_modal_div_painted(is_settings_div: bool) {
    PAINTED_DIVS.fetch_add(1, Ordering::Relaxed);
    if is_settings_div {
        SETTINGS_DIV_SEEN.store(true, Ordering::Relaxed);
        COVER_SEEN.store(true, Ordering::Relaxed);
    }
}

pub fn on_prepaint_frame_committed() {
    let mut should_deactivate_settings = false;
    let mut should_probe_settings = false;
    let mut should_check_chat = false;
    let painted_sunrise;
    {
        let mut guard = store().write();
        let painted_count = PAINTED_DIVS.swap(0, Ordering::Relaxed);
        let all_painted = ALL_PAINTED_DIVS.swap(0, Ordering::Relaxed);
        let saw_modal = SETTINGS_DIV_SEEN.swap(false, Ordering::Relaxed);
        let saw_cover = COVER_SEEN.swap(false, Ordering::Relaxed);
        if !guard.saw_any_div && all_painted == 0 && painted_count == 0 {
            return;
        }
        let saw_settings = guard.saw_settings_div;
        let saw_chatbar = guard.saw_chatbar_div;
        let saw_slot = guard.saw_slot_div;
        let saw_close = guard.saw_close_div;
        guard.saw_any_div = false;
        guard.saw_settings_div = false;
        guard.saw_chatbar_div = false;
        guard.saw_slot_div = false;
        guard.saw_close_div = false;
        painted_sunrise = saw_settings || saw_chatbar || saw_slot;
        if saw_cover {
            guard.is_chat_covered = true;
        }
        let is_large = all_painted >= MIN_FULL_FRAME_DIVS;
        if !guard.is_chat_check_running() {
            guard.chat_check = None;
        }
        let has_everything = match &mut guard.chat_check {
            Some(check) if check.is_old_frame_due => {
                check.is_old_frame_due = false;
                false
            }
            check => check.is_some() && is_large,
        };
        if has_everything {
            // What was not in this frame is gone.
            guard.chat_check = None;
            guard.chat_checked_at = Some(Instant::now());
            guard.is_chat_covered = saw_cover;
            let (chatbar_gen, slot_gen) = (guard.chatbar_frame_gen, guard.slot_frame_gen);
            guard.hitboxes.retain(|id, h| match hitbox_group(id) {
                HitboxGroup::Settings => true,
                HitboxGroup::Chatbar => saw_chatbar && h.generation == chatbar_gen,
                HitboxGroup::Slot => saw_slot && h.generation == slot_gen,
            });
        } else if guard.is_pointer_in_chat
            && (is_large || (saw_chatbar && guard.is_chat_covered && !saw_cover))
            && guard.chat_check.is_none()
            && guard
                .chat_checked_at
                .is_none_or(|at| at.elapsed() >= CHAT_RECHECK_INTERVAL)
        {
            should_check_chat = true;
        }
        guard.frame_gen = guard.frame_gen.saturating_add(1);
        let now_gen = guard.frame_gen;
        if saw_settings {
            guard.settings_frame_gen = guard.settings_frame_gen.saturating_add(1);
            let s_gen = guard.settings_frame_gen;
            guard.hitboxes.retain(|id, h| {
                hitbox_group(id) != HitboxGroup::Settings
                    || s_gen.saturating_sub(h.generation) <= STALE_SETTINGS_FRAME_WINDOW
            });
        }
        if saw_chatbar {
            guard.chatbar_frame_gen = guard.chatbar_frame_gen.saturating_add(1);
            let c_gen = guard.chatbar_frame_gen;
            guard.hitboxes.retain(|id, h| {
                hitbox_group(id) != HitboxGroup::Chatbar
                    || c_gen.saturating_sub(h.generation) <= STALE_ENTRY_FRAME_WINDOW
            });
        }
        if saw_slot {
            guard.slot_frame_gen = guard.slot_frame_gen.saturating_add(1);
            let slot_gen = guard.slot_frame_gen;
            guard.hitboxes.retain(|id, h| {
                hitbox_group(id) != HitboxGroup::Slot
                    || slot_gen.saturating_sub(h.generation) <= STALE_SLOT_FRAME_WINDOW
            });
        }
        if saw_close {
            guard.close_frame_gen = guard.close_frame_gen.saturating_add(1);
            let cl_gen = guard.close_frame_gen;
            guard
                .close_hitboxes
                .retain(|_, &mut (_, g)| cl_gen.saturating_sub(g) <= STALE_ENTRY_FRAME_WINDOW);
        }
        guard
            .picker_elements
            .retain(|_, &mut (_, g)| now_gen.saturating_sub(g) <= STALE_ENTRY_FRAME_WINDOW);

        if is_sunrise_settings_page_active() {
            if saw_modal {
                guard.settings_modal_ever_seen = true;
                guard.settings_modal_absent_frames = 0;
                guard.settings_probe_sent = None;
            } else if guard.settings_modal_ever_seen && painted_count >= MIN_FULL_FRAME_DIVS {
                guard.settings_modal_absent_frames =
                    guard.settings_modal_absent_frames.saturating_add(1);
                if guard.settings_modal_absent_frames >= SETTINGS_ABSENT_FRAMES {
                    // Phoenix reuses the last paint of a view that did not change, so an open
                    // settings page can be missing here while the chat behind it redraws. Ask
                    // it to render once before believing it is gone.
                    match guard.settings_probe_sent {
                        None if crate::redraw::is_window_redraw_installed() => {
                            guard.settings_probe_sent = Some(Instant::now());
                            should_probe_settings = true;
                        }
                        Some(sent) if sent.elapsed() < SETTINGS_ABSENT_AFTER_PROBE => {}
                        _ => {
                            guard.settings_modal_ever_seen = false;
                            guard.settings_modal_absent_frames = 0;
                            guard.settings_probe_sent = None;
                            should_deactivate_settings = true;
                        }
                    }
                }
            }
        }
    }
    if should_probe_settings {
        if let Some(hwnd) = crate::wndproc::subclassed_hwnd() {
            let _ = crate::wndproc::post_ui_thread_task(hwnd, |_| {
                crate::redraw::redraw_surface(crate::redraw::RedrawSurface::SettingsPage);
            });
        }
    }
    if should_deactivate_settings {
        crate::native_settings::deactivate_sunrise_settings_page();
    }
    if should_check_chat {
        post_chat_check();
    }
    if painted_sunrise {
        crate::wndproc::recheck_hover_after_frame();
    }
}

/// Phoenix repeats the last paint of a view that did not change and says nothing when one goes
/// away. So when the pointer comes to a Sunrise button in the chat, or a lot changes while it
/// rests there, everything is rendered once to find out whether that button is still there and
/// not covered.
pub(crate) fn check_chat_hitboxes_at(logical_x: f32, logical_y: f32) {
    if is_sunrise_settings_page_active() || !crate::redraw::is_window_redraw_installed() {
        return;
    }
    {
        let mut guard = store().write();
        let is_in = guard.hitboxes.iter().any(|(id, h)| {
            hitbox_group(id) != HitboxGroup::Settings
                && logical_x >= h.rect.left
                && logical_x <= h.rect.right
                && logical_y >= h.rect.top
                && logical_y <= h.rect.bottom
        });
        let has_entered = is_in && !guard.is_pointer_in_chat;
        guard.is_pointer_in_chat = is_in;
        if !has_entered || guard.is_chat_check_running() {
            return;
        }
    }
    if !start_chat_check() {
        post_chat_check();
    }
}

pub(crate) fn note_pointer_left_window() {
    store().write().is_pointer_in_chat = false;
}

/// False while Phoenix is busy with its windows.
fn start_chat_check() -> bool {
    let is_old_frame_due = ALL_PAINTED_DIVS.load(Ordering::Relaxed) > 0;
    if !crate::redraw::refresh_windows_now() {
        return false;
    }
    store().write().chat_check = Some(ChatCheck {
        sent: Instant::now(),
        is_old_frame_due,
    });
    true
}

fn post_chat_check() {
    let Some(hwnd) = crate::wndproc::subclassed_hwnd() else {
        return;
    };
    if CHAT_CHECK_POSTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let is_posted = crate::wndproc::post_ui_thread_task(hwnd, |_| {
        CHAT_CHECK_POSTED.store(false, Ordering::Release);
        start_chat_check();
    });
    if !is_posted {
        CHAT_CHECK_POSTED.store(false, Ordering::Release);
    }
}

pub fn expect_full_chat_frame_for_tests() {
    store().write().chat_check = Some(ChatCheck {
        sent: Instant::now(),
        is_old_frame_due: false,
    });
    ALL_PAINTED_DIVS.store(MIN_FULL_FRAME_DIVS, Ordering::Relaxed);
}

/// Only for leaving the settings page. While it is open its hitboxes are replaced as it paints;
/// clearing them earlier would drop clicks until the next frame.
pub fn clear_settings_hitboxes() {
    store()
        .write()
        .hitboxes
        .retain(|id, _| hitbox_group(id) != HitboxGroup::Settings);
}

pub fn remove_chatbar_hitbox(button_id: &str) {
    store()
        .write()
        .hitboxes
        .remove(&format!("sunrise-chatbar-{button_id}"));
}

pub fn clear_committed_hitboxes() {
    let mut guard = store().write();
    guard.hitboxes.clear();
    guard.close_hitboxes.clear();
    guard.picker_elements.clear();
    guard.saw_any_div = false;
    guard.saw_settings_div = false;
    guard.saw_chatbar_div = false;
    guard.saw_slot_div = false;
    guard.saw_close_div = false;
    guard.settings_modal_ever_seen = false;
    guard.settings_modal_absent_frames = 0;
    guard.settings_probe_sent = None;
    guard.is_chat_covered = false;
    guard.is_pointer_in_chat = false;
    guard.chat_check = None;
    guard.chat_checked_at = None;
    PAINTED_DIVS.store(0, Ordering::Relaxed);
    ALL_PAINTED_DIVS.store(0, Ordering::Relaxed);
    SETTINGS_DIV_SEEN.store(false, Ordering::Relaxed);
    COVER_SEEN.store(false, Ordering::Relaxed);
}

pub fn committed_hitbox_count() -> usize {
    store().read().hitboxes.len()
}

pub fn list_committed_hitboxes() -> Vec<NativeHitboxEntry> {
    let mut out: Vec<NativeHitboxEntry> = store()
        .read()
        .hitboxes
        .iter()
        .map(|(id, h)| NativeHitboxEntry {
            element_id: id.clone(),
            rect: h.rect,
        })
        .collect();
    out.sort_by(|a, b| a.element_id.cmp(&b.element_id));
    out
}

pub fn list_committed_picker_elements() -> Vec<NativeHitboxEntry> {
    let mut out: Vec<NativeHitboxEntry> = store()
        .read()
        .picker_elements
        .iter()
        .map(|(id, &(rect, _))| NativeHitboxEntry {
            element_id: id.clone(),
            rect,
        })
        .collect();
    out.sort_by(|a, b| a.element_id.cmp(&b.element_id));
    out
}

pub fn hit_test_chatbar_button(logical_x: f32, logical_y: f32) -> Option<String> {
    if !are_chatbar_buttons_active() {
        return None;
    }
    let guard = store().read();
    let mut best: Option<(f32, &str)> = None;
    for (element_id, hitbox) in &guard.hitboxes {
        let Some(btn_id) = element_id.strip_prefix("sunrise-chatbar-") else {
            continue;
        };
        if guard.is_covered(hitbox) {
            continue;
        }
        let r = hitbox.rect;
        if logical_x >= r.left && logical_x <= r.right && logical_y >= r.top && logical_y <= r.bottom {
            let area = r.width() * r.height();
            let take = match best {
                None => true,
                Some((best_area, _)) => area < best_area,
            };
            if take {
                best = Some((area, btn_id));
            }
        }
    }
    best.map(|(_, id)| id.to_owned())
}

fn settings_hitbox_priority(id: &str) -> u8 {
    if let Some(layer) = crate::interaction::layer_for_element(id) {
        let p = layer as u8;
        if p > 0 {
            return p;
        }
    }
    if id.starts_with("sunrise-dropdown-item-")
        || id.starts_with("sunrise-overflow-item-")
        || id.starts_with("sunrise-modal-select-opt-")
    {
        4
    } else if id == "sunrise-modal-close"
        || id == "sunrise-modal-done"
        || id.starts_with("sunrise-modal-reset-")
        || id.starts_with("sunrise-modal-btn-")
        || id.starts_with("sunrise-modal-switch-")
        || id.starts_with("sunrise-modal-select-trigger-")
        || id.starts_with("sunrise-modal-slider-")
        || id.starts_with("sunrise-modal-input-")
        || id.starts_with("sunrise-plugin-setting-")
        || id.starts_with("sunrise-sdk-modal-")
    {
        3
    } else if id == "sunrise-modal-card"
        || id == "sunrise-modal-frame"
        || id == "sunrise-modal-scrim"
        || id == "sunrise-dropdown-scrim"
        || id.starts_with("sunrise-market-report-")
        || id.starts_with("sunrise-market-edit-")
        || id.starts_with("sunrise-market-copy-hash-")
        || id.starts_with("sunrise-market-menu-")
    {
        2
    } else if id.starts_with("sunrise-plugin-toggle-")
        || id.starts_with("sunrise-plugin-gear-")
        || id.starts_with("sunrise-market-gear-")
        || id.starts_with("sunrise-theme-toggle-")
        || id.starts_with("sunrise-market-more-")
        || id.starts_with("sunrise-market-install-")
        || id.starts_with("sunrise-market-uninstall-")
    {
        1
    } else {
        0
    }
}

/// The topmost Sunrise element at a point. The settings page covers the chat, so while it is
/// open nothing behind it can be hit.
pub fn hit_test_native_clickable(logical_x: f32, logical_y: f32) -> Option<String> {
    let settings_active = is_sunrise_settings_page_active();
    if settings_active && crate::native_settings::is_outside_pane(logical_x, logical_y) {
        return None;
    }
    let guard = store().read();
    let mut best: Option<(u8, f32, &str)> = None;
    for (element_id, hitbox) in &guard.hitboxes {
        let is_in_settings = is_settings_page_element(element_id);
        if is_in_settings != settings_active || (!is_in_settings && guard.is_covered(hitbox)) {
            continue;
        }
        let r = hitbox.rect;
        if logical_x < r.left || logical_x > r.right || logical_y < r.top || logical_y > r.bottom {
            continue;
        }
        if crate::interaction::is_inert(element_id)
            || crate::interaction::is_clipped_at(element_id, logical_x, logical_y)
        {
            continue;
        }
        let priority = settings_hitbox_priority(element_id);
        let area = r.width() * r.height();
        let take = match best {
            None => true,
            Some((p, a, _)) => priority > p || (priority == p && area < a),
        };
        if take {
            best = Some((priority, area, element_id.as_str()));
        }
    }
    best.map(|(_, _, id)| id.to_owned())
}

pub fn hit_test_picker_live_element(logical_x: f32, logical_y: f32) -> Option<NativeHitboxEntry> {
    let guard = store().read();
    let mut best: Option<(f32, &str, ClipRectF)> = None;
    for (element_id, &(r, _)) in &guard.picker_elements {
        if logical_x >= r.left && logical_x <= r.right && logical_y >= r.top && logical_y <= r.bottom {
            let area = r.width() * r.height();
            let take = match best {
                None => true,
                Some((best_area, _, _)) => area < best_area,
            };
            if take {
                best = Some((area, element_id.as_str(), r));
            }
        }
    }
    best.map(|(_, id, rect)| NativeHitboxEntry {
        element_id: id.to_owned(),
        rect,
    })
}

fn is_legacy_settings_union_row_id(id: &str) -> bool {
    (id.starts_with("sunrise-plugin-")
        && !id.starts_with("sunrise-plugin-toggle-")
        && !id.starts_with("sunrise-plugin-gear-")
        && !id.starts_with("sunrise-plugin-setting-"))
        || (id.starts_with("sunrise-theme-") && !id.starts_with("sunrise-theme-toggle-"))
        || id == "sunrise-telemetry-shield"
        || id == "sunrise-quickcss-drawer"
        || id == "sunrise-element-picker"
}

fn is_settings_close_id(id: &str) -> bool {
    id.contains("user-settings-close")
        || id == "us-close"
        || id == "us-close-container"
        || id == "close"
}

fn is_settings_modal_presence_id(id: &str) -> bool {
    id == "us-sunrise"
        || id.starts_with("us-sidebar")
        || id.starts_with("user-settings-")
        || id == "us-content-header"
        || id == "us-page"
        || id.starts_with("us-panel")
        || id.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID)
        || id.starts_with("sunrise-tab-")
}

/// What Discord puts over the whole window for its dialogs and its media viewer.
fn is_dialog_scrim_id(id: &str) -> bool {
    matches!(
        id,
        "modal-scrim" | "modal-center" | "mana-modal-scrim" | "profile-scrim" | "media-viewer"
    )
}

pub fn list_committed_close_hitboxes() -> Vec<NativeHitboxEntry> {
    let mut out: Vec<NativeHitboxEntry> = store()
        .read()
        .close_hitboxes
        .iter()
        .map(|(id, &(rect, _))| NativeHitboxEntry {
            element_id: id.clone(),
            rect,
        })
        .collect();
    out.sort_by(|a, b| a.element_id.cmp(&b.element_id));
    out
}

pub fn handle_passive_native_click(logical_x: f32, logical_y: f32) -> bool {
    if !is_sunrise_settings_page_active() {
        return false;
    }
    let hit_close = {
        let guard = store().read();
        guard.close_hitboxes.values().any(|&(r, _)| {
            logical_x >= r.left
                && logical_x <= r.right
                && logical_y >= r.top
                && logical_y <= r.bottom
        })
    };
    if hit_close {
        crate::native_settings::deactivate_sunrise_settings_page();
        return true;
    }
    false
}

pub fn dispatch_native_hitbox_by_id(id: &str) -> bool {
    let measured = crate::interaction::get_measured_anchor(id);
    if crate::interaction::dispatch_registered_target(id, measured) {
        return true;
    }
    if crate::native_settings::dispatch_native_settings_hit(id) {
        return true;
    }
    if let Some(btn_id) = id.strip_prefix("sunrise-chatbar-") {
        if crate::chatbar::trigger_chatbar_button_click(btn_id) {
            return true;
        }
    }
    if let Some(raw_handler) = id.strip_prefix("sunrise-click-") {
        if let Ok(handler_id) = raw_handler.parse::<HandlerId>() {
            return dispatch_plugin_click_handler(handler_id);
        }
    }
    false
}

pub fn dispatch_native_hitbox_click(logical_x: f32, logical_y: f32) -> bool {
    hit_test_native_clickable(logical_x, logical_y)
        .is_some_and(|id| dispatch_native_hitbox_id_at(&id, logical_x))
}

pub fn dispatch_native_hitbox_id_at(id: &str, logical_x: f32) -> bool {
    if let Some(rect) = crate::interaction::get_measured_anchor(id) {
        if crate::interaction::dispatch_registered_click_at(id, rect, logical_x) {
            return true;
        }
    }
    dispatch_native_hitbox_by_id(id)
}

fn visible_part(rect: ClipRectF, mask: Option<ClipRectF>) -> Option<ClipRectF> {
    let Some(mask) = mask else {
        return Some(rect);
    };
    let visible = ClipRectF::new(
        rect.left.max(mask.left),
        rect.top.max(mask.top),
        rect.right.min(mask.right),
        rect.bottom.min(mask.bottom),
    );
    (visible.left < visible.right && visible.top < visible.bottom).then_some(visible)
}

unsafe fn record_drawable_div_hitbox(
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    let _ = crate::native_settings::flush_pending_gpui_app_refresh(app);
    let picker_on = PICKER_ACTIVE_FAST.load(Ordering::Relaxed);
    let settings_active = is_sunrise_settings_page_active();
    let any_active = picker_on
        || settings_active
        || are_chatbar_buttons_active()
        || are_dom_mutations_active();

    if !any_active || (drawable_div as usize) < MIN_VALID_USER_PTR {
        return;
    }
    let state_tag = unsafe { *drawable_div };
    if state_tag != DRAWABLE_DIV_STATE_READY {
        return;
    }
    ALL_PAINTED_DIVS.fetch_add(1, Ordering::Relaxed);
    let inter_ptr =
        unsafe { *(drawable_div.add(DRAWABLE_DIV_INTERACTIVITY_OFFSET) as *const *const u8) };
    if (inter_ptr as usize) < MIN_VALID_USER_PTR {
        return;
    }
    let elem_id_ptr = unsafe { inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET) };
    let Some(id_str) = (unsafe { read_phoenix_element_id_borrowed(elem_id_ptr) }) else {
        return;
    };
    note_settings_modal_div_painted(is_settings_modal_presence_id(id_str));
    if is_dialog_scrim_id(id_str) {
        COVER_SEEN.store(true, Ordering::Relaxed);
    }
    let sunrise_key = id_str.find("sunrise-").map(|pos| &id_str[pos..]);
    let track_close = is_settings_close_id(id_str);
    let track_pane_width = settings_active
        && id_str.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID);
    let pane_anchor = if settings_active {
        crate::native_settings::pane_anchor_id(id_str)
    } else {
        None
    };
    if sunrise_key.is_none()
        && !track_close
        && !track_pane_width
        && pane_anchor.is_none()
        && !picker_on
    {
        return;
    }
    let bounds_ptr = unsafe { drawable_div.add(DRAWABLE_DIV_BOUNDS_OFFSET) as *const f32 };
    let x = unsafe { *bounds_ptr };
    let y = unsafe { *bounds_ptr.add(1) };
    let w = unsafe { *bounds_ptr.add(2) };
    let h = unsafe { *bounds_ptr.add(3) };
    if x.is_finite()
        && y.is_finite()
        && w.is_finite()
        && h.is_finite()
        && w > 0.0
        && h > 0.0
        && w < 16384.0
        && h < 16384.0
    {
        if track_pane_width && w >= 240.0 {
            crate::native_settings::record_live_settings_pane_width(w);
        }
        let rect = ClipRectF::new(x, y, x + w, y + h);
        if id_str.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID) {
            crate::interaction::record_measured_anchor(
                crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID,
                rect,
            );
        }
        if let Some(anchor) = pane_anchor {
            crate::interaction::record_measured_anchor(anchor, rect);
        }
        if let Some(key) = sunrise_key {
            crate::interaction::record_measured_anchor(key, rect);
            match visible_part(rect, crate::redraw::current_content_mask(window)) {
                Some(visible) => record_native_hitbox_for_frame(key, visible),
                None => {
                    store().write().hitboxes.remove(key);
                }
            }
        }
        if track_close {
            record_settings_close_hitbox_for_frame(id_str, rect);
        }
        if picker_on {
            record_picker_element_for_frame(id_str, rect);
        }
        PREPAINT_RECORDED_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub unsafe extern "C" fn sunrise_div_prepaint_detour(
    sret: *mut u8,
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8 {
    unsafe { record_drawable_div_hitbox(drawable_div, window, app) };

    let orig_raw = ORIG_DIV_PREPAINT.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { orig(sret, drawable_div, window, app) };
    }
    sret
}

pub unsafe extern "C" fn sunrise_stateful_div_paint_detour(
    sret: *mut u8,
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8 {
    unsafe { record_drawable_div_hitbox(drawable_div, window, app) };

    let orig_raw = ORIG_STATEFUL_DIV_PAINT.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { orig(sret, drawable_div, window, app) };
    }
    sret
}
