use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use sunrise_abi::{AlignValue, LengthValue, TaffyPatch, VisualStylePatch};
use windows::Win32::Foundation::WPARAM;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_MOUSEMOVE};

use crate::dcomp::global_sandwich;
use crate::ffi_guard::{AlignedStackCopy, bounded_raw_slice, checked_read_at, is_valid_user_ptr};
use crate::seams::{ManaThemeTokens, StyleExtraPatch, StyleRefinementPatcher, global_seam_coordinator};
use crate::settings_nav::{
    SHARED_STRING_ARC_TAG, SHARED_STRING_STATIC_TAG, SUNRISE_SETTINGS_ENTRY_ID,
    read_phoenix_shared_string_24,
    write_inline_shared_string_24,
};
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixHostOps, div_style_ptr, global_materializer,
};
use crate::wndproc::subclassed_hwnd;

pub const PHOENIX_US_SIDEBAR_ROW_WRAP_RVA: u32 = 0x0004_6536;
pub const PHOENIX_US_NAV_ITEM_ON_CLICK_RVA: u32 = 0x0024_2E50;
pub const PHOENIX_GPUI_APP_REFRESH_WINDOWS_RVA: u32 = 0x0B92_68B0;
pub const PHOENIX_US_RENDER_NAV_ITEM_RVA: u32 = 0x0009_906B;
pub const PHOENIX_US_ITEM_CLICK_RVA: u32 = 0x0009_5E87;
pub const PHOENIX_US_PANE_DISPATCH_RVA: u32 = 0x0009_CFDB;
pub const PHOENIX_US_CONTENT_RVA: u32 = 0x0009_7D0D;
pub const PHOENIX_US_CONTENT_HDR_RVA: u32 = 0x0009_718D;
pub const PHOENIX_US_FRAME_RVA: u32 = 0x0009_BB4D;

pub const PHOENIX_US_SIDEBAR_ROW_WRAP_PROLOGUE: [u8; 16] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x98,
];
pub const PHOENIX_US_NAV_ITEM_ON_CLICK_PROLOGUE: [u8; 16] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x08,
];
pub const PHOENIX_GPUI_APP_REFRESH_WINDOWS_PROLOGUE: [u8; 16] = [
    0x55, 0x56, 0x48, 0x83, 0xEC, 0x68, 0x48, 0x8D, 0x6C, 0x24, 0x60, 0x48, 0xC7, 0x45, 0x00, 0xFE,
];

pub const PHOENIX_SETTINGS_PAGE_TITLE_RVA: u32 = 0x0779_7350;
pub const PHOENIX_SETTINGS_PAGE_DESC_RVA: u32 = 0x0779_72AF;
pub const PHOENIX_SETTINGS_ROW_BUILD_RVA: u32 = 0x0778_5728;
pub const PHOENIX_SETTINGS_ROW_WRAP_RVA: u32 = 0x0778_F59D;
pub const PHOENIX_SETTINGS_PAGE_SECTION_RVA: u32 = 0x0779_717A;
pub const PHOENIX_SETTINGS_SECTION_APPEND_RVA: u32 = 0x0772_6AE9;
pub const PHOENIX_NATIVE_BADGE_A_RVA: u32 = 0x0A45_A390;
pub const PHOENIX_NATIVE_BADGE_B_RVA: u32 = 0x0755_4D0E;
pub const PHOENIX_SETTINGS_SECONDARY_BTN_A_RVA: u32 = 0x077A_A582;
pub const PHOENIX_SETTINGS_SECONDARY_BTN_B_RVA: u32 = 0x0772_6C5F;

pub const PHOENIX_NODE_V_FLEX_RVA: u32 = 0x0AF9_7D60;
pub const PHOENIX_NODE_H_FLEX_RVA: u32 = 0x0AF9_5D60;
pub const PHOENIX_NODE_SET_ID_RVA: u32 = 0x0AB5_5530;
pub const PHOENIX_NODE_PUSH_ANY_RVA: u32 = 0x0AB5_5750;

pub const DEFAULT_SETTINGS_FRAME_MAX_WIDTH: f32 = 740.0;
pub const DEFAULT_SETTINGS_FRAME_PADDING: f32 = 80.0;
pub const SUNRISE_NATIVE_PAGE_HOST_ID: &str = "sunrise-native-page-host";
pub const BADGE_DESC_SIZE: usize = 0x50;
pub const BADGE_DESC_ICON_OFFSET: usize = 0x48;
pub const BADGE_ICON_NONE: u16 = 0xFFFF;
pub const SECONDARY_BTN_DESC_SIZE: usize = 0x168;
pub const NAV_ENTRY_ELEMENT_ID_OFFSET: usize = 0x40;
pub const US_CONTENT_HDR_COPY_SIZE: usize = 0x68;
pub const US_CONTENT_HDR_TITLE_OFFSET: usize = 0x40;
pub const US_CONTENT_HDR_CRUMBS_OFFSET: usize = 0x60;
pub const US_CONTENT_HDR_CRUMBS_NONE: u8 = 0xFF;
pub const WRAP_CTX_SIZE: usize = 0x30;
pub const WRAP_CTX_SELECTED_ID_OFFSET: usize = 0x10;
pub const WRAP_CTX_THEME_OFFSET: usize = 0x20;
pub const NAV_SECTION_ID_CUSTOM_TAG: u8 = 2;

const MIN_VALID_USER_PTR: usize = crate::ffi_guard::MIN_VALID_USER_PTR;
const MAX_PINNED_ACTION_SLOTS: usize = 128;
const PINNED_REFCOUNT_SENTINEL: usize = 0x4000_0000;
const MAX_INTERNED_STRINGS: usize = 16_384;
const MAX_INTERNED_BYTES: usize = 1_048_576;

#[repr(C, align(8))]
pub struct PinnedActionSlot {
    pub strong: AtomicUsize,
    pub weak: AtomicUsize,
    pub slot_index: usize,
}

