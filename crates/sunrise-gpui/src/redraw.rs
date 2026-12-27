//! Redraw requests against Phoenix's own GPUI windows.
//!
//! GPUI only draws a frame when something asked for one: a dirty window, a queued
//! next-frame callback or a forced present. Waking the platform is not enough, and a dirty
//! window does not re-render a cached view unless that view (or the whole window) was
//! invalidated. Everything here goes through the two functions Phoenix itself uses:
//!
//! * `Window::refresh` marks the window dirty and re-renders every view. Used for page changes.
//! * `on_next_frame(notify view)` re-renders one view on the next frame. Used for hover,
//!   presses and to keep animations running, the way Mana does it.

use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use sunrise_abi::{
    LocatorTable, OFF_APP_PENDING_UPDATES, OFF_APP_WINDOWS, OFF_INVALIDATOR_DIRTY,
    OFF_WINDOW_CONTENT_MASK_LEN, OFF_WINDOW_INVALIDATOR, OFF_WINDOW_VIEW_STACK_LEN,
    RVA_APP_BORROW_DROP, RVA_APP_FINISH_UPDATE, RVA_WINDOW_NOTIFY_NEXT_FRAME, RVA_WINDOW_REFRESH,
};

use crate::dcomp::ClipRectF;

const MIN_VALID_USER_PTR: usize = 0x10000;
const MAX_VALID_USER_PTR: usize = 0x7FFF_FFFE_FFFF;
const RC_REFCELL_BORROW_OFFSET: usize = 0x10;
const APP_CELL_BORROW_BACK_OFFSET: usize = 8;
const WINDOW_LIST_STRIDE: usize = 16;
const MAX_WINDOWS: usize = 256;
const MAX_VIEW_STACK: usize = 4096;
const MAX_CONTENT_MASKS: usize = 4096;
const MAX_VIEWS_PER_SURFACE: usize = 32;
const SECOND_REDRAW: Duration = Duration::from_millis(50);
const WAKE_RETRY: Duration = Duration::from_millis(50);
const WAKE_IS_LOST: Duration = Duration::from_secs(2);

pub type FnWindowRefresh = unsafe extern "C" fn(window: *mut c_void);
pub type FnWindowNotifyNextFrame =
    unsafe extern "C" fn(window: *mut c_void, view_index: u32, view_generation: u32);

static WINDOW_REFRESH_FN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static WINDOW_NOTIFY_NEXT_FRAME_FN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static WINDOW_INVALIDATOR_OFFSET: AtomicUsize = AtomicUsize::new(0);
static INVALIDATOR_DIRTY_OFFSET: AtomicUsize = AtomicUsize::new(0);
static WINDOW_VIEW_STACK_LEN_OFFSET: AtomicUsize = AtomicUsize::new(0);
static WINDOW_CONTENT_MASK_LEN_OFFSET: AtomicUsize = AtomicUsize::new(0);
static APP_WINDOWS_OFFSET: AtomicUsize = AtomicUsize::new(0);

/// A place in Phoenix that Sunrise renders into. Each keeps its own list of host views so a
/// hover on the settings page does not re-render the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedrawSurface {
    SettingsPage,
    Chatbar,
    PluginSlots,
}

const SURFACE_COUNT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HostView {
    window: usize,
    index: u32,
    generation: u32,
}

static SURFACE_VIEWS: Mutex<[Vec<HostView>; SURFACE_COUNT]> =
    Mutex::new([Vec::new(), Vec::new(), Vec::new()]);

static SECOND_REDRAW_IS_PLANNED: AtomicBool = AtomicBool::new(false);
static WAKE_UPS: Mutex<Vec<(HostView, Instant)>> = Mutex::new(Vec::new());

pub fn install_window_redraw_from_locators(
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
    let offset = |key: &str, max: usize| locators.offset(key).filter(|o| *o >= 8 && *o < max);

    let (Some(refresh), Some(notify), Some(invalidator), Some(dirty), Some(stack_len), Some(windows)) = (
        function(RVA_WINDOW_REFRESH),
        function(RVA_WINDOW_NOTIFY_NEXT_FRAME),
        offset(OFF_WINDOW_INVALIDATOR, 0x20000),
        offset(OFF_INVALIDATOR_DIRTY, 0x1000),
        offset(OFF_WINDOW_VIEW_STACK_LEN, 0x20000),
        offset(OFF_APP_WINDOWS, 0x4000),
    ) else {
        return;
    };
    WINDOW_INVALIDATOR_OFFSET.store(invalidator, Ordering::Release);
    INVALIDATOR_DIRTY_OFFSET.store(dirty, Ordering::Release);
    WINDOW_VIEW_STACK_LEN_OFFSET.store(stack_len, Ordering::Release);
    APP_WINDOWS_OFFSET.store(windows, Ordering::Release);
    WINDOW_CONTENT_MASK_LEN_OFFSET.store(
        offset(OFF_WINDOW_CONTENT_MASK_LEN, 0x20000).unwrap_or(0),
        Ordering::Release,
    );
    WINDOW_REFRESH_FN.store(refresh as *mut c_void, Ordering::Release);
    WINDOW_NOTIFY_NEXT_FRAME_FN.store(notify as *mut c_void, Ordering::Release);
}

