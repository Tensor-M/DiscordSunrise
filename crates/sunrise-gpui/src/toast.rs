//! Shows Discord's own toasts, so that plugin notices look and move like the rest of the app.
//!
//! Discord shows one toast at a time and queues the others. A toast with the id of the one on
//! screen replaces it, so each plugin gets one id and cannot fill the queue.

use parking_lot::Mutex;
use std::ffi::c_void;
use std::time::Duration;
use sunrise_abi::{
    LocatorTable, NoticeLevel, NoticeRequest, OFF_APP_PENDING_UPDATES, OFF_TOAST_ID,
    OFF_TOAST_KIND, RVA_APP_BORROW_DROP, RVA_APP_FINISH_UPDATE, RVA_TOAST_NEW, RVA_TOAST_SHOW_FOR,
};
use windows::Win32::Foundation::HWND;

use crate::redraw::{AppRefMut, AppUpdateBindings, with_app_update};
use crate::settings_shell::{PhoenixSharedString24, make_counted_shared_string_24};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const TOAST_SIZE: usize = 0x80;
const SHARED_STRING_SIZE: usize = std::mem::size_of::<PhoenixSharedString24>();
const DEFAULT_DURATION: Duration = Duration::from_secs(3);
const SHORTEST_DURATION: Duration = Duration::from_secs(1);
const LONGEST_DURATION: Duration = Duration::from_secs(10);
const MAX_MESSAGE_CHARS: usize = 200;
const RETRY_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RETRIES: u32 = 50;

const KIND_PLAIN: u8 = 0;
const KIND_SUCCESS: u8 = 1;
const KIND_FAILURE: u8 = 2;

type FnToastNew =
    unsafe extern "C" fn(toast: *mut Toast, message: *const PhoenixSharedString24) -> *mut Toast;
type FnToastShowFor = unsafe extern "C" fn(
    window: *mut c_void,
    toast: *const Toast,
    secs: u64,
    nanos: u32,
    app: *mut c_void,
);
type FnAppFinishUpdate = unsafe extern "C" fn(app: *mut c_void);
type FnAppBorrowDrop = unsafe extern "C" fn(guard: *const AppRefMut);

#[repr(C, align(16))]
struct Toast([u8; TOAST_SIZE]);

#[derive(Clone, Copy)]
struct Bindings {
    new: FnToastNew,
    show_for: FnToastShowFor,
    app: AppUpdateBindings,
    kind_off: usize,
    id_off: usize,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
/// What plugins said before Discord had a window.
static WAITING: Mutex<Vec<NoticeRequest>> = Mutex::new(Vec::new());

pub fn install_toasts_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let (Some(new), Some(show_for), Some(kind), Some(id)) = (
        function(RVA_TOAST_NEW),
        function(RVA_TOAST_SHOW_FOR),
        locators.offset(OFF_TOAST_KIND),
        locators.offset(OFF_TOAST_ID),
    ) else {
        return;
    };
    let (Some(finish_update), Some(drop_borrow), Some(pending_updates_off)) = (
        function(RVA_APP_FINISH_UPDATE),
        function(RVA_APP_BORROW_DROP),
        locators.offset(OFF_APP_PENDING_UPDATES),
    ) else {
        return;
    };
    if kind >= TOAST_SIZE || id + SHARED_STRING_SIZE > TOAST_SIZE {
        return;
    }
    let bindings = unsafe {
        Bindings {
            new: std::mem::transmute::<usize, FnToastNew>(new),
            show_for: std::mem::transmute::<usize, FnToastShowFor>(show_for),
            app: AppUpdateBindings {
                pending_updates_off,
                finish_update: std::mem::transmute::<usize, FnAppFinishUpdate>(finish_update),
                drop_borrow: std::mem::transmute::<usize, FnAppBorrowDrop>(drop_borrow),
            },
            kind_off: kind,
            id_off: id,
        }
    };
    *BINDINGS.lock() = Some(bindings);
}

/// Can be called from any thread. Does nothing in versions of Discord whose toasts were not found.
pub fn show_notice(notice: &NoticeRequest) {
    let message: String = notice
        .message
        .trim()
        .chars()
        .take(MAX_MESSAGE_CHARS)
        .collect();
    if message.is_empty() || BINDINGS.lock().is_none() {
        return;
    }
    let notice = NoticeRequest {
        message,
        ..notice.clone()
    };
    {
        let mut waiting = WAITING.lock();
        waiting.retain(|other| other.plugin_id != notice.plugin_id);
        waiting.push(notice);
    }
    show_waiting_notices();
}

/// Call again as soon as there is a window.
pub(crate) fn show_waiting_notices() {
    let Some(hwnd) = subclassed_hwnd() else {
        return;
    };
    let waiting = std::mem::take(&mut *WAITING.lock());
    for notice in waiting {
        post_ui_thread_task(hwnd, move |hwnd| show_or_retry(hwnd, notice, MAX_RETRIES));
    }
}

/// Discord's windows cannot be touched while it is updating them.
fn show_or_retry(hwnd: HWND, notice: NoticeRequest, retries: u32) {
    if !show_now(&notice) && retries > 0 {
        post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |hwnd| {
            show_or_retry(hwnd, notice, retries - 1)
        });
    }
}

fn show_now(notice: &NoticeRequest) -> bool {
    let Some(bindings) = *BINDINGS.lock() else {
        return true;
    };
    let duration = match notice.duration_ms {
        0 => DEFAULT_DURATION,
        ms => Duration::from_millis(ms.into()).clamp(SHORTEST_DURATION, LONGEST_DURATION),
    };
    with_app_update(bindings.app, |window, app| {
        // Discord owns the strings from here on.
        let message = make_counted_shared_string_24(&notice.message);
        let id = make_counted_shared_string_24(&format!("sunrise-{}", notice.plugin_id));
        let mut toast = Toast([0; TOAST_SIZE]);
        unsafe { (bindings.new)(&mut toast, &message) };
        toast.0[bindings.kind_off] = kind_for(notice.level);
        toast.0[bindings.id_off..][..SHARED_STRING_SIZE].copy_from_slice(&id.0);
        let (secs, nanos) = (duration.as_secs(), duration.subsec_nanos());
        unsafe { (bindings.show_for)(window, &toast, secs, nanos, app) };
    })
}

/// Discord only knows plain, successful and failed.
fn kind_for(level: NoticeLevel) -> u8 {
    match level {
        NoticeLevel::Info | NoticeLevel::Warning => KIND_PLAIN,
        NoticeLevel::Success => KIND_SUCCESS,
        NoticeLevel::Error => KIND_FAILURE,
    }
}
