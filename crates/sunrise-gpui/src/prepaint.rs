use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::OnceLock;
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

#[derive(Default)]
struct PrepaintFrameStore {
    hitboxes: FxHashMap<String, (ClipRectF, u64)>,
    close_hitboxes: FxHashMap<String, (ClipRectF, u64)>,
    picker_elements: FxHashMap<String, (ClipRectF, u64)>,
    frame_gen: u64,
    settings_frame_gen: u64,
    chatbar_frame_gen: u64,
    close_frame_gen: u64,
    saw_any_div: bool,
    saw_settings_div: bool,
    saw_chatbar_div: bool,
    saw_close_div: bool,
    painted_divs_this_frame: u32,
    settings_modal_seen_this_frame: bool,
    settings_modal_ever_seen: bool,
    settings_modal_absent_frames: u32,
}

static ORIG_DIV_PREPAINT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_STATEFUL_DIV_PAINT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PICKER_ACTIVE_FAST: AtomicBool = AtomicBool::new(false);
static PREPAINT_RECORDED_HITS: AtomicU64 = AtomicU64::new(0);
static PREPAINT_STORE: OnceLock<RwLock<PrepaintFrameStore>> = OnceLock::new();
static PLUGIN_CLICK_CALLBACK: OnceLock<Mutex<Option<Box<dyn Fn(HandlerId) + Send + Sync>>>> =
    OnceLock::new();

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
    let cell = PLUGIN_CLICK_CALLBACK.get_or_init(|| Mutex::new(None));
    *cell.lock() = Some(Box::new(cb));
}