const _: () = assert!(std::mem::size_of::<PinnedActionSlot>() == 24);

static PINNED_ACTION_SLOTS: [PinnedActionSlot; MAX_PINNED_ACTION_SLOTS] = {
    const fn make_slot(i: usize) -> PinnedActionSlot {
        PinnedActionSlot {
            strong: AtomicUsize::new(PINNED_REFCOUNT_SENTINEL),
            weak: AtomicUsize::new(PINNED_REFCOUNT_SENTINEL),
            slot_index: i,
        }
    }
    let mut arr = [const { make_slot(0) }; MAX_PINNED_ACTION_SLOTS];
    let mut i = 0;
    while i < MAX_PINNED_ACTION_SLOTS {
        arr[i] = make_slot(i);
        i += 1;
    }
    arr
};

pub fn pinned_action_slot_ptr(idx: usize) -> Option<u64> {
    if idx >= MAX_PINNED_ACTION_SLOTS {
        return None;
    }
    Some(&PINNED_ACTION_SLOTS[idx] as *const PinnedActionSlot as u64)
}

pub fn resolve_pinned_action_slot_index(data: *mut c_void) -> Option<usize> {
    let addr = data as usize;
    let base = PINNED_ACTION_SLOTS.as_ptr() as usize;
    let total_bytes = std::mem::size_of_val(&PINNED_ACTION_SLOTS);
    if addr < base || addr >= base + total_bytes {
        return None;
    }
    let idx = (addr - base) / std::mem::size_of::<PinnedActionSlot>();
    if idx < MAX_PINNED_ACTION_SLOTS {
        Some(idx)
    } else {
        None
    }
}

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy)]
pub struct PhoenixSharedString24(pub [u8; 24]);

const _: () = assert!(std::mem::size_of::<PhoenixSharedString24>() == 24);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RawVecRcNode {
    pub cap: usize,
    pub ptr: *mut *mut c_void,
    pub len: usize,
}

const _: () = assert!(std::mem::size_of::<RawVecRcNode>() == 24);

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy)]
pub struct NavSectionIdCustom {
    pub tag: u8,
    pub pad: [u8; 7],
    pub ptr: usize,
    pub len: usize,
}

const _: () = assert!(std::mem::size_of::<NavSectionIdCustom>() == 24);

static SUNRISE_NAV_SECTION_ID: OnceLock<NavSectionIdCustom> = OnceLock::new();

fn sunrise_nav_section_id() -> &'static NavSectionIdCustom {
    SUNRISE_NAV_SECTION_ID.get_or_init(|| NavSectionIdCustom {
        tag: NAV_SECTION_ID_CUSTOM_TAG,
        pad: [0u8; 7],
        ptr: SUNRISE_SETTINGS_ENTRY_ID.as_ptr() as usize,
        len: SUNRISE_SETTINGS_ENTRY_ID.len(),
    })
}

pub type FnUsSidebarRowWrap = unsafe extern "C" fn(*mut c_void, *const u8) -> *mut c_void;
pub type FnUsNavItemOnClick = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);
pub type FnGpuiAppRefreshWindows = unsafe extern "C" fn(*mut c_void);
pub type FnUsRenderNavItem =
    unsafe extern "C" fn(*const u8, u8, u8, *const c_void) -> *mut c_void;
pub type FnUsItemClick = unsafe extern "C" fn(*const u8, *mut c_void, *mut c_void) -> *mut c_void;
pub type FnUsPaneDispatch =
    unsafe extern "C" fn(*const u8, *mut c_void, u8, *mut c_void) -> *mut c_void;
pub type FnUsContent = unsafe extern "C" fn(*const u8, usize, *mut c_void, u8) -> *mut c_void;
pub type FnUsContentHdr =
    unsafe extern "C" fn(*const u8, *mut c_void, *mut c_void, *mut c_void) -> *mut c_void;
pub type FnUsFrame = unsafe extern "C" fn(*mut c_void, f32, f32, u8) -> *mut c_void;
pub type FnSettingsPageText =
    unsafe extern "C" fn(*const PhoenixSharedString24, *const c_void) -> *mut c_void;
pub type FnSettingsRowBuild = unsafe extern "C" fn(
    *const PhoenixSharedString24,
    *const PhoenixSharedString24,
    *mut c_void,
    *const c_void,
) -> *mut c_void;
pub type FnSettingsRowWrap = unsafe extern "C" fn(*const u8, usize, *mut c_void) -> *mut c_void;
pub type FnSettingsPageSection = unsafe extern "C" fn(*const RawVecRcNode) -> *mut c_void;
pub type FnSettingsSectionAppend = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
pub type FnNativeBadgeA = unsafe extern "C" fn(
    *mut [u8; BADGE_DESC_SIZE],
    *const u8,
    usize,
    *const PhoenixSharedString24,
) -> *mut [u8; BADGE_DESC_SIZE];
pub type FnNativeBadgeB =
    unsafe extern "C" fn(*const [u8; BADGE_DESC_SIZE], *const c_void) -> *mut c_void;
pub type FnSettingsSecondaryBtnA = unsafe extern "C" fn(
    *mut [u8; SECONDARY_BTN_DESC_SIZE],
    *const u8,
    usize,
    u64,
    u64,
    *mut c_void,
) -> *mut [u8; SECONDARY_BTN_DESC_SIZE];
pub type FnSettingsSecondaryBtnB =
    unsafe extern "C" fn(*mut c_void, *const [u8; SECONDARY_BTN_DESC_SIZE]) -> *mut c_void;
pub type FnNodeFlex = unsafe extern "C" fn() -> *mut c_void;
pub type FnNodeSetId = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;
pub type FnNodePushAny = unsafe extern "C" fn(*mut c_void, *const [u8; 32]) -> *mut c_void;

pub type FnNativeActionClick =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void);

