use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;
use sunrise_abi::{HandlerId, ModalSize, ModalSpec};
use windows::Win32::Foundation::WPARAM;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL, WM_MOUSEMOVE};
use windows::core::PCWSTR;

use crate::animations::Spring1D;
use crate::dcomp::{ClipRectF, global_sandwich};
use crate::markdown::render_markdown_card;
use crate::picker::copy_text_to_windows_clipboard;
use crate::seams::{ManaThemeTokens, global_seam_coordinator};
use crate::settings_nav::{
    SHARED_STRING_STATIC_TAG, SUNRISE_SETTINGS_ENTRY_ID, read_phoenix_shared_string_24,
    write_inline_shared_string_24,
};
use crate::splicer::{
    ALIGN_ITEMS_CENTER, ALIGN_ITEMS_START, ALIGN_ITEMS_STRETCH, FnTrackingAlloc,
    JUSTIFY_CONTENT_CENTER, JUSTIFY_CONTENT_SPACE_BETWEEN, JUSTIFY_CONTENT_START, PHOENIX_DIV_SIZE,
    PhoenixAnyElement, PhoenixHostOps, STYLE_ALIGN_ITEMS_OFFSET, STYLE_MAX_WIDTH_OFFSET,
    build_styled_text_div, build_wrapped_text_div, div_style_ptr, global_materializer,
    push_child_into_phoenix_div, style_set_absolute_inset, style_set_bg_rgba, style_set_border,
    style_set_border_edges, style_set_cursor_pointer, style_set_flex,
    style_set_flex_grow_shrink_basis, style_set_flex_wrap, style_set_gap, style_set_margin,
    style_set_max_size_px, style_set_min_size_px, style_set_overflow_hidden, style_set_padding,
    style_set_radius, style_set_relative, style_set_size_px, style_set_w_full,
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
pub const DEFAULT_SETTINGS_FRAME_MAX_WIDTH: f32 = 900.0;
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

const MIN_VALID_USER_PTR: usize = 0x10000;
const MAX_PINNED_ACTION_SLOTS: usize = 128;
const PINNED_REFCOUNT_SENTINEL: usize = 0x4000_0000;

const ICON_PATH_SETTINGS: &str = "icons/Settings.svg";
const ICON_PATH_SEARCH: &str = "icons/MagnifyingGlass.svg";
const ICON_PATH_SHOP: &str = "icons/Shop.svg";
const ICON_PATH_PUZZLE: &str = "icons/PuzzlePiece.svg";
const ICON_PATH_PALETTE: &str = "icons/PaintPalette.svg";
const ICON_PATH_CODE: &str = "icons/AngleBrackets.svg";
const ICON_PATH_PENCIL: &str = "icons/Pencil.svg";
const ICON_PATH_COMPASS: &str = "icons/Compass.svg";
const ICON_PATH_CHEVRON_DOWN: &str = "icons/ChevronSmallDown.svg";
const ICON_PATH_CHEVRON_UP: &str = "icons/ChevronSmallUp.svg";
const ICON_PATH_DOWNLOAD: &str = "icons/Download.svg";
const ICON_PATH_TRASH: &str = "icons/Trash.svg";
const ICON_PATH_REFRESH: &str = "icons/Refresh.svg";
const ICON_PATH_LINK_EXT: &str = "icons/LinkExternalSmall.svg";
const ICON_PATH_CHECK: &str = "icons/CircleCheck.svg";
const ICON_PATH_CHECK_SMALL: &str = "icons/CheckmarkSmall.svg";
const ICON_PATH_CLOSE_X: &str = "icons/XSmall.svg";
const ICON_PATH_MORE_VERT: &str = "icons/MoreVertical.svg";
const CARD_INSTALL_MIN_DURATION_SECS: f32 = 0.28;
const THEME_INTERACTIVE_TEXT_DEFAULT_OFFSET: usize = 0x6B0;
const ICON_PATH_FLAG: &str = "icons/Flag.svg";
const ICON_PATH_CLYDE: &str = "icons/Clyde.svg";
const ICON_PATH_BACK: &str = "icons/ArrowSmallLeft.svg";
const ICON_PATH_COPY: &str = "icons/Copy.svg";
const ICON_PATH_UPLOAD: &str = "icons/Upload.svg";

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

pub type FnUsSidebarRowWrap =
    unsafe extern "C" fn(*mut c_void, *const u8) -> *mut c_void;
pub type FnUsNavItemOnClick =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);
pub type FnGpuiAppRefreshWindows = unsafe extern "C" fn(*mut c_void);
pub type FnUsRenderNavItem =
    unsafe extern "C" fn(*const u8, u8, u8, *const c_void) -> *mut c_void;
pub type FnUsItemClick =
    unsafe extern "C" fn(*const u8, *mut c_void, *mut c_void) -> *mut c_void;
pub type FnUsPaneDispatch =
    unsafe extern "C" fn(*const u8, *mut c_void, u8, *mut c_void) -> *mut c_void;
pub type FnUsContent =
    unsafe extern "C" fn(*const u8, usize, *mut c_void, u8) -> *mut c_void;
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
pub type FnSettingsRowWrap =
    unsafe extern "C" fn(*const u8, usize, *mut c_void) -> *mut c_void;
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

unsafe extern "C" fn native_action_noop_drop(_data: *mut c_void) {}

pub unsafe extern "C" fn sunrise_native_settings_action_click(
    data: *mut c_void,
    _arg1: *mut c_void,
    _arg2: *mut c_void,
    _arg3: *mut c_void,
) {
    let _ = resolve_pinned_action_slot_index(data);
}

pub static SUNRISE_NATIVE_ACTION_VTABLE: NativeActionClickVtable = NativeActionClickVtable {
    drop_in_place: native_action_noop_drop,
    size: 0,
    align: 8,
    call_once: sunrise_native_settings_action_click,
    call_mut: sunrise_native_settings_action_click,
    call: sunrise_native_settings_action_click,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SunriseSettingsTab {
    #[default]
    Plugins,
    Marketplace,
    Themes,
    Settings,
}

impl SunriseSettingsTab {
    pub fn index(self) -> usize {
        match self {
            Self::Plugins => 0,
            Self::Marketplace => 1,
            Self::Themes => 2,
            Self::Settings => 3,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "plugins" => Some(Self::Plugins),
            "marketplace" | "market" => Some(Self::Marketplace),
            "themes" => Some(Self::Themes),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plugins => "plugins",
            Self::Marketplace => "marketplace",
            Self::Themes => "themes",
            Self::Settings => "settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginFilterMode {
    #[default]
    All,
    Enabled,
    Disabled,
}

impl PluginFilterMode {
    pub fn cycle(self) -> Self {
        match self {
            Self::All => Self::Enabled,
            Self::Enabled => Self::Disabled,
            Self::Disabled => Self::All,
        }
    }

    pub fn label(self, marketplace: bool) -> &'static str {
        match (self, marketplace) {
            (Self::All, _) => "Show All",
            (Self::Enabled, false) => "Enabled",
            (Self::Disabled, false) => "Disabled",
            (Self::Enabled, true) => "Installed",
            (Self::Disabled, true) => "Available",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginCategoryFilter {
    #[default]
    All,
    Enabled,
    Privacy,
    Utility,
    Chat,
    Appearance,
}

impl PluginCategoryFilter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Enabled => "enabled",
            Self::Privacy => "privacy",
            Self::Utility => "utility",
            Self::Chat => "chat",
            Self::Appearance => "appearance",
        }
    }

    pub fn label(self, marketplace: bool) -> &'static str {
        match (self, marketplace) {
            (Self::All, _) => "All",
            (Self::Enabled, false) => "Enabled",
            (Self::Enabled, true) => "Installed",
            (Self::Privacy, _) => "Privacy",
            (Self::Utility, _) => "Utility",
            (Self::Chat, _) => "Chat",
            (Self::Appearance, _) => "Appearance",
        }
    }

    pub fn matches_category(self, category: &str, active_or_installed: bool) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => active_or_installed,
            Self::Privacy => category.eq_ignore_ascii_case("privacy"),
            Self::Utility => category.eq_ignore_ascii_case("utility"),
            Self::Chat => category.eq_ignore_ascii_case("chat"),
            Self::Appearance => category.eq_ignore_ascii_case("appearance"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarketplaceReportReason {
    #[default]
    MalwareSuspicious,
    BrokenCrashes,
    CopyrightImpersonation,
    SpamAbuse,
}

impl MarketplaceReportReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::MalwareSuspicious => "malware_suspicious",
            Self::BrokenCrashes => "broken_crashes",
            Self::CopyrightImpersonation => "copyright_impersonation",
            Self::SpamAbuse => "spam_abuse",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MalwareSuspicious => "Malware / Suspicious",
            Self::BrokenCrashes => "Broken / Crashes",
            Self::CopyrightImpersonation => "Copyright / Impersonation",
            Self::SpamAbuse => "Spam / Abuse",
        }
    }

    pub const ALL: [Self; 4] = [
        Self::MalwareSuspicious,
        Self::BrokenCrashes,
        Self::CopyrightImpersonation,
        Self::SpamAbuse,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditListingField {
    Description,
    DiscordInvite,
    Readme,
}

fn modal_size_width_px(size: ModalSize) -> f32 {
    match size {
        ModalSize::Small => 440.0,
        ModalSize::Medium => 540.0,
        ModalSize::Large => 680.0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeSettingsAction {
    TogglePlugin { plugin_id: String, next_enabled: bool },
    TogglePluginSetting { plugin_id: String, key: String, next_value: bool },
    UpdatePluginSetting { plugin_id: String, key: String, value_json: String },
    ResetPluginSettings { plugin_id: String },
    ToggleTheme { theme_id: String, next_enabled: bool },
    ToggleTelemetryShield { next_enabled: bool },
    InstallMarketplacePlugin { plugin_id: String },
    UninstallMarketplacePlugin { plugin_id: String },
    RefreshMarketplace,
    SubmitMarketplaceReport { plugin_id: String, reason: String, details: String },
    UpdateOwnedMarketplaceListing {
        plugin_id: String,
        description: String,
        discord_server: Option<String>,
        readme_markdown: String,
    },
    CloseCustomModal { modal_id: String, on_close: Option<HandlerId> },
    OpenSafeModeDrawer,
    StartElementPicker,
    OpenRuntimeConsole,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NativePluginSettingItem {
    pub key: String,
    pub label: String,
    pub description: String,
    pub bool_value: Option<bool>,
    pub text_value: String,
    pub select_options: Vec<(String, String)>,
    pub selected_value: String,
    pub slider: Option<(f32, f32, f32, f32)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NativePluginRow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub category: String,
    pub enabled: bool,
    pub settings: Vec<NativePluginSettingItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeAuthorBadge {
    pub name: String,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeMarketplaceEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub readme_markdown: String,
    pub category: String,
    pub authors: Vec<NativeAuthorBadge>,
    pub discord_server: Option<String>,
    pub permissions: Vec<String>,
    pub sha256: String,
    pub verified_signature: bool,
    pub installed: bool,
    pub owned_by_user: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeThemeRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct NativeSettingsPageSnapshot {
    pub build_version: String,
    pub telemetry_shield_enabled: bool,
    pub blocked_telemetry_count: u64,
    pub quarantined_count: usize,
    pub plugins: Vec<NativePluginRow>,
    pub marketplace: Vec<NativeMarketplaceEntry>,
    pub themes: Vec<NativeThemeRow>,
    pub marketplace_registry_url: String,
    pub marketplace_status: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NativeSettingsBindings {
    pub us_content: Option<FnUsContent>,
    pub us_frame: Option<FnUsFrame>,
    pub settings_page_title: Option<FnSettingsPageText>,
    pub settings_page_desc: Option<FnSettingsPageText>,
    pub settings_row_build: Option<FnSettingsRowBuild>,
    pub settings_row_wrap: Option<FnSettingsRowWrap>,
    pub settings_page_section: Option<FnSettingsPageSection>,
    pub settings_section_append: Option<FnSettingsSectionAppend>,
    pub native_badge_a: Option<FnNativeBadgeA>,
    pub native_badge_b: Option<FnNativeBadgeB>,
    pub settings_secondary_btn_a: Option<FnSettingsSecondaryBtnA>,
    pub settings_secondary_btn_b: Option<FnSettingsSecondaryBtnB>,
    pub node_v_flex: Option<FnNodeFlex>,
    pub node_h_flex: Option<FnNodeFlex>,
    pub node_set_id: Option<FnNodeSetId>,
    pub node_push_any: Option<FnNodePushAny>,
    pub tracking_alloc: Option<FnTrackingAlloc>,
}

impl NativeSettingsBindings {
    pub fn can_build_section(&self) -> bool {
        let can_host = self.node_v_flex.is_some() && self.settings_row_wrap.is_some();
        let can_legacy = self.settings_page_title.is_some()
            && self.settings_page_desc.is_some()
            && self.settings_row_build.is_some()
            && self.settings_row_wrap.is_some()
            && self.settings_page_section.is_some()
            && self.settings_section_append.is_some()
            && self.native_badge_a.is_some()
            && self.native_badge_b.is_some()
            && self.tracking_alloc.is_some();
        can_host || can_legacy
    }
}

#[derive(Default)]
struct StaticStringPool {
    interned: FxHashMap<String, &'static str>,
    arena: Vec<Box<str>>,
}

impl StaticStringPool {
    fn intern(&mut self, text: &str) -> &'static str {
        if let Some(&existing) = self.interned.get(text) {
            return existing;
        }
        let boxed: Box<str> = text.to_owned().into_boxed_str();
        let leaked_ref: &'static str = unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                boxed.as_ptr(),
                boxed.len(),
            ))
        };
        self.arena.push(boxed);
        self.interned.insert(text.to_owned(), leaked_ref);
        leaked_ref
    }
}

#[derive(Debug, Clone, Copy)]
struct CardInstallAnim {
    elapsed: f32,
    total_elapsed: f32,
    duration: f32,
    completed_in_snapshot: bool,
}

impl CardInstallAnim {
    fn progress(&self) -> f32 {
        if self.duration <= 0.0 {
            return if self.completed_in_snapshot { 1.0 } else { 0.85 };
        }
        let u = (self.elapsed / self.duration).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - u).powi(3);
        if self.completed_in_snapshot {
            eased
        } else {
            (eased * 0.85).min(0.85)
        }
    }

    fn is_done(&self) -> bool {
        (self.completed_in_snapshot && self.elapsed >= self.duration)
            || (!self.completed_in_snapshot && self.total_elapsed >= 8.0)
    }
}

struct SettingsUiState {
    active_tab: SunriseSettingsTab,
    tab_indicator_spring: Spring1D,
    switch_springs: FxHashMap<String, Spring1D>,
    install_anims: FxHashMap<String, CardInstallAnim>,
    last_anim_tick: Option<Instant>,
    search_query: String,
    search_focused: bool,
    filter_mode: PluginFilterMode,
    filter_dropdown_open: bool,
    category_filter: PluginCategoryFilter,
    hovered_id: Option<String>,
    active_plugin_modal_id: Option<String>,
    modal_open_select_key: Option<String>,
    active_custom_modal: Option<ModalSpec>,
    selected_marketplace_id: Option<String>,
    open_overflow_menu_id: Option<String>,
    report_modal_plugin_id: Option<String>,
    report_reason: MarketplaceReportReason,
    edit_modal_plugin_id: Option<String>,
    edit_field_focus: Option<EditListingField>,
    edit_description: String,
    edit_discord_invite: String,
    edit_readme: String,
    edit_error: Option<String>,
    submit_guide_open: bool,
    error_banner: Option<String>,
    last_copied_manifest: Option<String>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            active_tab: SunriseSettingsTab::Plugins,
            tab_indicator_spring: Spring1D::phoenix_toolbar(0.0),
            switch_springs: FxHashMap::default(),
            install_anims: FxHashMap::default(),
            last_anim_tick: None,
            search_query: String::new(),
            search_focused: false,
            filter_mode: PluginFilterMode::All,
            filter_dropdown_open: false,
            category_filter: PluginCategoryFilter::All,
            hovered_id: None,
            active_plugin_modal_id: None,
            modal_open_select_key: None,
            active_custom_modal: None,
            selected_marketplace_id: None,
            open_overflow_menu_id: None,
            report_modal_plugin_id: None,
            report_reason: MarketplaceReportReason::MalwareSuspicious,
            edit_modal_plugin_id: None,
            edit_field_focus: None,
            edit_description: String::new(),
            edit_discord_invite: String::new(),
            edit_readme: String::new(),
            edit_error: None,
            submit_guide_open: false,
            error_banner: None,
            last_copied_manifest: None,
        }
    }
}

impl SettingsUiState {
    fn is_text_input_focused(&self) -> bool {
        self.search_focused || (self.edit_modal_plugin_id.is_some() && self.edit_field_focus.is_some())
    }

    fn step_install_anims(&mut self, dt: f32) {
        let mut finished = Vec::new();
        for (pid, anim) in &mut self.install_anims {
            anim.total_elapsed += dt;
            anim.elapsed = (anim.elapsed + dt).min(anim.duration);
            if anim.is_done() {
                finished.push((pid.clone(), anim.completed_in_snapshot));
            }
        }
        for (pid, completed) in finished {
            self.install_anims.remove(&pid);
            if completed {
                let sw = self
                    .switch_springs
                    .entry(format!("plugin:{pid}"))
                    .or_insert_with(|| Spring1D::phoenix_toolbar(0.0));
                sw.value = 0.0;
                sw.velocity = 0.0;
                sw.set_target(1.0);
            }
        }
    }

    fn refresh_atomics(&mut self) -> bool {
        let any_switch_anim = self.switch_springs.values().any(|s| !s.is_settled());
        let any_install_anim = !self.install_anims.is_empty();
        let tab_anim = !self.tab_indicator_spring.is_settled();
        let active = any_switch_anim || any_install_anim || tab_anim;
        SETTINGS_ANIM_ACTIVE.store(active, Ordering::Release);
        SETTINGS_TEXT_INPUT_FOCUSED.store(self.is_text_input_focused(), Ordering::Release);
        SETTINGS_HOVER_ACTIVE.store(self.hovered_id.is_some(), Ordering::Release);
        if !active {
            self.last_anim_tick = None;
        }
        active
    }

    fn sync_switch_target(&mut self, key: &str, enabled: bool, animate: bool) -> (f32, f32) {
        let target = if enabled { 1.0 } else { 0.0 };
        let entry = self
            .switch_springs
            .entry(key.to_owned())
            .or_insert_with(|| Spring1D::phoenix_toolbar(target));
        if (entry.target - target).abs() > 0.01 {
            entry.set_target(target);
            if !animate {
                entry.value = target;
                entry.velocity = 0.0;
            } else {
                self.last_anim_tick = Some(Instant::now());
            }
        }
        (entry.value.clamp(0.0, 1.0), entry.velocity.abs())
    }

    fn clear_text_focus(&mut self) -> bool {
        let was = self.search_focused || self.edit_field_focus.is_some();
        self.search_focused = false;
        self.edit_field_focus = None;
        let _ = self.refresh_atomics();
        was
    }
}

static STATIC_STRING_POOL: OnceLock<Mutex<StaticStringPool>> = OnceLock::new();
static PAGE_SNAPSHOT: OnceLock<RwLock<NativeSettingsPageSnapshot>> = OnceLock::new();
static ACTION_MAP: OnceLock<RwLock<FxHashMap<String, NativeSettingsAction>>> = OnceLock::new();
static ACTION_CALLBACK: OnceLock<Mutex<Option<Box<dyn Fn(NativeSettingsAction) + Send + Sync>>>> =
    OnceLock::new();
static BINDINGS: OnceLock<RwLock<NativeSettingsBindings>> = OnceLock::new();
static SETTINGS_UI_STATE: OnceLock<Mutex<SettingsUiState>> = OnceLock::new();

static ORIG_US_SIDEBAR_ROW_WRAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_NAV_ITEM_ON_CLICK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static GPUI_APP_REFRESH_WINDOWS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_RENDER_NAV_ITEM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_ITEM_CLICK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_PANE_DISPATCH: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_US_CONTENT_HDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LATEST_THEME_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static SUNRISE_PAGE_ACTIVE: AtomicBool = AtomicBool::new(false);
static SETTINGS_ANIM_ACTIVE: AtomicBool = AtomicBool::new(false);
static SETTINGS_TEXT_INPUT_FOCUSED: AtomicBool = AtomicBool::new(false);
static SETTINGS_HOVER_ACTIVE: AtomicBool = AtomicBool::new(false);
static PHOENIX_RESYNC_POSTED: AtomicBool = AtomicBool::new(false);
static PENDING_APP_REFRESH: AtomicBool = AtomicBool::new(false);
static NATIVE_PAGE_RENDERS: AtomicU64 = AtomicU64::new(0);
static NATIVE_ACTION_CLICKS: AtomicU64 = AtomicU64::new(0);
static NATIVE_NAV_UNSTICK_COUNT: AtomicU64 = AtomicU64::new(0);
static GPUI_APP_REFRESH_COUNT: AtomicU64 = AtomicU64::new(0);
static LATEST_SETTINGS_PANE_WIDTH_BITS: AtomicU32 = AtomicU32::new(960.0f32.to_bits());
static LATEST_HOST_ORIGIN: OnceLock<Mutex<(f32, f32)>> = OnceLock::new();
static LATEST_FILTER_TRIGGER_RECT: OnceLock<Mutex<Option<ClipRectF>>> = OnceLock::new();
static LATEST_OVERFLOW_ANCHORS: OnceLock<Mutex<FxHashMap<String, ClipRectF>>> = OnceLock::new();

pub fn responsive_grid_columns(pane_width: f32) -> usize {
    if pane_width < 660.0 {
        1
    } else if pane_width < 1220.0 {
        2
    } else {
        3
    }
}

pub fn current_settings_grid_columns() -> usize {
    let w = f32::from_bits(LATEST_SETTINGS_PANE_WIDTH_BITS.load(Ordering::Acquire));
    responsive_grid_columns(w)
}

pub fn record_live_settings_pane_width(width: f32) {
    if !width.is_finite() || width < 240.0 || width > 16384.0 {
        return;
    }
    let prev = f32::from_bits(LATEST_SETTINGS_PANE_WIDTH_BITS.swap(width.to_bits(), Ordering::AcqRel));
    if responsive_grid_columns(prev) != responsive_grid_columns(width) {
        invalidate_phoenix_window();
    }
}

pub fn record_live_settings_anchor(is_host: bool, rect: ClipRectF) {
    if is_host {
        let cell = LATEST_HOST_ORIGIN.get_or_init(|| Mutex::new((0.0, 0.0)));
        if let Some(mut guard) = cell.try_lock() {
            *guard = (rect.left, rect.top);
        }
    } else {
        let cell = LATEST_FILTER_TRIGGER_RECT.get_or_init(|| Mutex::new(None));
        if let Some(mut guard) = cell.try_lock() {
            *guard = Some(rect);
        }
    }
}

pub fn record_live_overflow_anchor(plugin_id: &str, rect: ClipRectF) {
    let cell = LATEST_OVERFLOW_ANCHORS.get_or_init(|| Mutex::new(FxHashMap::default()));
    if let Some(mut guard) = cell.try_lock() {
        if guard.len() > 128 && !guard.contains_key(plugin_id) {
            guard.clear();
        }
        guard.insert(plugin_id.to_owned(), rect);
    }
}

pub fn latest_phoenix_theme_ptr() -> *const c_void {
    LATEST_THEME_PTR.load(Ordering::Acquire) as *const c_void
}

pub fn live_interactive_text_default_rgb() -> Option<[u8; 3]> {
    let ptr = LATEST_THEME_PTR.load(Ordering::Acquire) as *const u8;
    let addr = ptr as usize;
    if addr < MIN_VALID_USER_PTR {
        return None;
    }
    let stack_probe = 0u64;
    let stack_addr = &stack_probe as *const u64 as usize;
    if stack_addr.abs_diff(addr) < 0x40000 {
        return None;
    }
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let queried = unsafe {
        VirtualQuery(
            Some(ptr as *const c_void),
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if queried == 0 || mbi.State != MEM_COMMIT {
        return None;
    }
    let readable = matches!(
        mbi.Protect,
        PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
    );
    let color_off = 0x10usize + THEME_INTERACTIVE_TEXT_DEFAULT_OFFSET;
    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    if !readable || region_end < addr.saturating_add(color_off + 4) {
        return None;
    }
    let packed = unsafe { std::ptr::read_unaligned(ptr.add(color_off) as *const u32) };
    let [r, g, b, a] = packed.to_be_bytes();
    let luma = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
    if a < 0xF0 || !(0x30..=0xE8).contains(&luma) {
        return None;
    }
    Some([r, g, b])
}

pub unsafe fn neutralize_settings_frame_div(div_buf: &mut [u8; PHOENIX_DIV_SIZE]) {
    let Some(mat) = global_materializer() else {
        return;
    };
    let host = mat.host().as_ref();
    if let Some(sp) = unsafe { div_style_ptr(host, div_buf) } {
        unsafe {
            style_set_w_full(sp);
            *(sp.add(STYLE_MAX_WIDTH_OFFSET) as *mut u64) = 0x3F80_0000_0000_0002u64;
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_padding(sp, 0.0, 0.0, 0.0, 0.0);
            style_set_margin(sp, 0.0, 0.0, 0.0, 0.0);
            *sp.add(STYLE_ALIGN_ITEMS_OFFSET) = ALIGN_ITEMS_STRETCH;
        }
    }
}

fn string_pool() -> &'static Mutex<StaticStringPool> {
    STATIC_STRING_POOL.get_or_init(|| Mutex::new(StaticStringPool::default()))
}

fn snapshot_store() -> &'static RwLock<NativeSettingsPageSnapshot> {
    PAGE_SNAPSHOT.get_or_init(|| RwLock::new(NativeSettingsPageSnapshot::default()))
}

fn action_map() -> &'static RwLock<FxHashMap<String, NativeSettingsAction>> {
    ACTION_MAP.get_or_init(|| RwLock::new(FxHashMap::default()))
}