pub fn clear_window_redraw_for_tests() {
    WINDOW_REFRESH_FN.store(std::ptr::null_mut(), Ordering::Release);
    WINDOW_NOTIFY_NEXT_FRAME_FN.store(std::ptr::null_mut(), Ordering::Release);
    WINDOW_CONTENT_MASK_LEN_OFFSET.store(0, Ordering::Release);
    for views in SURFACE_VIEWS.lock().iter_mut() {
        views.clear();
    }
}

pub fn is_window_redraw_installed() -> bool {
    !WINDOW_REFRESH_FN.load(Ordering::Acquire).is_null()
        && !WINDOW_NOTIFY_NEXT_FRAME_FN.load(Ordering::Acquire).is_null()
}

pub(crate) fn is_plausible_ptr(addr: usize) -> bool {
    (MIN_VALID_USER_PTR..=MAX_VALID_USER_PTR).contains(&addr) && addr % 8 == 0
}

pub(crate) unsafe fn read_at<T: Copy>(base: usize, offset: usize) -> T {
    unsafe { std::ptr::read_unaligned((base + offset) as *const T) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowSlot {
    index: usize,
    version: u32,
    window: usize,
}

/// Where the App keeps its windows, and how many places there are.
fn window_list(app: usize) -> Option<(usize, usize)> {
    let list_offset = APP_WINDOWS_OFFSET.load(Ordering::Acquire);
    if !is_plausible_ptr(app) || list_offset == 0 {
        return None;
    }
    let entries: usize = unsafe { read_at(app, list_offset) };
    let len: usize = unsafe { read_at(app, list_offset + 8) };
    (is_plausible_ptr(entries) && (1..=MAX_WINDOWS).contains(&len)).then_some((entries, len))
}

/// Windows that are open and not being updated right now. Empty while an App update is on the
/// stack, because Phoenix takes a window out of the list while it works on it.
fn live_window_slots() -> Vec<WindowSlot> {
    let app = crate::seams::latest_gpui_app_ptr() as usize;
    let Some((entries, len)) = window_list(app) else {
        return Vec::new();
    };
    let borrow: isize = unsafe { read_at(app - APP_CELL_BORROW_BACK_OFFSET, 0) };
    if borrow != 0 {
        return Vec::new();
    }
    (0..len)
        .filter_map(|index| {
            let slot = entries + index * WINDOW_LIST_STRIDE;
            let window: usize = unsafe { read_at(slot, 0) };
            let version: u32 = unsafe { read_at(slot, 8) };
            (version & 1 == 1 && is_plausible_ptr(window)).then_some(WindowSlot {
                index,
                version,
                window,
            })
        })
        .collect()
}

fn live_windows() -> Vec<usize> {
    live_window_slots().iter().map(|slot| slot.window).collect()
}

#[derive(Clone, Copy)]
pub(crate) struct AppUpdateBindings {
    pub pending_updates_off: usize,
    pub finish_update: unsafe extern "C" fn(app: *mut c_void),
    /// Also wakes the tasks that found the App borrowed.
    pub drop_borrow: unsafe extern "C" fn(guard: *const AppRefMut),
}

impl AppUpdateBindings {
    pub fn from_locators(
        module_base: usize,
        locators: &LocatorTable,
        wrap: impl Fn(usize) -> Option<usize>,
    ) -> Option<Self> {
        let function = |key: &str| {
            locators
                .rva(key)
                .filter(|rva| *rva > 0)
                .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
        };
        let pending_updates_off = locators.offset(OFF_APP_PENDING_UPDATES)?;
        let finish_update = function(RVA_APP_FINISH_UPDATE)?;
        let drop_borrow = function(RVA_APP_BORROW_DROP)?;
        Some(unsafe {
            Self {
                pending_updates_off,
                finish_update: std::mem::transmute::<
                    usize,
                    unsafe extern "C" fn(*mut c_void),
                >(finish_update),
                drop_borrow: std::mem::transmute::<
                    usize,
                    unsafe extern "C" fn(*const AppRefMut),
                >(drop_borrow),
            }
        })
    }
}

/// Rust's `RefMut<App>`.
#[repr(C)]
pub(crate) struct AppRefMut {
    app: *mut c_void,
    borrow: *mut isize,
}

/// Discord's pop-out windows do not have this element.
pub(crate) const MAIN_WINDOW_ELEMENT: &str = "rail";
static MAIN_WINDOW: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn note_main_window(window: *mut c_void) {
    MAIN_WINDOW.store(window as usize, Ordering::Relaxed);
}

/// None while Discord is busy with an update.
pub(crate) fn main_window() -> Option<usize> {
    let windows = live_windows();
    let seen = MAIN_WINDOW.load(Ordering::Relaxed);
    let is_open = windows.contains(&seen);
    if is_open { Some(seen) } else { windows.first().copied() }
}

/// Runs `update` with Discord's main window and its App the way GPUI does it: the App is
/// borrowed, and what the update caused is handled once it is over. False while Discord is busy
/// with an update of its own. True even if `update` panics, so that nobody runs it again.
pub(crate) fn with_app_update(
    bindings: AppUpdateBindings,
    update: impl FnOnce(*mut c_void, *mut c_void),
) -> bool {
    if !is_window_redraw_installed() || !crate::wndproc::is_on_ui_thread() {
        return false;
    }
    // Empty as well while the App is borrowed.
    let windows = live_windows();
    let hosts_sunrise = SURFACE_VIEWS
        .lock()
        .iter()
        .flatten()
        .rev()
        .map(|view| view.window)
        .find(|window| windows.contains(window));
    let Some(window) = hosts_sunrise.or_else(|| windows.first().copied()) else {
        return false;
    };
    let app = crate::seams::latest_gpui_app_ptr();
    // This may close the window.
    unsafe {
        run_caught_app_update("with_app_update", bindings, app, || {
            update(window as *mut c_void, app);
        })
    }
}

/// Like `with_app_update`, but for one window. It is out of the App's list for as long as the
/// update takes, which is how GPUI keeps an update from starting another one for the same window.
/// False while Discord is busy, and if the window is gone.
pub(crate) fn with_window_update(
    bindings: AppUpdateBindings,
    window: usize,
    update: impl FnOnce(*mut c_void, *mut c_void),
) -> bool {
    if !is_window_redraw_installed() || !crate::wndproc::is_on_ui_thread() {
        return false;
    }
    let slots = live_window_slots();
    let Some(slot) = slots.into_iter().find(|slot| slot.window == window) else {
        return false;
    };
    let app = crate::seams::latest_gpui_app_ptr();
    unsafe {
        run_caught_app_update("with_window_update", bindings, app, || {
            let _window_guard = WindowSlotGuard::evict(app, slot);
            update(window as *mut c_void, app);
        })
    }
}

/// RAII guard that evicts a window from the App's window list and restores it on drop,
/// including during panic unwinding, while the outer `AppBorrowGuard` still holds the borrow.
struct WindowSlotGuard {
    app: *mut c_void,
    slot: WindowSlot,
}

impl WindowSlotGuard {
    unsafe fn evict(app: *mut c_void, slot: WindowSlot) -> Self {
        unsafe { replace_window(app, slot, slot.window, 0) };
        Self { app, slot }
    }
}

impl Drop for WindowSlotGuard {
    fn drop(&mut self) {
        unsafe { replace_window(self.app, self.slot, 0, self.slot.window) };
    }
}

/// The list may have moved since `slot` was read.
unsafe fn replace_window(app: *mut c_void, slot: WindowSlot, from: usize, to: usize) {
    let Some((entries, _)) = window_list(app as usize).filter(|(_, len)| slot.index < *len) else {
        return;
    };
    let at = entries + slot.index * WINDOW_LIST_STRIDE;
    unsafe {
        if read_at::<u32>(at, 8) == slot.version && read_at::<usize>(at, 0) == from {
            *(at as *mut usize) = to;
        }
    }
}

/// RAII guard that owns the exclusive `RefCell<App>` borrow acquired by `update_app`.
///
/// On normal completion (`completed == true`), runs `finish_update` then `drop_borrow`.
/// On panic unwind (`completed == false`), skips `finish_update` so host state is not processed
/// half-mutated, restores `*pending_updates`, and releases the borrow via `drop_borrow`.
struct AppBorrowGuard {
    bindings: AppUpdateBindings,
    app: *mut c_void,
    borrow: *mut isize,
    pending_updates: *mut usize,
    prev_pending_updates: usize,
    completed: bool,
}

impl Drop for AppBorrowGuard {
    fn drop(&mut self) {
        unsafe {
            if self.completed {
                (self.bindings.finish_update)(self.app);
            } else {
                *self.pending_updates = self.prev_pending_updates;
            }
            (self.bindings.drop_borrow)(&AppRefMut {
                app: self.app,
                borrow: self.borrow,
            });
        }
    }
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "<non-string panic payload>"
    }
}

#[cold]
#[inline(never)]
fn log_caught_update_panic(boundary: &'static str, payload: Box<dyn std::any::Any + Send>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let message = panic_payload_message(payload.as_ref());
        tracing::error!(
            boundary,
            panic = message,
            "GPUI redraw update callback panicked; restored host borrow state"
        );
        drop(payload);
    }));
}

