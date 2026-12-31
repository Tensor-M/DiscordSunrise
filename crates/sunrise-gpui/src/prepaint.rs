use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sunrise_abi::HandlerId;

use crate::chatbar::are_chatbar_buttons_active;
use crate::dcomp::ClipRectF;
use crate::dom_mutations::{
    INTERACTIVITY_ELEMENT_ID_OFFSET, are_dom_mutations_active, read_phoenix_element_id_borrowed,
};
use crate::native_settings::is_sunrise_settings_page_active;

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
const FULL_RENDER_TIMEOUT: Duration = Duration::from_secs(1);
/// While the pointer rests on a Sunrise button in the chat and Discord redraws around it.
const CHAT_RECHECK_INTERVAL: Duration = Duration::from_millis(250);
/// While Discord redraws behind the open Sunrise page.
const PAGE_RECHECK_INTERVAL: Duration = Duration::from_millis(500);
/// Right after a click, which may have closed the page.
const PAGE_RECHECK_AFTER_CLICK: Duration = Duration::from_millis(80);
const CLICK_CLOSES_WITHIN: Duration = Duration::from_millis(1500);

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

/// What was painted since the last frame.
struct Painted {
    divs: u32,
    /// Also counts elements without an id.
    all_divs: u32,
    has_modal: bool,
    has_cover: bool,
    has_settings: bool,
    has_chatbar: bool,
    has_slot: bool,
    has_close: bool,
}

#[derive(Clone, Copy)]
struct StagedHitbox {
    rect: ClipRectF,
    is_over_cover: bool,
    epoch: u64,
    removed: bool,
}

#[derive(Clone, Copy)]
struct StagedRect {
    rect: ClipRectF,
    epoch: u64,
}

struct PrepaintStagingStore {
    epoch: u64,
    hitboxes: FxHashMap<String, StagedHitbox>,
    close_hitboxes: FxHashMap<String, StagedRect>,
    picker_elements: FxHashMap<String, StagedRect>,
    dirty_hitboxes: bool,
    dirty_close: bool,
    dirty_picker: bool,
}

impl PrepaintStagingStore {
    fn new() -> Self {
        Self {
            epoch: 1,
            hitboxes: FxHashMap::default(),
            close_hitboxes: FxHashMap::default(),
            picker_elements: FxHashMap::default(),
            dirty_hitboxes: false,
            dirty_close: false,
            dirty_picker: false,
        }
    }

    fn advance_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.epoch = 1;
        }
    }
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
    settings_modal_ever_seen: bool,
    settings_modal_absent_frames: u32,
    /// Discord's settings or a dialog are open on top of the chat.
    is_chat_covered: bool,
    is_pointer_in_chat: bool,
    /// Phoenix repeats the last paint of a view that did not change and says nothing when one
    /// goes away. To find out what is still on screen, everything is rendered once. This is when
    /// we asked for it.
    full_render_sent: Option<Instant>,
    full_render_done_at: Option<Instant>,
    last_click: Option<Instant>,
}

impl PrepaintFrameStore {
    fn is_full_render_running(&self) -> bool {
        self.full_render_sent
            .is_some_and(|sent| sent.elapsed() < FULL_RENDER_TIMEOUT)
    }

    /// How long to wait until everything may be rendered again.
    fn full_render_due_in(&self, interval: Duration) -> Duration {
        self.full_render_done_at
            .map_or(Duration::ZERO, |at| interval.saturating_sub(at.elapsed()))
    }

    fn take_painted(&mut self) -> Painted {
        let painted = Painted {
            divs: PAINTED_DIVS.swap(0, Ordering::Relaxed),
            all_divs: ALL_PAINTED_DIVS.swap(0, Ordering::Relaxed),
            has_modal: SETTINGS_DIV_SEEN.swap(false, Ordering::Relaxed),
            has_cover: COVER_SEEN.swap(false, Ordering::Relaxed),
            has_settings: SAW_SETTINGS_DIV.swap(false, Ordering::Relaxed),
            has_chatbar: SAW_CHATBAR_DIV.swap(false, Ordering::Relaxed),
            has_slot: SAW_SLOT_DIV.swap(false, Ordering::Relaxed),
            has_close: SAW_CLOSE_DIV.swap(false, Ordering::Relaxed),
        };
        self.is_chat_covered |= painted.has_cover;
        self.settings_modal_ever_seen |= painted.has_modal;
        painted
    }