#[repr(C, align(8))]
pub struct NativeActionClickVtable {
    pub drop_in_place: unsafe extern "C" fn(*mut c_void),
    pub size: usize,
    pub align: usize,
    pub call_once: FnNativeActionClick,
    pub call_mut: FnNativeActionClick,
    pub call: FnNativeActionClick,
}

const _: () = assert!(std::mem::size_of::<NativeActionClickVtable>() == 48);

unsafe extern "C" fn native_action_noop_drop(_data: *mut c_void) {
    sunrise_abi::ffi_guard!("native_action_noop_drop", {}, fallback => ())
}

pub unsafe extern "C" fn sunrise_native_settings_action_click(
    data: *mut c_void,
    _arg1: *mut c_void,
    _arg2: *mut c_void,
    _arg3: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_native_settings_action_click",
        {
        let _ = resolve_pinned_action_slot_index(data);
    },
        fallback => (),
    )
}

pub static SUNRISE_NATIVE_ACTION_VTABLE: NativeActionClickVtable = NativeActionClickVtable {
    drop_in_place: native_action_noop_drop,
    size: 0,
    align: 8,
    call_once: sunrise_native_settings_action_click,
    call_mut: sunrise_native_settings_action_click,
    call: sunrise_native_settings_action_click,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct NativeSettingsBindings {
    pub us_content: Option<FnUsContent>,
    pub us_frame: Option<FnUsFrame>,
    pub settings_row_wrap: Option<FnSettingsRowWrap>,
    pub node_v_flex: Option<FnNodeFlex>,
}

impl NativeSettingsBindings {
    pub fn can_build_section(&self) -> bool {
        self.node_v_flex.is_some() && self.settings_row_wrap.is_some()
    }
}

#[derive(Default)]
struct StaticStringPool {
    interned: FxHashMap<String, &'static str>,
    arena: Vec<Box<str>>,
    total_bytes: usize,
}

impl StaticStringPool {
    fn intern(&mut self, text: &str) -> &'static str {
        if let Some(&existing) = self.interned.get(text) {
            return existing;
        }
        if self.interned.len() >= MAX_INTERNED_STRINGS
            || self.total_bytes.saturating_add(text.len()) > MAX_INTERNED_BYTES
        {
            return "sunrise-pool-limit";
        }
        let boxed: Box<str> = text.to_owned().into_boxed_str();
        let leaked_ref: &'static str = unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                boxed.as_ptr(),
                boxed.len(),
            ))
        };
        self.total_bytes = self.total_bytes.saturating_add(boxed.len());
        self.arena.push(boxed);
        self.interned.insert(text.to_owned(), leaked_ref);
        leaked_ref
    }
}

/// The start of a long string's memory in Phoenix, an `Arc<str>`: two counters, then the text.
#[repr(C)]
struct SharedTextHeader {
    strong: AtomicUsize,
    weak: AtomicUsize,
}

const SHARED_TEXT_HEADER: usize = std::mem::size_of::<SharedTextHeader>();
const SHARED_TEXTS_BEFORE_SWEEP: usize = 256;

/// Long texts that Phoenix counts its references to. We always keep one of our own, so Phoenix
/// never frees our memory, and once ours is the only one left the text is ours to free.
#[derive(Default)]
struct SharedTexts {
    by_text: FxHashMap<Box<str>, usize>,
    sweep_at: usize,
}

impl SharedTexts {
    /// Hands out one reference.
    fn share(&mut self, text: &str) -> *const u8 {
        if let Some(&known) = self.by_text.get(text) {
            header_of(known).strong.fetch_add(1, Ordering::Relaxed);
            return known as *const u8;
        }
        if self.by_text.len() >= self.sweep_at.max(SHARED_TEXTS_BEFORE_SWEEP) {
            self.sweep();
            self.sweep_at = self.by_text.len() * 2;
        }
        let layout = shared_text_layout(text.len());
        let memory = unsafe { std::alloc::alloc(layout) };
        if memory.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        unsafe {
            memory.cast::<SharedTextHeader>().write(SharedTextHeader {
                strong: AtomicUsize::new(2),
                weak: AtomicUsize::new(1),
            });
            std::ptr::copy_nonoverlapping(
                text.as_ptr(),
                memory.add(SHARED_TEXT_HEADER),
                text.len(),
            );
        }
        self.by_text.insert(text.into(), memory as usize);
        memory
    }

    /// Phoenix can only copy a reference it holds, so a text with one reference left cannot get
    /// another one behind our back.
    fn sweep(&mut self) {
        self.by_text.retain(|text, memory| {
            if header_of(*memory).strong.load(Ordering::Acquire) > 1 {
                return true;
            }
            unsafe { std::alloc::dealloc(*memory as *mut u8, shared_text_layout(text.len())) };
            false
        });
    }
}

fn header_of(memory: usize) -> &'static SharedTextHeader {
    unsafe { &*(memory as *const SharedTextHeader) }
}

fn shared_text_layout(len: usize) -> std::alloc::Layout {
    std::alloc::Layout::from_size_align(SHARED_TEXT_HEADER + len, 8)
        .expect("a text cannot be larger than memory")
}

static SHARED_TEXTS: OnceLock<Mutex<SharedTexts>> = OnceLock::new();

/// For text that changes, like what someone types. Whatever takes the string also takes over
/// its reference.
pub fn make_counted_shared_string_24(text: &str) -> PhoenixSharedString24 {
    let mut out = [0u8; 24];
    if text.len() <= 23 && unsafe { write_inline_shared_string_24(out.as_mut_ptr(), text) } {
        return PhoenixSharedString24(out);
    }
    let memory = SHARED_TEXTS
        .get_or_init(|| Mutex::new(SharedTexts::default()))
        .lock()
        .share(text);
    out[0] = SHARED_STRING_ARC_TAG;
    out[8..16].copy_from_slice(&(memory as usize).to_le_bytes());
    out[16..24].copy_from_slice(&text.len().to_le_bytes());
    PhoenixSharedString24(out)
}