unsafe fn run_caught_app_update(
    boundary: &'static str,
    bindings: AppUpdateBindings,
    app: *mut c_void,
    update: impl FnOnce(),
) -> bool {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        update_app(bindings, app, update)
    })) {
        Ok(ran) => ran,
        Err(payload) => {
            log_caught_update_panic(boundary, payload);
            true
        }
    }
}

/// Borrows `app` exclusively for the duration of `update`.
/// Returns `false` without invoking `update` if `app` is invalid or already borrowed.
unsafe fn update_app(
    bindings: AppUpdateBindings,
    app: *mut c_void,
    update: impl FnOnce(),
) -> bool {
    if !is_plausible_ptr(app as usize) {
        return false;
    }
    let borrow = (app as usize - APP_CELL_BORROW_BACK_OFFSET) as *mut isize;
    if unsafe { *borrow } != 0 {
        return false;
    }
    let pending_updates = (app as usize + bindings.pending_updates_off) as *mut usize;
    let prev_pending_updates = unsafe {
        *borrow = -1;
        let prev = *pending_updates;
        *pending_updates = prev.saturating_add(1);
        prev
    };
    let mut guard = AppBorrowGuard {
        bindings,
        app,
        borrow,
        pending_updates,
        prev_pending_updates,
        completed: false,
    };
    update();
    guard.completed = true;
    drop(guard);
    true
}