    /// Forgets what was painted before but not this time.
    fn age_hitboxes(&mut self, painted: &Painted) {
        self.frame_gen += 1;
        let now_gen = self.frame_gen;
        if painted.has_settings {
            self.settings_frame_gen += 1;
            self.drop_stale(
                HitboxGroup::Settings,
                self.settings_frame_gen,
                STALE_SETTINGS_FRAME_WINDOW,
            );
        }
        if painted.has_chatbar {
            self.chatbar_frame_gen += 1;
            self.drop_stale(
                HitboxGroup::Chatbar,
                self.chatbar_frame_gen,
                STALE_ENTRY_FRAME_WINDOW,
            );
        }
        if painted.has_slot {
            self.slot_frame_gen += 1;
            self.drop_stale(
                HitboxGroup::Slot,
                self.slot_frame_gen,
                STALE_SLOT_FRAME_WINDOW,
            );
        }
        if painted.has_close {
            self.close_frame_gen += 1;
            let close_gen = self.close_frame_gen;
            self.close_hitboxes
                .retain(|_, &mut (_, g)| close_gen.saturating_sub(g) <= STALE_ENTRY_FRAME_WINDOW);
        }
        self.picker_elements
            .retain(|_, &mut (_, g)| now_gen.saturating_sub(g) <= STALE_ENTRY_FRAME_WINDOW);
    }

    fn drop_stale(&mut self, group: HitboxGroup, now_gen: u64, window: u64) {
        self.hitboxes.retain(|id, h| {
            hitbox_group(id) != group || now_gen.saturating_sub(h.generation) <= window
        });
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
static ALL_PAINTED_DIVS: AtomicU32 = AtomicU32::new(0);
static SETTINGS_DIV_SEEN: AtomicBool = AtomicBool::new(false);
static COVER_SEEN: AtomicBool = AtomicBool::new(false);
static SAW_ANY_DIV: AtomicBool = AtomicBool::new(false);
static SAW_SETTINGS_DIV: AtomicBool = AtomicBool::new(false);
static SAW_CHATBAR_DIV: AtomicBool = AtomicBool::new(false);
static SAW_SLOT_DIV: AtomicBool = AtomicBool::new(false);
static SAW_CLOSE_DIV: AtomicBool = AtomicBool::new(false);
/// Discord draws its popout windows as frames of their own.
static FRAME_WINDOW: AtomicUsize = AtomicUsize::new(0);
static SETTINGS_WINDOW: AtomicUsize = AtomicUsize::new(0);
/// When the next render that we asked to have later is due.
static FULL_RENDER_DUE: Mutex<Option<Instant>> = Mutex::new(None);
/// Set until the render we wait for starts to paint.
static RENDER_AWAITED: AtomicBool = AtomicBool::new(false);
/// Lock ordering: always acquire `STAGING_STORE` before `PREPAINT_STORE`.
/// Readers only lock `PREPAINT_STORE`; paint detours only lock `STAGING_STORE`.
static STAGING_STORE: OnceLock<Mutex<PrepaintStagingStore>> = OnceLock::new();
static PREPAINT_STORE: OnceLock<RwLock<PrepaintFrameStore>> = OnceLock::new();
static PLUGIN_CLICK_CALLBACK: Mutex<Option<Arc<dyn Fn(HandlerId) + Send + Sync>>> =
    Mutex::new(None);

fn staging() -> &'static Mutex<PrepaintStagingStore> {
    STAGING_STORE.get_or_init(|| Mutex::new(PrepaintStagingStore::new()))
}

fn store() -> &'static RwLock<PrepaintFrameStore> {
    PREPAINT_STORE.get_or_init(|| RwLock::new(PrepaintFrameStore::default()))
}