type PopulatePageFn =
    Arc<dyn Fn(&dyn PhoenixHostOps, &mut [u8; PHOENIX_DIV_SIZE], *mut c_void, *mut c_void) -> bool + Send + Sync>;
type ResetPageFn = Arc<dyn Fn() + Send + Sync>;

static STATIC_STRING_POOL: OnceLock<Mutex<StaticStringPool>> = OnceLock::new();
static BINDINGS: OnceLock<RwLock<NativeSettingsBindings>> = OnceLock::new();
static POPULATE_CB: Mutex<Option<PopulatePageFn>> = Mutex::new(None);
static RESET_ON_DEACTIVATE_CB: Mutex<Option<ResetPageFn>> = Mutex::new(None);
static REFRESH_TASK_POSTED: AtomicBool = AtomicBool::new(false);

static ORIG_US_SIDEBAR_ROW_WRAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_NAV_ITEM_ON_CLICK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static GPUI_APP_REFRESH_WINDOWS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_RENDER_NAV_ITEM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_ITEM_CLICK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_PANE_DISPATCH: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_CONTENT_HDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LATEST_THEME_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static SUNRISE_PAGE_ACTIVE: AtomicBool = AtomicBool::new(false);
static PHOENIX_RESYNC_POSTED: AtomicBool = AtomicBool::new(false);
static PENDING_APP_REFRESH: AtomicBool = AtomicBool::new(false);
static NATIVE_PAGE_RENDERS: AtomicU64 = AtomicU64::new(0);
static NATIVE_NAV_UNSTICK_COUNT: AtomicU64 = AtomicU64::new(0);
static GPUI_APP_REFRESH_COUNT: AtomicU64 = AtomicU64::new(0);

fn string_pool() -> &'static Mutex<StaticStringPool> {
    STATIC_STRING_POOL.get_or_init(|| Mutex::new(StaticStringPool::default()))
}

fn bindings_store() -> &'static RwLock<NativeSettingsBindings> {
    BINDINGS.get_or_init(|| RwLock::new(NativeSettingsBindings::default()))
}

pub fn register_settings_page_callbacks(
    populate: impl Fn(&dyn PhoenixHostOps, &mut [u8; PHOENIX_DIV_SIZE], *mut c_void, *mut c_void) -> bool
        + Send
        + Sync
        + 'static,
    on_deactivate: impl Fn() + Send + Sync + 'static,
) {
    *POPULATE_CB.lock() = Some(Arc::new(populate));
    *RESET_ON_DEACTIVATE_CB.lock() = Some(Arc::new(on_deactivate));
}

pub fn intern_static_str(text: &str) -> &'static str {
    string_pool().lock().intern(text)
}

pub fn make_phoenix_shared_string_24(text: &str) -> PhoenixSharedString24 {
    let mut out = [0u8; 24];
    let bytes = text.as_bytes();
    if bytes.len() <= 23 {
        let ok = unsafe { write_inline_shared_string_24(out.as_mut_ptr(), text) };
        if ok {
            return PhoenixSharedString24(out);
        }
    }
    let static_ref = intern_static_str(text);
    out[0] = SHARED_STRING_STATIC_TAG;
    out[8..16].copy_from_slice(&(static_ref.as_ptr() as usize).to_le_bytes());
    out[16..24].copy_from_slice(&static_ref.len().to_le_bytes());
    PhoenixSharedString24(out)
}

pub fn make_shared_string_24_static(text: &str) -> [u8; 24] {
    make_phoenix_shared_string_24(text).0
}

pub fn make_element_id_name_40(name: &str) -> [u8; 40] {
    let mut out = [0u8; 40];
    let ss = make_phoenix_shared_string_24(name);
    out[0] = crate::scope_tree::PHOENIX_ELEMENT_ID_TAG_NAME;
    out[8..32].copy_from_slice(&ss.0);
    out
}

pub fn install_native_settings_bindings(bindings: NativeSettingsBindings) {
    *bindings_store().write() = bindings;
}

pub fn install_native_settings_detour_orig_ptrs(
    render_nav_item: *mut c_void,
    item_click: *mut c_void,
    pane_dispatch: *mut c_void,
) {
    if !render_nav_item.is_null() {
        ORIG_US_RENDER_NAV_ITEM.store(render_nav_item, Ordering::Release);
    }
    if !item_click.is_null() {
        ORIG_US_ITEM_CLICK.store(item_click, Ordering::Release);
    }
    if !pane_dispatch.is_null() {
        ORIG_US_PANE_DISPATCH.store(pane_dispatch, Ordering::Release);
    }
}

pub fn install_us_content_hdr_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_US_CONTENT_HDR.store(orig, Ordering::Release);
    }
}

pub fn us_content_hdr_hook_target() -> *const c_void {
    sunrise_us_content_hdr_detour as *const c_void
}

pub fn install_us_sidebar_row_wrap_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_US_SIDEBAR_ROW_WRAP.store(orig, Ordering::Release);
    }
}

pub fn us_sidebar_row_wrap_hook_target() -> *const c_void {
    sunrise_us_sidebar_row_wrap_detour as *const c_void
}

pub fn install_us_nav_item_on_click_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_US_NAV_ITEM_ON_CLICK.store(orig, Ordering::Release);
    }
}

pub fn us_nav_item_on_click_hook_target() -> *const c_void {
    sunrise_us_nav_item_on_click_detour as *const c_void
}

pub fn install_gpui_app_refresh_windows_fn(fn_ptr: *mut c_void) {
    if !fn_ptr.is_null() {
        GPUI_APP_REFRESH_WINDOWS.store(fn_ptr, Ordering::Release);
    }
}

pub fn clear_gpui_app_refresh_windows_fn() {
    GPUI_APP_REFRESH_WINDOWS.store(std::ptr::null_mut(), Ordering::Release);
    PENDING_APP_REFRESH.store(false, Ordering::Release);
}

pub fn is_gpui_app_refresh_installed() -> bool {
    !GPUI_APP_REFRESH_WINDOWS.load(Ordering::Acquire).is_null()
}