fn bindings_store() -> &'static RwLock<NativeSettingsBindings> {
    BINDINGS.get_or_init(|| RwLock::new(NativeSettingsBindings::default()))
}

fn ui_state() -> &'static Mutex<SettingsUiState> {
    SETTINGS_UI_STATE.get_or_init(|| Mutex::new(SettingsUiState::default()))
}

pub fn validate_discord_invite_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b >= 0x7F || matches!(b, b'?' | b'#' | b'\\' | b'@')) {
        return None;
    }
    let code = trimmed
        .strip_prefix("https://discord.gg/")
        .or_else(|| trimmed.strip_prefix("https://discord.com/invite/"))
        .or_else(|| trimmed.strip_prefix("https://www.discord.com/invite/"))?;
    let code = code.trim_end_matches('/');
    if code.is_empty() || code.len() > 64 || code.contains('/') || code.contains("..") {
        return None;
    }
    if !code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(format!("https://discord.gg/{code}"))
}

fn is_background_mode() -> bool {
    std::env::var("SUNRISE_BACKGROUND")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn open_validated_discord_invite(raw_url: &str) -> bool {
    let Some(safe_url) = validate_discord_invite_url(raw_url) else {
        return false;
    };
    if is_background_mode() {
        return true;
    }
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = safe_url.encode_utf16().chain(std::iter::once(0)).collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as isize) > 32
}

pub fn is_settings_animation_active() -> bool {
    SETTINGS_ANIM_ACTIVE.load(Ordering::Relaxed)
}

pub fn is_settings_text_input_focused() -> bool {
    SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed)
        && SETTINGS_TEXT_INPUT_FOCUSED.load(Ordering::Relaxed)
}

pub fn active_settings_tab() -> SunriseSettingsTab {
    ui_state().lock().active_tab
}

pub fn set_active_settings_tab(tab: SunriseSettingsTab) {
    let mut st = ui_state().lock();
    st.active_tab = tab;
    st.tab_indicator_spring.set_target(tab.index() as f32);
    st.last_anim_tick = Some(Instant::now());
    st.open_overflow_menu_id = None;
    st.filter_dropdown_open = false;
    st.active_plugin_modal_id = None;
    st.modal_open_select_key = None;
    st.report_modal_plugin_id = None;
    st.edit_modal_plugin_id = None;
    st.edit_field_focus = None;
    st.search_focused = false;
    st.error_banner = None;
    st.category_filter = PluginCategoryFilter::All;
    st.filter_mode = PluginFilterMode::All;
    if tab != SunriseSettingsTab::Marketplace {
        st.selected_marketplace_id = None;
        st.submit_guide_open = false;
    }
    let _ = st.refresh_atomics();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    crate::wndproc::request_chatbar_anim_timer_start();
    invalidate_phoenix_window();
}

pub fn is_filter_dropdown_open() -> bool {
    ui_state().lock().filter_dropdown_open
}

pub fn set_filter_dropdown_open(open: bool) {
    let mut st = ui_state().lock();
    st.filter_dropdown_open = open;
    if open {
        st.open_overflow_menu_id = None;
        let _ = st.clear_text_focus();
    }
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
}

pub fn active_filter_mode() -> PluginFilterMode {
    ui_state().lock().filter_mode
}

pub fn active_plugin_settings_modal_id() -> Option<String> {
    ui_state().lock().active_plugin_modal_id.clone()
}

pub fn open_plugin_settings_modal(plugin_id: &str) -> bool {
    let exists = {
        let snap = snapshot_store().read();
        snap.plugins.iter().any(|p| p.id == plugin_id)
            || snap.marketplace.iter().any(|m| m.id == plugin_id && m.installed)
    };
    if !exists {
        return false;
    }
    let mut st = ui_state().lock();
    st.active_plugin_modal_id = Some(plugin_id.to_owned());
    st.modal_open_select_key = None;
    st.active_custom_modal = None;
    st.filter_dropdown_open = false;
    st.open_overflow_menu_id = None;
    st.report_modal_plugin_id = None;
    st.edit_modal_plugin_id = None;
    let _ = st.clear_text_focus();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
    true
}

pub fn open_select_id() -> Option<String> {
    let st = ui_state().lock();
    if let Some(ref key) = st.modal_open_select_key {
        return Some(key.clone());
    }
    if st.filter_dropdown_open {
        return Some("filter-mode".to_owned());
    }
    None
}

pub fn active_modal_id() -> Option<String> {
    let st = ui_state().lock();
    if let Some(ref pid) = st.active_plugin_modal_id {
        return Some(format!("plugin-settings:{pid}"));
    }
    if let Some(ref spec) = st.active_custom_modal {
        return Some(spec.modal_id.clone());
    }
    if let Some(ref pid) = st.report_modal_plugin_id {
        return Some(format!("report:{pid}"));
    }
    if let Some(ref pid) = st.edit_modal_plugin_id {
        return Some(format!("edit:{pid}"));
    }
    None
}

pub fn open_custom_modal(spec: ModalSpec) {
    let mut st = ui_state().lock();
    st.active_custom_modal = Some(spec);
    st.active_plugin_modal_id = None;
    st.modal_open_select_key = None;
    st.filter_dropdown_open = false;
    st.open_overflow_menu_id = None;
    st.report_modal_plugin_id = None;
    st.edit_modal_plugin_id = None;
    let _ = st.clear_text_focus();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
}

pub fn close_custom_modal(plugin_id: Option<&str>, modal_id: Option<&str>) -> bool {
    let closed = {
        let mut st = ui_state().lock();
        let should_close = match &st.active_custom_modal {
            Some(cur) => {
                let plugin_ok = plugin_id.map(|p| cur.plugin_id == p).unwrap_or(true);
                let id_ok = modal_id.map(|m| cur.modal_id == m).unwrap_or(true);
                plugin_ok && id_ok
            }
            None => false,
        };
        if should_close {
            st.active_custom_modal.take()
        } else {
            None
        }
    };
    if let Some(spec) = closed {
        crate::prepaint::clear_settings_hitboxes();
        emit_native_settings_action(NativeSettingsAction::CloseCustomModal {
            modal_id: spec.modal_id,
            on_close: spec.on_close,
        });
        invalidate_phoenix_window();
        true
    } else {
        false
    }
}

pub fn clear_plugin_modals(plugin_id: &str) -> bool {
    close_custom_modal(Some(plugin_id), None)
}

pub fn active_custom_modal_id() -> Option<String> {
    ui_state()
        .lock()
        .active_custom_modal
        .as_ref()
        .map(|m| m.modal_id.clone())
}

pub fn close_active_modal() -> bool {
    let custom = {
        let mut st = ui_state().lock();
        let had_plugin = st.active_plugin_modal_id.take().is_some();
        st.modal_open_select_key = None;
        let had_report = st.report_modal_plugin_id.take().is_some();
        let had_edit = st.edit_modal_plugin_id.take().is_some();
        st.edit_field_focus = None;
        st.edit_error = None;
        let custom = st.active_custom_modal.take();
        let _ = st.refresh_atomics();
        if !had_plugin && !had_report && !had_edit && custom.is_none() {
            return false;
        }
        custom
    };
    crate::prepaint::clear_settings_hitboxes();
    if let Some(spec) = custom {
        emit_native_settings_action(NativeSettingsAction::CloseCustomModal {
            modal_id: spec.modal_id,
            on_close: spec.on_close,
        });
    }
    invalidate_phoenix_window();
    true
}