/// `Window::refresh` ignores the call while the window is laying out or painting, and panics if
/// its state is borrowed.
fn can_refresh(window: usize) -> bool {
    let inner: usize =
        unsafe { read_at(window, WINDOW_INVALIDATOR_OFFSET.load(Ordering::Acquire)) };
    if !is_plausible_ptr(inner) {
        return false;
    }
    let borrow: isize = unsafe { read_at(inner, RC_REFCELL_BORROW_OFFSET) };
    let draw_phase: u8 =
        unsafe { read_at(inner, INVALIDATOR_DIRTY_OFFSET.load(Ordering::Acquire) - 1) };
    borrow == 0 && !matches!(draw_phase, 1 | 2)
}

/// Re-renders every view of every open window. Returns true only if a window was really marked
/// dirty, so callers can fall back to a queued refresh.
pub fn refresh_windows_now() -> bool {
    if !is_window_redraw_installed() || !crate::wndproc::is_on_ui_thread() {
        return false;
    }
    let refresh: FnWindowRefresh =
        unsafe { std::mem::transmute(WINDOW_REFRESH_FN.load(Ordering::Acquire)) };
    let mut refreshed = false;
    for window in live_windows() {
        if can_refresh(window) {
            unsafe { refresh(window as *mut c_void) };
            schedule_frame(window);
            refreshed = true;
        }
    }
    refreshed
}

/// A dirty window is drawn with the next frame, but `Window::refresh` does not ask for one. If
/// nothing in Phoenix moves, that is up to a second away.
fn schedule_frame(window: usize) {
    let view = SURFACE_VIEWS
        .lock()
        .iter()
        .flatten()
        .find(|view| view.window == window)
        .copied();
    if let Some(view) = view {
        notify_on_next_frame(view);
    }
}

fn current_view(window: *mut c_void) -> Option<HostView> {
    if !is_window_redraw_installed()
        || !is_plausible_ptr(window as usize)
        || !crate::wndproc::is_on_ui_thread()
    {
        return None;
    }
    let len_offset = WINDOW_VIEW_STACK_LEN_OFFSET.load(Ordering::Acquire);
    let len: usize = unsafe { read_at(window as usize, len_offset) };
    let stack: usize = unsafe { read_at(window as usize, len_offset - 8) };
    if len == 0 || len > MAX_VIEW_STACK || !is_plausible_ptr(stack) {
        return None;
    }
    let top = stack + (len - 1) * 8;
    Some(HostView {
        window: window as usize,
        index: unsafe { read_at(top, 0) },
        generation: unsafe { read_at(top, 4) },
    })
}

/// Call while an element paints. The part of the window that its parents leave visible, or None
/// if nothing cuts it.
pub(crate) fn current_content_mask(window: *mut c_void) -> Option<ClipRectF> {
    let len_offset = WINDOW_CONTENT_MASK_LEN_OFFSET.load(Ordering::Acquire);
    if len_offset == 0 || !is_plausible_ptr(window as usize) {
        return None;
    }
    let len: usize = unsafe { read_at(window as usize, len_offset) };
    let masks: usize = unsafe { read_at(window as usize, len_offset - 8) };
    let is_stack = (1..=MAX_CONTENT_MASKS).contains(&len)
        && (MIN_VALID_USER_PTR..=MAX_VALID_USER_PTR).contains(&masks);
    if !is_stack {
        return None;
    }
    let [x, y, width, height]: [f32; 4] =
        unsafe { read_at(masks, (len - 1) * std::mem::size_of::<[f32; 4]>()) };
    let is_rect = [x, y, width, height].iter().all(|v| v.is_finite()) && width >= 0.0 && height >= 0.0;
    is_rect.then(|| ClipRectF::new(x, y, x + width, y + height))
}

fn notify_on_next_frame(view: HostView) {
    let notify: FnWindowNotifyNextFrame =
        unsafe { std::mem::transmute(WINDOW_NOTIFY_NEXT_FRAME_FN.load(Ordering::Acquire)) };
    unsafe { notify(view.window as *mut c_void, view.index, view.generation) };
}

/// Call while a view is rendering, with the window that view got. Re-renders the same view on
/// the next frame. An animation calls this once per rendered frame until it settles.
pub fn request_next_frame(window: *mut c_void) -> bool {
    match current_view(window) {
        Some(view) => {
            notify_on_next_frame(view);
            true
        }
        None => false,
    }
}

pub fn request_frame_after(window: *mut c_void, delay: Duration) {
    let (Some(view), Some(hwnd)) = (current_view(window), crate::wndproc::subclassed_hwnd()) else {
        return;
    };
    let now = Instant::now();
    if is_first_wake_up(&mut WAKE_UPS.lock(), view, now, now + delay) {
        crate::wndproc::post_ui_thread_task_after(hwnd, delay, |_| wake_due_views());
    }
}