pub fn gpui_app_refresh_count() -> u64 {
    GPUI_APP_REFRESH_COUNT.load(Ordering::Relaxed)
}

pub fn request_pending_gpui_app_refresh() {
    PENDING_APP_REFRESH.store(true, Ordering::Release);
}

pub fn is_gpui_app_refresh_pending() -> bool {
    PENDING_APP_REFRESH.load(Ordering::Acquire)
}

pub fn trigger_gpui_app_refresh_now(app_hint: *mut c_void) -> bool {
    let fn_raw = GPUI_APP_REFRESH_WINDOWS.load(Ordering::Acquire);
    if fn_raw.is_null() {
        return false;
    }
    let cached = crate::seams::latest_gpui_app_ptr();
    let app = if (app_hint as usize) >= MIN_VALID_USER_PTR {
        app_hint
    } else if (cached as usize) >= MIN_VALID_USER_PTR {
        cached
    } else {
        return false;
    };
    PENDING_APP_REFRESH.store(false, Ordering::Release);
    let refresh: FnGpuiAppRefreshWindows = unsafe { std::mem::transmute(fn_raw) };
    unsafe {
        refresh(app);
    }
    GPUI_APP_REFRESH_COUNT.fetch_add(1, Ordering::AcqRel);
    true
}

pub fn flush_pending_gpui_app_refresh(app_hint: *mut c_void) -> bool {
    if !PENDING_APP_REFRESH.load(Ordering::Acquire) {
        return false;
    }
    trigger_gpui_app_refresh_now(app_hint)
}

pub fn native_nav_unstick_count() -> u64 {
    NATIVE_NAV_UNSTICK_COUNT.load(Ordering::Relaxed)
}

pub unsafe fn unwrap_mana_cx_theme(ret: *const u8) -> *const c_void {
    unsafe { crate::theme_tokens::unwrap_palette_from_cx_theme(ret) }
}