fn commit_staged_into(staging: &mut PrepaintStagingStore, guard: &mut PrepaintFrameStore) {
    let epoch = staging.epoch;
    if staging.dirty_hitboxes {
        for (id, staged) in &staging.hitboxes {
            if staged.epoch != epoch {
                continue;
            }
            if staged.removed {
                guard.hitboxes.remove(id.as_str());
                continue;
            }
            let gen_id = match hitbox_group(id) {
                HitboxGroup::Chatbar => guard.chatbar_frame_gen,
                HitboxGroup::Slot => guard.slot_frame_gen,
                HitboxGroup::Settings => guard.settings_frame_gen,
            };
            if let Some(existing) = guard.hitboxes.get_mut(id.as_str()) {
                existing.rect = staged.rect;
                existing.generation = gen_id;
                existing.is_over_cover = staged.is_over_cover;
            } else if guard.hitboxes.len() < MAX_TRACKED_HITBOXES {
                guard.hitboxes.insert(
                    id.clone(),
                    Hitbox {
                        rect: staged.rect,
                        generation: gen_id,
                        is_over_cover: staged.is_over_cover,
                    },
                );
            }
        }
        staging.dirty_hitboxes = false;
    }
    if staging.dirty_close {
        let close_gen = guard.close_frame_gen;
        for (id, staged) in &staging.close_hitboxes {
            if staged.epoch != epoch {
                continue;
            }
            if let Some(existing) = guard.close_hitboxes.get_mut(id.as_str()) {
                *existing = (staged.rect, close_gen);
            } else if guard.close_hitboxes.len() < 16 {
                guard
                    .close_hitboxes
                    .insert(id.clone(), (staged.rect, close_gen));
            }
        }
        staging.dirty_close = false;
    }
    if staging.dirty_picker {
        let frame_gen = guard.frame_gen;
        for (id, staged) in &staging.picker_elements {
            if staged.epoch != epoch {
                continue;
            }
            if let Some(existing) = guard.picker_elements.get_mut(id.as_str()) {
                *existing = (staged.rect, frame_gen);
            } else if guard.picker_elements.len() < MAX_TRACKED_PICKER_ELEMENTS {
                guard
                    .picker_elements
                    .insert(id.clone(), (staged.rect, frame_gen));
            }
        }
        staging.dirty_picker = false;
    }
    staging.advance_epoch();
}

fn prune_staging_to_committed(staging: &mut PrepaintStagingStore, guard: &PrepaintFrameStore) {
    if staging.hitboxes.len() != guard.hitboxes.len() {
        staging
            .hitboxes
            .retain(|id, _| guard.hitboxes.contains_key(id.as_str()));
    }
    if staging.close_hitboxes.len() != guard.close_hitboxes.len() {
        staging
            .close_hitboxes
            .retain(|id, _| guard.close_hitboxes.contains_key(id.as_str()));
    }
    if staging.picker_elements.len() != guard.picker_elements.len() {
        staging
            .picker_elements
            .retain(|id, _| guard.picker_elements.contains_key(id.as_str()));
    }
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
        let mut staging = staging().lock();
        staging.picker_elements.clear();
        staging.dirty_picker = false;
        let mut guard = store().write();
        guard.picker_elements.clear();
    }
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