pub fn dismiss_active_settings_overlay_on_escape() -> bool {
    if !SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    {
        let mut st = ui_state().lock();
        if st.modal_open_select_key.take().is_some() {
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        if st.filter_dropdown_open {
            st.filter_dropdown_open = false;
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        if st.open_overflow_menu_id.take().is_some() {
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
    }
    close_active_modal()
}

pub fn marketplace_install_progress(plugin_id: &str) -> Option<f32> {
    ui_state()
        .lock()
        .install_anims
        .get(plugin_id)
        .map(CardInstallAnim::progress)
}

pub fn set_settings_error_banner(error: Option<String>) {
    let mut st = ui_state().lock();
    if error.is_some() {
        st.install_anims.clear();
    }
    st.error_banner = error;
    let _ = st.refresh_atomics();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
}

pub fn settings_search_query() -> String {
    ui_state().lock().search_query.clone()
}

pub fn set_settings_search_query(query: impl Into<String>) {
    let mut st = ui_state().lock();
    st.search_query = query.into();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
}

pub fn selected_marketplace_detail_id() -> Option<String> {
    ui_state().lock().selected_marketplace_id.clone()
}

pub fn open_marketplace_detail(plugin_id: &str) -> bool {
    let exists = snapshot_store()
        .read()
        .marketplace
        .iter()
        .any(|m| m.id == plugin_id);
    if !exists {
        return false;
    }
    let mut st = ui_state().lock();
    st.active_tab = SunriseSettingsTab::Marketplace;
    st.tab_indicator_spring
        .set_target(SunriseSettingsTab::Marketplace.index() as f32);
    st.selected_marketplace_id = Some(plugin_id.to_owned());
    st.filter_dropdown_open = false;
    st.open_overflow_menu_id = None;
    st.active_plugin_modal_id = None;
    st.modal_open_select_key = None;
    st.report_modal_plugin_id = None;
    st.edit_modal_plugin_id = None;
    st.edit_field_focus = None;
    st.search_focused = false;
    let _ = st.refresh_atomics();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
    true
}

pub fn close_marketplace_detail() {
    let mut st = ui_state().lock();
    st.selected_marketplace_id = None;
    st.filter_dropdown_open = false;
    st.open_overflow_menu_id = None;
    st.active_plugin_modal_id = None;
    st.modal_open_select_key = None;
    st.report_modal_plugin_id = None;
    st.edit_modal_plugin_id = None;
    st.edit_field_focus = None;
    let _ = st.refresh_atomics();
    drop(st);
    crate::prepaint::clear_settings_hitboxes();
    invalidate_phoenix_window();
}

pub fn last_copied_manifest_summary() -> Option<String> {
    ui_state().lock().last_copied_manifest.clone()
}

pub fn reset_settings_ui_state_for_tests() {
    let mut st = ui_state().lock();
    *st = SettingsUiState::default();
    let _ = st.refresh_atomics();
    LATEST_SETTINGS_PANE_WIDTH_BITS.store(960.0f32.to_bits(), Ordering::Release);
    if let Some(cell) = LATEST_HOST_ORIGIN.get() {
        *cell.lock() = (0.0, 0.0);
    }
    if let Some(cell) = LATEST_FILTER_TRIGGER_RECT.get() {
        *cell.lock() = None;
    }
}

pub fn tick_settings_animations_dt(dt_secs: f32) -> bool {
    let mut st = ui_state().lock();
    let dt = dt_secs.clamp(0.0, 0.05);
    st.step_install_anims(dt);
    let _ = st.tab_indicator_spring.step(dt);
    for sp in st.switch_springs.values_mut() {
        let _ = sp.step(dt);
    }
    st.refresh_atomics()
}

pub fn tick_settings_animations_now() -> bool {
    if !SETTINGS_ANIM_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut st = ui_state().lock();
    let now = Instant::now();
    let dt = st
        .last_anim_tick
        .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
        .unwrap_or(1.0 / 60.0)
        .clamp(0.001, 0.05);
    st.last_anim_tick = Some(now);
    st.step_install_anims(dt);
    let _ = st.tab_indicator_spring.step(dt);
    for sp in st.switch_springs.values_mut() {
        let _ = sp.step(dt);
    }
    st.refresh_atomics()
}

pub fn sync_settings_hover_from_hit_test(
    logical_x: f32,
    logical_y: f32,
    fallback_xy: Option<(f32, f32)>,
) -> bool {
    if !SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) {
        if SETTINGS_HOVER_ACTIVE.load(Ordering::Relaxed) {
            let mut st = ui_state().lock();
            st.hovered_id = None;
            let _ = st.refresh_atomics();
            return true;
        }
        return false;
    }
    if !SETTINGS_HOVER_ACTIVE.load(Ordering::Relaxed) {
        let hit = crate::prepaint::hit_test_settings_hover_changed(logical_x, logical_y, None)
            .or_else(|| {
                fallback_xy.and_then(|(fx, fy)| {
                    crate::prepaint::hit_test_settings_hover_changed(fx, fy, None)
                })
            });
        let Some(next) = hit else {
            return false;
        };
        let mut st = ui_state().lock();
        st.hovered_id = next;
        let _ = st.refresh_atomics();
        return true;
    }
    let mut st = ui_state().lock();
    let cur = st.hovered_id.as_deref();
    let matched = crate::prepaint::hit_test_settings_hover_changed(logical_x, logical_y, cur);
    let next_change = match matched {
        Some(None) => {
            if let Some((fx, fy)) = fallback_xy {
                crate::prepaint::hit_test_settings_hover_changed(fx, fy, cur)
            } else {
                Some(None)
            }
        }
        other => other,
    };
    let Some(next) = next_change else {
        return false;
    };
    st.hovered_id = next;
    let _ = st.refresh_atomics();
    true
}

pub fn clear_settings_hover() -> bool {
    if !SETTINGS_HOVER_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut st = ui_state().lock();
    st.hovered_id = None;
    let _ = st.refresh_atomics();
    true
}

pub fn clear_settings_focus_on_outside_click() {
    if !SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut st = ui_state().lock();
    let mut changed = st.clear_text_focus();
    if st.open_overflow_menu_id.take().is_some() {
        changed = true;
    }
    if st.filter_dropdown_open {
        st.filter_dropdown_open = false;
        changed = true;
    }
    if st.modal_open_select_key.take().is_some() {
        changed = true;
    }
    drop(st);
    if changed {
        crate::prepaint::clear_settings_hitboxes();
        invalidate_phoenix_window();
    }
}

pub fn handle_settings_text_char(codepoint: u32) -> bool {
    if !is_settings_text_input_focused() {
        return false;
    }
    let Some(ch) = char::from_u32(codepoint) else {
        return false;
    };
    if ch.is_control() {
        return true;
    }
    let mut st = ui_state().lock();
    if st.edit_modal_plugin_id.is_some() {
        match st.edit_field_focus {
            Some(EditListingField::Description) => {
                if st.edit_description.len() < 240 {
                    st.edit_description.push(ch);
                }
            }
            Some(EditListingField::DiscordInvite) => {
                if st.edit_discord_invite.len() < 128 && !ch.is_whitespace() {
                    st.edit_discord_invite.push(ch);
                }
            }
            Some(EditListingField::Readme) => {
                if st.edit_readme.len() < 4096 {
                    st.edit_readme.push(ch);
                }
            }
            None => return false,
        }
        st.edit_error = None;
    } else if st.search_focused {
        if st.search_query.len() < 96 {
            st.search_query.push(ch);
        }
    } else {
        return false;
    }
    drop(st);
    invalidate_phoenix_window();
    true
}

pub fn handle_settings_text_key_down(vk: u32) -> bool {
    if !is_settings_text_input_focused() {
        return false;
    }
    const VK_BACK_U32: u32 = 0x08;
    const VK_TAB_U32: u32 = 0x09;
    const VK_RETURN_U32: u32 = 0x0D;
    const VK_ESCAPE_U32: u32 = 0x1B;

    let mut st = ui_state().lock();
    match vk {
        VK_BACK_U32 => {
            if st.edit_modal_plugin_id.is_some() {
                match st.edit_field_focus {
                    Some(EditListingField::Description) => {
                        st.edit_description.pop();
                    }
                    Some(EditListingField::DiscordInvite) => {
                        st.edit_discord_invite.pop();
                    }
                    Some(EditListingField::Readme) => {
                        st.edit_readme.pop();
                    }
                    None => return false,
                }
            } else if st.search_focused {
                st.search_query.pop();
            } else {
                return false;
            }
        }
        VK_ESCAPE_U32 => {
            if st.edit_modal_plugin_id.is_some() {
                st.edit_field_focus = None;
            } else if st.search_focused {
                if !st.search_query.is_empty() {
                    st.search_query.clear();
                } else {
                    st.search_focused = false;
                }
            } else {
                return false;
            }
            let _ = st.refresh_atomics();
        }
        VK_RETURN_U32 => {
            if st.edit_modal_plugin_id.is_some() && st.edit_field_focus == Some(EditListingField::Readme) {
                if st.edit_readme.len() < 4096 {
                    st.edit_readme.push('\n');
                }
            } else {
                let _ = st.clear_text_focus();
            }
        }
        VK_TAB_U32 => {
            if st.edit_modal_plugin_id.is_some() {
                st.edit_field_focus = Some(match st.edit_field_focus {
                    Some(EditListingField::Description) => EditListingField::DiscordInvite,
                    Some(EditListingField::DiscordInvite) => EditListingField::Readme,
                    _ => EditListingField::Description,
                });
            }
        }
        _ => return false,
    }
    drop(st);
    invalidate_phoenix_window();
    true
}

fn emit_native_settings_action(act: NativeSettingsAction) {
    NATIVE_ACTION_CLICKS.fetch_add(1, Ordering::Relaxed);
    if let Some(cb_lock) = ACTION_CALLBACK.get() {
        if let Some(cb) = cb_lock.lock().as_ref() {
            cb(act);
        }
    }
}

pub fn dispatch_native_settings_hit(element_id: &str) -> bool {
    if !element_id.starts_with("sunrise-") {
        return false;
    }

    match element_id {
        "sunrise-tab-plugins" => {
            set_active_settings_tab(SunriseSettingsTab::Plugins);
            return true;
        }
        "sunrise-tab-marketplace" => {
            set_active_settings_tab(SunriseSettingsTab::Marketplace);
            return true;
        }
        "sunrise-tab-themes" => {
            set_active_settings_tab(SunriseSettingsTab::Themes);
            return true;
        }
        "sunrise-tab-settings" => {
            set_active_settings_tab(SunriseSettingsTab::Settings);
            return true;
        }
        "sunrise-search-input" => {
            let mut st = ui_state().lock();
            st.search_focused = true;
            st.edit_field_focus = None;
            st.open_overflow_menu_id = None;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-search-clear" => {
            let mut st = ui_state().lock();
            st.search_query.clear();
            st.search_focused = true;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-filter-dropdown-trigger" | "sunrise-filter-mode" => {
            let mut st = ui_state().lock();
            st.filter_dropdown_open = !st.filter_dropdown_open;
            st.open_overflow_menu_id = None;
            st.search_focused = false;
            let _ = st.refresh_atomics();
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-dropdown-scrim" => {
            let mut st = ui_state().lock();
            st.filter_dropdown_open = false;
            st.open_overflow_menu_id = None;
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-dropdown-item-all" => {
            let mut st = ui_state().lock();
            st.filter_mode = PluginFilterMode::All;
            st.filter_dropdown_open = false;
            let _ = st.clear_text_focus();
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-dropdown-item-enabled" => {
            let mut st = ui_state().lock();
            st.filter_mode = PluginFilterMode::Enabled;
            st.filter_dropdown_open = false;
            let _ = st.clear_text_focus();
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-dropdown-item-disabled" => {
            let mut st = ui_state().lock();
            st.filter_mode = PluginFilterMode::Disabled;
            st.filter_dropdown_open = false;
            let _ = st.clear_text_focus();
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-modal-scrim" | "sunrise-modal-close" | "sunrise-modal-done" => {
            let _ = close_active_modal();
            return true;
        }
        "sunrise-modal-card" | "sunrise-modal-frame" => {
            let mut st = ui_state().lock();
            if st.modal_open_select_key.take().is_some() {
                drop(st);
                crate::prepaint::clear_settings_hitboxes();
                invalidate_phoenix_window();
            }
            return true;
        }
        "sunrise-error-dismiss" => {
            ui_state().lock().error_banner = None;
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-cat-all" => {
            let mut st = ui_state().lock();
            st.category_filter = PluginCategoryFilter::All;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-cat-enabled" => {
            let mut st = ui_state().lock();
            st.category_filter = PluginCategoryFilter::Enabled;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-cat-privacy" => {
            let mut st = ui_state().lock();
            st.category_filter = PluginCategoryFilter::Privacy;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-cat-utility" => {
            let mut st = ui_state().lock();
            st.category_filter = PluginCategoryFilter::Utility;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-cat-chat" => {
            let mut st = ui_state().lock();
            st.category_filter = PluginCategoryFilter::Chat;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-cat-appearance" => {
            let mut st = ui_state().lock();
            st.category_filter = PluginCategoryFilter::Appearance;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-back" => {
            close_marketplace_detail();
            return true;
        }
        "sunrise-market-submit-toggle" => {
            let mut st = ui_state().lock();
            st.submit_guide_open = !st.submit_guide_open;
            let _ = st.clear_text_focus();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-refresh" => {
            emit_native_settings_action(NativeSettingsAction::RefreshMarketplace);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-report-cancel" => {
            let mut st = ui_state().lock();
            st.report_modal_plugin_id = None;
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-report-submit" => {
            let (pid, reason) = {
                let mut st = ui_state().lock();
                let Some(pid) = st.report_modal_plugin_id.take() else {
                    return true;
                };
                let reason = st.report_reason.code().to_owned();
                st.error_banner = None;
                (pid, reason)
            };
            emit_native_settings_action(NativeSettingsAction::SubmitMarketplaceReport {
                plugin_id: pid,
                reason,
                details: "Submitted from Sunrise Marketplace UI".to_owned(),
            });
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-edit-field-desc" => {
            let mut st = ui_state().lock();
            st.edit_field_focus = Some(EditListingField::Description);
            st.search_focused = false;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-edit-field-discord" => {
            let mut st = ui_state().lock();
            st.edit_field_focus = Some(EditListingField::DiscordInvite);
            st.search_focused = false;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-edit-field-readme" => {
            let mut st = ui_state().lock();
            st.edit_field_focus = Some(EditListingField::Readme);
            st.search_focused = false;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-edit-cancel" => {
            let mut st = ui_state().lock();
            st.edit_modal_plugin_id = None;
            st.edit_field_focus = None;
            st.edit_error = None;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-edit-save" => {
            let payload = {
                let mut st = ui_state().lock();
                let Some(pid) = st.edit_modal_plugin_id.clone() else {
                    return true;
                };
                let invite_raw = st.edit_discord_invite.trim().to_owned();
                let invite = if invite_raw.is_empty() {
                    None
                } else {
                    match validate_discord_invite_url(&invite_raw) {
                        Some(valid) => Some(valid),
                        None => {
                            st.edit_error = Some(
                                "Discord server must be a valid https://discord.gg/<code> or https://discord.com/invite/<code> link.".to_owned(),
                            );
                            drop(st);
                            invalidate_phoenix_window();
                            return true;
                        }
                    }
                };
                st.edit_modal_plugin_id = None;
                st.edit_field_focus = None;
                st.edit_error = None;
                st.error_banner = None;
                let _ = st.refresh_atomics();
                (pid, st.edit_description.clone(), invite, st.edit_readme.clone())
            };
            emit_native_settings_action(NativeSettingsAction::UpdateOwnedMarketplaceListing {
                plugin_id: payload.0,
                description: payload.1,
                discord_server: payload.2,
                readme_markdown: payload.3,
            });
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-quickcss-drawer" => {
            emit_native_settings_action(NativeSettingsAction::OpenSafeModeDrawer);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-element-picker" => {
            emit_native_settings_action(NativeSettingsAction::StartElementPicker);
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-runtime-console" => {
            emit_native_settings_action(NativeSettingsAction::OpenRuntimeConsole);
            invalidate_phoenix_window();
            return true;
        }
        _ => {}
    }

    if let Some(reason_code) = element_id.strip_prefix("sunrise-market-report-reason-") {
        if let Some(reason) = MarketplaceReportReason::ALL
            .iter()
            .copied()
            .find(|r| r.code() == reason_code)
        {
            ui_state().lock().report_reason = reason;
            invalidate_phoenix_window();
            return true;
        }
    }

    if let Some(pid) = element_id
        .strip_prefix("sunrise-plugin-gear-")
        .or_else(|| element_id.strip_prefix("sunrise-market-gear-"))
    {
        return open_plugin_settings_modal(pid);
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-overflow-item-uninstall-") {
        return dispatch_native_settings_hit(&format!("sunrise-market-uninstall-{pid}"));
    }
    if let Some(pid) = element_id.strip_prefix("sunrise-overflow-item-report-") {
        return dispatch_native_settings_hit(&format!("sunrise-market-report-{pid}"));
    }
    if let Some(pid) = element_id.strip_prefix("sunrise-overflow-item-edit-") {
        return dispatch_native_settings_hit(&format!("sunrise-market-edit-{pid}"));
    }
    if let Some(pid) = element_id.strip_prefix("sunrise-overflow-item-copy-") {
        return dispatch_native_settings_hit(&format!("sunrise-market-copy-hash-{pid}"));
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-modal-reset-") {
        emit_native_settings_action(NativeSettingsAction::ResetPluginSettings {
            plugin_id: pid.to_owned(),
        });
        invalidate_phoenix_window();
        return true;
    }

    if let Some(rest) = element_id.strip_prefix("sunrise-modal-select-trigger-") {
        let mut st = ui_state().lock();
        if st.modal_open_select_key.as_deref() == Some(rest) {
            st.modal_open_select_key = None;
        } else {
            st.modal_open_select_key = Some(rest.to_owned());
        }
        drop(st);
        crate::prepaint::clear_settings_hitboxes();
        invalidate_phoenix_window();
        return true;
    }

    if let Some(rest) = element_id.strip_prefix("sunrise-modal-select-opt-") {
        let mut parts = rest.splitn(3, "__");
        if let (Some(pid), Some(key), Some(val)) = (parts.next(), parts.next(), parts.next()) {
            ui_state().lock().modal_open_select_key = None;
            crate::prepaint::clear_settings_hitboxes();
            let value_json = serde_json::to_string(val).unwrap_or_else(|_| format!("\"{val}\""));
            emit_native_settings_action(NativeSettingsAction::UpdatePluginSetting {
                plugin_id: pid.to_owned(),
                key: key.to_owned(),
                value_json,
            });
            invalidate_phoenix_window();
            return true;
        }
    }

    if let Some(rest) = element_id.strip_prefix("sunrise-modal-slider-dec-") {
        if let Some((pid, key)) = rest.split_once("__") {
            let next_val = snapshot_store()
                .read()
                .plugins
                .iter()
                .find(|p| p.id == pid)
                .and_then(|p| p.settings.iter().find(|s| s.key == key))
                .and_then(|s| s.slider)
                .map(|(cur, min, max, step)| (cur - step.max(1.0)).clamp(min, max));
            if let Some(val) = next_val {
                emit_native_settings_action(NativeSettingsAction::UpdatePluginSetting {
                    plugin_id: pid.to_owned(),
                    key: key.to_owned(),
                    value_json: format!("{val}"),
                });
                invalidate_phoenix_window();
                return true;
            }
        }
    }

    if let Some(rest) = element_id.strip_prefix("sunrise-modal-slider-inc-") {
        if let Some((pid, key)) = rest.split_once("__") {
            let next_val = snapshot_store()
                .read()
                .plugins
                .iter()
                .find(|p| p.id == pid)
                .and_then(|p| p.settings.iter().find(|s| s.key == key))
                .and_then(|s| s.slider)
                .map(|(cur, min, max, step)| (cur + step.max(1.0)).clamp(min, max));
            if let Some(val) = next_val {
                emit_native_settings_action(NativeSettingsAction::UpdatePluginSetting {
                    plugin_id: pid.to_owned(),
                    key: key.to_owned(),
                    value_json: format!("{val}"),
                });
                invalidate_phoenix_window();
                return true;
            }
        }
    }

    if let Some(rest) = element_id.strip_prefix("sunrise-plugin-setting-") {
        if let Some((pid, key)) = rest.split_once("__") {
            let next_val = snapshot_store()
                .read()
                .plugins
                .iter()
                .find(|p| p.id == pid)
                .and_then(|p| p.settings.iter().find(|s| s.key == key))
                .and_then(|s| s.bool_value)
                .map(|cur| !cur);
            if let Some(next_value) = next_val {
                {
                    let mut st = ui_state().lock();
                    let _ = st.sync_switch_target(&format!("setting:{pid}:{key}"), next_value, true);
                    let _ = st.refresh_atomics();
                }
                crate::wndproc::request_chatbar_anim_timer_start();
                emit_native_settings_action(NativeSettingsAction::TogglePluginSetting {
                    plugin_id: pid.to_owned(),
                    key: key.to_owned(),
                    next_value,
                });
                invalidate_phoenix_window();
                return true;
            }
        }
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-plugin-toggle-") {
        let next = snapshot_store()
            .read()
            .plugins
            .iter()
            .find(|p| p.id == pid)
            .map(|p| !p.enabled);
        if let Some(next_enabled) = next {
            {
                let mut st = ui_state().lock();
                let _ = st.sync_switch_target(&format!("plugin:{pid}"), next_enabled, true);
                let _ = st.refresh_atomics();
            }
            crate::wndproc::request_chatbar_anim_timer_start();
            emit_native_settings_action(NativeSettingsAction::TogglePlugin {
                plugin_id: pid.to_owned(),
                next_enabled,
            });
            invalidate_phoenix_window();
            return true;
        }
    }

    if let Some(tid) = element_id.strip_prefix("sunrise-theme-toggle-") {
        let next = snapshot_store()
            .read()
            .themes
            .iter()
            .find(|t| t.id == tid)
            .map(|t| !t.enabled);
        if let Some(next_enabled) = next {
            {
                let mut st = ui_state().lock();
                let _ = st.sync_switch_target(&format!("theme:{tid}"), next_enabled, true);
                let _ = st.refresh_atomics();
            }
            crate::wndproc::request_chatbar_anim_timer_start();
            emit_native_settings_action(NativeSettingsAction::ToggleTheme {
                theme_id: tid.to_owned(),
                next_enabled,
            });
            invalidate_phoenix_window();
            return true;
        }
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-open-") {
        return open_marketplace_detail(pid);
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-more-") {
        let mut st = ui_state().lock();
        if st.open_overflow_menu_id.as_deref() == Some(pid) {
            st.open_overflow_menu_id = None;
        } else {
            st.open_overflow_menu_id = Some(pid.to_owned());
            st.filter_dropdown_open = false;
        }
        let _ = st.clear_text_focus();
        drop(st);
        crate::prepaint::clear_settings_hitboxes();
        invalidate_phoenix_window();
        return true;
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-install-") {
        {
            let mut st = ui_state().lock();
            st.open_overflow_menu_id = None;
            st.filter_dropdown_open = false;
            st.error_banner = None;
            st.install_anims.insert(
                pid.to_owned(),
                CardInstallAnim {
                    elapsed: 0.0,
                    total_elapsed: 0.0,
                    duration: CARD_INSTALL_MIN_DURATION_SECS,
                    completed_in_snapshot: false,
                },
            );
            st.last_anim_tick = Some(Instant::now());
            let _ = st.refresh_atomics();
        }
        crate::prepaint::clear_settings_hitboxes();
        crate::wndproc::request_chatbar_anim_timer_start();
        emit_native_settings_action(NativeSettingsAction::InstallMarketplacePlugin {
            plugin_id: pid.to_owned(),
        });
        invalidate_phoenix_window();
        return true;
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-uninstall-") {
        {
            let mut st = ui_state().lock();
            st.open_overflow_menu_id = None;
            st.filter_dropdown_open = false;
            st.install_anims.remove(pid);
            st.error_banner = None;
            let _ = st.refresh_atomics();
        }
        crate::prepaint::clear_settings_hitboxes();
        emit_native_settings_action(NativeSettingsAction::UninstallMarketplacePlugin {
            plugin_id: pid.to_owned(),
        });
        invalidate_phoenix_window();
        return true;
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-report-") {
        let mut st = ui_state().lock();
        st.open_overflow_menu_id = None;
        st.edit_modal_plugin_id = None;
        st.selected_marketplace_id = Some(pid.to_owned());
        st.report_modal_plugin_id = Some(pid.to_owned());
        st.report_reason = MarketplaceReportReason::MalwareSuspicious;
        let _ = st.clear_text_focus();
        drop(st);
        crate::prepaint::clear_settings_hitboxes();
        invalidate_phoenix_window();
        return true;
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-edit-") {
        let entry = snapshot_store()
            .read()
            .marketplace
            .iter()
            .find(|m| m.id == pid && m.owned_by_user)
            .cloned();
        if let Some(item) = entry {
            let mut st = ui_state().lock();
            st.open_overflow_menu_id = None;
            st.report_modal_plugin_id = None;
            st.selected_marketplace_id = Some(item.id.clone());
            st.edit_modal_plugin_id = Some(item.id);
            st.edit_description = item.description;
            st.edit_discord_invite = item.discord_server.unwrap_or_default();
            st.edit_readme = item.readme_markdown;
            st.edit_field_focus = Some(EditListingField::Description);
            st.edit_error = None;
            let _ = st.refresh_atomics();
            drop(st);
            invalidate_phoenix_window();
            return true;
        }
        return false;
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-copy-hash-") {
        let entry = snapshot_store()
            .read()
            .marketplace
            .iter()
            .find(|m| m.id == pid)
            .cloned();
        if let Some(item) = entry {
            let summary = format!(
                "{}@{} sha256:{} permissions:[{}]",
                item.id,
                item.version,
                item.sha256,
                item.permissions.join(",")
            );
            if !is_background_mode() {
                let _ = copy_text_to_windows_clipboard(&summary);
            }
            let mut st = ui_state().lock();
            st.open_overflow_menu_id = None;
            st.last_copied_manifest = Some(summary);
            drop(st);
            crate::prepaint::clear_settings_hitboxes();
            invalidate_phoenix_window();
            return true;
        }
        return false;
    }

    if let Some(pid) = element_id.strip_prefix("sunrise-market-link-discord-") {
        let invite = snapshot_store()
            .read()
            .marketplace
            .iter()
            .find(|m| m.id == pid)
            .and_then(|m| m.discord_server.clone());
        if let Some(url) = invite {
            let opened = open_validated_discord_invite(&url);
            if opened {
                invalidate_phoenix_window();
            }
            return opened;
        }
        return false;
    }

    let action = action_map().read().get(element_id).cloned();
    let Some(act) = action else {
        return false;
    };
    if let NativeSettingsAction::TogglePlugin {
        ref plugin_id,
        next_enabled,
    } = act
    {
        let mut st = ui_state().lock();
        let _ = st.sync_switch_target(&format!("plugin:{plugin_id}"), next_enabled, true);
        let _ = st.refresh_atomics();
        drop(st);
        crate::wndproc::request_chatbar_anim_timer_start();
    }
    emit_native_settings_action(act);
    invalidate_phoenix_window();
    true
}

pub fn make_phoenix_shared_string_24(text: &str) -> PhoenixSharedString24 {
    let mut out = PhoenixSharedString24([0u8; 24]);
    let bytes = text.as_bytes();
    if !bytes.is_empty() && bytes.len() < SHARED_STRING_STATIC_TAG as usize {
        unsafe {
            let _ = write_inline_shared_string_24(out.0.as_mut_ptr(), text);
        }
        return out;
    }
    let static_ref = string_pool().lock().intern(text);
    out.0[0] = SHARED_STRING_STATIC_TAG;
    let ptr_bytes = (static_ref.as_ptr() as usize).to_le_bytes();
    let len_bytes = static_ref.len().to_le_bytes();
    out.0[8..16].copy_from_slice(&ptr_bytes);
    out.0[16..24].copy_from_slice(&len_bytes);
    out
}

pub fn intern_static_str(text: &str) -> &'static str {
    string_pool().lock().intern(text)
}

pub fn install_native_settings_bindings(bindings: NativeSettingsBindings) {
    *bindings_store().write() = bindings;
}

pub fn install_native_settings_detour_orig_ptrs(
    us_render_nav_item: *mut c_void,
    us_item_click: *mut c_void,
    us_pane_dispatch: *mut c_void,
) {
    if !us_render_nav_item.is_null() {
        ORIG_US_RENDER_NAV_ITEM.store(us_render_nav_item, Ordering::Release);
    }
    if !us_item_click.is_null() {
        ORIG_US_ITEM_CLICK.store(us_item_click, Ordering::Release);
    }
    if !us_pane_dispatch.is_null() {
        ORIG_US_PANE_DISPATCH.store(us_pane_dispatch, Ordering::Release);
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
    let raw_fn = GPUI_APP_REFRESH_WINDOWS.load(Ordering::Acquire);
    if raw_fn.is_null() {
        return false;
    }
    let cached = crate::seams::latest_gpui_app_ptr();
    let app_ptr = if !cached.is_null() {
        if (app_hint as usize) >= MIN_VALID_USER_PTR && app_hint == cached {
            app_hint
        } else {
            cached
        }
    } else if (app_hint as usize) >= MIN_VALID_USER_PTR {
        app_hint
    } else {
        return false;
    };
    PENDING_APP_REFRESH.store(false, Ordering::Release);
    let refresh_fn: FnGpuiAppRefreshWindows = unsafe { std::mem::transmute(raw_fn) };
    unsafe { refresh_fn(app_ptr) };
    GPUI_APP_REFRESH_COUNT.fetch_add(1, Ordering::Relaxed);
    true
}

pub fn flush_pending_gpui_app_refresh(app_hint: *mut c_void) -> bool {
    if !PENDING_APP_REFRESH.load(Ordering::Relaxed) {
        return false;
    }
    let raw_fn = GPUI_APP_REFRESH_WINDOWS.load(Ordering::Acquire);
    if raw_fn.is_null() {
        PENDING_APP_REFRESH.store(false, Ordering::Release);
        return false;
    }
    if PENDING_APP_REFRESH.swap(false, Ordering::AcqRel) {
        return trigger_gpui_app_refresh_now(app_hint);
    }
    false
}

pub fn native_nav_unstick_count() -> u64 {
    NATIVE_NAV_UNSTICK_COUNT.load(Ordering::Relaxed)
}

pub unsafe fn unwrap_mana_cx_theme(ret: *const u8) -> *const c_void {
    if (ret as usize) < MIN_VALID_USER_PTR {
        return std::ptr::null();
    }
    let tag = unsafe { *(ret.add(0x10) as *const usize) };
    let ptr = unsafe { *(ret.add(0x18) as *const usize) };
    if ptr < MIN_VALID_USER_PTR {
        return std::ptr::null();
    }
    let unwrapped = match tag {
        0 => ptr,
        2 => ptr.saturating_add(0x10),
        _ => ptr.saturating_add(0x70),
    };
    unwrapped as *const c_void
}

pub unsafe fn record_wrapped_cx_theme(ret: *const u8) {
    if LATEST_THEME_PTR.load(Ordering::Relaxed).is_null() {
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

pub fn us_render_nav_item_hook_target() -> *const c_void {
    sunrise_us_render_nav_item_detour as *const c_void
}

pub fn us_item_click_hook_target() -> *const c_void {
    sunrise_us_item_click_detour as *const c_void
}

pub fn us_pane_dispatch_hook_target() -> *const c_void {
    sunrise_us_pane_dispatch_detour as *const c_void
}

pub fn register_native_settings_action_callback(
    cb: impl Fn(NativeSettingsAction) + Send + Sync + 'static,
) {
    let cell = ACTION_CALLBACK.get_or_init(|| Mutex::new(None));
    *cell.lock() = Some(Box::new(cb));
}

pub fn update_native_settings_snapshot(snapshot: NativeSettingsPageSnapshot) {
    let mut new_actions: FxHashMap<String, NativeSettingsAction> = FxHashMap::default();
    for p in &snapshot.plugins {
        new_actions.insert(
            format!("sunrise-plugin-{}", p.id),
            NativeSettingsAction::TogglePlugin {
                plugin_id: p.id.clone(),
                next_enabled: !p.enabled,
            },
        );
    }
    for t in &snapshot.themes {
        new_actions.insert(
            format!("sunrise-theme-{}", t.id),
            NativeSettingsAction::ToggleTheme {
                theme_id: t.id.clone(),
                next_enabled: !t.enabled,
            },
        );
    }
    *action_map().write() = new_actions;
    {
        let mut st = ui_state().lock();
        let mut any_anim_updated = false;
        for m in &snapshot.marketplace {
            if m.installed {
                if let Some(anim) = st.install_anims.get_mut(&m.id) {
                    anim.completed_in_snapshot = true;
                    any_anim_updated = true;
                }
            }
        }
        if any_anim_updated {
            st.last_anim_tick = Some(Instant::now());
            let _ = st.refresh_atomics();
            drop(st);
            crate::wndproc::request_chatbar_anim_timer_start();
        }
    }
    *snapshot_store().write() = snapshot;
    crate::prepaint::clear_settings_hitboxes();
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

pub fn deactivate_sunrise_settings_page() {
    crate::prepaint::reset_settings_modal_tracking();
    {
        let mut st = ui_state().lock();
        let _ = st.clear_text_focus();
        st.open_overflow_menu_id = None;
        st.filter_dropdown_open = false;
        st.active_plugin_modal_id = None;
        st.modal_open_select_key = None;
        st.active_custom_modal = None;
        st.hovered_id = None;
        let _ = st.refresh_atomics();
    }
    crate::prepaint::clear_settings_hitboxes();
    if SUNRISE_PAGE_ACTIVE.swap(false, Ordering::AcqRel) {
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

pub fn native_settings_action_clicks() -> u64 {
    NATIVE_ACTION_CLICKS.load(Ordering::Relaxed)
}

pub fn invalidate_phoenix_window() {
    request_pending_gpui_app_refresh();
    let hwnd = subclassed_hwnd()
        .or_else(|| global_sandwich().and_then(|s| s.lock().hwnd()));
    if let Some(seams) = crate::seams::global_seam_coordinator() {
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

unsafe fn read_nav_entry_id_str(id_ptr: *const u8) -> Option<&'static str> {
    if (id_ptr as usize) < MIN_VALID_USER_PTR {
        return None;
    }
    let tag = unsafe { *id_ptr };
    if tag == NAV_SECTION_ID_CUSTOM_TAG {
        let s_ptr = unsafe { std::ptr::read_unaligned(id_ptr.add(8) as *const *const u8) };
        let s_len = unsafe { std::ptr::read_unaligned(id_ptr.add(16) as *const usize) };
        if (s_ptr as usize) >= MIN_VALID_USER_PTR && s_len > 0 && s_len <= 256 {
            let bytes = unsafe { std::slice::from_raw_parts(s_ptr, s_len) };
            if let Ok(s) = std::str::from_utf8(bytes) {
                return Some(s);
            }
        }
    }
    unsafe { read_phoenix_shared_string_24(id_ptr) }
}

fn lerp_u8_channel(a: u8, b: u8, t: f32) -> u8 {
    let v = a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0);
    v.round().clamp(0.0, 255.0) as u8
}

fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    [
        lerp_u8_channel(a[0], b[0], t),
        lerp_u8_channel(a[1], b[1], t),
        lerp_u8_channel(a[2], b[2], t),
        lerp_u8_channel(a[3], b[3], t),
    ]
}

fn push_child_safe(
    host: &dyn PhoenixHostOps,
    parent: &mut [u8; PHOENIX_DIV_SIZE],
    child: Option<PhoenixAnyElement>,
) {
    if let Some(el) = child {
        if push_child_into_phoenix_div(host, parent, el).is_err() {
            host.release_any_element(el);
        }
    }
}

fn make_svg_icon(
    host: &dyn PhoenixHostOps,
    asset_path: &str,
    size_px: f32,
    rgba: [u8; 4],
) -> Option<PhoenixAnyElement> {
    host.gpui_svg_into_any(asset_path, size_px, crate::seams::srgba_to_hsla(rgba))
}

fn build_discord_green_switch(
    host: &dyn PhoenixHostOps,
    elem_id: &str,
    progress: f32,
    velocity: f32,
    hovered: bool,
) -> Option<PhoenixAnyElement> {
    let t = progress.clamp(0.0, 1.0);
    let on_bg = if hovered {
        [0x00, 0x85, 0x45, 0xFF]
    } else {
        [0x3D, 0x9E, 0x60, 0xFF]
    };
    let off_bg = if hovered {
        [0x97, 0x97, 0x9F, 0x33]
    } else {
        [0x00, 0x00, 0x00, 0x26]
    };
    let track_bg = lerp_rgba(off_bg, on_bg, t);
    let track_border = if t > 0.5 {
        [0x97, 0x97, 0x9F, 0x1F]
    } else if hovered {
        [0x97, 0x97, 0x9F, 0x66]
    } else {
        [0x97, 0x97, 0x9F, 0x33]
    };

    let stretch = (velocity * 0.6).clamp(0.0, 3.0);
    let thumb_w = 16.0 + stretch;
    let thumb_h = 16.0;
    let max_travel = (44.0 - 6.0 - thumb_w).max(16.0);
    let margin_left = 3.0 + max_travel * t;

    let mut track = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut track);
    host.gpui_div_set_id_str(&mut track, elem_id);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut track) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_size_px(sp, Some(44.0), Some(24.0));
            style_set_min_size_px(sp, Some(44.0), Some(24.0));
            style_set_radius(sp, 16.0);
            style_set_bg_rgba(sp, track_bg);
            style_set_border(sp, 1.0, track_border);
            style_set_cursor_pointer(sp);
        }
    }

    let mut thumb = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut thumb);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut thumb) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
            style_set_size_px(sp, Some(thumb_w), Some(thumb_h));
            style_set_radius(sp, 9.5);
            style_set_bg_rgba(sp, [0xFF, 0xFF, 0xFF, 0xFF]);
            style_set_margin(sp, 0.0, 0.0, 0.0, margin_left);
        }
    }
    if t > 0.55 {
        push_child_safe(
            host,
            &mut thumb,
            make_svg_icon(host, ICON_PATH_CHECK_SMALL, 10.0, [0x3D, 0x9E, 0x60, 0xFF]),
        );
    }
    let thumb_any = host.gpui_div_into_any(&mut thumb);
    if thumb_any.is_valid() {
        push_child_safe(host, &mut track, Some(thumb_any));
    }

    let any = host.gpui_div_into_any(&mut track);
    if any.is_valid() { Some(any) } else { None }
}