pub fn dispatch_plugin_click_handler(handler_id: HandlerId) -> bool {
    if let Some(lock) = PLUGIN_CLICK_CALLBACK.get() {
        if let Some(cb) = lock.lock().as_ref() {
            cb(handler_id);
            return true;
        }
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
    if let Some(mut guard) = store().try_write() {
        guard.saw_any_div = true;
        let is_chatbar = element_id.starts_with("sunrise-chatbar-");
        let gen_id = if is_chatbar {
            guard.saw_chatbar_div = true;
            guard.chatbar_frame_gen
        } else {
            guard.saw_settings_div = true;
            guard.settings_frame_gen
        };
        if is_legacy_settings_union_row_id(element_id) {
            if let Some((existing, existing_gen)) = guard.hitboxes.get_mut(element_id) {
                if *existing_gen == gen_id {
                    *existing = ClipRectF::new(
                        existing.left.min(rect.left),
                        existing.top.min(rect.top),
                        existing.right.max(rect.right),
                        existing.bottom.max(rect.bottom),
                    );
                    return;
                }
            }
        }
        if guard.hitboxes.len() < MAX_TRACKED_HITBOXES || guard.hitboxes.contains_key(element_id) {
            guard.hitboxes.insert(element_id.to_owned(), (rect, gen_id));
        }
    }
}

pub fn record_settings_close_hitbox_for_frame(element_id: &str, rect: ClipRectF) {
    if let Some(mut guard) = store().try_write() {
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
    if let Some(mut guard) = store().try_write() {
        guard.settings_modal_seen_this_frame = false;
        guard.settings_modal_ever_seen = false;
        guard.settings_modal_absent_frames = 0;
    }
}

pub fn note_settings_modal_div_painted(is_settings_div: bool) {
    if let Some(mut guard) = store().try_write() {
        guard.saw_any_div = true;
        guard.painted_divs_this_frame = guard.painted_divs_this_frame.saturating_add(1);
        if is_settings_div {
            guard.settings_modal_seen_this_frame = true;
        }
    }
}

pub fn on_prepaint_frame_committed() {
    let mut should_deactivate_settings = false;
    {
        let Some(mut guard) = store().try_write() else {
            return;
        };
        if !guard.saw_any_div {
            return;
        }
        let painted_count = guard.painted_divs_this_frame;
        let saw_modal = guard.settings_modal_seen_this_frame;
        let saw_settings = guard.saw_settings_div;
        let saw_chatbar = guard.saw_chatbar_div;
        let saw_close = guard.saw_close_div;
        guard.saw_any_div = false;
        guard.saw_settings_div = false;
        guard.saw_chatbar_div = false;
        guard.saw_close_div = false;
        guard.painted_divs_this_frame = 0;
        guard.settings_modal_seen_this_frame = false;
        guard.frame_gen = guard.frame_gen.saturating_add(1);
        let now_gen = guard.frame_gen;
        if saw_settings {
            guard.settings_frame_gen = guard.settings_frame_gen.saturating_add(1);
            let s_gen = guard.settings_frame_gen;
            guard.hitboxes.retain(|id, &mut (_, g)| {
                id.starts_with("sunrise-chatbar-")
                    || s_gen.saturating_sub(g) <= STALE_SETTINGS_FRAME_WINDOW
            });
        }
        if saw_chatbar {
            guard.chatbar_frame_gen = guard.chatbar_frame_gen.saturating_add(1);
            let c_gen = guard.chatbar_frame_gen;
            guard.hitboxes.retain(|id, &mut (_, g)| {
                !id.starts_with("sunrise-chatbar-")
                    || c_gen.saturating_sub(g) <= STALE_ENTRY_FRAME_WINDOW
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
            } else if guard.settings_modal_ever_seen && painted_count >= 96 {
                guard.settings_modal_absent_frames =
                    guard.settings_modal_absent_frames.saturating_add(1);
                if guard.settings_modal_absent_frames >= 3 {
                    guard.settings_modal_ever_seen = false;
                    guard.settings_modal_absent_frames = 0;
                    should_deactivate_settings = true;
                }
            }
        }
    }
    if should_deactivate_settings {
        crate::native_settings::deactivate_sunrise_settings_page();
    }
}

pub fn clear_settings_hitboxes() {
    if let Some(mut guard) = store().try_write() {
        guard.hitboxes.retain(|id, _| id.starts_with("sunrise-chatbar-"));
    }
}

pub fn remove_chatbar_hitbox(button_id: &str) {
    if let Some(mut guard) = store().try_write() {
        guard
            .hitboxes
            .remove(&format!("sunrise-chatbar-{button_id}"));
    }
}

pub fn clear_committed_hitboxes() {
    let mut guard = store().write();
    guard.hitboxes.clear();
    guard.close_hitboxes.clear();
    guard.picker_elements.clear();
    guard.saw_any_div = false;
    guard.saw_settings_div = false;
    guard.saw_chatbar_div = false;
    guard.saw_close_div = false;
    guard.painted_divs_this_frame = 0;
    guard.settings_modal_seen_this_frame = false;
    guard.settings_modal_ever_seen = false;
    guard.settings_modal_absent_frames = 0;
}

pub fn committed_hitbox_count() -> usize {
    store().read().hitboxes.len()
}

pub fn list_committed_hitboxes() -> Vec<NativeHitboxEntry> {
    let mut out: Vec<NativeHitboxEntry> = store()
        .read()
        .hitboxes
        .iter()
        .map(|(id, &(rect, _))| NativeHitboxEntry {
            element_id: id.clone(),
            rect,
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
    if guard.hitboxes.is_empty() {
        return None;
    }
    let mut best: Option<(f32, &str)> = None;
    for (element_id, &(r, _)) in &guard.hitboxes {
        let Some(btn_id) = element_id.strip_prefix("sunrise-chatbar-") else {
            continue;
        };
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

pub fn hit_test_chatbar_hover_changed(
    logical_x: f32,
    logical_y: f32,
    current_hovered: Option<&str>,
) -> Option<Option<String>> {
    if !are_chatbar_buttons_active() {
        return if current_hovered.is_some() {
            Some(None)
        } else {
            None
        };
    }
    let guard = store().read();
    let mut best: Option<(f32, &str)> = None;
    for (element_id, &(r, _)) in &guard.hitboxes {
        let Some(btn_id) = element_id.strip_prefix("sunrise-chatbar-") else {
            continue;
        };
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
    let matched = best.map(|(_, id)| id);
    if matched == current_hovered {
        None
    } else {
        Some(matched.map(str::to_owned))
    }
}

fn settings_hitbox_priority(id: &str) -> u8 {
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

pub fn hit_test_settings_hover_changed(
    logical_x: f32,
    logical_y: f32,
    current_hovered: Option<&str>,
) -> Option<Option<String>> {
    if !is_sunrise_settings_page_active() {
        return if current_hovered.is_some() {
            Some(None)
        } else {
            None
        };
    }
    let guard = store().read();
    let mut best: Option<(u8, f32, &str)> = None;
    for (element_id, &(r, _)) in &guard.hitboxes {
        if !is_settings_row_id(element_id) {
            continue;
        }
        if logical_x >= r.left && logical_x <= r.right && logical_y >= r.top && logical_y <= r.bottom {
            let prio = settings_hitbox_priority(element_id);
            let area = r.width() * r.height();
            let take = match best {
                None => true,
                Some((bp, best_area, _)) => prio > bp || (prio == bp && area < best_area),
            };
            if take {
                best = Some((prio, area, element_id.as_str()));
            }
        }
    }
    let matched = best.map(|(_, _, id)| id);
    if matched == current_hovered {
        None
    } else {
        Some(matched.map(str::to_owned))
    }
}

pub fn hit_test_native_clickable(logical_x: f32, logical_y: f32) -> Option<String> {
    let settings_active = is_sunrise_settings_page_active();
    let guard = store().read();
    if guard.hitboxes.is_empty() {
        return None;
    }
    let mut best: Option<(u8, f32, &str)> = None;
    for (element_id, &(r, _)) in &guard.hitboxes {
        if !settings_active && is_settings_row_id(element_id) {
            continue;
        }
        if logical_x >= r.left && logical_x <= r.right && logical_y >= r.top && logical_y <= r.bottom {
            let prio = settings_hitbox_priority(element_id);
            let area = r.width() * r.height();
            let take = match best {
                None => true,
                Some((bp, best_area, _)) => prio > bp || (prio == bp && area < best_area),
            };
            if take {
                best = Some((prio, area, element_id.as_str()));
            }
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

fn is_settings_row_id(id: &str) -> bool {
    id.starts_with("sunrise-")
        && !id.starts_with("sunrise-chatbar-")
        && !id.starts_with("sunrise-click-")
        && !id.starts_with("sunrise-vnode-")
        && !id.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID)
        && id != "sunrise-markdown-readme"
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
    let Some(id) = hit_test_native_clickable(logical_x, logical_y) else {
        return false;
    };
    dispatch_native_hitbox_by_id(&id)
}

unsafe fn record_drawable_div_hitbox(drawable_div: *mut u8, app: *mut c_void) {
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
    let inter_ptr =
        unsafe { *(drawable_div.add(DRAWABLE_DIV_INTERACTIVITY_OFFSET) as *const *const u8) };
    if (inter_ptr as usize) < MIN_VALID_USER_PTR {
        return;
    }
    let elem_id_ptr = unsafe { inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET) };
    let Some(id_str) = (unsafe { read_phoenix_element_id_borrowed(elem_id_ptr) }) else {
        return;
    };
    if settings_active {
        note_settings_modal_div_painted(is_settings_modal_presence_id(id_str));
    }
    let sunrise_key = id_str.find("sunrise-").map(|pos| &id_str[pos..]);
    let track_close = is_settings_close_id(id_str);
    let track_pane_width = settings_active
        && (id_str == "user-settings-content"
            || id_str == "user-settings-content-anchor"
            || id_str.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID));
    if sunrise_key.is_none() && !track_close && !track_pane_width && !picker_on {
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
        if settings_active {
            if id_str.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID) {
                crate::native_settings::record_live_settings_anchor(true, rect);
            } else if matches!(
                sunrise_key,
                Some("sunrise-filter-dropdown-trigger") | Some("sunrise-filter-mode")
            ) {
                crate::native_settings::record_live_settings_anchor(false, rect);
            } else if let Some(key) = sunrise_key {
                if let Some(pid) = key.strip_prefix("sunrise-market-more-") {
                    crate::native_settings::record_live_overflow_anchor(pid, rect);
                }
            }
        }
        if let Some(key) = sunrise_key {
            record_native_hitbox_for_frame(key, rect);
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
    unsafe { record_drawable_div_hitbox(drawable_div, app) };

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
    unsafe { record_drawable_div_hitbox(drawable_div, app) };

    let orig_raw = ORIG_STATEFUL_DIV_PAINT.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { orig(sret, drawable_div, window, app) };
    }
    sret
}