pub fn record_native_hitbox_for_frame(element_id: &str, rect: ClipRectF) {
    if element_id.contains(crate::native_settings::SUNRISE_NATIVE_PAGE_HOST_ID)
        || element_id == "sunrise-markdown-readme"
        || element_id == "sunrise-chatbar-strip"
    {
        return;
    }
    SAW_ANY_DIV.store(true, Ordering::Relaxed);
    match hitbox_group(element_id) {
        HitboxGroup::Chatbar => SAW_CHATBAR_DIV.store(true, Ordering::Relaxed),
        HitboxGroup::Slot => SAW_SLOT_DIV.store(true, Ordering::Relaxed),
        HitboxGroup::Settings => SAW_SETTINGS_DIV.store(true, Ordering::Relaxed),
    }
    let is_over_cover = COVER_SEEN.load(Ordering::Relaxed);
    let mut staging = staging().lock();
    let epoch = staging.epoch;
    if let Some(existing) = staging.hitboxes.get_mut(element_id) {
        if is_legacy_settings_union_row_id(element_id)
            && existing.epoch == epoch
            && !existing.removed
        {
            existing.rect = ClipRectF::new(
                existing.rect.left.min(rect.left),
                existing.rect.top.min(rect.top),
                existing.rect.right.max(rect.right),
                existing.rect.bottom.max(rect.bottom),
            );
            staging.dirty_hitboxes = true;
            return;
        }
        existing.rect = rect;
        existing.is_over_cover = is_over_cover;
        existing.epoch = epoch;
        existing.removed = false;
        staging.dirty_hitboxes = true;
    } else if staging.hitboxes.len() < MAX_TRACKED_HITBOXES {
        staging.hitboxes.insert(
            element_id.to_owned(),
            StagedHitbox {
                rect,
                is_over_cover,
                epoch,
                removed: false,
            },
        );
        staging.dirty_hitboxes = true;
    }
}

fn remove_native_hitbox_for_frame(element_id: &str) {
    SAW_ANY_DIV.store(true, Ordering::Relaxed);
    let mut staging = staging().lock();
    let epoch = staging.epoch;
    if let Some(existing) = staging.hitboxes.get_mut(element_id) {
        existing.removed = true;
        existing.epoch = epoch;
        staging.dirty_hitboxes = true;
    }
}

pub fn record_settings_close_hitbox_for_frame(element_id: &str, rect: ClipRectF) {
    SAW_ANY_DIV.store(true, Ordering::Relaxed);
    SAW_CLOSE_DIV.store(true, Ordering::Relaxed);
    let mut staging = staging().lock();
    let epoch = staging.epoch;
    if let Some(existing) = staging.close_hitboxes.get_mut(element_id) {
        existing.rect = rect;
        existing.epoch = epoch;
        staging.dirty_close = true;
    } else if staging.close_hitboxes.len() < 16 {
        staging
            .close_hitboxes
            .insert(element_id.to_owned(), StagedRect { rect, epoch });
        staging.dirty_close = true;
    }
}

pub fn record_picker_element_for_frame(element_id: &str, rect: ClipRectF) {
    if let Some(mut staging) = staging().try_lock() {
        SAW_ANY_DIV.store(true, Ordering::Relaxed);
        let epoch = staging.epoch;
        if let Some(existing) = staging.picker_elements.get_mut(element_id) {
            existing.rect = rect;
            existing.epoch = epoch;
            staging.dirty_picker = true;
        } else if staging.picker_elements.len() < MAX_TRACKED_PICKER_ELEMENTS {
            staging
                .picker_elements
                .insert(element_id.to_owned(), StagedRect { rect, epoch });
            staging.dirty_picker = true;
        }
    }
}