fn build_pill_badge(
    host: &dyn PhoenixHostOps,
    text: &str,
    bg: [u8; 4],
    fg: [u8; 4],
) -> Option<PhoenixAnyElement> {
    let mut pill = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut pill);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut pill) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
            style_set_bg_rgba(sp, bg);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x14]);
            style_set_radius(sp, 9999.0);
            style_set_padding(sp, 2.0, 8.0, 2.0, 8.0);
        }
    }
    push_child_safe(
        host,
        &mut pill,
        build_styled_text_div(host, text, 11.0, 500.0, fg, Some(14.0)),
    );
    let any = host.gpui_div_into_any(&mut pill);
    if any.is_valid() { Some(any) } else { None }
}

fn build_compact_button(
    host: &dyn PhoenixHostOps,
    elem_id: &str,
    label: &str,
    icon_path: Option<&str>,
    trailing_icon: Option<&str>,
    primary: bool,
    danger_hover: bool,
    hovered: bool,
) -> Option<PhoenixAnyElement> {
    let (bg, border, fg) = if primary {
        (
            if hovered {
                [0x44, 0x52, 0xBB, 0xFF]
            } else {
                [0x58, 0x65, 0xF2, 0xFF]
            },
            [0xFF, 0xFF, 0xFF, 0x14],
            [0xFF, 0xFF, 0xFF, 0xFF],
        )
    } else if danger_hover && hovered {
        (
            [0xF2, 0x3F, 0x43, 0x38],
            [0xF2, 0x3F, 0x43, 0x66],
            [0xFF, 0xFF, 0xFF, 0xFF],
        )
    } else {
        (
            if hovered {
                [0x97, 0x97, 0x9F, 0x2E]
            } else {
                [0x97, 0x97, 0x9F, 0x1F]
            },
            [0x97, 0x97, 0x9F, 0x14],
            if hovered {
                [0xFF, 0xFF, 0xFF, 0xFF]
            } else {
                [0xF3, 0xF3, 0xF4, 0xFF]
            },
        )
    };

    let mut btn = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut btn);
    host.gpui_div_set_id_str(&mut btn, elem_id);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut btn) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
            style_set_gap(sp, 6.0, 0.0);
            style_set_padding(sp, 6.0, 12.0, 6.0, 12.0);
            style_set_bg_rgba(sp, bg);
            style_set_border(sp, 1.0, border);
            style_set_radius(sp, 8.0);
            style_set_cursor_pointer(sp);
        }
    }
    if let Some(path) = icon_path {
        push_child_safe(host, &mut btn, make_svg_icon(host, path, 14.0, fg));
    }
    if !label.is_empty() {
        push_child_safe(
            host,
            &mut btn,
            build_styled_text_div(host, label, 13.0, 500.0, fg, Some(16.0)),
        );
    }
    if let Some(path) = trailing_icon {
        push_child_safe(host, &mut btn, make_svg_icon(host, path, 12.0, fg));
    }
    let any = host.gpui_div_into_any(&mut btn);
    if any.is_valid() { Some(any) } else { None }
}

fn build_icon_square_button(
    host: &dyn PhoenixHostOps,
    elem_id: &str,
    icon_path: &str,
    hovered: bool,
    active: bool,
) -> Option<PhoenixAnyElement> {
    let fg = if hovered || active {
        [0xFF, 0xFF, 0xFF, 0xFF]
    } else {
        [0xB5, 0xBA, 0xC1, 0xFF]
    };
    let mut btn = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut btn);
    host.gpui_div_set_id_str(&mut btn, elem_id);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut btn) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
            style_set_size_px(sp, Some(28.0), Some(28.0));
            style_set_min_size_px(sp, Some(28.0), Some(28.0));
            style_set_radius(sp, 6.0);
            if hovered || active {
                style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x2E]);
            }
            style_set_cursor_pointer(sp);
        }
    }
    push_child_safe(host, &mut btn, make_svg_icon(host, icon_path, 16.0, fg));
    let any = host.gpui_div_into_any(&mut btn);
    if any.is_valid() { Some(any) } else { None }
}

fn build_tab_bar(
    host: &dyn PhoenixHostOps,
    snap: &NativeSettingsPageSnapshot,
    active_tab: SunriseSettingsTab,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let mut bar = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut bar);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut bar) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_w_full(sp);
            style_set_gap(sp, 22.0, 0.0);
            style_set_border_edges(sp, [0.0, 0.0, 1.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
        }
    }

    let tabs = [
        (
            SunriseSettingsTab::Plugins,
            "sunrise-tab-plugins",
            format!("Plugins ({})", snap.plugins.len()),
            ICON_PATH_PUZZLE,
        ),
        (
            SunriseSettingsTab::Marketplace,
            "sunrise-tab-marketplace",
            format!("Marketplace ({})", snap.marketplace.len()),
            ICON_PATH_SHOP,
        ),
        (
            SunriseSettingsTab::Themes,
            "sunrise-tab-themes",
            format!("Themes ({})", snap.themes.len()),
            ICON_PATH_PALETTE,
        ),
        (
            SunriseSettingsTab::Settings,
            "sunrise-tab-settings",
            "Settings".to_owned(),
            ICON_PATH_SETTINGS,
        ),
    ];

    for (tab_kind, elem_id, label, icon_path) in tabs {
        let is_active = tab_kind == active_tab;
        let is_hovered = hovered_id == Some(elem_id);
        let fg = if is_active || is_hovered {
            [0xFF, 0xFF, 0xFF, 0xFF]
        } else {
            [0xC5, 0xC6, 0xCA, 0xFF]
        };

        let mut tab_div = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut tab_div);
        host.gpui_div_set_id_str(&mut tab_div, elem_id);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut tab_div) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
                style_set_gap(sp, 6.0, 0.0);
                style_set_padding(sp, 6.0, 2.0, 10.0, 2.0);
                style_set_cursor_pointer(sp);
                if is_active {
                    style_set_border_edges(sp, [0.0, 0.0, 2.0, 0.0], [0x58, 0x65, 0xF2, 0xFF]);
                } else if is_hovered {
                    style_set_border_edges(sp, [0.0, 0.0, 2.0, 0.0], [0x97, 0x97, 0x9F, 0x44]);
                }
            }
        }
        push_child_safe(host, &mut tab_div, make_svg_icon(host, icon_path, 14.0, fg));
        push_child_safe(
            host,
            &mut tab_div,
            build_styled_text_div(
                host,
                &label,
                14.0,
                if is_active { 600.0 } else { 500.0 },
                fg,
                Some(18.0),
            ),
        );
        let any = host.gpui_div_into_any(&mut tab_div);
        if any.is_valid() {
            push_child_safe(host, &mut bar, Some(any));
        }
    }

    let any = host.gpui_div_into_any(&mut bar);
    if any.is_valid() { Some(any) } else { None }
}

fn build_search_and_filter_bar(
    host: &dyn PhoenixHostOps,
    marketplace: bool,
    query: &str,
    search_focused: bool,
    filter_mode: PluginFilterMode,
    dropdown_open: bool,
    category: PluginCategoryFilter,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let mut row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 8.0, 8.0);
        }
    }

    let mut search_box = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut search_box);
    host.gpui_div_set_id_str(&mut search_box, "sunrise-search-input");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut search_box) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(180.0));
            style_set_min_size_px(sp, Some(180.0), Some(36.0));
            style_set_size_px(sp, None, Some(36.0));
            style_set_padding(sp, 0.0, 10.0, 0.0, 10.0);
            style_set_gap(sp, 8.0, 0.0);
            style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x1F]);
            style_set_border(
                sp,
                1.0,
                if search_focused {
                    [0x58, 0x65, 0xF2, 0xFF]
                } else {
                    [0x97, 0x97, 0x9F, 0x33]
                },
            );
            style_set_radius(sp, 8.0);
            style_set_cursor_pointer(sp);
        }
    }

    let mut search_left = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut search_left);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut search_left) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 8.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut search_left,
        make_svg_icon(host, ICON_PATH_SEARCH, 15.0, [0xC5, 0xC6, 0xCA, 0xFF]),
    );
    let display_text = if query.is_empty() {
        if search_focused {
            "|".to_owned()
        } else if marketplace {
            "Search marketplace...".to_owned()
        } else {
            "Search plugins...".to_owned()
        }
    } else if search_focused {
        format!("{query}|")
    } else {
        query.to_owned()
    };
    let text_col = if query.is_empty() && !search_focused {
        [0xA4, 0xA5, 0xAB, 0xFF]
    } else {
        [0xF3, 0xF3, 0xF4, 0xFF]
    };
    push_child_safe(
        host,
        &mut search_left,
        build_styled_text_div(host, &display_text, 13.0, 400.0, text_col, Some(18.0)),
    );
    let search_left_any = host.gpui_div_into_any(&mut search_left);
    if search_left_any.is_valid() {
        push_child_safe(host, &mut search_box, Some(search_left_any));
    }
    if !query.is_empty() {
        push_child_safe(
            host,
            &mut search_box,
            build_compact_button(
                host,
                "sunrise-search-clear",
                "Clear",
                None,
                None,
                false,
                false,
                hovered_id == Some("sunrise-search-clear"),
            ),
        );
    }
    let search_any = host.gpui_div_into_any(&mut search_box);
    if search_any.is_valid() {
        push_child_safe(host, &mut row, Some(search_any));
    }

    let trigger_hovered = hovered_id == Some("sunrise-filter-dropdown-trigger")
        || hovered_id == Some("sunrise-filter-mode");
    let mut trigger = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut trigger);
    host.gpui_div_set_id_str(&mut trigger, "sunrise-filter-dropdown-trigger");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut trigger) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_min_size_px(sp, Some(124.0), Some(36.0));
            style_set_size_px(sp, None, Some(36.0));
            style_set_padding(sp, 0.0, 12.0, 0.0, 12.0);
            style_set_gap(sp, 8.0, 0.0);
            style_set_bg_rgba(
                sp,
                if dropdown_open || trigger_hovered {
                    [0x97, 0x97, 0x9F, 0x26]
                } else {
                    [0x00, 0x00, 0x00, 0x1F]
                },
            );
            style_set_border(
                sp,
                1.0,
                if dropdown_open {
                    [0x58, 0x65, 0xF2, 0xFF]
                } else {
                    [0x97, 0x97, 0x9F, 0x33]
                },
            );
            style_set_radius(sp, 8.0);
            style_set_cursor_pointer(sp);
        }
    }
    push_child_safe(
        host,
        &mut trigger,
        build_styled_text_div(
            host,
            filter_mode.label(marketplace),
            13.0,
            500.0,
            [0xF3, 0xF3, 0xF4, 0xFF],
            Some(18.0),
        ),
    );
    push_child_safe(
        host,
        &mut trigger,
        make_svg_icon(
            host,
            if dropdown_open {
                ICON_PATH_CHEVRON_UP
            } else {
                ICON_PATH_CHEVRON_DOWN
            },
            13.0,
            if dropdown_open {
                [0xFF, 0xFF, 0xFF, 0xFF]
            } else {
                [0xC5, 0xC6, 0xCA, 0xFF]
            },
        ),
    );
    let trigger_any = host.gpui_div_into_any(&mut trigger);
    if trigger_any.is_valid() {
        push_child_safe(host, &mut row, Some(trigger_any));
    }

    if marketplace {
        push_child_safe(
            host,
            &mut row,
            build_compact_button(
                host,
                "sunrise-market-submit-toggle",
                "Submit Plugin",
                Some(ICON_PATH_UPLOAD),
                None,
                false,
                false,
                hovered_id == Some("sunrise-market-submit-toggle"),
            ),
        );
    }

    let cats: &[PluginCategoryFilter] = if marketplace {
        &[
            PluginCategoryFilter::All,
            PluginCategoryFilter::Enabled,
            PluginCategoryFilter::Privacy,
            PluginCategoryFilter::Utility,
            PluginCategoryFilter::Chat,
            PluginCategoryFilter::Appearance,
        ]
    } else {
        &[
            PluginCategoryFilter::All,
            PluginCategoryFilter::Enabled,
            PluginCategoryFilter::Privacy,
            PluginCategoryFilter::Utility,
            PluginCategoryFilter::Chat,
        ]
    };

    for &cat in cats {
        let elem_id = format!("sunrise-cat-{}", cat.as_str());
        let selected = cat == category;
        let hovered = hovered_id == Some(elem_id.as_str());
        let bg = if selected {
            [0x58, 0x65, 0xF2, 0xFF]
        } else if hovered {
            [0x97, 0x97, 0x9F, 0x2E]
        } else {
            [0x97, 0x97, 0x9F, 0x1F]
        };
        let fg = if selected || hovered {
            [0xFF, 0xFF, 0xFF, 0xFF]
        } else {
            [0xC5, 0xC6, 0xCA, 0xFF]
        };

        let mut chip = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut chip);
        host.gpui_div_set_id_str(&mut chip, &elem_id);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut chip) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
                style_set_size_px(sp, None, Some(32.0));
                style_set_padding(sp, 0.0, 12.0, 0.0, 12.0);
                style_set_bg_rgba(sp, bg);
                style_set_border(
                    sp,
                    1.0,
                    if selected {
                        [0x58, 0x65, 0xF2, 0xFF]
                    } else {
                        [0x97, 0x97, 0x9F, 0x1F]
                    },
                );
                style_set_radius(sp, 9999.0);
                style_set_cursor_pointer(sp);
            }
        }
        push_child_safe(
            host,
            &mut chip,
            build_styled_text_div(host, cat.label(marketplace), 12.5, 500.0, fg, Some(16.0)),
        );
        let any = host.gpui_div_into_any(&mut chip);
        if any.is_valid() {
            push_child_safe(host, &mut row, Some(any));
        }
    }

    let any = host.gpui_div_into_any(&mut row);
    if any.is_valid() { Some(any) } else { None }
}

fn push_responsive_card_grid(
    host: &dyn PhoenixHostOps,
    container: &mut [u8; PHOENIX_DIV_SIZE],
    mut cards: Vec<PhoenixAnyElement>,
    cols: usize,
) {
    let col_count = cols.clamp(1, 3);
    let mut iter = cards.drain(..).peekable();
    while iter.peek().is_some() {
        let mut row = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut row);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut row) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_STRETCH), None);
                style_set_w_full(sp);
                style_set_min_size_px(sp, Some(0.0), None);
                style_set_gap(sp, 12.0, 0.0);
            }
        }
        let mut placed = 0usize;
        while placed < col_count {
            if let Some(card) = iter.next() {
                push_child_safe(host, &mut row, Some(card));
            } else {
                let mut spacer = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut spacer);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut spacer) } {
                    unsafe {
                        style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
                        style_set_min_size_px(sp, Some(0.0), None);
                    }
                }
                let spacer_any = host.gpui_div_into_any(&mut spacer);
                if spacer_any.is_valid() {
                    push_child_safe(host, &mut row, Some(spacer_any));
                }
            }
            placed += 1;
        }
        let row_any = host.gpui_div_into_any(&mut row);
        if row_any.is_valid() {
            push_child_safe(host, container, Some(row_any));
        }
    }
}