pub unsafe fn record_wrapped_cx_theme(ret: *const u8) {
    if let Some(pal) = unsafe { crate::theme_tokens::record_live_cx_theme(ret) } {
        LATEST_THEME_PTR.store(pal as *mut c_void, Ordering::Release);
    } else if LATEST_THEME_PTR.load(Ordering::Relaxed).is_null() {
        let unwrapped = unsafe { unwrap_mana_cx_theme(ret) };
        if (unwrapped as usize) >= MIN_VALID_USER_PTR {
            let _ = LATEST_THEME_PTR.compare_exchange(
                std::ptr::null_mut(),
                unwrapped as *mut c_void,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
}

pub fn latest_phoenix_theme_ptr() -> *const c_void {
    LATEST_THEME_PTR.load(Ordering::Acquire) as *const c_void
}

pub fn us_render_nav_item_hook_target() -> *const c_void {
    sunrise_us_render_nav_item_detour as *const c_void
}

pub fn us_item_click_hook_target() -> *const c_void {
    sunrise_us_item_click_detour as *const c_void
}

pub fn us_pane_dispatch_hook_target() -> *const c_void {
    sunrise_us_pane_dispatch_detour as *const c_void
}

pub fn is_native_settings_page_ready() -> bool {
    let b = bindings_store().read();
    let has_swap_hook = !ORIG_US_PANE_DISPATCH.load(Ordering::Acquire).is_null()
        || !ORIG_US_ITEM_CLICK.load(Ordering::Acquire).is_null();
    let has_theme = !LATEST_THEME_PTR.load(Ordering::Acquire).is_null();
    has_swap_hook
        && has_theme
        && b.can_build_section()
        && (b.us_frame.is_some() || b.us_content.is_some())
}

pub fn is_sunrise_settings_page_active() -> bool {
    SUNRISE_PAGE_ACTIVE.load(Ordering::Acquire)
}

pub fn activate_sunrise_settings_page() -> bool {
    if !is_native_settings_page_ready() {
        return false;
    }
    crate::prepaint::reset_settings_modal_tracking();
    SUNRISE_PAGE_ACTIVE.store(true, Ordering::Release);
    invalidate_phoenix_window();
    true
}

/// The callbacks reach back into this module, so they never run under the lock.
fn reset_page_state() {
    crate::prepaint::reset_settings_modal_tracking();
    let reset = RESET_ON_DEACTIVATE_CB.lock().clone();
    if let Some(reset) = reset {
        reset();
    }
    crate::prepaint::clear_settings_hitboxes();
    crate::redraw::forget_surface_views(crate::redraw::RedrawSurface::SettingsPage);
}

pub fn deactivate_sunrise_settings_page() {
    if SUNRISE_PAGE_ACTIVE.swap(false, Ordering::AcqRel) {
        reset_page_state();
        invalidate_phoenix_window();
    }
}

pub fn clear_phoenix_resync_posted() {
    PHOENIX_RESYNC_POSTED.store(false, Ordering::Release);
}

pub fn is_phoenix_resync_posted() -> bool {
    PHOENIX_RESYNC_POSTED.load(Ordering::Acquire)
}

pub fn native_settings_page_renders() -> u64 {
    NATIVE_PAGE_RENDERS.load(Ordering::Relaxed)
}

pub fn increment_native_page_renders() -> u64 {
    NATIVE_PAGE_RENDERS.fetch_add(1, Ordering::Relaxed) + 1
}

/// Re-renders every Phoenix view. While Phoenix is in the middle of an update its windows cannot
/// be touched, so the refresh is posted and runs once that update is done.
pub fn invalidate_phoenix_window() {
    if crate::redraw::refresh_windows_now() {
        return;
    }
    if crate::redraw::is_window_redraw_installed() {
        if REFRESH_TASK_POSTED.swap(true, Ordering::AcqRel) {
            return;
        }
        let posted = subclassed_hwnd().is_some_and(|hwnd| {
            crate::wndproc::post_ui_thread_task(hwnd, |_| {
                REFRESH_TASK_POSTED.store(false, Ordering::Release);
                if !crate::redraw::refresh_windows_now() {
                    refresh_through_gpui_app();
                }
            })
        });
        if posted {
            return;
        }
        REFRESH_TASK_POSTED.store(false, Ordering::Release);
    }
    refresh_through_gpui_app();
}

fn refresh_through_gpui_app() {
    request_pending_gpui_app_refresh();
    let hwnd = subclassed_hwnd().or_else(|| global_sandwich().and_then(|s| s.lock().hwnd()));
    if let Some(seams) = global_seam_coordinator() {
        seams.invalidation.invalidate_all_three_layers(&[], &[], hwnd, None);
    }
    if let Some(h) = hwnd {
        if !h.0.is_null() {
            let mut refreshed_via_gpui = false;
            if is_gpui_app_refresh_installed() && !crate::seams::latest_gpui_app_ptr().is_null() {
                refreshed_via_gpui = true;
                if crate::wndproc::is_on_ui_thread() {
                    let _ = flush_pending_gpui_app_refresh(std::ptr::null_mut());
                } else {
                    let _ = crate::wndproc::post_ui_thread_task(h, |_| {
                        let _ = flush_pending_gpui_app_refresh(std::ptr::null_mut());
                    });
                }
            }
            if !refreshed_via_gpui && !PHOENIX_RESYNC_POSTED.swap(true, Ordering::AcqRel) {
                let last_lp = crate::wndproc::last_real_mouse_lparam();
                if unsafe {
                    PostMessageW(
                        h,
                        WM_MOUSEMOVE,
                        WPARAM(crate::wndproc::WM_SUNRISE_RESYNC_WPARAM),
                        last_lp,
                    )
                }
                .is_err()
                {
                    PHOENIX_RESYNC_POSTED.store(false, Ordering::Release);
                }
            }
            unsafe {
                let _ = InvalidateRect(h, None, false);
            }
        }
    }
}

pub unsafe fn neutralize_settings_frame_div(div_buf: &mut [u8; PHOENIX_DIV_SIZE]) {
    let Some(mat) = global_materializer() else {
        return;
    };
    let host = mat.host().as_ref();
    let patcher = global_seam_coordinator()
        .map(|s| s.style_patcher.read().clone())
        .unwrap_or_else(StyleRefinementPatcher::canonical);
    let tokens = ManaThemeTokens::default();
    let Some(sp) = (unsafe { div_style_ptr(host, div_buf) }) else {
        return;
    };
    let buf_sz = patcher.struct_size();
    let slice = unsafe { std::slice::from_raw_parts_mut(sp, buf_sz) };
    let taffy = TaffyPatch {
        width: Some(LengthValue::Percent(100.0)),
        min_width: Some(LengthValue::Px(0.0)),
        padding: Some([
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
        ]),
        margin: Some([
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
        ]),
        align_items: Some(AlignValue::Stretch),
        ..Default::default()
    };
    let extra = StyleExtraPatch {
        max_width_relative_one: true,
        ..Default::default()
    };
    let _ = patcher.patch_buffer_extended(
        slice,
        &taffy,
        &VisualStylePatch::default(),
        &extra,
        &tokens,
        true,
    );
}

pub unsafe fn build_native_sunrise_settings_section() -> Option<*mut c_void> {
    let b = *bindings_store().read();
    if !b.can_build_section() {
        return None;
    }
    let v_flex_fn = b.node_v_flex?;
    let row_wrap_fn = b.settings_row_wrap?;
    let empty_flex = unsafe { v_flex_fn() };
    if empty_flex.is_null() {
        return None;
    }
    let host_id = intern_static_str(SUNRISE_NATIVE_PAGE_HOST_ID);
    let wrapped = unsafe { row_wrap_fn(host_id.as_ptr(), host_id.len(), empty_flex) };
    if wrapped.is_null() {
        return None;
    }
    NATIVE_PAGE_RENDERS.fetch_add(1, Ordering::Relaxed);
    Some(wrapped)
}

pub unsafe fn populate_sunrise_native_page_div_with_host(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    window: *mut c_void,
    app: *mut c_void,
) -> bool {
    let populate = POPULATE_CB.lock().clone();
    if !populate.is_some_and(|cb| cb(host, div_buf, window, app)) {
        return false;
    }
    NATIVE_PAGE_RENDERS.fetch_add(1, Ordering::Relaxed);
    true
}

pub unsafe fn populate_sunrise_native_page_div(
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    window: *mut c_void,
    app: *mut c_void,
) -> bool {
    let Some(mat) = global_materializer() else {
        return false;
    };
    unsafe { populate_sunrise_native_page_div_with_host(mat.host().as_ref(), div_buf, window, app) }
}

unsafe fn read_nav_entry_id_str<'a>(id_ptr: *const u8) -> Option<&'a str> {
    let base = id_ptr as usize;
    let tag = unsafe { checked_read_at::<u8>(base, 0) }?;
    if tag == NAV_SECTION_ID_CUSTOM_TAG {
        if let (Some(s_ptr), Some(s_len)) = (
            unsafe { checked_read_at::<usize>(base, 8) },
            unsafe { checked_read_at::<usize>(base, 16) },
        ) {
            if let Some(bytes) = unsafe { bounded_raw_slice(s_ptr as *const u8, s_len, 256) } {
                if let Ok(s) = std::str::from_utf8(bytes) {
                    return Some(s);
                }
            }
        }
    }
    unsafe { read_phoenix_shared_string_24(id_ptr) }
}

pub unsafe extern "C" fn sunrise_us_sidebar_row_wrap_detour(
    out: *mut c_void,
    wrap_ctx: *const u8,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_us_sidebar_row_wrap_detour",
        {
            if (wrap_ctx as usize) >= MIN_VALID_USER_PTR {
                let theme = unsafe {
                    std::ptr::read_unaligned(
                        wrap_ctx.add(WRAP_CTX_THEME_OFFSET) as *const *mut c_void,
                    )
                };
                if (theme as usize) >= MIN_VALID_USER_PTR {
                    LATEST_THEME_PTR.store(theme, Ordering::Release);
                }
            }
            let orig_raw = ORIG_US_SIDEBAR_ROW_WRAP.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return out;
            }
            let orig: FnUsSidebarRowWrap = unsafe { std::mem::transmute(orig_raw) };
            if SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed)
                && (wrap_ctx as usize) >= MIN_VALID_USER_PTR
            {
                #[repr(C, align(8))]
                struct AlignedWrapCtx([u8; WRAP_CTX_SIZE]);
                let mut patched = AlignedWrapCtx([0u8; WRAP_CTX_SIZE]);
                unsafe {
                    std::ptr::copy_nonoverlapping(wrap_ctx, patched.0.as_mut_ptr(), WRAP_CTX_SIZE);
                    std::ptr::write_unaligned(
                        patched.0.as_mut_ptr().add(WRAP_CTX_SELECTED_ID_OFFSET) as *mut usize,
                        sunrise_nav_section_id() as *const NavSectionIdCustom as usize,
                    );
                }
                return unsafe { orig(out, patched.0.as_ptr()) };
            }
            unsafe { orig(out, wrap_ctx) }
        },
        fallback => {
            let orig_raw = ORIG_US_SIDEBAR_ROW_WRAP.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsSidebarRowWrap = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out, wrap_ctx) }
            } else {
                out
            }
        },
    )
}