pub fn reset_settings_modal_tracking() {
    SETTINGS_DIV_SEEN.store(false, Ordering::Relaxed);
    let mut guard = store().write();
    guard.settings_modal_ever_seen = false;
    guard.settings_modal_absent_frames = 0;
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
    if !SAW_ANY_DIV.load(Ordering::Relaxed)
        && ALL_PAINTED_DIVS.load(Ordering::Relaxed) == 0
        && PAINTED_DIVS.load(Ordering::Relaxed) == 0
    {
        return;
    }
    let mut is_page_closed = false;
    let mut render_all_in = None;
    let painted;
    {
        let mut staging = staging().lock();
        let mut guard = store().write();
        painted = guard.take_painted();
        let has_any = SAW_ANY_DIV.swap(false, Ordering::Relaxed);
        if !has_any && painted.all_divs == 0 && painted.divs == 0 {
            return;
        }
        commit_staged_into(&mut staging, &mut guard);
        let is_large = painted.all_divs >= MIN_FULL_FRAME_DIVS;
        let is_page_active = is_sunrise_settings_page_active();
        let is_settings_window =
            FRAME_WINDOW.load(Ordering::Relaxed) == SETTINGS_WINDOW.load(Ordering::Relaxed);
        let is_page_missing = is_page_active
            && is_settings_window
            && guard.settings_modal_ever_seen
            && !painted.has_modal;
        if painted.has_modal {
            guard.settings_modal_absent_frames = 0;
        }

        if !guard.is_full_render_running() {
            guard.full_render_sent = None;
        }
        let has_everything =
            guard.full_render_sent.is_some() && is_large && (is_settings_window || !is_page_active);
        if has_everything {
            // What was not in this frame is gone.
            guard.full_render_sent = None;
            guard.full_render_done_at = Some(Instant::now());
            guard.is_chat_covered = painted.has_cover;
            is_page_closed = is_page_missing;
            let (chatbar_gen, slot_gen) = (guard.chatbar_frame_gen, guard.slot_frame_gen);
            guard.hitboxes.retain(|id, h| match hitbox_group(id) {
                HitboxGroup::Settings => true,
                HitboxGroup::Chatbar => painted.has_chatbar && h.generation == chatbar_gen,
                HitboxGroup::Slot => painted.has_slot && h.generation == slot_gen,
            });
        } else if guard.full_render_sent.is_none() {
            if is_page_missing && crate::redraw::is_window_redraw_installed() {
                let was_clicked = guard
                    .last_click
                    .is_some_and(|at| at.elapsed() < CLICK_CLOSES_WITHIN);
                let interval = if was_clicked {
                    PAGE_RECHECK_AFTER_CLICK
                } else {
                    PAGE_RECHECK_INTERVAL
                };
                // Without a retry the page would count as open until something else redraws.
                render_all_in = Some(guard.full_render_due_in(interval));
            } else if is_page_missing && painted.divs >= MIN_FULL_FRAME_DIVS {
                guard.settings_modal_absent_frames += 1;
                is_page_closed = guard.settings_modal_absent_frames >= SETTINGS_ABSENT_FRAMES;
            } else if guard.is_pointer_in_chat
                && (is_large
                    || (painted.has_chatbar && guard.is_chat_covered && !painted.has_cover))
            {
                render_all_in =
                    Some(guard.full_render_due_in(CHAT_RECHECK_INTERVAL)).filter(Duration::is_zero);
            }
        }
        guard.age_hitboxes(&painted);
        prune_staging_to_committed(&mut staging, &guard);
    }
    if is_page_closed {
        crate::native_settings::deactivate_sunrise_settings_page();
    }
    if let Some(delay) = render_all_in {
        post_full_render(delay);
    }
    if painted.has_settings || painted.has_chatbar || painted.has_slot {
        crate::wndproc::recheck_hover_after_frame();
    }
}

/// When the pointer comes to a Sunrise button in the chat, or a lot changes while it rests
/// there, everything is rendered once to find out whether that button is still there and not
/// covered.
pub(crate) fn check_chat_hitboxes_at(logical_x: f32, logical_y: f32) {
    if !crate::redraw::is_window_redraw_installed() {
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
        if !has_entered || guard.is_full_render_running() {
            return;
        }
    }
    if !start_full_render() {
        post_full_render(Duration::ZERO);
    }
}

pub(crate) fn note_click() {
    store().write().last_click = Some(Instant::now());
}

pub(crate) fn note_pointer_left_window() {
    store().write().is_pointer_in_chat = false;
}

/// False while Phoenix is busy with its windows.
fn start_full_render() -> bool {
    if !crate::redraw::refresh_windows_now() {
        return false;
    }
    let mut staging = staging().lock();
    let mut guard = store().write();
    // What was painted before we asked does not count, even if Phoenix has yet to show it.
    let painted = guard.take_painted();
    SAW_ANY_DIV.store(false, Ordering::Relaxed);
    commit_staged_into(&mut staging, &mut guard);
    guard.age_hitboxes(&painted);
    prune_staging_to_committed(&mut staging, &guard);
    guard.full_render_sent = Some(Instant::now());
    await_render();
    true
}