fn build_plugin_card(
    host: &dyn PhoenixHostOps,
    plugin: &NativePluginRow,
    st: &mut SettingsUiState,
) -> Option<PhoenixAnyElement> {
    let toggle_id = format!("sunrise-plugin-toggle-{}", plugin.id);
    let gear_id = format!("sunrise-plugin-gear-{}", plugin.id);
    let gear_hovered = st.hovered_id.as_deref() == Some(gear_id.as_str());
    let toggle_hovered = st.hovered_id.as_deref() == Some(toggle_id.as_str());
    let card_hovered = toggle_hovered || gear_hovered;
    let modal_open = st.active_plugin_modal_id.as_deref() == Some(plugin.id.as_str());
    let (sw_val, sw_vel) = st.sync_switch_target(&format!("plugin:{}", plugin.id), plugin.enabled, false);

    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), Some(JUSTIFY_CONTENT_CENTER));
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), Some(88.0));
            style_set_overflow_hidden(sp, true, false);
            style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
            style_set_gap(sp, 0.0, 10.0);
            style_set_bg_rgba(
                sp,
                if card_hovered || modal_open {
                    [0x97, 0x97, 0x9F, 0x1F]
                } else {
                    [0x97, 0x97, 0x9F, 0x14]
                },
            );
            style_set_border(
                sp,
                1.0,
                if card_hovered || modal_open {
                    [0x97, 0x97, 0x9F, 0x38]
                } else {
                    [0x97, 0x97, 0x9F, 0x1F]
                },
            );
            style_set_radius(sp, 8.0);
        }
    }

    let mut top = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut top);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut top) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 12.0, 0.0);
        }
    }

    let mut info = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut info);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut info) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_overflow_hidden(sp, true, false);
            style_set_gap(sp, 0.0, 4.0);
        }
    }

    let mut title_row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut title_row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut title_row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 8.0, 4.0);
        }
    }
    push_child_safe(
        host,
        &mut title_row,
        build_styled_text_div(host, &plugin.name, 15.0, 600.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(20.0)),
    );
    if !plugin.version.is_empty() {
        push_child_safe(
            host,
            &mut title_row,
            build_pill_badge(
                host,
                &plugin.version,
                [0x97, 0x97, 0x9F, 0x1F],
                [0xAB, 0xAC, 0xB2, 0xFF],
            ),
        );
    }
    let title_any = host.gpui_div_into_any(&mut title_row);
    if title_any.is_valid() {
        push_child_safe(host, &mut info, Some(title_any));
    }
    let desc = if plugin.description.is_empty() {
        plugin.id.as_str()
    } else {
        plugin.description.as_str()
    };
    push_child_safe(
        host,
        &mut info,
        build_wrapped_text_div(host, desc, 12.5, 400.0, [0xAB, 0xAC, 0xB2, 0xFF], Some(17.0)),
    );
    let info_any = host.gpui_div_into_any(&mut info);
    if info_any.is_valid() {
        push_child_safe(host, &mut top, Some(info_any));
    }

    let mut controls = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut controls);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut controls) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_grow_shrink_basis(sp, None, Some(0.0), None);
            style_set_gap(sp, 10.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut controls,
        build_icon_square_button(
            host,
            &gear_id,
            ICON_PATH_SETTINGS,
            gear_hovered,
            modal_open,
        ),
    );
    push_child_safe(
        host,
        &mut controls,
        build_discord_green_switch(
            host,
            &toggle_id,
            sw_val,
            sw_vel,
            toggle_hovered,
        ),
    );
    let ctrl_any = host.gpui_div_into_any(&mut controls);
    if ctrl_any.is_valid() {
        push_child_safe(host, &mut top, Some(ctrl_any));
    }

    let top_any = host.gpui_div_into_any(&mut top);
    if top_any.is_valid() {
        push_child_safe(host, &mut card, Some(top_any));
    }

    let any = host.gpui_div_into_any(&mut card);
    if any.is_valid() { Some(any) } else { None }
}

fn build_overflow_menu_popover(
    host: &dyn PhoenixHostOps,
    entry: &NativeMarketplaceEntry,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let mut menu = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut menu);
    host.gpui_div_set_id_str(&mut menu, &format!("sunrise-market-menu-{}", entry.id));
    if let Some(sp) = unsafe { div_style_ptr(host, &mut menu) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_w_full(sp);
            style_set_padding(sp, 8.0, 10.0, 8.0, 10.0);
            style_set_gap(sp, 8.0, 6.0);
            style_set_bg_rgba(sp, [0x11, 0x12, 0x14, 0xE6]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x33]);
            style_set_radius(sp, 8.0);
        }
    }

    let report_id = format!("sunrise-market-report-{}", entry.id);
    push_child_safe(
        host,
        &mut menu,
        build_compact_button(
            host,
            &report_id,
            "Report Plugin",
            Some(ICON_PATH_FLAG),
            None,
            false,
            true,
            hovered_id == Some(report_id.as_str()),
        ),
    );
    if entry.owned_by_user {
        let edit_id = format!("sunrise-market-edit-{}", entry.id);
        push_child_safe(
            host,
            &mut menu,
            build_compact_button(
                host,
                &edit_id,
                "Edit Listing",
                Some(ICON_PATH_PENCIL),
                None,
                false,
                false,
                hovered_id == Some(edit_id.as_str()),
            ),
        );
    }
    let copy_id = format!("sunrise-market-copy-hash-{}", entry.id);
    push_child_safe(
        host,
        &mut menu,
        build_compact_button(
            host,
            &copy_id,
            "Copy Manifest / SHA-256",
            Some(ICON_PATH_COPY),
            None,
            false,
            false,
            hovered_id == Some(copy_id.as_str()),
        ),
    );

    let any = host.gpui_div_into_any(&mut menu);
    if any.is_valid() { Some(any) } else { None }
}

fn format_authors_line(authors: &[NativeAuthorBadge]) -> Option<String> {
    if authors.is_empty() {
        return None;
    }
    let parts: Vec<String> = authors
        .iter()
        .filter(|a| !a.name.trim().is_empty())
        .map(|a| match a.role.as_deref() {
            Some(role) if !role.trim().is_empty() => format!("{} ({})", a.name.trim(), role.trim()),
            _ => a.name.trim().to_owned(),
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(format!("By {}", parts.join(", ")))
    }
}

fn build_marketplace_card(
    host: &dyn PhoenixHostOps,
    entry: &NativeMarketplaceEntry,
    snap: &NativeSettingsPageSnapshot,
    st: &mut SettingsUiState,
) -> Option<PhoenixAnyElement> {
    let open_id = format!("sunrise-market-open-{}", entry.id);
    let more_id = format!("sunrise-market-more-{}", entry.id);
    let install_id = format!("sunrise-market-install-{}", entry.id);
    let gear_id = format!("sunrise-market-gear-{}", entry.id);
    let toggle_id = format!("sunrise-plugin-toggle-{}", entry.id);
    let hovered_owned = st.hovered_id.clone();
    let hovered = hovered_owned.as_deref();
    let card_hovered = hovered == Some(open_id.as_str())
        || hovered == Some(more_id.as_str())
        || hovered == Some(install_id.as_str())
        || hovered == Some(gear_id.as_str())
        || hovered == Some(toggle_id.as_str());
    let menu_open = st.open_overflow_menu_id.as_deref() == Some(entry.id.as_str());
    let install_progress = st.install_anims.get(&entry.id).map(CardInstallAnim::progress);
    let plugin_enabled = snap
        .plugins
        .iter()
        .find(|p| p.id == entry.id)
        .map(|p| p.enabled)
        .unwrap_or(true);
    let (sw_val, sw_vel) = if entry.installed && install_progress.is_none() {
        st.sync_switch_target(&format!("plugin:{}", entry.id), plugin_enabled, false)
    } else {
        (0.0, 0.0)
    };

    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), Some(126.0));
            style_set_overflow_hidden(sp, true, false);
            style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
            style_set_gap(sp, 0.0, 10.0);
            style_set_bg_rgba(
                sp,
                if card_hovered || menu_open {
                    [0x97, 0x97, 0x9F, 0x1F]
                } else {
                    [0x97, 0x97, 0x9F, 0x14]
                },
            );
            style_set_border(
                sp,
                1.0,
                if card_hovered || menu_open {
                    [0x97, 0x97, 0x9F, 0x38]
                } else {
                    [0x97, 0x97, 0x9F, 0x1F]
                },
            );
            style_set_radius(sp, 8.0);
        }
    }

    let mut top = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut top);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut top) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_START), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 8.0, 0.0);
        }
    }

    let mut body = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut body);
    host.gpui_div_set_id_str(&mut body, &open_id);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut body) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_overflow_hidden(sp, true, false);
            style_set_gap(sp, 0.0, 4.0);
            style_set_cursor_pointer(sp);
        }
    }

    let mut title_row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut title_row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut title_row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 6.0, 4.0);
        }
    }
    push_child_safe(
        host,
        &mut title_row,
        build_styled_text_div(host, &entry.name, 15.0, 600.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(20.0)),
    );
    push_child_safe(
        host,
        &mut title_row,
        build_pill_badge(
            host,
            &entry.version,
            [0x97, 0x97, 0x9F, 0x1F],
            [0xAB, 0xAC, 0xB2, 0xFF],
        ),
    );
    if !entry.category.is_empty() {
        push_child_safe(
            host,
            &mut title_row,
            build_pill_badge(
                host,
                &entry.category,
                [0x58, 0x65, 0xF2, 0x26],
                [0xC9, 0xCD, 0xFB, 0xFF],
            ),
        );
    }
    let title_any = host.gpui_div_into_any(&mut title_row);
    if title_any.is_valid() {
        push_child_safe(host, &mut body, Some(title_any));
    }

    if let Some(byline) = format_authors_line(&entry.authors) {
        push_child_safe(
            host,
            &mut body,
            build_wrapped_text_div(host, &byline, 11.5, 500.0, [0x94, 0x9B, 0xA4, 0xFF], Some(15.0)),
        );
    }

    push_child_safe(
        host,
        &mut body,
        build_wrapped_text_div(
            host,
            &entry.description,
            12.5,
            400.0,
            [0xAB, 0xAC, 0xB2, 0xFF],
            Some(17.0),
        ),
    );
    let body_any = host.gpui_div_into_any(&mut body);
    if body_any.is_valid() {
        push_child_safe(host, &mut top, Some(body_any));
    }

    push_child_safe(
        host,
        &mut top,
        build_icon_square_button(
            host,
            &more_id,
            ICON_PATH_MORE_VERT,
            hovered == Some(more_id.as_str()),
            menu_open,
        ),
    );
    let top_any = host.gpui_div_into_any(&mut top);
    if top_any.is_valid() {
        push_child_safe(host, &mut card, Some(top_any));
    }

    let mut footer = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut footer);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut footer) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 8.0, 0.0);
        }
    }

    let mut verified_row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut verified_row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut verified_row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 5.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut verified_row,
        make_svg_icon(host, ICON_PATH_CHECK, 13.0, [0x3D, 0x9E, 0x60, 0xFF]),
    );
    let trust_lbl = if entry.verified_signature {
        "Signed"
    } else {
        "SHA-256 Verified"
    };
    push_child_safe(
        host,
        &mut verified_row,
        build_styled_text_div(host, trust_lbl, 11.5, 500.0, [0x3D, 0x9E, 0x60, 0xFF], Some(15.0)),
    );
    let ver_any = host.gpui_div_into_any(&mut verified_row);
    if ver_any.is_valid() {
        push_child_safe(host, &mut footer, Some(ver_any));
    }

    if let Some(pct) = install_progress {
        let mut pwrap = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut pwrap);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut pwrap) } {
            unsafe {
                style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), Some(JUSTIFY_CONTENT_CENTER));
                style_set_flex_grow_shrink_basis(sp, None, Some(0.0), None);
                style_set_size_px(sp, Some(132.0), Some(28.0));
                style_set_min_size_px(sp, Some(132.0), Some(28.0));
                style_set_padding(sp, 3.0, 8.0, 3.0, 8.0);
                style_set_gap(sp, 0.0, 3.0);
                style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x2E]);
                style_set_border(sp, 1.0, [0x58, 0x65, 0xF2, 0x55]);
                style_set_radius(sp, 8.0);
            }
        }
        let pct_int = (pct * 100.0).round().clamp(5.0, 100.0) as u32;
        push_child_safe(
            host,
            &mut pwrap,
            build_styled_text_div(
                host,
                &format!("Installing {pct_int}%"),
                10.5,
                600.0,
                [0xC9, 0xCD, 0xFB, 0xFF],
                Some(12.0),
            ),
        );
        let mut track = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut track);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut track) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_w_full(sp);
                style_set_size_px(sp, None, Some(4.0));
                style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x2E]);
                style_set_radius(sp, 2.0);
            }
        }
        let mut fill = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut fill);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut fill) } {
            unsafe {
                style_set_size_px(sp, Some((114.0 * pct).clamp(8.0, 114.0)), Some(4.0));
                style_set_bg_rgba(sp, [0x58, 0x65, 0xF2, 0xFF]);
                style_set_radius(sp, 2.0);
            }
        }
        let fill_any = host.gpui_div_into_any(&mut fill);
        if fill_any.is_valid() {
            push_child_safe(host, &mut track, Some(fill_any));
        }
        let track_any = host.gpui_div_into_any(&mut track);
        if track_any.is_valid() {
            push_child_safe(host, &mut pwrap, Some(track_any));
        }
        let pwrap_any = host.gpui_div_into_any(&mut pwrap);
        if pwrap_any.is_valid() {
            push_child_safe(host, &mut footer, Some(pwrap_any));
        }
    } else if entry.installed {
        let mut ctrls = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut ctrls);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut ctrls) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_flex_grow_shrink_basis(sp, None, Some(0.0), None);
                style_set_gap(sp, 8.0, 0.0);
            }
        }
        push_child_safe(
            host,
            &mut ctrls,
            build_icon_square_button(
                host,
                &gear_id,
                ICON_PATH_SETTINGS,
                hovered == Some(gear_id.as_str()),
                st.active_plugin_modal_id.as_deref() == Some(entry.id.as_str()),
            ),
        );
        push_child_safe(
            host,
            &mut ctrls,
            build_discord_green_switch(
                host,
                &toggle_id,
                sw_val,
                sw_vel,
                hovered == Some(toggle_id.as_str()),
            ),
        );
        let ctrls_any = host.gpui_div_into_any(&mut ctrls);
        if ctrls_any.is_valid() {
            push_child_safe(host, &mut footer, Some(ctrls_any));
        }
    } else {
        push_child_safe(
            host,
            &mut footer,
            build_compact_button(
                host,
                &install_id,
                "Install",
                Some(ICON_PATH_DOWNLOAD),
                None,
                true,
                false,
                hovered == Some(install_id.as_str()),
            ),
        );
    }

    let footer_any = host.gpui_div_into_any(&mut footer);
    if footer_any.is_valid() {
        push_child_safe(host, &mut card, Some(footer_any));
    }

    let any = host.gpui_div_into_any(&mut card);
    if any.is_valid() { Some(any) } else { None }
}

fn build_marketplace_detail_view(
    host: &dyn PhoenixHostOps,
    entry: &NativeMarketplaceEntry,
    st: &SettingsUiState,
) -> Option<PhoenixAnyElement> {
    let hovered = st.hovered_id.as_deref();
    let more_id = format!("sunrise-market-more-{}", entry.id);
    let action_id = if entry.installed {
        format!("sunrise-market-uninstall-{}", entry.id)
    } else {
        format!("sunrise-market-install-{}", entry.id)
    };
    let menu_open = st.open_overflow_menu_id.as_deref() == Some(entry.id.as_str());

    let mut root = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut root);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut root) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_w_full(sp);
            style_set_gap(sp, 0.0, 12.0);
        }
    }

    let mut top_bar = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut top_bar);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut top_bar) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_gap(sp, 10.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut top_bar,
        build_compact_button(
            host,
            "sunrise-market-back",
            "Back to Marketplace",
            Some(ICON_PATH_BACK),
            None,
            false,
            false,
            hovered == Some("sunrise-market-back"),
        ),
    );

    let mut right_actions = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut right_actions);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut right_actions) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_gap(sp, 8.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut right_actions,
        if entry.installed {
            build_compact_button(
                host,
                &action_id,
                "Uninstall",
                Some(ICON_PATH_TRASH),
                None,
                false,
                true,
                hovered == Some(action_id.as_str()),
            )
        } else {
            build_compact_button(
                host,
                &action_id,
                "Install",
                Some(ICON_PATH_DOWNLOAD),
                None,
                true,
                false,
                hovered == Some(action_id.as_str()),
            )
        },
    );
    push_child_safe(
        host,
        &mut right_actions,
        build_icon_square_button(
            host,
            &more_id,
            ICON_PATH_MORE_VERT,
            hovered == Some(more_id.as_str()),
            menu_open,
        ),
    );
    let ra_any = host.gpui_div_into_any(&mut right_actions);
    if ra_any.is_valid() {
        push_child_safe(host, &mut top_bar, Some(ra_any));
    }
    let tb_any = host.gpui_div_into_any(&mut top_bar);
    if tb_any.is_valid() {
        push_child_safe(host, &mut root, Some(tb_any));
    }

    if menu_open {
        push_child_safe(host, &mut root, build_overflow_menu_popover(host, entry, hovered));
    }

    let mut hero = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut hero);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut hero) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_w_full(sp);
            style_set_padding(sp, 16.0, 18.0, 16.0, 18.0);
            style_set_gap(sp, 0.0, 8.0);
            style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x14]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x1F]);
            style_set_radius(sp, 8.0);
        }
    }

    let mut hero_title = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut hero_title);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut hero_title) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_gap(sp, 8.0, 4.0);
        }
    }
    push_child_safe(
        host,
        &mut hero_title,
        build_styled_text_div(host, &entry.name, 20.0, 700.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(26.0)),
    );
    push_child_safe(
        host,
        &mut hero_title,
        build_pill_badge(
            host,
            &entry.version,
            [0x97, 0x97, 0x9F, 0x1F],
            [0xAB, 0xAC, 0xB2, 0xFF],
        ),
    );
    if !entry.category.is_empty() {
        push_child_safe(
            host,
            &mut hero_title,
            build_pill_badge(
                host,
                &entry.category,
                [0x58, 0x65, 0xF2, 0x29],
                [0xC9, 0xCD, 0xFB, 0xFF],
            ),
        );
    }
    if entry.owned_by_user {
        push_child_safe(
            host,
            &mut hero_title,
            build_pill_badge(
                host,
                "Your Plugin",
                [0x3D, 0x9E, 0x60, 0x2B],
                [0x6E, 0xE7, 0x9F, 0xFF],
            ),
        );
    }
    let ht_any = host.gpui_div_into_any(&mut hero_title);
    if ht_any.is_valid() {
        push_child_safe(host, &mut hero, Some(ht_any));
    }

    push_child_safe(
        host,
        &mut hero,
        build_styled_text_div(
            host,
            &entry.description,
            13.5,
            400.0,
            [0xC5, 0xC6, 0xCA, 0xFF],
            Some(19.0),
        ),
    );

    let valid_discord_invite = entry
        .discord_server
        .as_deref()
        .and_then(validate_discord_invite_url);
    if !entry.authors.is_empty() || valid_discord_invite.is_some() {
        let mut meta_row = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut meta_row);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut meta_row) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_flex_wrap(sp, true);
                style_set_gap(sp, 8.0, 6.0);
                style_set_padding(sp, 4.0, 0.0, 0.0, 0.0);
            }
        }
        for author in &entry.authors {
            if author.name.trim().is_empty() {
                continue;
            }
            let badge_txt = match author.role.as_deref() {
                Some(role) if !role.trim().is_empty() => {
                    format!("By {} ({})", author.name.trim(), role.trim())
                }
                _ => format!("By {}", author.name.trim()),
            };
            push_child_safe(
                host,
                &mut meta_row,
                build_pill_badge(
                    host,
                    &badge_txt,
                    [0x97, 0x97, 0x9F, 0x1F],
                    [0xDB, 0xDE, 0xE1, 0xFF],
                ),
            );
        }
        if valid_discord_invite.is_some() {
            let link_id = format!("sunrise-market-link-discord-{}", entry.id);
            push_child_safe(
                host,
                &mut meta_row,
                build_compact_button(
                    host,
                    &link_id,
                    "Discord Server",
                    Some(ICON_PATH_CLYDE),
                    Some(ICON_PATH_LINK_EXT),
                    false,
                    false,
                    hovered == Some(link_id.as_str()),
                ),
            );
        }
        let mr_any = host.gpui_div_into_any(&mut meta_row);
        if mr_any.is_valid() {
            push_child_safe(host, &mut hero, Some(mr_any));
        }
    }

    let mut perms_row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut perms_row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut perms_row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_gap(sp, 6.0, 4.0);
            style_set_padding(sp, 4.0, 0.0, 0.0, 0.0);
        }
    }
    let short_hash = if entry.sha256.len() > 12 {
        &entry.sha256[..12]
    } else {
        entry.sha256.as_str()
    };
    push_child_safe(
        host,
        &mut perms_row,
        build_pill_badge(
            host,
            &format!("sha256:{short_hash}"),
            [0x3D, 0x9E, 0x60, 0x22],
            [0x6E, 0xE7, 0x9F, 0xFF],
        ),
    );
    for perm in &entry.permissions {
        push_child_safe(
            host,
            &mut perms_row,
            build_pill_badge(
                host,
                perm,
                [0x97, 0x97, 0x9F, 0x1A],
                [0xC5, 0xC6, 0xCA, 0xFF],
            ),
        );
    }
    let pr_any = host.gpui_div_into_any(&mut perms_row);
    if pr_any.is_valid() {
        push_child_safe(host, &mut hero, Some(pr_any));
    }

    let hero_any = host.gpui_div_into_any(&mut hero);
    if hero_any.is_valid() {
        push_child_safe(host, &mut root, Some(hero_any));
    }

    if st.report_modal_plugin_id.as_deref() == Some(entry.id.as_str()) {
        let mut rbox = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut rbox);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut rbox) } {
            unsafe {
                style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                style_set_w_full(sp);
                style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
                style_set_gap(sp, 0.0, 10.0);
                style_set_bg_rgba(sp, [0xF2, 0x3F, 0x43, 0x14]);
                style_set_border(sp, 1.0, [0xF2, 0x3F, 0x43, 0x44]);
                style_set_radius(sp, 8.0);
            }
        }
        push_child_safe(
            host,
            &mut rbox,
            build_styled_text_div(
                host,
                &format!("Report {}", entry.name),
                14.5,
                600.0,
                [0xFF, 0xFF, 0xFF, 0xFF],
                Some(20.0),
            ),
        );
        let mut reasons_row = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut reasons_row);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut reasons_row) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_flex_wrap(sp, true);
                style_set_gap(sp, 8.0, 6.0);
            }
        }
        for reason in MarketplaceReportReason::ALL {
            let rid = format!("sunrise-market-report-reason-{}", reason.code());
            let selected = reason == st.report_reason;
            push_child_safe(
                host,
                &mut reasons_row,
                build_compact_button(
                    host,
                    &rid,
                    reason.label(),
                    None,
                    None,
                    selected,
                    false,
                    hovered == Some(rid.as_str()),
                ),
            );
        }
        let rr_any = host.gpui_div_into_any(&mut reasons_row);
        if rr_any.is_valid() {
            push_child_safe(host, &mut rbox, Some(rr_any));
        }
        let mut btn_row = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut btn_row);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut btn_row) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_gap(sp, 8.0, 0.0);
            }
        }
        push_child_safe(
            host,
            &mut btn_row,
            build_compact_button(
                host,
                "sunrise-market-report-submit",
                "Submit Report",
                Some(ICON_PATH_FLAG),
                None,
                true,
                false,
                hovered == Some("sunrise-market-report-submit"),
            ),
        );
        push_child_safe(
            host,
            &mut btn_row,
            build_compact_button(
                host,
                "sunrise-market-report-cancel",
                "Cancel",
                None,
                None,
                false,
                false,
                hovered == Some("sunrise-market-report-cancel"),
            ),
        );
        let br_any = host.gpui_div_into_any(&mut btn_row);
        if br_any.is_valid() {
            push_child_safe(host, &mut rbox, Some(br_any));
        }
        let rbox_any = host.gpui_div_into_any(&mut rbox);
        if rbox_any.is_valid() {
            push_child_safe(host, &mut root, Some(rbox_any));
        }
    }

    if st.edit_modal_plugin_id.as_deref() == Some(entry.id.as_str()) {
        let mut ebox = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut ebox);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut ebox) } {
            unsafe {
                style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
                style_set_w_full(sp);
                style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
                style_set_gap(sp, 0.0, 10.0);
                style_set_bg_rgba(sp, [0x58, 0x65, 0xF2, 0x14]);
                style_set_border(sp, 1.0, [0x58, 0x65, 0xF2, 0x44]);
                style_set_radius(sp, 8.0);
            }
        }
        push_child_safe(
            host,
            &mut ebox,
            build_styled_text_div(
                host,
                &format!("Edit Listing — {}", entry.name),
                14.5,
                600.0,
                [0xFF, 0xFF, 0xFF, 0xFF],
                Some(20.0),
            ),
        );
        let fields = [
            (
                "sunrise-market-edit-field-desc",
                "Short Description",
                &st.edit_description,
                st.edit_field_focus == Some(EditListingField::Description),
            ),
            (
                "sunrise-market-edit-field-discord",
                "Discord Server Invite (optional, https://discord.gg/...)",
                &st.edit_discord_invite,
                st.edit_field_focus == Some(EditListingField::DiscordInvite),
            ),
            (
                "sunrise-market-edit-field-readme",
                "Markdown README",
                &st.edit_readme,
                st.edit_field_focus == Some(EditListingField::Readme),
            ),
        ];
        for (fid, flabel, fval, focused) in fields {
            push_child_safe(
                host,
                &mut ebox,
                build_styled_text_div(host, flabel, 12.0, 500.0, [0xC5, 0xC6, 0xCA, 0xFF], Some(16.0)),
            );
            let mut finput = [0u8; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut finput);
            host.gpui_div_set_id_str(&mut finput, fid);
            if let Some(sp) = unsafe { div_style_ptr(host, &mut finput) } {
                unsafe {
                    style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                    style_set_w_full(sp);
                    style_set_padding(sp, 8.0, 10.0, 8.0, 10.0);
                    style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x26]);
                    style_set_border(
                        sp,
                        1.0,
                        if focused {
                            [0x58, 0x65, 0xF2, 0xFF]
                        } else {
                            [0x97, 0x97, 0x9F, 0x33]
                        },
                    );
                    style_set_radius(sp, 8.0);
                    style_set_cursor_pointer(sp);
                }
            }
            let shown = if fval.is_empty() {
                if focused { "|".to_owned() } else { "(empty)".to_owned() }
            } else if focused {
                format!("{fval}|")
            } else {
                fval.clone()
            };
            push_child_safe(
                host,
                &mut finput,
                build_styled_text_div(host, &shown, 12.5, 400.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(17.0)),
            );
            let fi_any = host.gpui_div_into_any(&mut finput);
            if fi_any.is_valid() {
                push_child_safe(host, &mut ebox, Some(fi_any));
            }
        }
        if let Some(err) = &st.edit_error {
            push_child_safe(
                host,
                &mut ebox,
                build_styled_text_div(host, err, 12.0, 500.0, [0xF2, 0x3F, 0x43, 0xFF], Some(16.0)),
            );
        }
        let mut ebtns = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut ebtns);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut ebtns) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_gap(sp, 8.0, 0.0);
            }
        }
        push_child_safe(
            host,
            &mut ebtns,
            build_compact_button(
                host,
                "sunrise-market-edit-save",
                "Save Changes",
                Some(ICON_PATH_CHECK),
                None,
                true,
                false,
                hovered == Some("sunrise-market-edit-save"),
            ),
        );
        push_child_safe(
            host,
            &mut ebtns,
            build_compact_button(
                host,
                "sunrise-market-edit-cancel",
                "Cancel",
                None,
                None,
                false,
                false,
                hovered == Some("sunrise-market-edit-cancel"),
            ),
        );
        let eb_any = host.gpui_div_into_any(&mut ebtns);
        if eb_any.is_valid() {
            push_child_safe(host, &mut ebox, Some(eb_any));
        }
        let ebox_any = host.gpui_div_into_any(&mut ebox);
        if ebox_any.is_valid() {
            push_child_safe(host, &mut root, Some(ebox_any));
        }
    }

    let md_src = if entry.readme_markdown.trim().is_empty() {
        format!("# {}\n\n{}", entry.name, entry.description)
    } else {
        entry.readme_markdown.clone()
    };
    push_child_safe(host, &mut root, render_markdown_card(host, &md_src));

    let any = host.gpui_div_into_any(&mut root);
    if any.is_valid() { Some(any) } else { None }
}