fn is_first_wake_up(
    wake_ups: &mut Vec<(HostView, Instant)>,
    view: HostView,
    now: Instant,
    due: Instant,
) -> bool {
    wake_ups.retain(|(_, at)| *at + WAKE_IS_LOST > now);
    match wake_ups.iter_mut().find(|(known, _)| *known == view) {
        Some((_, at)) if *at <= due => return false,
        Some((_, at)) => *at = due,
        None => wake_ups.push((view, due)),
    }
    true
}

fn wake_due_views() {
    let now = Instant::now();
    let is_waiting = {
        let mut wake_ups = WAKE_UPS.lock();
        wake_ups.retain(|(_, at)| *at + WAKE_IS_LOST > now);
        !wake_ups.is_empty()
    };
    let open = live_windows();
    if open.is_empty() && is_waiting {
        if let Some(hwnd) = crate::wndproc::subclassed_hwnd() {
            crate::wndproc::post_ui_thread_task_after(hwnd, WAKE_RETRY, |_| wake_due_views());
        }
        return;
    }
    let due: Vec<_> = WAKE_UPS
        .lock()
        .extract_if(.., |(_, at)| *at <= now)
        .collect();
    for (view, _) in due {
        if open.contains(&view.window) {
            notify_on_next_frame(view);
        }
    }
}

/// Call while a view is rendering. Remembers it as a host of `surface`, so input handlers can
/// re-render just that view later.
pub fn record_surface_view(surface: RedrawSurface, window: *mut c_void) {
    let Some(view) = current_view(window) else {
        return;
    };
    let mut surfaces = SURFACE_VIEWS.lock();
    let views = &mut surfaces[surface as usize];
    if views.last() == Some(&view) {
        return;
    }
    views.retain(|v| *v != view);
    if views.len() >= MAX_VIEWS_PER_SURFACE {
        views.remove(0);
    }
    views.push(view);
}

pub fn redraw_with_new_sizes() {
    crate::settings_shell::invalidate_phoenix_window();
    let Some(hwnd) = crate::wndproc::subclassed_hwnd() else {
        return;
    };
    if SECOND_REDRAW_IS_PLANNED.swap(true, Ordering::AcqRel) {
        return;
    }
    let is_planned = crate::wndproc::post_ui_thread_task_after(hwnd, SECOND_REDRAW, |_| {
        SECOND_REDRAW_IS_PLANNED.store(false, Ordering::Release);
        crate::settings_shell::invalidate_phoenix_window();
    });
    if !is_planned {
        SECOND_REDRAW_IS_PLANNED.store(false, Ordering::Release);
    }
}

pub fn forget_surface_views(surface: RedrawSurface) {
    SURFACE_VIEWS.lock()[surface as usize].clear();
}

pub(crate) fn view_being_drawn(window: *mut c_void) -> Option<HostView> {
    current_view(window)
}

pub(crate) fn redraw_views_with_new_sizes(views: &[HostView]) {
    if views.is_empty() {
        return;
    }
    if !notify_views_now(views) {
        return redraw_with_new_sizes();
    }
    let Some(hwnd) = crate::wndproc::subclassed_hwnd() else {
        return;
    };
    let now = Instant::now();
    if plan_wake_ups(&mut WAKE_UPS.lock(), views, now, now + SECOND_REDRAW) {
        crate::wndproc::post_ui_thread_task_after(hwnd, SECOND_REDRAW, |_| wake_due_views());
    }
}

fn plan_wake_ups(
    wake_ups: &mut Vec<(HostView, Instant)>,
    views: &[HostView],
    now: Instant,
    due: Instant,
) -> bool {
    let new = views.iter().filter(|view| is_first_wake_up(wake_ups, **view, now, due));
    new.count() > 0
}

fn notify_surface_now(surface: RedrawSurface) -> bool {
    let views = SURFACE_VIEWS.lock()[surface as usize].clone();
    notify_views_now(&views)
}

fn notify_views_now(views: &[HostView]) -> bool {
    if views.is_empty()
        || !is_window_redraw_installed()
        || !crate::wndproc::is_on_ui_thread()
    {
        return false;
    }
    let open = live_windows();
    if open.is_empty() {
        return false;
    }
    let mut notified = false;
    for view in views {
        if open.contains(&view.window) {
            notify_on_next_frame(*view);
            notified = true;
        }
    }
    notified
}

/// Re-renders the views hosting `surface`, or everything if they are not known.
pub fn redraw_surface(surface: RedrawSurface) {
    if !notify_surface_now(surface) {
        crate::settings_shell::invalidate_phoenix_window();
    }
}