pub unsafe extern "C" fn sunrise_us_nav_item_on_click_detour(
    closure_data: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_us_nav_item_on_click_detour",
        {
            let was_sunrise = SUNRISE_PAGE_ACTIVE.swap(false, Ordering::AcqRel);
            if was_sunrise {
                reset_page_state();
                NATIVE_NAV_UNSTICK_COUNT.fetch_add(1, Ordering::Relaxed);
            }
            let orig_raw = ORIG_US_NAV_ITEM_ON_CLICK.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsNavItemOnClick = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(closure_data, window, app) };
            }
            done.set(Some(()));
            if was_sunrise {
                let _ = trigger_gpui_app_refresh_now(app);
            }
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig_raw = ORIG_US_NAV_ITEM_ON_CLICK.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsNavItemOnClick = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(closure_data, window, app) };
            }
        })
    )
}

pub unsafe extern "C" fn sunrise_us_render_nav_item_detour(
    entry: *const u8,
    is_selected: u8,
    flag: u8,
    theme: *const c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_us_render_nav_item_detour",
        {
            if (theme as usize) >= MIN_VALID_USER_PTR {
                LATEST_THEME_PTR.store(theme as *mut c_void, Ordering::Release);
            }
            let mut effective_selected = is_selected;
            if SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) && (entry as usize) >= MIN_VALID_USER_PTR
            {
                let id = unsafe { read_nav_entry_id_str(entry.add(NAV_ENTRY_ELEMENT_ID_OFFSET)) };
                effective_selected = if id == Some(SUNRISE_SETTINGS_ENTRY_ID) {
                    1
                } else {
                    0
                };
            }
            let orig_raw = ORIG_US_RENDER_NAV_ITEM.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsRenderNavItem = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(entry, effective_selected, flag, theme) };
            }
            std::ptr::null_mut()
        },
        fallback => {
            let orig_raw = ORIG_US_RENDER_NAV_ITEM.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsRenderNavItem = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(entry, is_selected, flag, theme) }
            } else {
                std::ptr::null_mut()
            }
        },
    )
}

pub unsafe extern "C" fn sunrise_us_pane_dispatch_detour(
    action: *const u8,
    window: *mut c_void,
    flag: u8,
    app: *mut c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_us_pane_dispatch_detour",
        {
            if SUNRISE_PAGE_ACTIVE.load(Ordering::Acquire) {
                if let Some(section) = unsafe { build_native_sunrise_settings_section() } {
                    if crate::dom_mutations::is_div_layout_core_hook_installed()
                        && global_materializer().is_some()
                    {
                        return section;
                    }
                    if let Some(us_frame) = bindings_store().read().us_frame {
                        return unsafe {
                            us_frame(
                                section,
                                DEFAULT_SETTINGS_FRAME_MAX_WIDTH,
                                DEFAULT_SETTINGS_FRAME_PADDING,
                                flag,
                            )
                        };
                    }
                    return section;
                }
            }
            let orig_raw = ORIG_US_PANE_DISPATCH.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsPaneDispatch = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(action, window, flag, app) };
            }
            std::ptr::null_mut()
        },
        fallback => {
            let orig_raw = ORIG_US_PANE_DISPATCH.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsPaneDispatch = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(action, window, flag, app) }
            } else {
                std::ptr::null_mut()
            }
        },
    )
}

pub unsafe extern "C" fn sunrise_us_item_click_detour(
    action: *const u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_us_item_click_detour",
        {
            if SUNRISE_PAGE_ACTIVE.load(Ordering::Acquire) {
                if let Some(us_content) = bindings_store().read().us_content {
                    if let Some(section) = unsafe { build_native_sunrise_settings_section() } {
                        let page_id = b"us-page";
                        return unsafe { us_content(page_id.as_ptr(), page_id.len(), section, 1) };
                    }
                }
            }
            let orig_raw = ORIG_US_ITEM_CLICK.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsItemClick = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(action, window, app) };
            }
            std::ptr::null_mut()
        },
        fallback => {
            let orig_raw = ORIG_US_ITEM_CLICK.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsItemClick = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(action, window, app) }
            } else {
                std::ptr::null_mut()
            }
        },
    )
}

const _: () = assert!(
    std::mem::align_of::<AlignedStackCopy<US_CONTENT_HDR_COPY_SIZE>>() == 8
);