fn build_theme_card(
    host: &dyn PhoenixHostOps,
    theme_row: &NativeThemeRow,
    st: &mut SettingsUiState,
) -> Option<PhoenixAnyElement> {
    let toggle_id = format!("sunrise-theme-toggle-{}", theme_row.id);
    let hovered = st.hovered_id.as_deref() == Some(toggle_id.as_str());
    let (sw_val, sw_vel) = st.sync_switch_target(&format!("theme:{}", theme_row.id), theme_row.enabled, false);

    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), Some(84.0));
            style_set_overflow_hidden(sp, true, false);
            style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
            style_set_gap(sp, 12.0, 0.0);
            style_set_bg_rgba(
                sp,
                if hovered {
                    [0x97, 0x97, 0x9F, 0x1F]
                } else {
                    [0x97, 0x97, 0x9F, 0x14]
                },
            );
            style_set_border(
                sp,
                1.0,
                if hovered {
                    [0x97, 0x97, 0x9F, 0x38]
                } else {
                    [0x97, 0x97, 0x9F, 0x1F]
                },
            );
            style_set_radius(sp, 8.0);
        }
    }

    let mut info = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut info);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut info) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_overflow_hidden(sp, true, false);
            style_set_gap(sp, 0.0, 4.0);
        }
    }
    push_child_safe(
        host,
        &mut info,
        build_styled_text_div(host, &theme_row.name, 15.0, 600.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(20.0)),
    );
    let desc = if theme_row.description.is_empty() {
        "SunriseSS Theme"
    } else {
        theme_row.description.as_str()
    };
    push_child_safe(
        host,
        &mut info,
        build_wrapped_text_div(host, desc, 12.5, 400.0, [0xAB, 0xAC, 0xB2, 0xFF], Some(17.0)),
    );
    let info_any = host.gpui_div_into_any(&mut info);
    if info_any.is_valid() {
        push_child_safe(host, &mut card, Some(info_any));
    }

    push_child_safe(
        host,
        &mut card,
        build_discord_green_switch(host, &toggle_id, sw_val, sw_vel, hovered),
    );
    let any = host.gpui_div_into_any(&mut card);
    if any.is_valid() { Some(any) } else { None }
}

fn build_settings_tool_row(
    host: &dyn PhoenixHostOps,
    icon_path: &str,
    title: &str,
    subtitle: &str,
    btn_id: &str,
    btn_label: &str,
    btn_icon: Option<&str>,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let hovered = hovered_id == Some(btn_id);
    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
            style_set_gap(sp, 12.0, 0.0);
            style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x14]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x1F]);
            style_set_radius(sp, 8.0);
        }
    }

    let mut left = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut left);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut left) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 12.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut left,
        make_svg_icon(host, icon_path, 18.0, [0xC5, 0xC6, 0xCA, 0xFF]),
    );
    let mut text_col = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut text_col);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut text_col) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 0.0, 2.0);
        }
    }
    push_child_safe(
        host,
        &mut text_col,
        build_styled_text_div(host, title, 14.5, 600.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(19.0)),
    );
    push_child_safe(
        host,
        &mut text_col,
        build_wrapped_text_div(host, subtitle, 12.5, 400.0, [0xAB, 0xAC, 0xB2, 0xFF], Some(17.0)),
    );
    let tc_any = host.gpui_div_into_any(&mut text_col);
    if tc_any.is_valid() {
        push_child_safe(host, &mut left, Some(tc_any));
    }
    let left_any = host.gpui_div_into_any(&mut left);
    if left_any.is_valid() {
        push_child_safe(host, &mut card, Some(left_any));
    }

    push_child_safe(
        host,
        &mut card,
        build_compact_button(host, btn_id, btn_label, btn_icon, None, false, false, hovered),
    );
    let any = host.gpui_div_into_any(&mut card);
    if any.is_valid() { Some(any) } else { None }
}

fn build_footer_bar(
    host: &dyn PhoenixHostOps,
    snap: &NativeSettingsPageSnapshot,
) -> Option<PhoenixAnyElement> {
    let mut footer = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut footer);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut footer) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_w_full(sp);
            style_set_padding(sp, 12.0, 0.0, 4.0, 0.0);
            style_set_margin(sp, 8.0, 0.0, 0.0, 0.0);
            style_set_gap(sp, 8.0, 4.0);
            style_set_border_edges(sp, [1.0, 0.0, 0.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
        }
    }

    let healthy = snap.quarantined_count == 0;
    let status_lbl = if healthy { "Healthy" } else { "Degraded" };
    let status_col = if healthy {
        [0x3D, 0x9E, 0x60, 0xFF]
    } else {
        [0xF0, 0xB2, 0x32, 0xFF]
    };
    push_child_safe(
        host,
        &mut footer,
        build_styled_text_div(host, status_lbl, 12.0, 600.0, status_col, Some(16.0)),
    );

    let build_str = if snap.build_version.is_empty() {
        "2.0.101989"
    } else {
        snap.build_version.as_str()
    };
    let plugin_word = if snap.plugins.len() == 1 {
        "plugin"
    } else {
        "plugins"
    };
    let details = format!(
        "\u{00B7} Build {} \u{00B7} {} {} \u{00B7} {} themes \u{00B7} {} quarantined hooks",
        build_str,
        snap.plugins.len(),
        plugin_word,
        snap.themes.len(),
        snap.quarantined_count
    );
    push_child_safe(
        host,
        &mut footer,
        build_styled_text_div(host, &details, 12.0, 400.0, [0xAB, 0xAC, 0xB2, 0xFF], Some(16.0)),
    );

    let any = host.gpui_div_into_any(&mut footer);
    if any.is_valid() { Some(any) } else { None }
}

fn build_floating_filter_dropdown(
    host: &dyn PhoenixHostOps,
    marketplace: bool,
    current: PluginFilterMode,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let mut scrim = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut scrim);
    host.gpui_div_set_id_str(&mut scrim, "sunrise-dropdown-scrim");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut scrim) } {
        unsafe {
            style_set_absolute_inset(sp, Some(0.0), Some(0.0), Some(0.0), Some(0.0));
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), Some(JUSTIFY_CONTENT_START));
        }
    }

    let (host_x, host_y) = LATEST_HOST_ORIGIN
        .get()
        .map(|m| *m.lock())
        .unwrap_or((0.0, 0.0));
    let (menu_left, menu_top) = LATEST_FILTER_TRIGGER_RECT
        .get()
        .and_then(|m| *m.lock())
        .map(|tr| {
            let rel_x = (tr.left - host_x).clamp(24.0, 960.0);
            let rel_y = (tr.bottom - host_y + 4.0).clamp(120.0, 360.0);
            (rel_x, rel_y)
        })
        .unwrap_or((260.0, 178.0));

    let mut menu = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut menu);
    host.gpui_div_set_id_str(&mut menu, "sunrise-filter-dropdown-menu");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut menu) } {
        unsafe {
            style_set_absolute_inset(sp, Some(menu_top), None, None, Some(menu_left));
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_min_size_px(sp, Some(184.0), None);
            style_set_padding(sp, 6.0, 6.0, 6.0, 6.0);
            style_set_gap(sp, 0.0, 2.0);
            style_set_bg_rgba(sp, [0x28, 0x28, 0x2D, 0xFC]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x38]);
            style_set_radius(sp, 8.0);
        }
    }

    let options = [
        (PluginFilterMode::All, "sunrise-dropdown-item-all"),
        (PluginFilterMode::Enabled, "sunrise-dropdown-item-enabled"),
        (PluginFilterMode::Disabled, "sunrise-dropdown-item-disabled"),
    ];
    for (mode, elem_id) in options {
        let selected = mode == current;
        let hovered = hovered_id == Some(elem_id);
        let mut item = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut item);
        host.gpui_div_set_id_str(&mut item, elem_id);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut item) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
                style_set_w_full(sp);
                style_set_padding(sp, 8.0, 10.0, 8.0, 10.0);
                style_set_gap(sp, 10.0, 0.0);
                style_set_radius(sp, 6.0);
                style_set_cursor_pointer(sp);
                if selected {
                    style_set_bg_rgba(sp, [0x58, 0x65, 0xF2, 0x29]);
                } else if hovered {
                    style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x29]);
                }
            }
        }
        push_child_safe(
            host,
            &mut item,
            build_styled_text_div(
                host,
                mode.label(marketplace),
                13.0,
                if selected { 600.0 } else { 500.0 },
                if selected || hovered {
                    [0xFF, 0xFF, 0xFF, 0xFF]
                } else {
                    [0xDB, 0xDE, 0xE1, 0xFF]
                },
                Some(18.0),
            ),
        );
        if selected {
            push_child_safe(
                host,
                &mut item,
                make_svg_icon(host, ICON_PATH_CHECK_SMALL, 14.0, [0x58, 0x65, 0xF2, 0xFF]),
            );
        }
        let item_any = host.gpui_div_into_any(&mut item);
        if item_any.is_valid() {
            push_child_safe(host, &mut menu, Some(item_any));
        }
    }

    let menu_any = host.gpui_div_into_any(&mut menu);
    if menu_any.is_valid() {
        push_child_safe(host, &mut scrim, Some(menu_any));
    }
    let scrim_any = host.gpui_div_into_any(&mut scrim);
    if scrim_any.is_valid() { Some(scrim_any) } else { None }
}

fn build_floating_overflow_menu(
    host: &dyn PhoenixHostOps,
    entry: &NativeMarketplaceEntry,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let mut scrim = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut scrim);
    host.gpui_div_set_id_str(&mut scrim, "sunrise-dropdown-scrim");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut scrim) } {
        unsafe {
            style_set_absolute_inset(sp, Some(0.0), Some(0.0), Some(0.0), Some(0.0));
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), Some(JUSTIFY_CONTENT_START));
        }
    }

    let (host_x, host_y) = LATEST_HOST_ORIGIN
        .get()
        .map(|m| *m.lock())
        .unwrap_or((0.0, 0.0));
    let pane_w = f32::from_bits(LATEST_SETTINGS_PANE_WIDTH_BITS.load(Ordering::Acquire));
    let (menu_left, menu_top) = LATEST_OVERFLOW_ANCHORS
        .get()
        .and_then(|m| m.lock().get(&entry.id).copied())
        .map(|tr| {
            let max_left = (pane_w - 236.0).max(24.0);
            let rel_x = (tr.right - host_x - 208.0).clamp(24.0, max_left);
            let rel_y = (tr.bottom - host_y + 4.0).clamp(120.0, 680.0);
            (rel_x, rel_y)
        })
        .unwrap_or((260.0, 220.0));

    let mut menu = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut menu);
    host.gpui_div_set_id_str(&mut menu, &format!("sunrise-market-menu-{}", entry.id));
    if let Some(sp) = unsafe { div_style_ptr(host, &mut menu) } {
        unsafe {
            style_set_absolute_inset(sp, Some(menu_top), None, None, Some(menu_left));
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_min_size_px(sp, Some(212.0), None);
            style_set_padding(sp, 6.0, 6.0, 6.0, 6.0);
            style_set_gap(sp, 0.0, 2.0);
            style_set_bg_rgba(sp, [0x28, 0x28, 0x2D, 0xFC]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x38]);
            style_set_radius(sp, 8.0);
        }
    }

    let mut add_menu_row = |elem_id: String, label: &str, icon: &str, danger: bool| {
        let hovered = hovered_id == Some(elem_id.as_str());
        let mut row = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut row);
        host.gpui_div_set_id_str(&mut row, &elem_id);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut row) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                style_set_w_full(sp);
                style_set_padding(sp, 8.0, 10.0, 8.0, 10.0);
                style_set_gap(sp, 8.0, 0.0);
                style_set_radius(sp, 6.0);
                style_set_cursor_pointer(sp);
                if hovered {
                    style_set_bg_rgba(
                        sp,
                        if danger {
                            [0xF2, 0x3F, 0x43, 0x2E]
                        } else {
                            [0x97, 0x97, 0x9F, 0x29]
                        },
                    );
                }
            }
        }
        let fg = if danger {
            [0xFA, 0x77, 0x7C, 0xFF]
        } else if hovered {
            [0xFF, 0xFF, 0xFF, 0xFF]
        } else {
            [0xDB, 0xDE, 0xE1, 0xFF]
        };
        push_child_safe(host, &mut row, make_svg_icon(host, icon, 14.0, fg));
        push_child_safe(
            host,
            &mut row,
            build_styled_text_div(host, label, 13.0, 500.0, fg, Some(18.0)),
        );
        let row_any = host.gpui_div_into_any(&mut row);
        if row_any.is_valid() {
            push_child_safe(host, &mut menu, Some(row_any));
        }
    };

    if entry.installed {
        add_menu_row(
            format!("sunrise-overflow-item-uninstall-{}", entry.id),
            "Uninstall",
            ICON_PATH_TRASH,
            true,
        );
    }
    if entry.owned_by_user {
        add_menu_row(
            format!("sunrise-overflow-item-edit-{}", entry.id),
            "Edit Listing",
            ICON_PATH_PENCIL,
            false,
        );
    }
    add_menu_row(
        format!("sunrise-overflow-item-copy-{}", entry.id),
        "Copy Manifest / SHA-256",
        ICON_PATH_COPY,
        false,
    );
    add_menu_row(
        format!("sunrise-overflow-item-report-{}", entry.id),
        "Report Plugin",
        ICON_PATH_FLAG,
        true,
    );

    let menu_any = host.gpui_div_into_any(&mut menu);
    if menu_any.is_valid() {
        push_child_safe(host, &mut scrim, Some(menu_any));
    }
    let scrim_any = host.gpui_div_into_any(&mut scrim);
    if scrim_any.is_valid() { Some(scrim_any) } else { None }
}