pub(crate) fn await_render() {
    RENDER_AWAITED.store(true, Ordering::Relaxed);
}

/// Usually a commit tells us that a frame is complete, but Phoenix only commits when one of its
/// layers changes. That can be a second away.
fn finish_awaited_render_after_paint() {
    if !RENDER_AWAITED.load(Ordering::Relaxed) || !RENDER_AWAITED.swap(false, Ordering::Relaxed) {
        return;
    }
    if let Some(hwnd) = crate::wndproc::subclassed_hwnd() {
        let _ = crate::wndproc::post_ui_thread_task(hwnd, |_| on_prepaint_frame_committed());
    }
}

fn post_full_render(delay: Duration) {
    let Some(hwnd) = crate::wndproc::subclassed_hwnd() else {
        return;
    };
    let due = Instant::now() + delay;
    {
        let mut next = FULL_RENDER_DUE.lock();
        if next.is_some_and(|next| next <= due) {
            return;
        }
        *next = Some(due);
    }
    let is_posted = crate::wndproc::post_ui_thread_task_after(hwnd, delay, move |_| {
        {
            let mut next = FULL_RENDER_DUE.lock();
            // An earlier one has taken its place.
            if *next != Some(due) {
                return;
            }
            *next = None;
        }
        let is_needed = is_sunrise_settings_page_active() || store().read().is_pointer_in_chat;
        if is_needed && !start_full_render() {
            post_full_render(PAGE_RECHECK_INTERVAL);
        }
    });
    if !is_posted {
        *FULL_RENDER_DUE.lock() = None;
    }
}

pub fn expect_full_frame_for_tests() {
    store().write().full_render_sent = Some(Instant::now());
    ALL_PAINTED_DIVS.store(MIN_FULL_FRAME_DIVS, Ordering::Relaxed);
}

/// Only for leaving the settings page. While it is open its hitboxes are replaced as it paints;
/// clearing them earlier would drop clicks until the next frame.
pub fn clear_settings_hitboxes() {
    let mut staging = staging().lock();
    staging
        .hitboxes
        .retain(|id, _| hitbox_group(id) != HitboxGroup::Settings);
    SAW_SETTINGS_DIV.store(false, Ordering::Relaxed);
    store()
        .write()
        .hitboxes
        .retain(|id, _| hitbox_group(id) != HitboxGroup::Settings);
}

pub fn remove_chatbar_hitbox(button_id: &str) {
    let key = format!("sunrise-chatbar-{button_id}");
    let mut staging = staging().lock();
    staging.hitboxes.remove(&key);
    store().write().hitboxes.remove(&key);
}

pub fn clear_committed_hitboxes() {
    let mut staging = staging().lock();
    staging.hitboxes.clear();
    staging.close_hitboxes.clear();
    staging.picker_elements.clear();
    staging.dirty_hitboxes = false;
    staging.dirty_close = false;
    staging.dirty_picker = false;
    staging.advance_epoch();
    let mut guard = store().write();
    guard.hitboxes.clear();
    guard.close_hitboxes.clear();
    guard.picker_elements.clear();
    guard.settings_modal_ever_seen = false;
    guard.settings_modal_absent_frames = 0;
    guard.is_chat_covered = false;
    guard.is_pointer_in_chat = false;
    guard.full_render_sent = None;
    guard.full_render_done_at = None;
    SAW_ANY_DIV.store(false, Ordering::Relaxed);
    SAW_SETTINGS_DIV.store(false, Ordering::Relaxed);
    SAW_CHATBAR_DIV.store(false, Ordering::Relaxed);
    SAW_SLOT_DIV.store(false, Ordering::Relaxed);
    SAW_CLOSE_DIV.store(false, Ordering::Relaxed);
    PAINTED_DIVS.store(0, Ordering::Relaxed);
    ALL_PAINTED_DIVS.store(0, Ordering::Relaxed);
    SETTINGS_DIV_SEEN.store(false, Ordering::Relaxed);
    COVER_SEEN.store(false, Ordering::Relaxed);
    FRAME_WINDOW.store(0, Ordering::Relaxed);
    SETTINGS_WINDOW.store(0, Ordering::Relaxed);
}