pub unsafe extern "C" fn sunrise_us_content_hdr_detour(
    hdr_ptr: *const u8,
    a2: *mut c_void,
    a3: *mut c_void,
    a4: *mut c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_us_content_hdr_detour",
        {
            let orig_raw = ORIG_US_CONTENT_HDR.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return std::ptr::null_mut();
            }
            let orig: FnUsContentHdr = unsafe { std::mem::transmute(orig_raw) };
            if SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) && is_valid_user_ptr(hdr_ptr) {
                if let Some(mut copy) =
                    unsafe { AlignedStackCopy::<US_CONTENT_HDR_COPY_SIZE>::copy_from_ptr(hdr_ptr) }
                {
                    let title_ss = make_phoenix_shared_string_24("Sunrise");
                    copy.as_mut_slice()
                        [US_CONTENT_HDR_TITLE_OFFSET..US_CONTENT_HDR_TITLE_OFFSET + 24]
                        .copy_from_slice(&title_ss.0);
                    copy.as_mut_slice()[US_CONTENT_HDR_CRUMBS_OFFSET] = US_CONTENT_HDR_CRUMBS_NONE;
                    return unsafe { orig(copy.as_ptr(), a2, a3, a4) };
                }
            }
            unsafe { orig(hdr_ptr, a2, a3, a4) }
        },
        fallback => {
            let orig_raw = ORIG_US_CONTENT_HDR.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnUsContentHdr = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(hdr_ptr, a2, a3, a4) }
            } else {
                std::ptr::null_mut()
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static LAST_HDR_PTR_ADDR: AtomicUsize = AtomicUsize::new(0);
    static LAST_CRUMBS_BYTE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn capture_content_hdr(
        hdr_ptr: *const u8,
        _: *mut c_void,
        _: *mut c_void,
        _: *mut c_void,
    ) -> *mut c_void {
        LAST_HDR_PTR_ADDR.store(hdr_ptr as usize, Ordering::Release);
        if is_valid_user_ptr(hdr_ptr) {
            let crumbs = unsafe { *hdr_ptr.add(US_CONTENT_HDR_CRUMBS_OFFSET) };
            LAST_CRUMBS_BYTE.store(usize::from(crumbs), Ordering::Release);
        }
        std::ptr::null_mut()
    }

    #[test]
    fn content_hdr_detour_passes_8_byte_aligned_copy_and_falls_back_on_invalid_ptr() {
        let prev_orig = ORIG_US_CONTENT_HDR.swap(capture_content_hdr as *mut c_void, Ordering::AcqRel);
        let prev_active = SUNRISE_PAGE_ACTIVE.swap(true, Ordering::AcqRel);

        // Intentionally misaligned input buffer (offset by 1 byte).
        let mut backing = [0xAAu8; US_CONTENT_HDR_COPY_SIZE + 1];
        backing[1 + US_CONTENT_HDR_CRUMBS_OFFSET] = 0x11;
        let unaligned_in = unsafe { backing.as_ptr().add(1) };

        unsafe {
            sunrise_us_content_hdr_detour(
                unaligned_in,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }

        let passed_addr = LAST_HDR_PTR_ADDR.load(Ordering::Acquire);
        assert_ne!(passed_addr, 0);
        assert_eq!(passed_addr % 8, 0, "forwarded header pointer must be 8-byte aligned");
        assert_eq!(
            LAST_CRUMBS_BYTE.load(Ordering::Acquire),
            usize::from(US_CONTENT_HDR_CRUMBS_NONE)
        );

        // Null and below-minimum pointers must fall back without copying memory.
        unsafe {
            sunrise_us_content_hdr_detour(
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(LAST_HDR_PTR_ADDR.load(Ordering::Acquire), 0);

        unsafe {
            sunrise_us_content_hdr_detour(
                0x100 as *const u8,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(LAST_HDR_PTR_ADDR.load(Ordering::Acquire), 0x100);

        SUNRISE_PAGE_ACTIVE.store(prev_active, Ordering::Release);
        ORIG_US_CONTENT_HDR.store(prev_orig, Ordering::Release);
    }

    #[test]
    fn read_nav_entry_id_str_validates_custom_and_shared_string_variants() {
        use crate::ffi_guard::MAX_VALID_USER_PTR;

        // Custom nav section ID (tag == NAV_SECTION_ID_CUSTOM_TAG == 2).
        let custom_text = b"us-sunrise";
        let mut custom = [0u8; 24];
        custom[0] = NAV_SECTION_ID_CUSTOM_TAG;
        custom[8..16].copy_from_slice(&(custom_text.as_ptr() as usize).to_le_bytes());
        custom[16..24].copy_from_slice(&custom_text.len().to_le_bytes());
        assert_eq!(
            unsafe { read_nav_entry_id_str(custom.as_ptr()) },
            Some("us-sunrise")
        );

        // Oversized custom len (> 256) with non-UTF-8 inline bytes must return None safely.
        custom[1..3].copy_from_slice(&[0xFF, 0xFE]);
        custom[16..24].copy_from_slice(&257usize.to_le_bytes());
        assert_eq!(unsafe { read_nav_entry_id_str(custom.as_ptr()) }, None);

        // Inline 2-byte SharedString falls back cleanly when custom pointer fields are zero.
        let mut inline_two = [0u8; 24];
        inline_two[0] = 2;
        inline_two[1..3].copy_from_slice(b"ok");
        assert_eq!(
            unsafe { read_nav_entry_id_str(inline_two.as_ptr()) },
            Some("ok")
        );

        // Unknown tags 26..=254 and out-of-range pointers are rejected.
        let mut bad = [0u8; 24];
        bad[0] = 42;
        bad[8..16].copy_from_slice(&0xDEAD_BEEFusize.to_le_bytes());
        bad[16..24].copy_from_slice(&16usize.to_le_bytes());
        assert_eq!(unsafe { read_nav_entry_id_str(bad.as_ptr()) }, None);
        assert_eq!(unsafe { read_nav_entry_id_str(std::ptr::null()) }, None);
        assert_eq!(
            unsafe { read_nav_entry_id_str((MAX_VALID_USER_PTR + 1) as *const u8) },
            None
        );
    }
}