fn build_plugin_settings_modal(
    host: &dyn PhoenixHostOps,
    plugin: &NativePluginRow,
    st: &mut SettingsUiState,
) -> Option<PhoenixAnyElement> {
    let hovered_owned = st.hovered_id.clone();
    let hovered = hovered_owned.as_deref();
    let open_select = st.modal_open_select_key.clone();

    let mut scrim = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut scrim);
    host.gpui_div_set_id_str(&mut scrim, "sunrise-modal-scrim");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut scrim) } {
        unsafe {
            style_set_absolute_inset(sp, Some(0.0), Some(0.0), Some(0.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), Some(640.0));
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
            style_set_padding(sp, 32.0, 24.0, 32.0, 24.0);
            style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0xB8]);
        }
    }

    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    host.gpui_div_set_id_str(&mut card, "sunrise-modal-card");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_size_px(sp, Some(540.0), None);
            style_set_max_size_px(sp, Some(580.0), None);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_bg_rgba(sp, [0x24, 0x24, 0x29, 0xFF]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x38]);
            style_set_radius(sp, 12.0);
        }
    }

    let mut header = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut header);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut header) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_padding(sp, 18.0, 20.0, 14.0, 20.0);
            style_set_gap(sp, 12.0, 0.0);
            style_set_border_edges(sp, [0.0, 0.0, 1.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
        }
    }
    let mut title_col = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut title_col);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut title_col) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 0.0, 4.0);
        }
    }
    let mut title_row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut title_row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut title_row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_gap(sp, 8.0, 0.0);
        }
    }
    push_child_safe(
        host,
        &mut title_row,
        build_styled_text_div(
            host,
            &format!("{} Settings", plugin.name),
            18.0,
            700.0,
            [0xF3, 0xF3, 0xF4, 0xFF],
            Some(24.0),
        ),
    );
    if !plugin.version.is_empty() {
        push_child_safe(
            host,
            &mut title_row,
            build_pill_badge(
                host,
                &plugin.version,
                [0x97, 0x97, 0x9F, 0x1F],
                [0xAB, 0xAC, 0xB2, 0xFF],
            ),
        );
    }
    let tr_any = host.gpui_div_into_any(&mut title_row);
    if tr_any.is_valid() {
        push_child_safe(host, &mut title_col, Some(tr_any));
    }
    if !plugin.description.is_empty() {
        push_child_safe(
            host,
            &mut title_col,
            build_wrapped_text_div(
                host,
                &plugin.description,
                12.5,
                400.0,
                [0xAB, 0xAC, 0xB2, 0xFF],
                Some(17.0),
            ),
        );
    }
    let tc_any = host.gpui_div_into_any(&mut title_col);
    if tc_any.is_valid() {
        push_child_safe(host, &mut header, Some(tc_any));
    }
    push_child_safe(
        host,
        &mut header,
        build_icon_square_button(
            host,
            "sunrise-modal-close",
            ICON_PATH_CLOSE_X,
            hovered == Some("sunrise-modal-close"),
            false,
        ),
    );
    let hdr_any = host.gpui_div_into_any(&mut header);
    if hdr_any.is_valid() {
        push_child_safe(host, &mut card, Some(hdr_any));
    }

    let mut body = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut body);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut body) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_w_full(sp);
            style_set_padding(sp, 16.0, 20.0, 16.0, 20.0);
            style_set_gap(sp, 0.0, 14.0);
        }
    }

    if plugin.settings.is_empty() {
        push_child_safe(
            host,
            &mut body,
            build_wrapped_text_div(
                host,
                "This plugin has no additional settings.",
                13.0,
                400.0,
                [0xA4, 0xA5, 0xAB, 0xFF],
                Some(18.0),
            ),
        );
    } else {
        for setting in &plugin.settings {
            let mut srow_wrap = [0u8; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut srow_wrap);
            if let Some(sp) = unsafe { div_style_ptr(host, &mut srow_wrap) } {
                unsafe {
                    style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
                    style_set_w_full(sp);
                    style_set_gap(sp, 0.0, 6.0);
                }
            }

            let mut srow = [0u8; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut srow);
            if let Some(sp) = unsafe { div_style_ptr(host, &mut srow) } {
                unsafe {
                    style_set_flex(
                        sp,
                        0,
                        Some(ALIGN_ITEMS_CENTER),
                        Some(JUSTIFY_CONTENT_SPACE_BETWEEN),
                    );
                    style_set_w_full(sp);
                    style_set_min_size_px(sp, Some(0.0), None);
                    style_set_gap(sp, 12.0, 0.0);
                }
            }

            let mut slabel = [0u8; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut slabel);
            if let Some(sp) = unsafe { div_style_ptr(host, &mut slabel) } {
                unsafe {
                    style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                    style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
                    style_set_min_size_px(sp, Some(0.0), None);
                    style_set_gap(sp, 0.0, 2.0);
                }
            }
            push_child_safe(
                host,
                &mut slabel,
                build_styled_text_div(
                    host,
                    &setting.label,
                    14.0,
                    600.0,
                    [0xF3, 0xF3, 0xF4, 0xFF],
                    Some(18.0),
                ),
            );
            if !setting.description.is_empty() {
                push_child_safe(
                    host,
                    &mut slabel,
                    build_wrapped_text_div(
                        host,
                        &setting.description,
                        12.0,
                        400.0,
                        [0xA4, 0xA5, 0xAB, 0xFF],
                        Some(16.0),
                    ),
                );
            }
            let slabel_any = host.gpui_div_into_any(&mut slabel);
            if slabel_any.is_valid() {
                push_child_safe(host, &mut srow, Some(slabel_any));
            }

            let select_composite_key = format!("{}__{}", plugin.id, setting.key);
            if let Some(bval) = setting.bool_value {
                let sid = format!("sunrise-plugin-setting-{select_composite_key}");
                let (sv, vel) = st.sync_switch_target(
                    &format!("setting:{}:{}", plugin.id, setting.key),
                    bval,
                    false,
                );
                push_child_safe(
                    host,
                    &mut srow,
                    build_discord_green_switch(host, &sid, sv, vel, hovered == Some(sid.as_str())),
                );
            } else if !setting.select_options.is_empty() {
                let trigger_id = format!("sunrise-modal-select-trigger-{select_composite_key}");
                let is_open = open_select.as_deref() == Some(select_composite_key.as_str());
                let active_label = setting
                    .select_options
                    .iter()
                    .find(|(v, _)| v == &setting.selected_value)
                    .map(|(_, l)| l.as_str())
                    .unwrap_or_else(|| {
                        if !setting.text_value.is_empty() {
                            setting.text_value.as_str()
                        } else {
                            setting.selected_value.as_str()
                        }
                    });
                let mut trig = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut trig);
                host.gpui_div_set_id_str(&mut trig, &trigger_id);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut trig) } {
                    unsafe {
                        style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
                        style_set_min_size_px(sp, Some(156.0), Some(34.0));
                        style_set_padding(sp, 0.0, 10.0, 0.0, 10.0);
                        style_set_gap(sp, 8.0, 0.0);
                        style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x26]);
                        style_set_border(
                            sp,
                            1.0,
                            if is_open {
                                [0x58, 0x65, 0xF2, 0xFF]
                            } else {
                                [0x97, 0x97, 0x9F, 0x38]
                            },
                        );
                        style_set_radius(sp, 8.0);
                        style_set_cursor_pointer(sp);
                    }
                }
                push_child_safe(
                    host,
                    &mut trig,
                    build_styled_text_div(
                        host,
                        active_label,
                        13.0,
                        500.0,
                        [0xF3, 0xF3, 0xF4, 0xFF],
                        Some(18.0),
                    ),
                );
                push_child_safe(
                    host,
                    &mut trig,
                    make_svg_icon(
                        host,
                        if is_open {
                            ICON_PATH_CHEVRON_UP
                        } else {
                            ICON_PATH_CHEVRON_DOWN
                        },
                        13.0,
                        [0xC5, 0xC6, 0xCA, 0xFF],
                    ),
                );
                let trig_any = host.gpui_div_into_any(&mut trig);
                if trig_any.is_valid() {
                    push_child_safe(host, &mut srow, Some(trig_any));
                }
            } else if let Some((val, min, max, _step)) = setting.slider {
                let dec_id = format!("sunrise-modal-slider-dec-{select_composite_key}");
                let inc_id = format!("sunrise-modal-slider-inc-{select_composite_key}");
                let pct = ((val - min) / (max - min).max(0.001)).clamp(0.0, 1.0);
                let mut sctrl = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut sctrl);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut sctrl) } {
                    unsafe {
                        style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                        style_set_gap(sp, 8.0, 0.0);
                    }
                }
                push_child_safe(
                    host,
                    &mut sctrl,
                    build_compact_button(host, &dec_id, "-", None, None, false, false, hovered == Some(dec_id.as_str())),
                );
                let mut track = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut track);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut track) } {
                    unsafe {
                        style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                        style_set_size_px(sp, Some(96.0), Some(6.0));
                        style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x33]);
                        style_set_radius(sp, 3.0);
                    }
                }
                let mut fill = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut fill);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut fill) } {
                    unsafe {
                        style_set_size_px(sp, Some((96.0 * pct).max(4.0)), Some(6.0));
                        style_set_bg_rgba(sp, [0x58, 0x65, 0xF2, 0xFF]);
                        style_set_radius(sp, 3.0);
                    }
                }
                let fill_any = host.gpui_div_into_any(&mut fill);
                if fill_any.is_valid() {
                    push_child_safe(host, &mut track, Some(fill_any));
                }
                let track_any = host.gpui_div_into_any(&mut track);
                if track_any.is_valid() {
                    push_child_safe(host, &mut sctrl, Some(track_any));
                }
                push_child_safe(
                    host,
                    &mut sctrl,
                    build_compact_button(host, &inc_id, "+", None, None, false, false, hovered == Some(inc_id.as_str())),
                );
                push_child_safe(
                    host,
                    &mut sctrl,
                    build_styled_text_div(host, &format!("{val:.0}"), 12.0, 500.0, [0xC5, 0xC6, 0xCA, 0xFF], Some(16.0)),
                );
                let sc_any = host.gpui_div_into_any(&mut sctrl);
                if sc_any.is_valid() {
                    push_child_safe(host, &mut srow, Some(sc_any));
                }
            } else {
                let mut box_div = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut box_div);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut box_div) } {
                    unsafe {
                        style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
                        style_set_min_size_px(sp, Some(120.0), Some(32.0));
                        style_set_padding(sp, 0.0, 10.0, 0.0, 10.0);
                        style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x26]);
                        style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x33]);
                        style_set_radius(sp, 8.0);
                    }
                }
                push_child_safe(
                    host,
                    &mut box_div,
                    build_styled_text_div(
                        host,
                        if setting.text_value.is_empty() {
                            "-"
                        } else {
                            setting.text_value.as_str()
                        },
                        12.5,
                        500.0,
                        [0xDB, 0xDE, 0xE1, 0xFF],
                        Some(16.0),
                    ),
                );
                let box_any = host.gpui_div_into_any(&mut box_div);
                if box_any.is_valid() {
                    push_child_safe(host, &mut srow, Some(box_any));
                }
            }

            let srow_any = host.gpui_div_into_any(&mut srow);
            if srow_any.is_valid() {
                push_child_safe(host, &mut srow_wrap, Some(srow_any));
            }

            if !setting.select_options.is_empty()
                && open_select.as_deref() == Some(select_composite_key.as_str())
            {
                let mut opt_menu = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut opt_menu);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut opt_menu) } {
                    unsafe {
                        style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
                        style_set_w_full(sp);
                        style_set_padding(sp, 6.0, 6.0, 6.0, 6.0);
                        style_set_gap(sp, 0.0, 2.0);
                        style_set_bg_rgba(sp, [0x28, 0x28, 0x2D, 0xFF]);
                        style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x38]);
                        style_set_radius(sp, 8.0);
                    }
                }
                for (opt_val, opt_lbl) in &setting.select_options {
                    let opt_id = format!("sunrise-modal-select-opt-{select_composite_key}__{opt_val}");
                    let is_sel = opt_val == &setting.selected_value;
                    let is_hov = hovered == Some(opt_id.as_str());
                    let mut opt_row = [0u8; PHOENIX_DIV_SIZE];
                    host.gpui_div_new(&mut opt_row);
                    host.gpui_div_set_id_str(&mut opt_row, &opt_id);
                    if let Some(sp) = unsafe { div_style_ptr(host, &mut opt_row) } {
                        unsafe {
                            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
                            style_set_w_full(sp);
                            style_set_padding(sp, 7.0, 10.0, 7.0, 10.0);
                            style_set_radius(sp, 6.0);
                            style_set_cursor_pointer(sp);
                            if is_sel {
                                style_set_bg_rgba(sp, [0x58, 0x65, 0xF2, 0x29]);
                            } else if is_hov {
                                style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x29]);
                            }
                        }
                    }
                    push_child_safe(
                        host,
                        &mut opt_row,
                        build_styled_text_div(
                            host,
                            opt_lbl,
                            13.0,
                            if is_sel { 600.0 } else { 500.0 },
                            if is_sel || is_hov {
                                [0xFF, 0xFF, 0xFF, 0xFF]
                            } else {
                                [0xDB, 0xDE, 0xE1, 0xFF]
                            },
                            Some(18.0),
                        ),
                    );
                    if is_sel {
                        push_child_safe(
                            host,
                            &mut opt_row,
                            make_svg_icon(host, ICON_PATH_CHECK_SMALL, 14.0, [0x58, 0x65, 0xF2, 0xFF]),
                        );
                    }
                    let or_any = host.gpui_div_into_any(&mut opt_row);
                    if or_any.is_valid() {
                        push_child_safe(host, &mut opt_menu, Some(or_any));
                    }
                }
                let om_any = host.gpui_div_into_any(&mut opt_menu);
                if om_any.is_valid() {
                    push_child_safe(host, &mut srow_wrap, Some(om_any));
                }
            }

            let sw_any = host.gpui_div_into_any(&mut srow_wrap);
            if sw_any.is_valid() {
                push_child_safe(host, &mut body, Some(sw_any));
            }
        }
    }

    let body_any = host.gpui_div_into_any(&mut body);
    if body_any.is_valid() {
        push_child_safe(host, &mut card, Some(body_any));
    }

    let mut footer = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut footer);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut footer) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_padding(sp, 14.0, 20.0, 14.0, 20.0);
            style_set_bg_rgba(sp, [0x1E, 0x1F, 0x24, 0xFF]);
            style_set_border_edges(sp, [1.0, 0.0, 0.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
        }
    }
    let reset_id = format!("sunrise-modal-reset-{}", plugin.id);
    push_child_safe(
        host,
        &mut footer,
        build_compact_button(
            host,
            &reset_id,
            "Reset Defaults",
            Some(ICON_PATH_REFRESH),
            None,
            false,
            false,
            hovered == Some(reset_id.as_str()),
        ),
    );
    push_child_safe(
        host,
        &mut footer,
        build_compact_button(
            host,
            "sunrise-modal-done",
            "Done",
            None,
            None,
            true,
            false,
            hovered == Some("sunrise-modal-done"),
        ),
    );
    let ftr_any = host.gpui_div_into_any(&mut footer);
    if ftr_any.is_valid() {
        push_child_safe(host, &mut card, Some(ftr_any));
    }

    let card_any = host.gpui_div_into_any(&mut card);
    if card_any.is_valid() {
        push_child_safe(host, &mut scrim, Some(card_any));
    }
    let scrim_any = host.gpui_div_into_any(&mut scrim);
    if scrim_any.is_valid() { Some(scrim_any) } else { None }
}

fn build_custom_sdk_modal(
    host: &dyn PhoenixHostOps,
    spec: &ModalSpec,
    hovered_id: Option<&str>,
) -> Option<PhoenixAnyElement> {
    let mut scrim = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut scrim);
    host.gpui_div_set_id_str(&mut scrim, "sunrise-modal-scrim");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut scrim) } {
        unsafe {
            style_set_absolute_inset(sp, Some(0.0), Some(0.0), Some(0.0), Some(0.0));
            style_set_min_size_px(sp, Some(0.0), Some(640.0));
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
            style_set_padding(sp, 32.0, 24.0, 32.0, 24.0);
            style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0xB8]);
        }
    }

    let width_px = modal_size_width_px(spec.size);
    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    host.gpui_div_set_id_str(&mut card, "sunrise-modal-card");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_size_px(sp, Some(width_px), None);
            style_set_max_size_px(sp, Some(width_px + 40.0), None);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_bg_rgba(sp, [0x24, 0x24, 0x29, 0xFF]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x38]);
            style_set_radius(sp, 12.0);
        }
    }

    let mut header = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut header);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut header) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_padding(sp, 18.0, 20.0, 14.0, 20.0);
            style_set_border_edges(sp, [0.0, 0.0, 1.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
        }
    }
    let mut tcol = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut tcol);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut tcol) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 0.0, 3.0);
        }
    }
    push_child_safe(
        host,
        &mut tcol,
        build_styled_text_div(host, &spec.title, 18.0, 700.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(24.0)),
    );
    if let Some(sub) = spec.subtitle.as_deref() {
        if !sub.is_empty() {
            push_child_safe(
                host,
                &mut tcol,
                build_wrapped_text_div(host, sub, 12.5, 400.0, [0xAB, 0xAC, 0xB2, 0xFF], Some(17.0)),
            );
        }
    }
    let tc_any = host.gpui_div_into_any(&mut tcol);
    if tc_any.is_valid() {
        push_child_safe(host, &mut header, Some(tc_any));
    }
    push_child_safe(
        host,
        &mut header,
        build_icon_square_button(
            host,
            "sunrise-modal-close",
            ICON_PATH_CLOSE_X,
            hovered_id == Some("sunrise-modal-close"),
            false,
        ),
    );
    let hdr_any = host.gpui_div_into_any(&mut header);
    if hdr_any.is_valid() {
        push_child_safe(host, &mut card, Some(hdr_any));
    }

    let tokens = global_seam_coordinator()
        .map(|s| s.theme_tokens.read().clone())
        .unwrap_or_else(ManaThemeTokens::default);
    let mut body = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut body);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut body) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), None);
            style_set_w_full(sp);
            style_set_padding(sp, 16.0, 20.0, 16.0, 20.0);
            style_set_gap(sp, 0.0, 10.0);
        }
    }
    if let (Some(root_id), Some(mat)) = (spec.body_root, global_materializer()) {
        if let Ok(body_elem) = mat.materialize_tree_with_host(host, &spec.body_nodes, root_id, &tokens) {
            push_child_safe(host, &mut body, Some(body_elem));
        }
    }
    let body_any = host.gpui_div_into_any(&mut body);
    if body_any.is_valid() {
        push_child_safe(host, &mut card, Some(body_any));
    }

    let mut footer = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut footer);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut footer) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
            style_set_w_full(sp);
            style_set_padding(sp, 14.0, 20.0, 14.0, 20.0);
            style_set_bg_rgba(sp, [0x1E, 0x1F, 0x24, 0xFF]);
            style_set_border_edges(sp, [1.0, 0.0, 0.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
        }
    }
    if let (Some(froot), Some(mat)) = (spec.footer_root, global_materializer()) {
        if let Ok(felem) = mat.materialize_tree_with_host(host, &spec.footer_nodes, froot, &tokens) {
            push_child_safe(host, &mut footer, Some(felem));
        }
    }
    push_child_safe(
        host,
        &mut footer,
        build_compact_button(
            host,
            "sunrise-modal-done",
            "Close",
            None,
            None,
            true,
            false,
            hovered_id == Some("sunrise-modal-done"),
        ),
    );
    let ftr_any = host.gpui_div_into_any(&mut footer);
    if ftr_any.is_valid() {
        push_child_safe(host, &mut card, Some(ftr_any));
    }

    let card_any = host.gpui_div_into_any(&mut card);
    if card_any.is_valid() {
        push_child_safe(host, &mut scrim, Some(card_any));
    }
    let scrim_any = host.gpui_div_into_any(&mut scrim);
    if scrim_any.is_valid() { Some(scrim_any) } else { None }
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