pub(crate) fn has_hitbox(element_id: &str) -> bool {
    store().read().hitboxes.contains_key(element_id)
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

pub fn visit_committed_bounds(mut f: impl FnMut(&str, ClipRectF)) {
    let guard = store().read();
    for (id, &(rect, _)) in &guard.picker_elements {
        f(id.as_str(), rect);
    }
    for (id, hitbox) in &guard.hitboxes {
        f(id.as_str(), hitbox.rect);
    }
    for (id, &(rect, _)) in &guard.close_hitboxes {
        f(id.as_str(), rect);
    }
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
        || id == "sunrise-modal-cancel"
        || id == "sunrise-modal-install"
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
    let is_page_open = is_sunrise_settings_page_active();
    if is_page_open && crate::native_settings::is_outside_pane(logical_x, logical_y) {
        return None;
    }
    let settings_active = is_page_open || crate::native_settings::is_window_dialog_open();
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
    FRAME_WINDOW.store(window as usize, Ordering::Relaxed);
    finish_awaited_render_after_paint();
    let inter_ptr =
        unsafe { *(drawable_div.add(DRAWABLE_DIV_INTERACTIVITY_OFFSET) as *const *const u8) };
    if (inter_ptr as usize) < MIN_VALID_USER_PTR {
        return;
    }
    let elem_id_ptr = unsafe { inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET) };
    let Some(id_str) = (unsafe { read_phoenix_element_id_borrowed(elem_id_ptr) }) else {
        return;
    };
    let width = unsafe { *(drawable_div.add(DRAWABLE_DIV_BOUNDS_OFFSET + 8) as *const f32) };
    if crate::narrow::measure(id_str, width, window) {
        return;
    }
    let is_settings_div = is_settings_modal_presence_id(id_str);
    if is_settings_div {
        SETTINGS_WINDOW.store(window as usize, Ordering::Relaxed);
    }
    note_settings_modal_div_painted(is_settings_div);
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
            crate::native_settings::record_live_settings_pane_width(crate::zoom::unzoomed(w));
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
                None => remove_native_hitbox_for_frame(key),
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

unsafe fn measure_scroll_box(drawable_div: *const u8) {
    if !crate::smooth_scroll::has_boxes()
        || (drawable_div as usize) < MIN_VALID_USER_PTR
        || unsafe { *drawable_div } != DRAWABLE_DIV_STATE_READY
    {
        return;
    }
    unsafe {
        let inter_ptr = *(drawable_div.add(DRAWABLE_DIV_INTERACTIVITY_OFFSET) as *const *const u8);
        let height = *(drawable_div.add(DRAWABLE_DIV_BOUNDS_OFFSET + 12) as *const f32);
        crate::smooth_scroll::measure_box(inter_ptr, height);
    }
}

pub unsafe extern "C" fn sunrise_div_prepaint_detour(
    sret: *mut u8,
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_div_prepaint_detour",
        {
            unsafe { record_drawable_div_hitbox(drawable_div, window, app) };
            unsafe { measure_scroll_box(drawable_div) };

            let orig_raw = ORIG_DIV_PREPAINT.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(sret, drawable_div, window, app) };
            }
            sret
        },
        fallback => {
            let orig_raw = ORIG_DIV_PREPAINT.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(sret, drawable_div, window, app) }
            } else {
                sret
            }
        },
    )
}

pub unsafe extern "C" fn sunrise_stateful_div_paint_detour(
    sret: *mut u8,
    drawable_div: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_stateful_div_paint_detour",
        {
            unsafe { record_drawable_div_hitbox(drawable_div, window, app) };

            let orig_raw = ORIG_STATEFUL_DIV_PAINT.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(sret, drawable_div, window, app) };
            }
            sret
        },
        fallback => {
            let orig_raw = ORIG_STATEFUL_DIV_PAINT.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnDrawableDivPrepaint = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(sret, drawable_div, window, app) }
            } else {
                sret
            }
        },
    )
}