/// Re-renders every view Sunrise draws into.
pub fn redraw_sunrise_views() -> bool {
    let mut notified = false;
    for surface in [
        RedrawSurface::SettingsPage,
        RedrawSurface::Chatbar,
        RedrawSurface::PluginSlots,
    ] {
        notified |= notify_surface_now(surface);
    }
    notified || refresh_windows_now()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    static GLOBAL_REDRAW_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[repr(C)]
    struct FakeWindowSlotEntry {
        window: usize,
        version: u32,
        _pad: u32,
    }

    const _: () = assert!(std::mem::size_of::<FakeWindowSlotEntry>() == WINDOW_LIST_STRIDE);

    #[repr(C)]
    struct FakeAppPayload {
        pending_updates: usize,
        windows_ptr: usize,
        windows_len: usize,
    }

    #[repr(C)]
    struct FakeAppCell {
        borrow: isize,
        app: FakeAppPayload,
    }

    const FAKE_PENDING_UPDATES_OFF: usize = std::mem::offset_of!(FakeAppPayload, pending_updates);
    const FAKE_APP_WINDOWS_OFF: usize = std::mem::offset_of!(FakeAppPayload, windows_ptr);

    struct MockRecorder {
        events: Vec<&'static str>,
        window_ptr_at_drop_borrow: Option<usize>,
        watched_slot_ptr: *const usize,
    }

    impl MockRecorder {
        const fn new() -> Self {
            Self {
                events: Vec::new(),
                window_ptr_at_drop_borrow: None,
                watched_slot_ptr: std::ptr::null(),
            }
        }
    }

    thread_local! {
        static MOCK_RECORDER: RefCell<MockRecorder> = const { RefCell::new(MockRecorder::new()) };
    }

    fn reset_mock_recorder(watched_slot_ptr: *const usize) {
        MOCK_RECORDER.with(|rec| {
            let mut rec = rec.borrow_mut();
            rec.events.clear();
            rec.window_ptr_at_drop_borrow = None;
            rec.watched_slot_ptr = watched_slot_ptr;
        });
    }

    fn mock_events() -> Vec<&'static str> {
        MOCK_RECORDER.with(|rec| rec.borrow().events.clone())
    }

    fn mock_window_ptr_at_drop_borrow() -> Option<usize> {
        MOCK_RECORDER.with(|rec| rec.borrow().window_ptr_at_drop_borrow)
    }

    unsafe extern "C" fn mock_finish_update(app: *mut c_void) {
        MOCK_RECORDER.with(|rec| rec.borrow_mut().events.push("finish_update"));
        let pending = (app as usize + FAKE_PENDING_UPDATES_OFF) as *mut usize;
        unsafe {
            *pending = (*pending).saturating_sub(1);
        }
    }

    unsafe extern "C" fn mock_drop_borrow(guard: *const AppRefMut) {
        let guard = unsafe { &*guard };
        MOCK_RECORDER.with(|rec| {
            let mut rec = rec.borrow_mut();
            rec.events.push("drop_borrow");
            if !rec.watched_slot_ptr.is_null() {
                rec.window_ptr_at_drop_borrow = Some(unsafe { *rec.watched_slot_ptr });
            }
        });
        unsafe {
            *guard.borrow = 0;
        }
    }

    fn mock_bindings() -> AppUpdateBindings {
        AppUpdateBindings {
            pending_updates_off: FAKE_PENDING_UPDATES_OFF,
            finish_update: mock_finish_update,
            drop_borrow: mock_drop_borrow,
        }
    }

    struct GlobalRedrawTestGuard;

    impl GlobalRedrawTestGuard {
        fn install(app_ptr: *mut c_void) -> Self {
            clear_window_redraw_for_tests();
            let mut table = LocatorTable::default();
            table
                .rvas
                .insert(RVA_WINDOW_REFRESH.to_owned(), 0x1000);
            table
                .rvas
                .insert(RVA_WINDOW_NOTIFY_NEXT_FRAME.to_owned(), 0x2000);
            table
                .struct_offsets
                .insert(OFF_WINDOW_INVALIDATOR.to_owned(), 0x10);
            table
                .struct_offsets
                .insert(OFF_INVALIDATOR_DIRTY.to_owned(), 0x10);
            table
                .struct_offsets
                .insert(OFF_WINDOW_VIEW_STACK_LEN.to_owned(), 0x10);
            table
                .struct_offsets
                .insert(OFF_APP_WINDOWS.to_owned(), FAKE_APP_WINDOWS_OFF);
            install_window_redraw_from_locators(0x1_4000_0000, &table, Some);
            crate::seams::set_latest_gpui_app_ptr_for_tests(app_ptr);
            crate::wndproc::set_ui_thread_for_tests(true);
            Self
        }
    }

    impl Drop for GlobalRedrawTestGuard {
        fn drop(&mut self) {
            crate::wndproc::set_ui_thread_for_tests(false);
            crate::seams::set_latest_gpui_app_ptr_for_tests(std::ptr::null_mut());
            APP_WINDOWS_OFFSET.store(0, Ordering::Release);
            clear_window_redraw_for_tests();
        }
    }

    #[test]
    fn nothing_is_requested_without_the_phoenix_functions() {
        let _lock = GLOBAL_REDRAW_TEST_LOCK.lock();
        clear_window_redraw_for_tests();
        let mut fake_window = [0u64; 4];
        assert!(!is_window_redraw_installed());
        assert!(!refresh_windows_now());
        assert!(!request_next_frame(fake_window.as_mut_ptr() as *mut c_void));
        record_surface_view(
            RedrawSurface::SettingsPage,
            fake_window.as_mut_ptr() as *mut c_void,
        );
        assert!(!notify_surface_now(RedrawSurface::SettingsPage));
    }

    #[test]
    fn a_view_is_only_woken_once_for_the_next_change() {
        let view = |index| HostView {
            window: 0x10000,
            index,
            generation: 1,
        };
        let now = Instant::now();
        let after = |ms| now + Duration::from_millis(ms);
        let mut wake_ups = Vec::new();
        assert!(is_first_wake_up(&mut wake_ups, view(1), now, after(900)));
        assert!(!is_first_wake_up(&mut wake_ups, view(1), now, after(900)));
        assert!(is_first_wake_up(&mut wake_ups, view(2), now, after(950)));
        assert!(is_first_wake_up(&mut wake_ups, view(1), now, after(300)), "earlier than planned");
        assert_eq!(wake_ups, vec![(view(1), after(300)), (view(2), after(950))]);
        assert!(is_first_wake_up(&mut wake_ups, view(1), after(9_000), after(9_500)));
        assert_eq!(wake_ups, vec![(view(1), after(9_500))]);
    }

    #[test]
    fn views_are_drawn_a_second_time_together() {
        let view = |index| HostView {
            window: 0x10000,
            index,
            generation: 1,
        };
        let now = Instant::now();
        let due = now + SECOND_REDRAW;
        let mut wake_ups = Vec::new();
        assert!(plan_wake_ups(&mut wake_ups, &[view(1), view(2)], now, due));
        assert_eq!(wake_ups, vec![(view(1), due), (view(2), due)]);
        let later = due + Duration::from_millis(10);
        assert!(!plan_wake_ups(&mut wake_ups, &[view(1), view(2)], now, later));
        assert!(plan_wake_ups(&mut wake_ups, &[view(2), view(3)], now, later));
    }

    #[test]
    fn a_partial_locator_table_installs_nothing() {
        let _lock = GLOBAL_REDRAW_TEST_LOCK.lock();
        clear_window_redraw_for_tests();
        let mut table = LocatorTable::default();
        table
            .rvas
            .insert(RVA_WINDOW_REFRESH.to_owned(), 0x1000);
        install_window_redraw_from_locators(0x1_4000_0000, &table, Some);
        assert!(!is_window_redraw_installed());
    }

    #[test]
    fn update_app_normal_path_calls_finish_update_then_drop_borrow_and_releases_borrow() {
        let mut cell = Box::new(FakeAppCell {
            borrow: 0,
            app: FakeAppPayload {
                pending_updates: 3,
                windows_ptr: 0,
                windows_len: 0,
            },
        });
        let app_ptr = (&mut cell.app as *mut FakeAppPayload) as *mut c_void;
        let borrow_ptr = &cell.borrow as *const isize;
        let pending_ptr = &cell.app.pending_updates as *const usize;
        reset_mock_recorder(std::ptr::null());

        let ran = unsafe {
            update_app(mock_bindings(), app_ptr, || {
                MOCK_RECORDER.with(|rec| rec.borrow_mut().events.push("update"));
                assert_eq!(*borrow_ptr, -1);
                assert_eq!(*pending_ptr, 4);
            })
        };

        assert!(ran);
        assert_eq!(mock_events(), vec!["update", "finish_update", "drop_borrow"]);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 3);
    }

    #[test]
    fn update_app_skips_callback_when_already_borrowed() {
        for initial_borrow in [-1isize, 1isize] {
            let mut cell = Box::new(FakeAppCell {
                borrow: initial_borrow,
                app: FakeAppPayload {
                    pending_updates: 2,
                    windows_ptr: 0,
                    windows_len: 0,
                },
            });
            let app_ptr = (&mut cell.app as *mut FakeAppPayload) as *mut c_void;
            reset_mock_recorder(std::ptr::null());

            let mut called = false;
            let ran = unsafe {
                update_app(mock_bindings(), app_ptr, || {
                    called = true;
                })
            };

            assert!(!ran);
            assert!(!called);
            assert!(mock_events().is_empty());
            assert_eq!(cell.borrow, initial_borrow);
            assert_eq!(cell.app.pending_updates, 2);
        }
    }

    #[test]
    fn update_app_panic_skips_finish_update_restores_pending_updates_and_releases_borrow() {
        let mut cell = Box::new(FakeAppCell {
            borrow: 0,
            app: FakeAppPayload {
                pending_updates: 5,
                windows_ptr: 0,
                windows_len: 0,
            },
        });
        let app_ptr = (&mut cell.app as *mut FakeAppPayload) as *mut c_void;
        let borrow_ptr = &cell.borrow as *const isize;
        let pending_ptr = &cell.app.pending_updates as *const usize;
        reset_mock_recorder(std::ptr::null());

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            update_app(mock_bindings(), app_ptr, || {
                assert_eq!(*borrow_ptr, -1);
                assert_eq!(*pending_ptr, 6);
                panic!("simulated app update panic");
            });
        }));

        assert!(result.is_err());
        assert_eq!(mock_events(), vec!["drop_borrow"]);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 5);
    }

    #[test]
    fn window_slot_guard_restores_slot_before_releasing_app_borrow_on_panic() {
        let _lock = GLOBAL_REDRAW_TEST_LOCK.lock();
        let fake_window: usize = 0x20000;
        let mut slots = Box::new([FakeWindowSlotEntry {
            window: fake_window,
            version: 1,
            _pad: 0,
        }]);
        let mut cell = Box::new(FakeAppCell {
            borrow: 0,
            app: FakeAppPayload {
                pending_updates: 1,
                windows_ptr: slots.as_mut_ptr() as usize,
                windows_len: 1,
            },
        });
        let app_ptr = (&mut cell.app as *mut FakeAppPayload) as *mut c_void;
        let _env = GlobalRedrawTestGuard::install(app_ptr);
        let slot_window_ptr = &slots[0].window as *const usize;
        reset_mock_recorder(slot_window_ptr);

        let slot = WindowSlot {
            index: 0,
            version: 1,
            window: fake_window,
        };

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            update_app(mock_bindings(), app_ptr, || {
                let _window_guard = WindowSlotGuard::evict(app_ptr, slot);
                assert_eq!(*slot_window_ptr, 0, "window slot should be evicted during update");
                panic!("simulated window update panic");
            });
        }));

        assert!(result.is_err());
        assert_eq!(mock_events(), vec!["drop_borrow"]);
        assert_eq!(
            mock_window_ptr_at_drop_borrow(),
            Some(fake_window),
            "window slot must be restored before AppBorrowGuard drops"
        );
        assert_eq!(slots[0].window, fake_window);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 1);
    }

    #[test]
    fn with_app_update_catches_panic_and_is_not_run_again() {
        let _lock = GLOBAL_REDRAW_TEST_LOCK.lock();
        let fake_window: usize = 0x30000;
        let mut slots = Box::new([FakeWindowSlotEntry {
            window: fake_window,
            version: 1,
            _pad: 0,
        }]);
        let mut cell = Box::new(FakeAppCell {
            borrow: 0,
            app: FakeAppPayload {
                pending_updates: 4,
                windows_ptr: slots.as_mut_ptr() as usize,
                windows_len: 1,
            },
        });
        let app_ptr = (&mut cell.app as *mut FakeAppPayload) as *mut c_void;
        let _env = GlobalRedrawTestGuard::install(app_ptr);

        // Normal path returns true and runs finish_update then drop_borrow.
        reset_mock_recorder(std::ptr::null());
        let mut observed = None;
        let ok = with_app_update(mock_bindings(), |window, app| {
            observed = Some((window as usize, app));
        });
        assert!(ok);
        assert_eq!(observed, Some((fake_window, app_ptr)));
        assert_eq!(mock_events(), vec!["finish_update", "drop_borrow"]);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 4);

        // Panicking path is caught, restores borrow + pending_updates, skips finish_update, and returns true.
        reset_mock_recorder(std::ptr::null());
        let ok = with_app_update(mock_bindings(), |_window, _app| {
            panic!("simulated panic inside with_app_update");
        });
        assert!(ok);
        assert_eq!(mock_events(), vec!["drop_borrow"]);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 4);
    }

    #[test]
    fn with_window_update_catches_panic_restores_window_slot_and_is_not_run_again() {
        let _lock = GLOBAL_REDRAW_TEST_LOCK.lock();
        let fake_window: usize = 0x40000;
        let mut slots = Box::new([FakeWindowSlotEntry {
            window: fake_window,
            version: 3,
            _pad: 0,
        }]);
        let mut cell = Box::new(FakeAppCell {
            borrow: 0,
            app: FakeAppPayload {
                pending_updates: 7,
                windows_ptr: slots.as_mut_ptr() as usize,
                windows_len: 1,
            },
        });
        let app_ptr = (&mut cell.app as *mut FakeAppPayload) as *mut c_void;
        let _env = GlobalRedrawTestGuard::install(app_ptr);
        let slot_window_ptr = &slots[0].window as *const usize;

        // Normal path evicts window during callback, then restores slot, calls finish_update and drop_borrow.
        reset_mock_recorder(slot_window_ptr);
        let ok = with_window_update(mock_bindings(), fake_window, |window, app| {
            assert_eq!(window as usize, fake_window);
            assert_eq!(app, app_ptr);
            assert_eq!(unsafe { *slot_window_ptr }, 0);
        });
        assert!(ok);
        assert_eq!(mock_events(), vec!["finish_update", "drop_borrow"]);
        assert_eq!(mock_window_ptr_at_drop_borrow(), Some(fake_window));
        assert_eq!(slots[0].window, fake_window);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 7);

        // Panicking path is caught, restores slot before releasing borrow, skips finish_update, and returns true.
        reset_mock_recorder(slot_window_ptr);
        let ok = with_window_update(mock_bindings(), fake_window, |_window, _app| {
            assert_eq!(unsafe { *slot_window_ptr }, 0);
            panic!("simulated panic inside with_window_update");
        });
        assert!(ok);
        assert_eq!(mock_events(), vec!["drop_borrow"]);
        assert_eq!(
            mock_window_ptr_at_drop_borrow(),
            Some(fake_window),
            "window slot must be restored before AppBorrowGuard releases the borrow"
        );
        assert_eq!(slots[0].window, fake_window);
        assert_eq!(cell.borrow, 0);
        assert_eq!(cell.app.pending_updates, 7);
    }
}