pub unsafe fn populate_sunrise_native_page_div_with_host(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    _window: *mut c_void,
    _app: *mut c_void,
) -> bool {
    crate::prepaint::clear_settings_hitboxes();
    crate::dom_mutations::clear_children_of_phoenix_div(host, div_buf);

    if let Some(sp) = unsafe { div_style_ptr(host, div_buf) } {
        unsafe {
            style_set_relative(sp);
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_STRETCH), Some(JUSTIFY_CONTENT_START));
            style_set_flex_wrap(sp, false);
            style_set_w_full(sp);
            *(sp.add(STYLE_MAX_WIDTH_OFFSET) as *mut u64) = 0x3F80_0000_0000_0002u64;
            style_set_min_size_px(sp, Some(0.0), Some(640.0));
            style_set_padding(sp, 24.0, 28.0, 28.0, 28.0);
            style_set_margin(sp, 0.0, 0.0, 0.0, 0.0);
            style_set_gap(sp, 0.0, 16.0);
        }
    }

    let snap = snapshot_store().read().clone();
    let cols = current_settings_grid_columns();
    let mut st = ui_state().lock();

    let mut hdr = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut hdr);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut hdr) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_w_full(sp);
            style_set_min_size_px(sp, Some(0.0), None);
            style_set_gap(sp, 0.0, 4.0);
        }
    }
    push_child_safe(
        host,
        &mut hdr,
        build_styled_text_div(host, "Sunrise", 24.0, 700.0, [0xF3, 0xF3, 0xF4, 0xFF], Some(30.0)),
    );
    push_child_safe(
        host,
        &mut hdr,
        build_wrapped_text_div(
            host,
            "Native Discord Phoenix mod runtime \u{2014} manage plugins, verified marketplace packages & themes.",
            13.0,
            400.0,
            [0xAB, 0xAC, 0xB2, 0xFF],
            Some(18.0),
        ),
    );
    let hdr_any = host.gpui_div_into_any(&mut hdr);
    if hdr_any.is_valid() {
        push_child_safe(host, div_buf, Some(hdr_any));
    }

    push_child_safe(
        host,
        div_buf,
        build_tab_bar(host, &snap, st.active_tab, st.hovered_id.as_deref()),
    );

    if let Some(err_text) = st.error_banner.clone() {
        let mut banner = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut banner);
        if let Some(sp) = unsafe { div_style_ptr(host, &mut banner) } {
            unsafe {
                style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
                style_set_w_full(sp);
                style_set_padding(sp, 8.0, 12.0, 8.0, 12.0);
                style_set_bg_rgba(sp, [0xF2, 0x3F, 0x43, 0x22]);
                style_set_border(sp, 1.0, [0xF2, 0x3F, 0x43, 0x55]);
                style_set_radius(sp, 8.0);
            }
        }
        push_child_safe(
            host,
            &mut banner,
            build_wrapped_text_div(host, &err_text, 12.5, 500.0, [0xFF, 0xD6, 0xD7, 0xFF], Some(16.0)),
        );
        push_child_safe(
            host,
            &mut banner,
            build_icon_square_button(
                host,
                "sunrise-error-dismiss",
                ICON_PATH_CLOSE_X,
                st.hovered_id.as_deref() == Some("sunrise-error-dismiss"),
                false,
            ),
        );
        let b_any = host.gpui_div_into_any(&mut banner);
        if b_any.is_valid() {
            push_child_safe(host, div_buf, Some(b_any));
        }
    }

    let query_lower = st.search_query.trim().to_ascii_lowercase();
    let mut show_filter_dropdown_for_market: Option<bool> = None;
    let mut floating_overflow_entry: Option<NativeMarketplaceEntry> = None;

    match st.active_tab {
        SunriseSettingsTab::Plugins => {
            if st.filter_dropdown_open {
                show_filter_dropdown_for_market = Some(false);
            }
            push_child_safe(
                host,
                div_buf,
                build_search_and_filter_bar(
                    host,
                    false,
                    &st.search_query,
                    st.search_focused,
                    st.filter_mode,
                    st.filter_dropdown_open,
                    st.category_filter,
                    st.hovered_id.as_deref(),
                ),
            );
            let mut cards = Vec::new();
            for plugin in &snap.plugins {
                let mode_ok = match st.filter_mode {
                    PluginFilterMode::All => true,
                    PluginFilterMode::Enabled => plugin.enabled,
                    PluginFilterMode::Disabled => !plugin.enabled,
                };
                if !mode_ok {
                    continue;
                }
                if !st.category_filter.matches_category(&plugin.category, plugin.enabled) {
                    continue;
                }
                if !query_lower.is_empty()
                    && !plugin.name.to_ascii_lowercase().contains(&query_lower)
                    && !plugin.description.to_ascii_lowercase().contains(&query_lower)
                    && !plugin.id.to_ascii_lowercase().contains(&query_lower)
                {
                    continue;
                }
                if let Some(card) = build_plugin_card(host, plugin, &mut st) {
                    cards.push(card);
                }
            }
            if cards.is_empty() {
                push_child_safe(
                    host,
                    div_buf,
                    build_wrapped_text_div(
                        host,
                        "No installed plugins match the current filter. Browse the Marketplace tab to install more.",
                        13.0,
                        400.0,
                        [0xAB, 0xAC, 0xB2, 0xFF],
                        Some(18.0),
                    ),
                );
            } else {
                push_responsive_card_grid(host, div_buf, cards, cols);
            }
        }
        SunriseSettingsTab::Marketplace => {
            let selected_entry = st
                .selected_marketplace_id
                .as_deref()
                .and_then(|sid| snap.marketplace.iter().find(|e| e.id == sid));
            if let Some(entry) = selected_entry {
                push_child_safe(host, div_buf, build_marketplace_detail_view(host, entry, &st));
            } else {
                if st.filter_dropdown_open {
                    show_filter_dropdown_for_market = Some(true);
                }
                if let Some(oid) = st.open_overflow_menu_id.as_deref() {
                    floating_overflow_entry =
                        snap.marketplace.iter().find(|e| e.id == oid).cloned();
                }
                push_child_safe(
                    host,
                    div_buf,
                    build_search_and_filter_bar(
                        host,
                        true,
                        &st.search_query,
                        st.search_focused,
                        st.filter_mode,
                        st.filter_dropdown_open,
                        st.category_filter,
                        st.hovered_id.as_deref(),
                    ),
                );
                if st.submit_guide_open {
                    let mut guide = [0u8; PHOENIX_DIV_SIZE];
                    host.gpui_div_new(&mut guide);
                    if let Some(sp) = unsafe { div_style_ptr(host, &mut guide) } {
                        unsafe {
                            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                            style_set_w_full(sp);
                            style_set_padding(sp, 14.0, 16.0, 14.0, 16.0);
                            style_set_gap(sp, 0.0, 4.0);
                            style_set_bg_rgba(sp, [0x58, 0x65, 0xF2, 0x16]);
                            style_set_border(sp, 1.0, [0x58, 0x65, 0xF2, 0x3D]);
                            style_set_radius(sp, 8.0);
                        }
                    }
                    push_child_safe(
                        host,
                        &mut guide,
                        build_styled_text_div(
                            host,
                            "Developer Plugin Submission Package",
                            14.0,
                            600.0,
                            [0xF3, 0xF3, 0xF4, 0xFF],
                            Some(19.0),
                        ),
                    );
                    push_child_safe(
                        host,
                        &mut guide,
                        build_wrapped_text_div(
                            host,
                            "Bundle sunrise.manifest.json, plugin.js, and README.md. Packages are SHA-256 hashed, Ed25519 signed, and only allow optional author attribution and verified https://discord.gg invites.",
                            12.5,
                            400.0,
                            [0xC5, 0xC6, 0xCA, 0xFF],
                            Some(17.0),
                        ),
                    );
                    let g_any = host.gpui_div_into_any(&mut guide);
                    if g_any.is_valid() {
                        push_child_safe(host, div_buf, Some(g_any));
                    }
                }
                let mut cards = Vec::new();
                for entry in &snap.marketplace {
                    let mode_ok = match st.filter_mode {
                        PluginFilterMode::All => true,
                        PluginFilterMode::Enabled => entry.installed,
                        PluginFilterMode::Disabled => !entry.installed,
                    };
                    if !mode_ok {
                        continue;
                    }
                    if !st.category_filter.matches_category(&entry.category, entry.installed) {
                        continue;
                    }
                    if !query_lower.is_empty()
                        && !entry.name.to_ascii_lowercase().contains(&query_lower)
                        && !entry.description.to_ascii_lowercase().contains(&query_lower)
                        && !entry.id.to_ascii_lowercase().contains(&query_lower)
                    {
                        continue;
                    }
                    if let Some(card) = build_marketplace_card(host, entry, &snap, &mut st) {
                        cards.push(card);
                    }
                }
                if cards.is_empty() {
                    push_child_safe(
                        host,
                        div_buf,
                        build_wrapped_text_div(
                            host,
                            "No marketplace packages match the current filter.",
                            13.0,
                            400.0,
                            [0xAB, 0xAC, 0xB2, 0xFF],
                            Some(18.0),
                        ),
                    );
                } else {
                    push_responsive_card_grid(host, div_buf, cards, cols);
                }
            }
        }
        SunriseSettingsTab::Themes => {
            let mut cards = Vec::new();
            for theme_row in &snap.themes {
                if let Some(card) = build_theme_card(host, theme_row, &mut st) {
                    cards.push(card);
                }
            }
            if cards.is_empty() {
                push_child_safe(
                    host,
                    div_buf,
                    build_wrapped_text_div(
                        host,
                        "No SunriseSS themes loaded.",
                        13.0,
                        400.0,
                        [0xAB, 0xAC, 0xB2, 0xFF],
                        Some(18.0),
                    ),
                );
            } else {
                push_responsive_card_grid(host, div_buf, cards, cols);
            }
        }
        SunriseSettingsTab::Settings => {
            let hovered = st.hovered_id.as_deref();
            push_child_safe(
                host,
                div_buf,
                build_settings_tool_row(
                    host,
                    ICON_PATH_PENCIL,
                    "QuickCSS & Live Diagnostics",
                    "Open SunriseSS live editor, wallpaper controls & detailed caps matrix (Ctrl+Shift+S)",
                    "sunrise-quickcss-drawer",
                    "Open",
                    None,
                    hovered,
                ),
            );
            push_child_safe(
                host,
                div_buf,
                build_settings_tool_row(
                    host,
                    ICON_PATH_COMPASS,
                    "GPUI Element Picker",
                    "Inspect live Discord GPUI elements and copy SunriseSS selectors (Ctrl+Shift+I)",
                    "sunrise-element-picker",
                    "Inspect",
                    None,
                    hovered,
                ),
            );
            push_child_safe(
                host,
                div_buf,
                build_settings_tool_row(
                    host,
                    ICON_PATH_CODE,
                    "Phoenix Runtime & Console",
                    "Inspect loaded QuickJS-ng plugin runtime, capabilities & live diagnostic logs",
                    "sunrise-runtime-console",
                    "Open",
                    None,
                    hovered,
                ),
            );
            let reg_desc = if snap.marketplace_registry_url.is_empty() {
                format!(
                    "Local verified catalog ({} packages, SHA-256 + Ed25519 integrity enabled)",
                    snap.marketplace.len()
                )
            } else {
                format!(
                    "Registry: {} ({})",
                    snap.marketplace_registry_url,
                    if snap.marketplace_status.is_empty() {
                        "SHA-256 verified"
                    } else {
                        snap.marketplace_status.as_str()
                    }
                )
            };
            push_child_safe(
                host,
                div_buf,
                build_settings_tool_row(
                    host,
                    ICON_PATH_SHOP,
                    "Marketplace Catalog & Verification",
                    &reg_desc,
                    "sunrise-market-refresh",
                    "Refresh",
                    Some(ICON_PATH_REFRESH),
                    hovered,
                ),
            );
        }
    }

    push_child_safe(host, div_buf, build_footer_bar(host, &snap));

    if let Some(is_market) = show_filter_dropdown_for_market {
        push_child_safe(
            host,
            div_buf,
            build_floating_filter_dropdown(
                host,
                is_market,
                st.filter_mode,
                st.hovered_id.as_deref(),
            ),
        );
    }

    if let Some(ref entry) = floating_overflow_entry {
        push_child_safe(
            host,
            div_buf,
            build_floating_overflow_menu(host, entry, st.hovered_id.as_deref()),
        );
    }

    if let Some(modal_pid) = st.active_plugin_modal_id.clone() {
        let plugin_opt = snap
            .plugins
            .iter()
            .find(|p| p.id == modal_pid)
            .cloned()
            .or_else(|| {
                snap.marketplace
                    .iter()
                    .find(|m| m.id == modal_pid)
                    .map(|m| NativePluginRow {
                        id: m.id.clone(),
                        name: m.name.clone(),
                        version: m.version.clone(),
                        description: m.description.clone(),
                        category: m.category.clone(),
                        enabled: true,
                        settings: Vec::new(),
                    })
            });
        if let Some(plugin) = plugin_opt {
            push_child_safe(host, div_buf, build_plugin_settings_modal(host, &plugin, &mut st));
        }
    } else if let Some(custom_spec) = st.active_custom_modal.clone() {
        push_child_safe(
            host,
            div_buf,
            build_custom_sdk_modal(host, &custom_spec, st.hovered_id.as_deref()),
        );
    }

    let _ = st.refresh_atomics();
    NATIVE_PAGE_RENDERS.fetch_add(1, Ordering::Relaxed);
    true
}

unsafe fn build_badge_control(
    b: &NativeSettingsBindings,
    theme: *const c_void,
    id: &str,
    label: &str,
    icon_id: u16,
) -> *mut c_void {
    let (Some(badge_a), Some(badge_b)) = (b.native_badge_a, b.native_badge_b) else {
        return std::ptr::null_mut();
    };
    let id_static = intern_static_str(id);
    let label_ss = make_phoenix_shared_string_24(label);
    let mut badge_desc = [0u8; BADGE_DESC_SIZE];
    unsafe {
        badge_a(
            &mut badge_desc,
            id_static.as_ptr(),
            id_static.len(),
            &label_ss,
        );
        *(badge_desc.as_mut_ptr().add(BADGE_DESC_ICON_OFFSET) as *mut u16) = icon_id;
    }
    unsafe { badge_b(&badge_desc, theme) }
}

pub unsafe fn build_native_sunrise_settings_section() -> Option<*mut c_void> {
    let b = *bindings_store().read();
    if !b.can_build_section() {
        return None;
    }

    if crate::dom_mutations::is_div_layout_core_hook_installed() && global_materializer().is_some()
    {
        if let (Some(v_flex_fn), Some(row_wrap_fn)) = (b.node_v_flex, b.settings_row_wrap) {
            let empty_flex = unsafe { v_flex_fn() };
            if !empty_flex.is_null() {
                let host_id = intern_static_str(SUNRISE_NATIVE_PAGE_HOST_ID);
                let wrapped = unsafe { row_wrap_fn(host_id.as_ptr(), host_id.len(), empty_flex) };
                if !wrapped.is_null() {
                    NATIVE_PAGE_RENDERS.fetch_add(1, Ordering::Relaxed);
                    return Some(wrapped);
                }
            }
        }
    }

    let theme = LATEST_THEME_PTR.load(Ordering::Acquire) as *const c_void;
    if (theme as usize) < MIN_VALID_USER_PTR {
        return None;
    }

    let title_fn = b.settings_page_title?;
    let desc_fn = b.settings_page_desc?;
    let row_build_fn = b.settings_row_build?;
    let row_wrap_fn = b.settings_row_wrap?;
    let section_fn = b.settings_page_section?;
    let append_fn = b.settings_section_append?;
    let alloc_fn = b.tracking_alloc?;

    let snap = snapshot_store().read().clone();
    let mut new_actions: FxHashMap<String, NativeSettingsAction> = FxHashMap::default();
    let mut rows: Vec<*mut c_void> = Vec::new();

    let mut push_row = |id: &str,
                        title: &str,
                        subtitle: &str,
                        badge_label: &str,
                        icon_id: u16,
                        action: Option<NativeSettingsAction>| {
        if let Some(act) = action {
            new_actions.insert(id.to_owned(), act);
        }
        let control = unsafe { build_badge_control(&b, theme, id, badge_label, icon_id) };
        if control.is_null() {
            return;
        }
        let title_ss = make_phoenix_shared_string_24(title);
        let sub_ss = make_phoenix_shared_string_24(subtitle);
        let row = unsafe { row_build_fn(&title_ss, &sub_ss, control, theme) };
        if row.is_null() {
            return;
        }
        let wrap_id = intern_static_str(id);
        let wrapped = unsafe { row_wrap_fn(wrap_id.as_ptr(), wrap_id.len(), row) };
        if !wrapped.is_null() {
            rows.push(wrapped);
        }
    };

    for plugin in &snap.plugins {
        let badge = if plugin.enabled { "Enabled" } else { "Disabled" };
        let row_id = format!("sunrise-plugin-{}", plugin.id);
        let title = if plugin.version.is_empty() {
            plugin.name.clone()
        } else {
            format!("{} ({})", plugin.name, plugin.version)
        };
        let sub = if plugin.description.is_empty() {
            plugin.id.clone()
        } else {
            plugin.description.clone()
        };
        push_row(
            &row_id,
            &title,
            &sub,
            badge,
            BADGE_ICON_NONE,
            Some(NativeSettingsAction::TogglePlugin {
                plugin_id: plugin.id.clone(),
                next_enabled: !plugin.enabled,
            }),
        );
    }

    for theme_row in &snap.themes {
        let badge = if theme_row.enabled { "Active" } else { "Off" };
        let row_id = format!("sunrise-theme-{}", theme_row.id);
        let sub = if theme_row.description.is_empty() {
            "SunriseSS Theme".to_owned()
        } else {
            theme_row.description.clone()
        };
        push_row(
            &row_id,
            &theme_row.name,
            &sub,
            badge,
            437,
            Some(NativeSettingsAction::ToggleTheme {
                theme_id: theme_row.id.clone(),
                next_enabled: !theme_row.enabled,
            }),
        );
    }

    push_row(
        "sunrise-quickcss-drawer",
        "QuickCSS & Live Diagnostics",
        "Open SunriseSS live editor, wallpaper controls & detailed caps matrix (Ctrl+Shift+S)",
        "Open",
        492,
        Some(NativeSettingsAction::OpenSafeModeDrawer),
    );

    push_row(
        "sunrise-element-picker",
        "GPUI Element Picker",
        "Inspect live Discord GPUI elements and copy SunriseSS selectors (Ctrl+Shift+I)",
        "Inspect",
        147,
        Some(NativeSettingsAction::StartElementPicker),
    );

    let build_str = if snap.build_version.is_empty() {
        "phoenix".to_owned()
    } else {
        snap.build_version.clone()
    };
    push_row(
        "sunrise-runtime-summary",
        "Runtime Health",
        &format!(
            "Build {} \u{00B7} {} plugins \u{00B7} {} themes \u{00B7} {} quarantined hooks",
            build_str,
            snap.plugins.len(),
            snap.themes.len(),
            snap.quarantined_count
        ),
        if snap.quarantined_count == 0 {
            "Healthy"
        } else {
            "Degraded"
        },
        121,
        None,
    );

    *action_map().write() = new_actions;

    let cap = rows.len().max(1);
    let raw_buf = unsafe { alloc_fn(cap * std::mem::size_of::<*mut c_void>(), 8) } as *mut *mut c_void;
    if raw_buf.is_null() {
        return None;
    }
    unsafe {
        for (i, &node) in rows.iter().enumerate() {
            *raw_buf.add(i) = node;
        }
    }
    let vec_hdr = RawVecRcNode {
        cap,
        ptr: raw_buf,
        len: rows.len(),
    };
    let rows_section = unsafe { section_fn(&vec_hdr) };
    if rows_section.is_null() {
        return None;
    }

    let hdr_title_ss = make_phoenix_shared_string_24("Sunrise");
    let hdr_desc_ss = make_phoenix_shared_string_24(
        "Native Discord Phoenix mod runtime \u{2014} manage plugins, marketplace packages & themes.",
    );
    let hdr_title = unsafe { title_fn(&hdr_title_ss, theme) };
    let hdr_desc = unsafe { desc_fn(&hdr_desc_ss, theme) };

    let root_buf = unsafe { alloc_fn(3 * std::mem::size_of::<*mut c_void>(), 8) } as *mut *mut c_void;
    if root_buf.is_null() {
        return Some(rows_section);
    }
    let mut root_len = 0usize;
    unsafe {
        if !hdr_title.is_null() {
            *root_buf.add(root_len) = hdr_title;
            root_len += 1;
        }
        if !hdr_desc.is_null() {
            *root_buf.add(root_len) = hdr_desc;
            root_len += 1;
        }
    }
    let root_vec = RawVecRcNode {
        cap: 3,
        ptr: root_buf,
        len: root_len,
    };
    let root_section = unsafe { section_fn(&root_vec) };
    if root_section.is_null() {
        return Some(rows_section);
    }
    let combined = unsafe { append_fn(root_section, rows_section) };
    NATIVE_PAGE_RENDERS.fetch_add(1, Ordering::Relaxed);
    if combined.is_null() {
        Some(rows_section)
    } else {
        Some(combined)
    }
}

pub unsafe extern "C" fn sunrise_us_sidebar_row_wrap_detour(
    out: *mut c_void,
    wrap_ctx: *const u8,
) -> *mut c_void {
    if (wrap_ctx as usize) >= MIN_VALID_USER_PTR {
        let theme = unsafe {
            std::ptr::read_unaligned(wrap_ctx.add(WRAP_CTX_THEME_OFFSET) as *const *mut c_void)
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
    if SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) && (wrap_ctx as usize) >= MIN_VALID_USER_PTR {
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
}

pub unsafe extern "C" fn sunrise_us_nav_item_on_click_detour(
    closure_data: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    let was_sunrise = SUNRISE_PAGE_ACTIVE.swap(false, Ordering::AcqRel);
    if was_sunrise {
        crate::prepaint::reset_settings_modal_tracking();
        {
            let mut st = ui_state().lock();
            let _ = st.clear_text_focus();
            st.open_overflow_menu_id = None;
            st.hovered_id = None;
            let _ = st.refresh_atomics();
        }
        NATIVE_NAV_UNSTICK_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    let orig_raw = ORIG_US_NAV_ITEM_ON_CLICK.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnUsNavItemOnClick = unsafe { std::mem::transmute(orig_raw) };
        unsafe { orig(closure_data, window, app) };
    }
    if was_sunrise {
        let _ = trigger_gpui_app_refresh_now(app);
    }
}

pub unsafe extern "C" fn sunrise_us_render_nav_item_detour(
    entry: *const u8,
    is_selected: u8,
    flag: u8,
    theme: *const c_void,
) -> *mut c_void {
    if (theme as usize) >= MIN_VALID_USER_PTR {
        LATEST_THEME_PTR.store(theme as *mut c_void, Ordering::Release);
    }
    let mut effective_selected = is_selected;
    if SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) && (entry as usize) >= MIN_VALID_USER_PTR {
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
}

pub unsafe extern "C" fn sunrise_us_pane_dispatch_detour(
    action: *const u8,
    window: *mut c_void,
    flag: u8,
    app: *mut c_void,
) -> *mut c_void {
    if SUNRISE_PAGE_ACTIVE.load(Ordering::Acquire) {
        if let Some(section) = unsafe { build_native_sunrise_settings_section() } {
            if crate::dom_mutations::is_div_layout_core_hook_installed()
                && global_materializer().is_some()
            {
                return section;
            }
            if let Some(us_frame) = bindings_store().read().us_frame {
                return unsafe { us_frame(section, DEFAULT_SETTINGS_FRAME_MAX_WIDTH, 0.0, flag) };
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
}

pub unsafe extern "C" fn sunrise_us_item_click_detour(
    action: *const u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void {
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
}

pub unsafe extern "C" fn sunrise_us_content_hdr_detour(
    hdr_ptr: *const u8,
    a2: *mut c_void,
    a3: *mut c_void,
    a4: *mut c_void,
) -> *mut c_void {
    let orig_raw = ORIG_US_CONTENT_HDR.load(Ordering::Acquire);
    if orig_raw.is_null() {
        return std::ptr::null_mut();
    }
    let orig: FnUsContentHdr = unsafe { std::mem::transmute(orig_raw) };
    if SUNRISE_PAGE_ACTIVE.load(Ordering::Relaxed) && (hdr_ptr as usize) >= MIN_VALID_USER_PTR {
        let mut copy = [0u8; US_CONTENT_HDR_COPY_SIZE];
        unsafe {
            std::ptr::copy_nonoverlapping(hdr_ptr, copy.as_mut_ptr(), US_CONTENT_HDR_COPY_SIZE);
        }
        let title_ss = make_phoenix_shared_string_24("Sunrise");
        copy[US_CONTENT_HDR_TITLE_OFFSET..US_CONTENT_HDR_TITLE_OFFSET + 24]
            .copy_from_slice(&title_ss.0);
        copy[US_CONTENT_HDR_CRUMBS_OFFSET] = US_CONTENT_HDR_CRUMBS_NONE;
        return unsafe { orig(copy.as_ptr(), a2, a3, a4) };
    }
    unsafe { orig(hdr_ptr, a2, a3, a4) }
}
