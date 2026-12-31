use memmap2::{MmapMut, MmapOptions};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::mem::offset_of;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use sunrise_abi::{
    DISCORD_MAX_VOLUME, RVA_VOLUME_MAX_DRAG, RVA_VOLUME_MAX_FILL, RVA_VOLUME_MAX_KEYS,
    RVA_VOLUME_MAX_MENU, RVA_VOLUME_MAX_PERCENT,
};
use sunrise_abi::{
    BOOT_STATE_SIZE, BootPhase, BootStage, BootState,
    GLOBAL_TRACKING_LIVE_BYTES, HOOK_NAME_CAP, LocatorTable, RVA_ANY_DIV_PREPAINT,
    RVA_ANY_DIV_REQUEST_LAYOUT, RVA_ANY_STATEFUL_DIV_PAINT, RVA_ASSET_SOURCE_LOAD,
    RVA_CHAT_EDIT_LAST, RVA_CHAT_ENTER, RVA_CHAT_PLAN, RVA_CHAT_SUBMIT, RVA_COMMAND_BY_ID,
    RVA_COMMAND_LIST, RVA_COMMAND_SELECTED_EVENT, RVA_ESCAPE_CHANNELS, RVA_SCROLL_TO_MESSAGE,
    RVA_COMPOSER_APPS, RVA_COMPOSER_GIFT_MOUNT_RENDER, RVA_DIV_LAYOUT_CORE,
    RVA_GATEWAY_DISPATCH_SINGLE, RVA_GATEWAY_LOOKUP, RVA_GATEWAY_REGISTRY_BUILDER,
    RVA_GPUI_APP_REFRESH_WINDOWS,
    RVA_HTTP_TYPING_POLL, RVA_MANA_PALETTE_BUILD, RVA_NODE_V_FLEX, RVA_RESOLVE_FONT,
    RVA_SETTINGS_ROW_WRAP, RVA_SETTINGS_SIDEBAR_COMMIT, RVA_SETTINGS_SIDEBAR_GROW,
    RVA_TITLE_BAR, RVA_TITLE_BAR_BUTTON, RVA_NODE_RENDER, RVA_NODE_RENDER_PLAIN,
    GLOBAL_PERSON_PICTURE, RVA_AVATAR_AS_NODE, RVA_AVATAR_GPUI, RVA_CAN_TRANSLATE, RVA_MENU_BUILD, RVA_MENU_OPEN, RVA_MENU_TRANSLATE_CLICK, RVA_MESSAGE_MENU_ITEMS, RVA_PICKER_EMOJI_CHOSEN, RVA_PICKER_MENU, RVA_PICKER_STICKER_CHOSEN, RVA_AVATAR_IN_PANEL, RVA_SIDEBAR_WIDTH, RVA_PROFILE_WIDTH, RVA_AVATAR_NATIVE, RVA_PROFILE_AVATAR, RVA_PROFILE_AVATAR_OTHER, RVA_PROFILE_NAME,
    RVA_PROFILE_NAME_OTHER,
    RVA_EDIT_PLAN, RVA_EDIT_SAVE,
    RVA_TRACKING_ALLOC, RVA_TRACKING_DEALLOC, RVA_US_CONTENT, RVA_US_CONTENT_HDR, RVA_US_FRAME, RVA_US_ITEM_CLICK,
    RVA_US_NAV_ITEM_ON_CLICK, RVA_US_PANE_DISPATCH, RVA_US_RENDER_NAV_ITEM,
    RVA_US_SIDEBAR_ROW_WRAP, RVA_TYPED_COMMAND, SunriseCaps,
};
use sunrise_gpui::assets::{
    composite_asset_load_hook_target, install_composite_asset_load_orig_ptr,
};
use sunrise_gpui::avatar_dots::{
    gpui_avatar_hook_target, install_gpui_avatar_orig_ptr, install_native_avatar_orig_ptr,
    install_node_avatar_orig_ptr, install_panel_avatar_orig_ptr, install_person_picture,
    install_profile_avatar_orig_ptr, native_avatar_hook_target, node_avatar_hook_target,
    panel_avatar_hook_target, profile_avatar_hook_targets,
};
use sunrise_gpui::sidebar::{
    install_profile_width_orig_ptr, install_sidebar_width_orig_ptr, profile_width_hook_target,
    sidebar_width_hook_target,
};
use sunrise_gpui::chatbar::{
    composer_apps_hook_target, composer_gift_hook_target, install_composer_apps_orig_ptr,
    install_composer_gift_orig_ptr,
};
use sunrise_gpui::dcomp::{
    dcomp_iat_hook_targets, install_dcomp_create_device_orig_ptr,
    install_dcomp_create_device2_orig_ptr, install_dcomp_create_device3_orig_ptr,
    register_commit_callback, set_root_fallback_count,
};
use sunrise_gpui::dom_mutations::{
    div_layout_core_hook_target, div_request_layout_hook_target, install_div_layout_core_orig_ptr,
    install_div_request_layout_orig_ptr,
};
use sunrise_gpui::fonts::{
    are_fonts_found, install_resolve_font_orig_ptr, resolve_font_hook_target,
};
use sunrise_gpui::live_overlay::live_overlay_rendered_frames;
use sunrise_gpui::native_settings::{
    NativeSettingsBindings, activate_sunrise_settings_page, install_gpui_app_refresh_windows_fn,
    install_native_settings_bindings, install_us_content_hdr_orig_ptr,
    install_us_item_click_orig_ptr, install_us_nav_item_on_click_orig_ptr,
    install_us_pane_dispatch_orig_ptr, install_us_render_nav_item_orig_ptr,
    install_us_sidebar_row_wrap_orig_ptr, us_content_hdr_hook_target, us_item_click_hook_target,
    us_nav_item_on_click_hook_target, us_pane_dispatch_hook_target,
    us_render_nav_item_hook_target, us_sidebar_row_wrap_hook_target,
};
use sunrise_gpui::GpuiSubsystem;
use sunrise_gpui::prepaint::{
    div_prepaint_hook_target, install_div_prepaint_orig_ptr, install_stateful_div_paint_orig_ptr,
    stateful_div_paint_hook_target, visit_committed_bounds,
};
use sunrise_gpui::settings_nav::{
    install_settings_sidebar_build_orig_ptr, install_settings_sidebar_grow_fn,
    register_settings_click_callback, settings_sidebar_hook_target,
    settings_sidebar_splice_count,
};
use sunrise_gpui::chat_edits::{
    install_plan_edit_orig_ptr, install_save_edit_orig_ptr, plan_edit_hook_target,
    save_edit_hook_target, set_chat_edits_hooked,
};
use sunrise_gpui::context_menu::{
    install_menu_build_orig_ptr, install_menu_open_orig_ptr, menu_build_hook_target,
    menu_open_hook_target,
};
use sunrise_gpui::expression_menu::{
    install_message_menu_items_orig_ptr, install_picker_emoji_chosen_orig_ptr,
    install_picker_menu_orig_ptr, install_picker_sticker_chosen_orig_ptr,
    message_menu_items_hook_target, picker_emoji_chosen_hook_target, picker_menu_hook_target,
    picker_sticker_chosen_hook_target,
};
use sunrise_gpui::menu_translate::{
    can_translate_hook_target, install_can_translate_orig_ptr,
    install_menu_translate_click_orig_ptr, menu_translate_click_hook_target,
};
use sunrise_gpui::chat_reply::{
    edit_last_hook_target, escape_channels_hook_target, install_edit_last_orig_ptr,
    install_escape_channels_orig_ptr, install_scroll_orig_ptr, scroll_hook_target,
};
use sunrise_gpui::share_activity::{
    account_is_loading, apply_user_settings_hook_target, install_apply_user_settings_orig_ptr,
    install_set_user_setting_orig_ptr, set_user_setting_hook_target,
};
use sunrise_gpui::node_tree::{
    install_node_render_orig_ptr, install_node_render_plain_orig_ptr,
    install_profile_name_orig_ptr, node_render_hook_target, node_render_plain_hook_target,
    profile_name_hook_targets,
};
use sunrise_gpui::theme_colors::{
    are_theme_colors_found, install_palette_build_orig_ptr, palette_build_hook_target,
};
use sunrise_gpui::voice_volume::{set_slider_max, volume_hooks};
use sunrise_gpui::slash_commands::{
    chat_enter_hook_target, chat_plan_hook_target, chat_submit_hook_target,
    command_by_id_hook_target, command_list_hook_target, command_selected_hook_target,
    install_chat_enter_orig_ptr,
    install_chat_plan_orig_ptr, install_chat_submit_orig_ptr, install_command_by_id_orig_ptr,
    install_command_list_orig_ptr, install_command_selected_orig_ptr, install_typed_command_orig_ptr, typed_command_hook_target,
};
use sunrise_gpui::slots::BoundsTreeSnapshot;
use sunrise_gpui::title_bar::{
    install_title_bar_button_orig_ptr, install_title_bar_orig_ptr, title_bar_button_hook_target,
    title_bar_hook_target,
};
use sunrise_gpui::wndproc::{
    install_peek_message_orig_ptr, peek_message_w_hook_target, register_overlay_render_callback,
    subclass_phoenix_window,
};
use sunrise_hooks::{
    GatewayFallbackRegistryHook, GatewayInterceptor,
    GatewaySingleHook, HttpTypingPollHook, IatHook, IatHookTable, InlineDetour,
    ProcessLaunchHook, SandboxShield, SharedNumber, TelemetryChokePoints, TelemetryGuard,
    TrackingAllocatorBridge, VehGuard, find_iat_slots_any_dll, is_telemetry_guard_enabled,
    find_hook, make_cfg_call_thunk, register_detour, register_global_allocator,
    set_gateway_interceptor, unregister_patched_prologue,
};

use crate::error::CoreError;
use crate::session::SunriseCoreSession;
use crate::ui_worker::UiJob;

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn build_live_bounds_snapshot(gpui: &GpuiSubsystem) -> BoundsTreeSnapshot {
    let mut snapshot = BoundsTreeSnapshot::new();
    let mut modal_rects = Vec::new();
    visit_committed_bounds(|element_id, rect| {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let is_modal = element_id.contains("modal")
            || element_id.contains("popover")
            || element_id.contains("dropdown")
            || element_id.starts_with("us-");
        snapshot.insert_draw_rect(rect, if is_modal { 10 } else { 1 });
        if is_modal {
            modal_rects.push(rect);
        }
    });
    if let Some(drawer) = gpui.drawer.try_lock() {
        if drawer.open {
            if let Some(rect) = drawer.last_panel_rect {
                if !rect.is_empty() {
                    modal_rects.push(rect);
                }
            }
        }
    }
    if !modal_rects.is_empty() {
        snapshot.set_modal_rects(modal_rects);
    }
    snapshot
}

const BG_FOCUS_GUARD_WINDOW_MS: u64 = 8_000;
const SWP_NOACTIVATE_FLAG: u32 = 0x0010;

static BG_FOCUS_GUARD_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static ORIG_SHOW_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_FOREGROUND_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_ACTIVE_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_WINDOW_POS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

type FnShowWindow = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnSetForegroundWindow = unsafe extern "system" fn(*mut c_void) -> i32;
type FnSetActiveWindow = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
type FnSetWindowPos =
    unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, i32, i32, u32) -> i32;

fn is_bg_focus_guard_active() -> bool {
    let until = BG_FOCUS_GUARD_UNTIL_MS.load(Ordering::Relaxed);
    until != 0 && now_unix_ms() < until
}

unsafe extern "system" fn sunrise_bg_show_window(hwnd: *mut c_void, cmd: i32) -> i32 {
    sunrise_abi::ffi_guard!(
        "sunrise_bg_show_window",
        {
            let eff_cmd = if is_bg_focus_guard_active() {
                match cmd {
                    1 | 9 | 10 => 4,
                    3 | 5 => 8,
                    other => other,
                }
            } else {
                cmd
            };
            let orig = ORIG_SHOW_WINDOW.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnShowWindow = unsafe { std::mem::transmute(orig) };
                return unsafe { f(hwnd, eff_cmd) };
            }
            0
        },
        fallback => {
            let orig = ORIG_SHOW_WINDOW.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnShowWindow = unsafe { std::mem::transmute(orig) };
                unsafe { f(hwnd, cmd) }
            } else {
                0
            }
        }
    )
}

unsafe extern "system" fn sunrise_bg_set_foreground_window(hwnd: *mut c_void) -> i32 {
    sunrise_abi::ffi_guard!(
        "sunrise_bg_set_foreground_window",
        {
            if is_bg_focus_guard_active() {
                return 1;
            }
            let orig = ORIG_SET_FOREGROUND_WINDOW.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnSetForegroundWindow = unsafe { std::mem::transmute(orig) };
                return unsafe { f(hwnd) };
            }
            1
        },
        fallback => {
            let orig = ORIG_SET_FOREGROUND_WINDOW.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnSetForegroundWindow = unsafe { std::mem::transmute(orig) };
                unsafe { f(hwnd) }
            } else {
                1
            }
        }
    )
}

unsafe extern "system" fn sunrise_bg_set_active_window(hwnd: *mut c_void) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_bg_set_active_window",
        {
            if is_bg_focus_guard_active() {
                return hwnd;
            }
            let orig = ORIG_SET_ACTIVE_WINDOW.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnSetActiveWindow = unsafe { std::mem::transmute(orig) };
                return unsafe { f(hwnd) };
            }
            hwnd
        },
        fallback => {
            let orig = ORIG_SET_ACTIVE_WINDOW.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnSetActiveWindow = unsafe { std::mem::transmute(orig) };
                unsafe { f(hwnd) }
            } else {
                hwnd
            }
        }
    )
}

unsafe extern "system" fn sunrise_bg_set_window_pos(
    hwnd: *mut c_void,
    insert_after: *mut c_void,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> i32 {
    sunrise_abi::ffi_guard!(
        "sunrise_bg_set_window_pos",
        {
            let eff_flags = if is_bg_focus_guard_active() {
                flags | SWP_NOACTIVATE_FLAG
            } else {
                flags
            };
            let orig = ORIG_SET_WINDOW_POS.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnSetWindowPos = unsafe { std::mem::transmute(orig) };
                return unsafe { f(hwnd, insert_after, x, y, cx, cy, eff_flags) };
            }
            1
        },
        fallback => {
            let orig = ORIG_SET_WINDOW_POS.load(Ordering::Acquire);
            if !orig.is_null() {
                let f: FnSetWindowPos = unsafe { std::mem::transmute(orig) };
                unsafe { f(hwnd, insert_after, x, y, cx, cy, flags) }
            } else {
                1
            }
        }
    )
}

pub struct BootStateHandle {
    mmap: MmapMut,
}

unsafe impl Send for BootStateHandle {}
unsafe impl Sync for BootStateHandle {}

impl BootStateHandle {
    pub fn open_from_env() -> Option<Self> {
        let path = std::env::var_os("SUNRISE_BOOT_STATE_PATH").map(PathBuf::from)?;
        Self::open(&path).ok()
    }

    pub fn open(path: &Path) -> Result<Self, CoreError> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let len = file.metadata()?.len();
        if (len as usize) < BOOT_STATE_SIZE {
            file.set_len(BOOT_STATE_SIZE as u64)?;
        }
        let mmap = unsafe { MmapOptions::new().len(BOOT_STATE_SIZE).map_mut(&file)? };
        Ok(Self { mmap })
    }

    pub fn raw_ptr(&mut self) -> *mut u8 {
        self.mmap.as_mut_ptr()
    }

    pub fn read(&self) -> Option<BootState> {
        BootState::from_bytes(&self.mmap)
    }

    pub fn stage(&self) -> BootStage {
        if let Some(st) = self.read() {
            return st.boot_stage();
        }
        std::env::var("SUNRISE_BOOT_STAGE")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .map(BootStage::from_u32)
            .unwrap_or(BootStage::NormalBoot)
    }

    pub fn quarantined_hooks(&self) -> Vec<String> {
        self.read()
            .map(|st| st.quarantined_list())
            .unwrap_or_default()
    }

    pub fn set_phase(&self, phase: BootPhase) {
        let base = self.mmap.as_ptr() as *mut u8;
        unsafe {
            BootState::set_phase_atomic(base, phase);
            BootState::set_heartbeat_atomic(base, now_unix_ms());
        }
    }

    pub fn set_active_hook(&self, hook_id: u32, name: &str) {
        let base = self.mmap.as_ptr() as *mut u8;
        unsafe {
            let active_ptr = &*(base.add(offset_of!(BootState, active_hook_id)) as *const AtomicU32);
            active_ptr.store(hook_id, Ordering::Release);
            let dst = base.add(offset_of!(BootState, active_hook_name));
            let bytes = name.as_bytes();
            let copy_len = bytes.len().min(HOOK_NAME_CAP - 1);
            for i in 0..HOOK_NAME_CAP {
                let b = if i < copy_len { bytes[i] } else { 0 };
                std::ptr::write_volatile(dst.add(i), b);
            }
        }
    }

    pub fn clear_active_hook(&self) {
        self.set_active_hook(0, "");
    }

    pub fn mark_first_frame(&self) {
        let base = self.mmap.as_ptr() as *mut u8;
        unsafe {
            let ff_ptr = &*(base.add(offset_of!(BootState, first_frame_seen)) as *const AtomicU32);
            ff_ptr.store(1, Ordering::SeqCst);
            BootState::set_phase_atomic(base, BootPhase::FirstFrame);
            BootState::set_heartbeat_atomic(base, now_unix_ms());
        }
    }

    pub fn heartbeat(&self) {
        let base = self.mmap.as_ptr() as *mut u8;
        unsafe {
            BootState::set_heartbeat_atomic(base, now_unix_ms());
        }
    }
}

const TELEMETRY_CHOKES_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedTelemetryChokes {
    #[serde(default)]
    pub version: u32,
    pub sampled_blake3: String,
    pub chokes: TelemetryChokePoints,
}

pub fn load_cached_telemetry_chokes(path: &Path, blake3: &str) -> Option<TelemetryChokePoints> {
    let raw = std::fs::read_to_string(path).ok()?;
    let cached: CachedTelemetryChokes = serde_json::from_str(&raw).ok()?;
    if cached.version == TELEMETRY_CHOKES_VERSION && cached.sampled_blake3 == blake3 {
        Some(cached.chokes)
    } else {
        None
    }
}

pub fn save_cached_telemetry_chokes(path: &Path, blake3: &str, chokes: &TelemetryChokePoints) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = CachedTelemetryChokes {
        version: TELEMETRY_CHOKES_VERSION,
        sampled_blake3: blake3.to_owned(),
        chokes: chokes.clone(),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

struct SessionGatewayInterceptor {
    session: Arc<SunriseCoreSession>,
}

impl GatewayInterceptor for SessionGatewayInterceptor {
    fn intercept(&self, event: &sunrise_abi::GatewayEvent) -> sunrise_abi::GatewayInterceptOutcome {
        self.session.process_gateway_event_ref(event.as_ref())
    }

    fn intercept_ref(
        &self,
        event: sunrise_abi::GatewayEventRef<'_>,
    ) -> sunrise_abi::GatewayInterceptOutcome {
        self.session.process_gateway_event_ref(event)
    }

    fn read_login(&self, name: &str, json: &str) {
        self.session.read_login_event(name, json);
        account_is_loading();
    }
}

pub struct ActiveHooksBundle {
    pub http_typing_poll: Option<HttpTypingPollHook>,
    pub gateway_single: Option<GatewaySingleHook>,
    pub gateway_login_detours: Vec<InlineDetour>,
    pub cached_server_detours: Vec<InlineDetour>,
    pub gateway_fallback: Option<GatewayFallbackRegistryHook>,
    pub asset_source_detour: Option<InlineDetour>,
    pub settings_sidebar_detour: Option<InlineDetour>,
    pub native_settings_detours: Vec<InlineDetour>,
    pub div_request_layout_detour: Option<InlineDetour>,
    pub div_layout_core_detour: Option<InlineDetour>,
    pub node_render_detour: Option<InlineDetour>,
    pub node_render_plain_detour: Option<InlineDetour>,
    pub profile_name_detours: [Option<InlineDetour>; 2],
    pub avatar_detours: Vec<InlineDetour>,
    pub sidebar_detours: Vec<InlineDetour>,
    pub div_prepaint_detour: Option<InlineDetour>,
    pub stateful_div_paint_detour: Option<InlineDetour>,
    pub composer_gift_detour: Option<InlineDetour>,
    pub composer_apps_detour: Option<InlineDetour>,
    pub chat_command_detours: Vec<InlineDetour>,
    pub command_list_detour: Option<InlineDetour>,
    pub loaded_message_detour: Option<InlineDetour>,
    pub kept_message_detours: Vec<InlineDetour>,
    pub chat_reply_detours: Vec<InlineDetour>,
    pub menu_translate_detours: Vec<InlineDetour>,
    pub expression_menu_detours: Vec<InlineDetour>,
    pub user_setting_detours: Vec<InlineDetour>,
    pub volume_detours: Vec<InlineDetour>,
    pub chat_edit_detours: Vec<InlineDetour>,
    pub command_option_detours: Vec<InlineDetour>,
    pub title_bar_detours: Vec<InlineDetour>,
    pub palette_build_detour: Option<InlineDetour>,
    pub resolve_font_detour: Option<InlineDetour>,
    pub peek_message_iat: IatHookTable,
    pub background_focus_iat: IatHookTable,
    pub dcomp_iat: IatHookTable,
    pub process_launch: Option<ProcessLaunchHook>,
    pub telemetry_guard: Option<TelemetryGuard>,
    pub sandbox_shield: Option<SandboxShield>,
    pub veh: Option<VehGuard>,
}

impl Default for ActiveHooksBundle {
    fn default() -> Self {
        Self {
            http_typing_poll: None,
            gateway_single: None,
            gateway_login_detours: Vec::new(),
            cached_server_detours: Vec::new(),
            gateway_fallback: None,
            asset_source_detour: None,
            settings_sidebar_detour: None,
            native_settings_detours: Vec::new(),
            div_request_layout_detour: None,
            div_layout_core_detour: None,
            node_render_detour: None,
            node_render_plain_detour: None,
            profile_name_detours: [None, None],
            avatar_detours: Vec::new(),
            sidebar_detours: Vec::new(),
            div_prepaint_detour: None,
            stateful_div_paint_detour: None,
            composer_gift_detour: None,
            composer_apps_detour: None,
            chat_command_detours: Vec::new(),
            command_list_detour: None,
            loaded_message_detour: None,
            kept_message_detours: Vec::new(),
            chat_reply_detours: Vec::new(),
            menu_translate_detours: Vec::new(),
            expression_menu_detours: Vec::new(),
            user_setting_detours: Vec::new(),
            volume_detours: Vec::new(),
            chat_edit_detours: Vec::new(),
            command_option_detours: Vec::new(),
            title_bar_detours: Vec::new(),
            palette_build_detour: None,
            resolve_font_detour: None,
            peek_message_iat: IatHookTable::new(),
            background_focus_iat: IatHookTable::new(),
            dcomp_iat: IatHookTable::new(),
            process_launch: None,
            telemetry_guard: None,
            sandbox_shield: None,
            veh: None,
        }
    }
}

impl ActiveHooksBundle {
    pub fn install_tracking_allocator(
        module_base: usize,
        locators: &LocatorTable,
        quarantined: &[String],
    ) -> bool {
        if is_hook_quarantined(quarantined, "tracking_alloc") {
            return false;
        }
        let (Some(alloc), Some(dealloc), Some(live)) = (
            locators.rva(RVA_TRACKING_ALLOC),
            locators.rva(RVA_TRACKING_DEALLOC),
            locators.global(GLOBAL_TRACKING_LIVE_BYTES),
        ) else {
            return false;
        };
        if let Ok(bridge) =
            unsafe { TrackingAllocatorBridge::from_resolved(module_base, alloc, dealloc, live) }
        {
            register_global_allocator(bridge);
            true
        } else {
            false
        }
    }

    pub fn install_tier0_hooks(
        &mut self,
        module_base: usize,
        boot_state: Option<&Arc<BootStateHandle>>,
        quarantined: &[String],
        session: &Arc<SunriseCoreSession>,
    ) {
        if !is_hook_quarantined(quarantined, "dcomp_iat") {
            set_active(boot_state, 1, "dcomp_iat");
            let targets = dcomp_iat_hook_targets();

            for slot in unsafe { find_iat_slots_any_dll(module_base, &["dcomp.dll"], "DCompositionCreateDevice") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        targets.dcomp_create_device as usize,
                        |orig| {
                            install_dcomp_create_device_orig_ptr(orig as *mut c_void);
                        },
                    )
                } {
                    unsafe { self.dcomp_iat.push_hook(hook) };
                }
            }
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["dcomp.dll"], "DCompositionCreateDevice2") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        targets.dcomp_create_device2 as usize,
                        |orig| {
                            install_dcomp_create_device2_orig_ptr(orig as *mut c_void);
                        },
                    )
                } {
                    unsafe { self.dcomp_iat.push_hook(hook) };
                }
            }
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["dcomp.dll"], "DCompositionCreateDevice3") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        targets.dcomp_create_device3 as usize,
                        |orig| {
                            install_dcomp_create_device3_orig_ptr(orig as *mut c_void);
                        },
                    )
                } {
                    unsafe { self.dcomp_iat.push_hook(hook) };
                }
            }
        }

        if !is_hook_quarantined(quarantined, "peek_message_iat") {
            set_active(boot_state, 4, "peek_message_iat");
            let target = peek_message_w_hook_target();
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["user32.dll"], "PeekMessageW") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(slot, target as usize, |orig| {
                        install_peek_message_orig_ptr(orig as *mut c_void);
                    })
                } {
                    unsafe { self.peek_message_iat.push_hook(hook) };
                }
            }
        }

        if std::env::var("SUNRISE_BACKGROUND").ok().as_deref() == Some("1")
            && !is_hook_quarantined(quarantined, "background_focus_iat")
        {
            BG_FOCUS_GUARD_UNTIL_MS.store(
                now_unix_ms().saturating_add(BG_FOCUS_GUARD_WINDOW_MS),
                Ordering::Release,
            );
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["user32.dll"], "ShowWindow") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        sunrise_bg_show_window as *const () as usize,
                        |orig| ORIG_SHOW_WINDOW.store(orig as *mut c_void, Ordering::Release),
                    )
                } {
                    unsafe { self.background_focus_iat.push_hook(hook) };
                }
            }
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["user32.dll"], "SetForegroundWindow") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        sunrise_bg_set_foreground_window as *const () as usize,
                        |orig| {
                            ORIG_SET_FOREGROUND_WINDOW
                                .store(orig as *mut c_void, Ordering::Release);
                        },
                    )
                } {
                    unsafe { self.background_focus_iat.push_hook(hook) };
                }
            }
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["user32.dll"], "SetActiveWindow") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        sunrise_bg_set_active_window as *const () as usize,
                        |orig| ORIG_SET_ACTIVE_WINDOW.store(orig as *mut c_void, Ordering::Release),
                    )
                } {
                    unsafe { self.background_focus_iat.push_hook(hook) };
                }
            }
            for slot in unsafe { find_iat_slots_any_dll(module_base, &["user32.dll"], "SetWindowPos") } {
                if let Ok(hook) = unsafe {
                    IatHook::install_slot_with_publisher(
                        slot,
                        sunrise_bg_set_window_pos as *const () as usize,
                        |orig| ORIG_SET_WINDOW_POS.store(orig as *mut c_void, Ordering::Release),
                    )
                } {
                    unsafe { self.background_focus_iat.push_hook(hook) };
                }
            }
        }

        let session_for_overlay = session.clone();
        let last_overlay_state = Arc::new(AtomicU32::new(0));
        let last_diag_refresh_ms = Arc::new(AtomicU64::new(0));
        register_overlay_render_callback(move |hwnd| {
            let bridge = session_for_overlay.bridge().clone();
            let gpui = bridge.gpui();
            let drawer_open_now = gpui.drawer.lock().open;
            if drawer_open_now {
                let now = now_unix_ms();
                let prev = last_diag_refresh_ms.load(Ordering::Relaxed);
                if now.saturating_sub(prev) >= 250
                    && last_diag_refresh_ms
                        .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    let live_bytes = sunrise_hooks::global_allocator()
                        .map(|a| a.read_live_bytes() as i64)
                        .unwrap_or(0);
                    session_for_overlay.refresh_drawer_diagnostics(BootPhase::Healthy, live_bytes);
                }
            }
            let bounds = if gpui.slots.has_degraded_overlay_work() {
                build_live_bounds_snapshot(&gpui)
            } else {
                BoundsTreeSnapshot::new()
            };
            let tpl_bridge = bridge.clone();
            let res = gpui.render_live_overlay_on_ui_thread(
                hwnd,
                &bounds,
                &move |plugin_id, slot_id, sf, eval| {
                    tpl_bridge.with_template_context(plugin_id, slot_id, sf, eval);
                },
                &mut |cmd| {
                    session_for_overlay.queue_drawer_command(cmd);
                },
            );
            session_for_overlay.queue_ui_job(UiJob::OverlayEvents);
            match res {
                Ok(keep_active) => {
                    let drawer_open = gpui.drawer.lock().open;
                    let picker_active = gpui.picker.lock().active;
                    let state_bits = (keep_active as u32)
                        | ((drawer_open as u32) << 1)
                        | ((picker_active as u32) << 2);
                    let prev_bits = last_overlay_state.swap(state_bits, Ordering::AcqRel);
                    if state_bits != prev_bits {
                        let dcomp_attached = gpui.dcomp.lock().state.attached;
                        tracing::info!(
                            hwnd = hwnd.0 as usize,
                            active = keep_active,
                            drawer_open,
                            picker_active,
                            dcomp_attached,
                            rendered_frames = live_overlay_rendered_frames(),
                            sidebar_splices = settings_sidebar_splice_count(),
                            "live overlay state changed"
                        );
                    }
                    keep_active
                }
                Err(err) => {
                    tracing::warn!(error = %err, "live overlay render failed");
                    false
                }
            }
        });

        let boot_for_commit = boot_state.cloned();
        let session_for_commit = session.clone();
        let subclass_installed = Arc::new(AtomicBool::new(false));
        let first_frame_marked = Arc::new(AtomicBool::new(false));
        let commit_ticks = Arc::new(AtomicU64::new(0));
        let last_heartbeat_ms = Arc::new(AtomicU64::new(0));
        let subclass_flag = subclass_installed.clone();
        let ff_flag = first_frame_marked.clone();
        register_commit_callback(move || {
            session_for_commit.bridge().gpui().on_dcomp_commit_frame_end();
            if !subclass_flag.load(Ordering::Relaxed) {
                let hwnd_opt = session_for_commit.bridge().gpui().dcomp.lock().hwnd();
                if let Some(hwnd) = hwnd_opt {
                    if !subclass_flag.swap(true, Ordering::AcqRel) {
                        let subclass_ok = subclass_phoenix_window(hwnd).is_ok();
                        tracing::info!(
                            hwnd = hwnd.0 as usize,
                            subclass_ok,
                            "wndproc subclass attached on DComp commit"
                        );
                    }
                }
            }
            if let Some(ref bs) = boot_for_commit {
                if !ff_flag.load(Ordering::Relaxed) && !ff_flag.swap(true, Ordering::AcqRel) {
                    bs.mark_first_frame();
                    bs.set_phase(BootPhase::Healthy);
                    last_heartbeat_ms.store(now_unix_ms(), Ordering::Relaxed);
                    let (hwnd_val, dcomp_attached, dcomp_targets) = {
                        let dc = session_for_commit.bridge().gpui().dcomp.lock();
                        (
                            dc.hwnd().map(|h| h.0 as usize).unwrap_or(0),
                            dc.state.attached,
                            dc.target_count(),
                        )
                    };
                    tracing::info!(
                        hwnd = hwnd_val,
                        subclass_ok = subclass_flag.load(Ordering::Relaxed),
                        dcomp_attached,
                        dcomp_targets,
                        dcomp_fallbacks = set_root_fallback_count(),
                        "first DComp frame committed; BootPhase::Healthy"
                    );
                } else if commit_ticks.fetch_add(1, Ordering::Relaxed) & 0x3F == 0 {
                    let now = now_unix_ms();
                    let prev = last_heartbeat_ms.load(Ordering::Relaxed);
                    if now.saturating_sub(prev) >= 500
                        && last_heartbeat_ms
                            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                    {
                        bs.heartbeat();
                    }
                }
            }
        });

        clear_active(boot_state);
    }

    pub fn install_tier1_and_tier2_hooks(
        &mut self,
        module_base: usize,
        locators: &LocatorTable,
        boot_state: Option<&Arc<BootStateHandle>>,
        quarantined: &[String],
        session: &Arc<SunriseCoreSession>,
    ) {
        let caps = locators.caps();

        if caps.contains(SunriseCaps::THEME_TOKENS)
            && are_theme_colors_found()
            && !is_hook_quarantined(quarantined, "mana_palette_build")
        {
            if let Some(rva) = locators.rva(RVA_MANA_PALETTE_BUILD) {
                self.palette_build_detour = install_tracked_detour(
                    module_base,
                    rva,
                    palette_build_hook_target() as usize,
                    10,
                    "mana_palette_build",
                    boot_state,
                    |tramp| install_palette_build_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if are_fonts_found() && !is_hook_quarantined(quarantined, "resolve_font") {
            if let Some(rva) = locators.rva(RVA_RESOLVE_FONT) {
                self.resolve_font_detour = install_tracked_detour(
                    module_base,
                    rva,
                    resolve_font_hook_target() as usize,
                    11,
                    "resolve_font",
                    boot_state,
                    |tramp| install_resolve_font_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if !is_hook_quarantined(quarantined, "composite_asset_load") {
            if let Some(rva) = locators.rva(RVA_ASSET_SOURCE_LOAD) {
                self.asset_source_detour = install_tracked_detour(
                    module_base,
                    rva,
                    composite_asset_load_hook_target() as usize,
                    32,
                    "composite_asset_load",
                    boot_state,
                    |tramp| install_composite_asset_load_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if let Some(rva) = locators.rva(RVA_GPUI_APP_REFRESH_WINDOWS) {
            if rva != 0 && module_base != 0 {
                let raw_va = module_base.wrapping_add(rva as usize);
                match make_cfg_call_thunk(raw_va) {
                    Ok(safe_va) => install_gpui_app_refresh_windows_fn(safe_va as *mut c_void),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "skipping gpui_app_refresh_windows: CFG call thunk allocation failed"
                        );
                    }
                }
            }
        }

        if caps.contains(SunriseCaps::SETTINGS_PAGE)
            && !is_hook_quarantined(quarantined, "native_settings_page")
        {
            let bindings = resolve_native_settings_bindings(module_base, locators);
            install_native_settings_bindings(bindings);

            if let Some(rva) = locators.rva(RVA_US_RENDER_NAV_ITEM) {
                if let Some(d) = install_tracked_detour(
                    module_base,
                    rva,
                    us_render_nav_item_hook_target() as usize,
                    33,
                    "us_render_nav_item",
                    boot_state,
                    |tramp| install_us_render_nav_item_orig_ptr(tramp as *mut c_void),
                ) {
                    self.native_settings_detours.push(d);
                }
            }
            if let Some(rva) = locators.rva(RVA_US_ITEM_CLICK) {
                if let Some(d) = install_tracked_detour(
                    module_base,
                    rva,
                    us_item_click_hook_target() as usize,
                    34,
                    "us_item_click",
                    boot_state,
                    |tramp| install_us_item_click_orig_ptr(tramp as *mut c_void),
                ) {
                    self.native_settings_detours.push(d);
                }
            }
            if let Some(rva) = locators.rva(RVA_US_PANE_DISPATCH) {
                if let Some(d) = install_tracked_detour(
                    module_base,
                    rva,
                    us_pane_dispatch_hook_target() as usize,
                    35,
                    "us_pane_dispatch",
                    boot_state,
                    |tramp| install_us_pane_dispatch_orig_ptr(tramp as *mut c_void),
                ) {
                    self.native_settings_detours.push(d);
                }
            }
            if let Some(rva) = locators.rva(RVA_US_CONTENT_HDR) {
                if let Some(d) = install_tracked_detour(
                    module_base,
                    rva,
                    us_content_hdr_hook_target() as usize,
                    36,
                    "us_content_hdr",
                    boot_state,
                    |tramp| install_us_content_hdr_orig_ptr(tramp as *mut c_void),
                ) {
                    self.native_settings_detours.push(d);
                }
            }
            if let Some(rva) = locators.rva(RVA_US_SIDEBAR_ROW_WRAP) {
                if let Some(d) = install_tracked_detour(
                    module_base,
                    rva,
                    us_sidebar_row_wrap_hook_target() as usize,
                    42,
                    "us_sidebar_row_wrap",
                    boot_state,
                    |tramp| install_us_sidebar_row_wrap_orig_ptr(tramp as *mut c_void),
                ) {
                    self.native_settings_detours.push(d);
                }
            }
            if let Some(rva) = locators.rva(RVA_US_NAV_ITEM_ON_CLICK) {
                if let Some(d) = install_tracked_detour(
                    module_base,
                    rva,
                    us_nav_item_on_click_hook_target() as usize,
                    43,
                    "us_nav_item_on_click",
                    boot_state,
                    |tramp| install_us_nav_item_on_click_orig_ptr(tramp as *mut c_void),
                ) {
                    self.native_settings_detours.push(d);
                }
            }
        }

        if caps.contains(SunriseCaps::SETTINGS_PAGE)
            && !is_hook_quarantined(quarantined, "settings_sidebar_sunrise")
            && !is_hook_quarantined(quarantined, "settings_sidebar_build")
        {
            if let (Some(commit_rva), Some(grow_rva)) = (
                locators.rva(RVA_SETTINGS_SIDEBAR_COMMIT),
                locators.rva(RVA_SETTINGS_SIDEBAR_GROW),
            ) {
                let session_for_settings = session.clone();
                register_settings_click_callback(move || {
                    let live_bytes = sunrise_hooks::global_allocator()
                        .map(|a| a.read_live_bytes() as i64)
                        .unwrap_or(0);
                    session_for_settings.refresh_drawer_diagnostics(BootPhase::Healthy, live_bytes);
                    session_for_settings.queue_ui_job(UiJob::RefreshSnapshot);
                    let native_activated = activate_sunrise_settings_page();
                    tracing::info!(
                        sidebar_splices = settings_sidebar_splice_count(),
                        native_activated,
                        "native Sunrise settings sidebar entry clicked"
                    );
                    if !native_activated {
                        session_for_settings.bridge().gpui().open_drawer_live();
                    }
                });
                if grow_rva != 0 && module_base != 0 {
                    let raw_grow_va = module_base.wrapping_add(grow_rva as usize);
                    match make_cfg_call_thunk(raw_grow_va) {
                        Ok(safe_grow_va) => {
                            let grow_va = safe_grow_va as *mut c_void;
                            self.settings_sidebar_detour = install_tracked_detour(
                                module_base,
                                commit_rva,
                                settings_sidebar_hook_target() as usize,
                                31,
                                "settings_sidebar_sunrise",
                                boot_state,
                                |tramp| {
                                    install_settings_sidebar_build_orig_ptr(tramp as *mut c_void);
                                    install_settings_sidebar_grow_fn(if tramp != 0 {
                                        grow_va
                                    } else {
                                        std::ptr::null_mut()
                                    });
                                },
                            );
                        }
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "skipping settings_sidebar_sunrise: CFG call thunk allocation failed"
                            );
                        }
                    }
                }
            }
        }

        if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
            && !is_hook_quarantined(quarantined, "div_request_layout_mutations")
        {
            if let Some(rva) = locators.rva(RVA_ANY_DIV_REQUEST_LAYOUT) {
                self.div_request_layout_detour = install_tracked_detour(
                    module_base,
                    rva,
                    div_request_layout_hook_target() as usize,
                    37,
                    "div_request_layout_mutations",
                    boot_state,
                    |tramp| install_div_request_layout_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
            && !is_hook_quarantined(quarantined, "div_layout_core")
        {
            if let Some(rva) = locators.rva(RVA_DIV_LAYOUT_CORE) {
                self.div_layout_core_detour = install_tracked_detour(
                    module_base,
                    rva,
                    div_layout_core_hook_target() as usize,
                    46,
                    "div_layout_core",
                    boot_state,
                    |tramp| install_div_layout_core_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
            && !is_hook_quarantined(quarantined, "div_prepaint_hitboxes")
        {
            if let Some(rva) = locators.rva(RVA_ANY_DIV_PREPAINT) {
                self.div_prepaint_detour = install_tracked_detour(
                    module_base,
                    rva,
                    div_prepaint_hook_target() as usize,
                    39,
                    "div_prepaint_hitboxes",
                    boot_state,
                    |tramp| install_div_prepaint_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
            && !is_hook_quarantined(quarantined, "stateful_div_paint_hitboxes")
        {
            if let Some(rva) = locators.rva(RVA_ANY_STATEFUL_DIV_PAINT) {
                self.stateful_div_paint_detour = install_tracked_detour(
                    module_base,
                    rva,
                    stateful_div_paint_hook_target() as usize,
                    45,
                    "stateful_div_paint_hitboxes",
                    boot_state,
                    |tramp| install_stateful_div_paint_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
            && !is_hook_quarantined(quarantined, "composer_gift_chatbar")
        {
            if let Some(rva) = locators.rva(RVA_COMPOSER_GIFT_MOUNT_RENDER) {
                self.composer_gift_detour = install_tracked_detour(
                    module_base,
                    rva,
                    composer_gift_hook_target() as usize,
                    44,
                    "composer_gift_chatbar",
                    boot_state,
                    |tramp| install_composer_gift_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
            && !is_hook_quarantined(quarantined, "composer_apps_chatbar")
        {
            if let Some(rva) = locators.rva(RVA_COMPOSER_APPS) {
                self.composer_apps_detour = install_tracked_detour(
                    module_base,
                    rva,
                    composer_apps_hook_target() as usize,
                    38,
                    "composer_apps_chatbar",
                    boot_state,
                    |tramp| install_composer_apps_orig_ptr(tramp as *mut c_void),
                );
            }
        }

        if caps.contains(SunriseCaps::CHAT_COMMANDS)
            && !is_hook_quarantined(quarantined, "chat_plan")
            && !is_hook_quarantined(quarantined, "chat_submit")
            && !is_hook_quarantined(quarantined, "chat_enter")
        {
            let hooks: [(&str, u32, &str, *const c_void, fn(*mut c_void)); 3] = [
                (RVA_CHAT_PLAN, 47, "chat_plan", chat_plan_hook_target(), install_chat_plan_orig_ptr),
                (
                    RVA_CHAT_SUBMIT,
                    48,
                    "chat_submit",
                    chat_submit_hook_target(),
                    install_chat_submit_orig_ptr,
                ),
                (RVA_CHAT_ENTER, 50, "chat_enter", chat_enter_hook_target(), install_chat_enter_orig_ptr),
            ];
            let installed = if hooks.iter().all(|(key, ..)| locators.rva(key).is_some()) {
                install_detour_group(
                    hooks,
                    |(key, id, name, target, set_orig)| {
                        install_tracked_detour(
                            module_base,
                            locators.rva(key)?,
                            target as usize,
                            id,
                            name,
                            boot_state,
                            |tramp| set_orig(tramp as *mut c_void),
                        )
                    },
                    remove_tracked_detour,
                    || {
                        for (_, _, _, _, set_orig) in &hooks {
                            set_orig(std::ptr::null_mut());
                        }
                    },
                )
            } else {
                Vec::new()
            };
            // Listing commands that would be sent as text helps nobody.
            let can_run = installed.len() == hooks.len();
            self.chat_command_detours.extend(installed);
            if can_run
                && caps.contains(SunriseCaps::COMMAND_LIST)
                && !is_hook_quarantined(quarantined, "command_list")
            {
                if let Some(rva) = locators.rva(RVA_COMMAND_LIST) {
                    self.command_list_detour = install_tracked_detour(
                        module_base,
                        rva,
                        command_list_hook_target() as usize,
                        49,
                        "command_list",
                        boot_state,
                        |tramp| install_command_list_orig_ptr(tramp as *mut c_void),
                    );
                }
                if !is_hook_quarantined(quarantined, "typed_command")
                    && !is_hook_quarantined(quarantined, "command_by_id")
                    && !is_hook_quarantined(quarantined, "command_selected")
                {
                    // Install command_selected first so Discord's servers never receive unknown command IDs.
                    let option_hooks: [(&str, u32, &str, *const c_void, fn(*mut c_void)); 3] = [
                        (
                            RVA_COMMAND_SELECTED_EVENT,
                            61,
                            "command_selected",
                            command_selected_hook_target(),
                            install_command_selected_orig_ptr,
                        ),
                        (
                            RVA_TYPED_COMMAND,
                            62,
                            "typed_command",
                            typed_command_hook_target(),
                            install_typed_command_orig_ptr,
                        ),
                        (
                            RVA_COMMAND_BY_ID,
                            63,
                            "command_by_id",
                            command_by_id_hook_target(),
                            install_command_by_id_orig_ptr,
                        ),
                    ];
                    if option_hooks.iter().all(|(key, ..)| locators.rva(key).is_some()) {
                        let option_installed = install_detour_group(
                            option_hooks,
                            |(key, id, name, target, set_orig)| {
                                install_tracked_detour(
                                    module_base,
                                    locators.rva(key)?,
                                    target as usize,
                                    id,
                                    name,
                                    boot_state,
                                    |tramp| set_orig(tramp as *mut c_void),
                                )
                            },
                            remove_tracked_detour,
                            || {
                                for (_, _, _, _, set_orig) in &option_hooks {
                                    set_orig(std::ptr::null_mut());
                                }
                            },
                        );
                        self.command_option_detours.extend(option_installed);
                    }
                }
            }
        }

        if caps.contains(SunriseCaps::CHAT_REPLY)
            && !is_hook_quarantined(quarantined, "chat_edit_last")
            && !is_hook_quarantined(quarantined, "escape_channels")
            && !is_hook_quarantined(quarantined, "scroll_to_message")
        {
            let edit_last = locators.rva(RVA_CHAT_EDIT_LAST).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    edit_last_hook_target() as usize,
                    54,
                    "chat_edit_last",
                    boot_state,
                    |tramp| install_edit_last_orig_ptr(tramp as *mut c_void),
                )
            });
            let escape = locators.rva(RVA_ESCAPE_CHANNELS).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    escape_channels_hook_target() as usize,
                    77,
                    "escape_channels",
                    boot_state,
                    |tramp| install_escape_channels_orig_ptr(tramp as *mut c_void),
                )
            });
            let scroll = locators.rva(RVA_SCROLL_TO_MESSAGE).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    scroll_hook_target() as usize,
                    78,
                    "scroll_to_message",
                    boot_state,
                    |tramp| install_scroll_orig_ptr(tramp as *mut c_void),
                )
            });
            self.chat_reply_detours
                .extend([edit_last, escape, scroll].into_iter().flatten());
        }

        self.menu_translate_detours =
            install_menu_translate_hooks(module_base, locators, quarantined, boot_state);
        self.expression_menu_detours =
            install_expression_menu_hooks(module_base, locators, quarantined, boot_state);

        if caps.contains(SunriseCaps::LOADED_MESSAGES)
            && !is_hook_quarantined(quarantined, "message_from_json")
        {
            self.loaded_message_detour =
                locators.rva(sunrise_abi::RVA_MESSAGE_FROM_JSON).and_then(|rva| {
                    install_tracked_detour(
                        module_base,
                        rva,
                        sunrise_hooks::message_from_json_hook_target(),
                        73,
                        "message_from_json",
                        boot_state,
                        sunrise_hooks::install_message_from_json_orig,
                    )
                });
            if self.loaded_message_detour.is_some() {
                self.keep_messages(session, module_base, locators, boot_state, quarantined);
            }
        }

        if caps.contains(SunriseCaps::SHOW_ACTIVITY)
            && !is_hook_quarantined(quarantined, "set_user_setting")
            && !is_hook_quarantined(quarantined, "apply_user_settings")
        {
            let set = locators.rva(sunrise_abi::RVA_SET_USER_SETTING).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    set_user_setting_hook_target() as usize,
                    84,
                    "set_user_setting",
                    boot_state,
                    |tramp| install_set_user_setting_orig_ptr(tramp as *mut c_void),
                )
            });
            let apply = locators.rva(sunrise_abi::RVA_APPLY_USER_SETTINGS).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    apply_user_settings_hook_target() as usize,
                    64,
                    "apply_user_settings",
                    boot_state,
                    |tramp| install_apply_user_settings_orig_ptr(tramp as *mut c_void),
                )
            });
            self.user_setting_detours.extend([set, apply].into_iter().flatten());
        }

        if caps.contains(SunriseCaps::NODE_RENDER)
            && self.div_layout_core_detour.is_some()
            && !is_hook_quarantined(quarantined, "node_render")
            && !is_hook_quarantined(quarantined, "node_render_plain")
        {
            self.node_render_plain_detour = locators.rva(RVA_NODE_RENDER_PLAIN).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    node_render_plain_hook_target() as usize,
                    82,
                    "node_render_plain",
                    boot_state,
                    |tramp| install_node_render_plain_orig_ptr(tramp as *mut c_void),
                )
            });
            self.node_render_detour = locators.rva(RVA_NODE_RENDER).and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    node_render_hook_target() as usize,
                    83,
                    "node_render",
                    boot_state,
                    |tramp| install_node_render_orig_ptr(tramp as *mut c_void),
                )
            });
            let profile_names = [
                (RVA_PROFILE_NAME, 85, "profile_name"),
                (RVA_PROFILE_NAME_OTHER, 86, "profile_name_other"),
            ];
            for (which, (key, hook_id, name)) in profile_names.into_iter().enumerate() {
                if self.node_render_detour.is_none() || is_hook_quarantined(quarantined, name) {
                    continue;
                }
                self.profile_name_detours[which] = locators.rva(key).and_then(|rva| {
                    install_tracked_detour(
                        module_base,
                        rva,
                        profile_name_hook_targets()[which] as usize,
                        hook_id,
                        name,
                        boot_state,
                        |tramp| install_profile_name_orig_ptr(which, tramp as *mut c_void),
                    )
                });
            }
            self.avatar_detours =
                install_avatar_hooks(module_base, locators, quarantined, boot_state);
            self.sidebar_detours =
                install_sidebar_hooks(module_base, locators, quarantined, boot_state);
        }

        if caps.contains(SunriseCaps::VOICE_VOLUME)
            && !volume_hooks()
                .iter()
                .any(|hook| is_hook_quarantined(quarantined, hook.name))
        {
            self.volume_detours = install_volume_hooks(module_base, locators, boot_state);
        }

        if caps.contains(SunriseCaps::CHAT_EDITS)
            && !is_hook_quarantined(quarantined, "plan_edit")
            && !is_hook_quarantined(quarantined, "save_edit")
        {
            let hooks: [(&str, u32, &str, *const c_void, fn(*mut c_void)); 2] = [
                (RVA_EDIT_PLAN, 58, "plan_edit", plan_edit_hook_target(), install_plan_edit_orig_ptr),
                (RVA_EDIT_SAVE, 81, "save_edit", save_edit_hook_target(), install_save_edit_orig_ptr),
            ];
            let installed = if hooks.iter().all(|(key, ..)| locators.rva(key).is_some()) {
                install_detour_group(
                    hooks,
                    |(key, id, name, target, set_orig)| {
                        install_tracked_detour(
                            module_base,
                            locators.rva(key)?,
                            target as usize,
                            id,
                            name,
                            boot_state,
                            |tramp| set_orig(tramp as *mut c_void),
                        )
                    },
                    remove_tracked_detour,
                    || {
                        for (_, _, _, _, set_orig) in &hooks {
                            set_orig(std::ptr::null_mut());
                        }
                    },
                )
            } else {
                Vec::new()
            };
            set_chat_edits_hooked(installed.len() == hooks.len());
            self.chat_edit_detours.extend(installed);
        }

        if caps.contains(SunriseCaps::TITLE_BAR_UPDATE)
            && !is_hook_quarantined(quarantined, "title_bar")
            && !is_hook_quarantined(quarantined, "title_bar_button")
        {
            let hooks: [(&str, u32, &str, *const c_void, fn(*mut c_void)); 2] = [
                (
                    RVA_TITLE_BAR_BUTTON,
                    52,
                    "title_bar_button",
                    title_bar_button_hook_target(),
                    install_title_bar_button_orig_ptr,
                ),
                (
                    RVA_TITLE_BAR,
                    53,
                    "title_bar",
                    title_bar_hook_target(),
                    install_title_bar_orig_ptr,
                ),
            ];
            if hooks.iter().all(|(key, ..)| locators.rva(key).is_some()) {
                let installed = install_detour_group(
                    hooks,
                    |(key, id, name, target, set_orig)| {
                        install_tracked_detour(
                            module_base,
                            locators.rva(key)?,
                            target as usize,
                            id,
                            name,
                            boot_state,
                            |tramp| set_orig(tramp as *mut c_void),
                        )
                    },
                    remove_tracked_detour,
                    || {
                        for (_, _, _, _, set_orig) in &hooks {
                            set_orig(std::ptr::null_mut());
                        }
                    },
                );
                self.title_bar_detours.extend(installed);
            }
        }

        if caps.contains(SunriseCaps::GATEWAY_DISPATCH)
            && !is_hook_quarantined(quarantined, "gateway_dispatch")
        {
            set_gateway_interceptor(Some(Arc::new(SessionGatewayInterceptor {
                session: session.clone(),
            })));
            let mut single_ok = false;
            if !is_hook_quarantined(quarantined, "gateway_dispatch_single") {
                if let (Some(dispatch_rva), Some(lookup_rva)) = (
                    locators.rva(RVA_GATEWAY_DISPATCH_SINGLE),
                    locators.rva(RVA_GATEWAY_LOOKUP),
                ) {
                    set_active(boot_state, 40, "gateway_dispatch_single");
                    if let Ok(hook) =
                        unsafe { GatewaySingleHook::install(module_base, dispatch_rva, lookup_rva) }
                    {
                        register_detour(hook.detour(), 40, "gateway_dispatch_single");
                        self.gateway_single = Some(hook);
                        single_ok = true;
                    }
                }
            }
            if !single_ok && !is_hook_quarantined(quarantined, "gateway_registry_builder") {
                if let Some(builder_rva) = locators.rva(RVA_GATEWAY_REGISTRY_BUILDER) {
                    set_active(boot_state, 41, "gateway_registry_builder");
                    if let Ok(fallback) =
                        unsafe { GatewayFallbackRegistryHook::install(module_base, builder_rva) }
                    {
                        register_detour(fallback.detour(), 41, "gateway_registry_builder");
                        self.gateway_fallback = Some(fallback);
                    }
                }
            }
        }

        if caps.contains(SunriseCaps::GATEWAY_LOGIN)
            && !is_hook_quarantined(quarantined, "gateway_login")
        {
            use sunrise_hooks::gateway_login as login;
            let mut install = |key: &str, id: u32, target: usize, set_orig: fn(usize)| {
                let detour = locators.rva(key).and_then(|rva| {
                    install_tracked_detour(
                        module_base,
                        rva,
                        target,
                        id,
                        "gateway_login",
                        boot_state,
                        set_orig,
                    )
                });
                self.gateway_login_detours.extend(detour);
            };
            install(
                sunrise_abi::RVA_GATEWAY_READY,
                87,
                login::ready_hook_target(),
                login::install_ready_orig_ptr,
            );
            install(
                sunrise_abi::RVA_GATEWAY_READY_SUPPLEMENTAL,
                88,
                login::ready_supplemental_hook_target(),
                login::install_ready_supplemental_orig_ptr,
            );
        }

        if !is_hook_quarantined(quarantined, "cached_servers") {
            use sunrise_hooks::cached_servers as cached;
            let mut install = |key: &str, id: u32, target: usize, set_orig: fn(usize)| {
                let detour = locators.rva(key).and_then(|rva| {
                    install_tracked_detour(
                        module_base,
                        rva,
                        target,
                        id,
                        "cached_servers",
                        boot_state,
                        set_orig,
                    )
                });
                self.cached_server_detours.extend(detour);
            };
            install(
                sunrise_abi::RVA_CACHED_SERVER,
                89,
                cached::cached_server_hook_target(),
                cached::install_cached_server_orig,
            );
            install(
                sunrise_abi::RVA_CACHED_CHANNEL,
                101,
                cached::cached_channel_hook_target(),
                cached::install_cached_channel_orig,
            );
            install(
                sunrise_abi::RVA_CACHED_STICKERS,
                114,
                cached::cached_stickers_hook_target(),
                cached::install_cached_stickers_orig,
            );
        }

        if caps.contains(SunriseCaps::HTTP_TRANSPORT)
            && !is_hook_quarantined(quarantined, "http_typing_poll")
        {
            if let Some(typing_rva) = locators.rva(RVA_HTTP_TYPING_POLL) {
                set_active(boot_state, 51, "http_typing_poll");
                let dealloc_rva = locators.rva(RVA_TRACKING_DEALLOC);
                if let Ok(hook) =
                    unsafe { HttpTypingPollHook::install(module_base, typing_rva, dealloc_rva) }
                {
                    for detour in hook.detours() {
                        register_detour(detour, 51, "http_typing_poll");
                    }
                    self.http_typing_poll = Some(hook);
                }
            }
        }

        clear_active(boot_state);
    }

    fn keep_messages(
        &mut self,
        session: &Arc<SunriseCoreSession>,
        module_base: usize,
        locators: &LocatorTable,
        boot_state: Option<&Arc<BootStateHandle>>,
        quarantined: &[String],
    ) {
        let hooks: [(&str, u32, &str, usize, fn(usize)); 4] = [
            (
                sunrise_abi::RVA_MESSAGE_SLICES,
                75,
                "message_slices",
                sunrise_hooks::message_slices_hook_target(),
                sunrise_hooks::install_message_slices_orig,
            ),
            (
                sunrise_abi::RVA_TIMELINE_ROWS,
                74,
                "timeline_rows",
                sunrise_hooks::timeline_rows_hook_target(),
                sunrise_hooks::install_timeline_rows_orig,
            ),
            (
                sunrise_abi::RVA_TIMELINE_UPDATE,
                76,
                "timeline_update",
                sunrise_hooks::timeline_update_hook_target(),
                sunrise_hooks::install_timeline_update_orig,
            ),
            (
                sunrise_abi::RVA_MESSAGE_ACTION,
                100,
                "message_action",
                sunrise_hooks::message_action_hook_target(),
                sunrise_hooks::install_message_action_orig,
            ),
        ];
        let is_off = hooks.iter().any(|(_, _, name, ..)| is_hook_quarantined(quarantined, name));
        let store = session.bridge().shadow_store().clone();
        let has_nothing_between =
            move |channel_id, older, newer| !store.has_message_between(channel_id, older, newer);
        if is_off
            || !hooks.iter().all(|(key, ..)| locators.rva(key).is_some())
            || !sunrise_hooks::install_kept_messages(module_base, locators, has_nothing_between)
        {
            return;
        }
        let installed = install_detour_group(
            hooks,
            |(key, id, name, target, install_orig)| {
                install_tracked_detour(
                    module_base,
                    locators.rva(key)?,
                    target,
                    id,
                    name,
                    boot_state,
                    install_orig,
                )
            },
            remove_tracked_detour,
            || {
                for (_, _, _, _, install_orig) in &hooks {
                    install_orig(0);
                }
            },
        );
        if installed.len() != hooks.len() {
            return;
        }
        self.kept_message_detours.extend(installed);
        let remove = locators
            .rva(sunrise_abi::RVA_REMOVE_MESSAGE)
            .filter(|_| !is_hook_quarantined(quarantined, "remove_message"))
            .and_then(|rva| {
                install_tracked_detour(
                    module_base,
                    rva,
                    sunrise_hooks::remove_message_hook_target(),
                    102,
                    "remove_message",
                    boot_state,
                    sunrise_hooks::install_remove_message_orig,
                )
            });
        self.kept_message_detours.extend(remove);
        sunrise_gpui::chat_reply::skip_messages(sunrise_hooks::is_message_kept);
        sunrise_hooks::set_shown_change_callback(sunrise_gpui::redraw::redraw_with_new_sizes);
    }

    pub fn upgrade_telemetry_choke_points(
        &mut self,
        module_base: usize,
        chokes: &TelemetryChokePoints,
        boot_state: Option<&Arc<BootStateHandle>>,
        quarantined: &[String],
    ) {
        if !is_telemetry_guard_enabled()
            || chokes.as_rva_list().is_empty()
            || is_hook_quarantined(quarantined, "telemetry_choke_points")
        {
            return;
        }
        set_active(boot_state, 70, "telemetry_choke_points");
        self.telemetry_guard = None;
        if let Ok(guard) =
            unsafe { TelemetryGuard::install_with_typed_choke_points(module_base, chokes) }
        {
            self.telemetry_guard = Some(guard);
        } else if let Ok(fallback) = unsafe { TelemetryGuard::install(module_base) } {
            self.telemetry_guard = Some(fallback);
        }
        clear_active(boot_state);
    }
}

fn install_detour_with_rollback<D, E>(
    detour: D,
    trampoline_va: usize,
    install_fn: impl FnOnce(&D) -> Result<(), E>,
    mut on_trampoline: impl FnMut(usize),
) -> Option<D> {
    on_trampoline(trampoline_va);
    if install_fn(&detour).is_ok() {
        Some(detour)
    } else {
        on_trampoline(0);
        drop(detour);
        None
    }
}

fn rollback_detour_group<D>(
    detours: Vec<D>,
    mut remove_detour: impl FnMut(&D),
    clear_origs: impl FnOnce(),
) {
    for detour in &detours {
        remove_detour(detour);
    }
    clear_origs();
    drop(detours);
}

fn install_detour_group<T, D>(
    specs: impl IntoIterator<Item = T>,
    mut install_one: impl FnMut(T) -> Option<D>,
    remove_detour: impl FnMut(&D),
    clear_origs: impl FnOnce(),
) -> Vec<D> {
    let mut installed = Vec::new();
    for spec in specs {
        let Some(detour) = install_one(spec) else {
            rollback_detour_group(installed, remove_detour, clear_origs);
            return Vec::new();
        };
        installed.push(detour);
    }
    installed
}

fn install_tracked_detour(
    module_base: usize,
    rva: u64,
    detour_va: usize,
    hook_id: u32,
    hook_name: &str,
    boot_state: Option<&Arc<BootStateHandle>>,
    on_trampoline: impl FnMut(usize),
) -> Option<InlineDetour> {
    if rva == 0 {
        return None;
    }
    set_active(boot_state, hook_id, hook_name);
    let target_va = module_base.wrapping_add(rva as usize);
    if find_hook(hook_name).is_none() {
        tracing::error!(hook = hook_name, "not in HOOKS, so nothing has checked it");
        return None;
    }
    let detour = unsafe { InlineDetour::new(target_va, detour_va) }
        .inspect_err(|error| tracing::warn!(hook = hook_name, %error, "cannot hook"))
        .ok()?;
    let trampoline_va = detour.trampoline_va();
    let detour = install_detour_with_rollback(
        detour,
        trampoline_va,
        InlineDetour::install,
        on_trampoline,
    )?;
    register_detour(&detour, hook_id, hook_name);
    Some(detour)
}

fn remove_tracked_detour(detour: &InlineDetour) {
    let _ = detour.remove();
    unregister_patched_prologue(detour.target_va());
}

fn install_menu_translate_hooks(
    module_base: usize,
    locators: &LocatorTable,
    quarantined: &[String],
    boot_state: Option<&Arc<BootStateHandle>>,
) -> Vec<InlineDetour> {
    let hooks: [(&str, u32, *const c_void, fn(*mut c_void)); 2] = [
        (RVA_CAN_TRANSLATE, 103, can_translate_hook_target(), install_can_translate_orig_ptr),
        (
            RVA_MENU_TRANSLATE_CLICK,
            104,
            menu_translate_click_hook_target(),
            install_menu_translate_click_orig_ptr,
        ),
    ];
    let is_complete = hooks.iter().all(|(key, ..)| {
        locators.rva(key).is_some() && !is_hook_quarantined(quarantined, key)
    });
    if !is_complete {
        return Vec::new();
    }
    install_detour_group(
        hooks,
        |(key, id, target, set_orig)| {
            install_tracked_detour(
                module_base,
                locators.rva(key)?,
                target as usize,
                id,
                key,
                boot_state,
                |tramp| set_orig(tramp as *mut c_void),
            )
        },
        remove_tracked_detour,
        || {
            for (_, _, _, set_orig) in &hooks {
                set_orig(std::ptr::null_mut());
            }
        },
    )
}

fn install_expression_menu_hooks(
    module_base: usize,
    locators: &LocatorTable,
    quarantined: &[String],
    boot_state: Option<&Arc<BootStateHandle>>,
) -> Vec<InlineDetour> {
    let hooks: [(&str, u32, *const c_void, fn(*mut c_void)); 6] = [
        (
            RVA_MESSAGE_MENU_ITEMS,
            110,
            message_menu_items_hook_target(),
            install_message_menu_items_orig_ptr,
        ),
        (
            RVA_PICKER_EMOJI_CHOSEN,
            112,
            picker_emoji_chosen_hook_target(),
            install_picker_emoji_chosen_orig_ptr,
        ),
        (
            RVA_PICKER_STICKER_CHOSEN,
            113,
            picker_sticker_chosen_hook_target(),
            install_picker_sticker_chosen_orig_ptr,
        ),
        (RVA_PICKER_MENU, 111, picker_menu_hook_target(), install_picker_menu_orig_ptr),
        (RVA_MENU_BUILD, 131, menu_build_hook_target(), install_menu_build_orig_ptr),
        (RVA_MENU_OPEN, 130, menu_open_hook_target(), install_menu_open_orig_ptr),
    ];
    let install = |(key, id, target, set_orig): (&str, u32, *const c_void, fn(*mut c_void))| {
        install_tracked_detour(
            module_base,
            locators.rva(key).filter(|_| !is_hook_quarantined(quarantined, key))?,
            target as usize,
            id,
            key,
            boot_state,
            |tramp| set_orig(tramp as *mut c_void),
        )
    };
    hooks.into_iter().filter_map(install).collect()
}

fn install_sidebar_hooks(
    module_base: usize,
    locators: &LocatorTable,
    quarantined: &[String],
    boot_state: Option<&Arc<BootStateHandle>>,
) -> Vec<InlineDetour> {
    let hooks: [(&str, *const c_void, u32, fn(*mut c_void)); 2] = [
        // First, so the profile never gets the width of a sidebar that a plugin made smaller.
        (RVA_PROFILE_WIDTH, profile_width_hook_target(), 126, install_profile_width_orig_ptr),
        (RVA_SIDEBAR_WIDTH, sidebar_width_hook_target(), 127, install_sidebar_width_orig_ptr),
    ];
    let is_complete = hooks.iter().all(|(key, ..)| {
        locators.rva(key).is_some() && !is_hook_quarantined(quarantined, key)
    });
    if !is_complete {
        tracing::info!(hooks = 0usize, "sidebar width");
        return Vec::new();
    }
    let installed = install_detour_group(
        hooks,
        |(key, target, id, set_orig)| {
            install_tracked_detour(
                module_base,
                locators.rva(key)?,
                target as usize,
                id,
                key,
                boot_state,
                |tramp| set_orig(tramp as *mut c_void),
            )
        },
        remove_tracked_detour,
        || {
            for (_, _, _, set_orig) in &hooks {
                set_orig(std::ptr::null_mut());
            }
        },
    );
    tracing::info!(hooks = installed.len(), "sidebar width");
    installed
}

fn install_avatar_hooks(
    module_base: usize,
    locators: &LocatorTable,
    quarantined: &[String],
    boot_state: Option<&Arc<BootStateHandle>>,
) -> Vec<InlineDetour> {
    let install = |key: &str, target: *const c_void, id: u32, set_orig: fn(*mut c_void)| {
        if is_hook_quarantined(quarantined, key) {
            return None;
        }
        install_tracked_detour(
            module_base,
            locators.rva(key)?,
            target as usize,
            id,
            key,
            boot_state,
            |tramp| set_orig(tramp as *mut c_void),
        )
    };
    let hooks = || {
        locators.rva(RVA_AVATAR_NATIVE)?;
        let person_picture = locators.global(GLOBAL_PERSON_PICTURE)?;
        install_person_picture(module_base + person_picture as usize);
        let gpui = install(
            RVA_AVATAR_GPUI,
            gpui_avatar_hook_target(),
            120,
            install_gpui_avatar_orig_ptr,
        )?;
        let native = install(
            RVA_AVATAR_NATIVE,
            native_avatar_hook_target(),
            121,
            install_native_avatar_orig_ptr,
        );
        let Some(native) = native else {
            rollback_detour_group(
                vec![gpui],
                remove_tracked_detour,
                || {
                    install_gpui_avatar_orig_ptr(std::ptr::null_mut());
                    install_native_avatar_orig_ptr(std::ptr::null_mut());
                },
            );
            return None;
        };
        let as_node = install(
            RVA_AVATAR_AS_NODE,
            node_avatar_hook_target(),
            122,
            install_node_avatar_orig_ptr,
        );
        let in_panel = install(
            RVA_AVATAR_IN_PANEL,
            panel_avatar_hook_target(),
            123,
            install_panel_avatar_orig_ptr,
        );
        let in_profile = install(
            RVA_PROFILE_AVATAR,
            profile_avatar_hook_targets()[0],
            124,
            |orig| install_profile_avatar_orig_ptr(0, orig),
        );
        let in_other_profile = install(
            RVA_PROFILE_AVATAR_OTHER,
            profile_avatar_hook_targets()[1],
            125,
            |orig| install_profile_avatar_orig_ptr(1, orig),
        );
        let optional = [as_node, in_panel, in_profile, in_other_profile];
        Some([gpui, native].into_iter().chain(optional.into_iter().flatten()).collect())
    };
    hooks().unwrap_or_default()
}

fn install_volume_hooks(
    module_base: usize,
    locators: &LocatorTable,
    boot_state: Option<&Arc<BootStateHandle>>,
) -> Vec<InlineDetour> {
    let specs = volume_hooks();
    let rollback = |installed: Vec<InlineDetour>| {
        rollback_detour_group(
            installed,
            remove_tracked_detour,
            || {
                for spec in &specs {
                    spec.set_orig(std::ptr::null_mut());
                }
            },
        );
    };

    let places = |keys: &[&str]| -> Option<Vec<usize>> {
        keys.iter()
            .map(|key| Some(module_base.wrapping_add(locators.rva(key)? as usize)))
            .collect()
    };
    let (Some(floats), Some(doubles)) = (
        places(&[
            RVA_VOLUME_MAX_MENU,
            RVA_VOLUME_MAX_DRAG,
            RVA_VOLUME_MAX_KEYS,
            RVA_VOLUME_MAX_FILL,
        ]),
        places(&[RVA_VOLUME_MAX_PERCENT]),
    ) else {
        rollback(Vec::new());
        return Vec::new();
    };

    let mut hooks = Vec::with_capacity(specs.len());
    for hook in &specs {
        let Some(rva) = locators.rva(hook.rva) else {
            rollback(hooks);
            return Vec::new();
        };
        let Some(detour) = install_tracked_detour(
            module_base,
            rva,
            hook.detour as usize,
            hook.id,
            hook.name,
            boot_state,
            |tramp| hook.set_orig(tramp as *mut c_void),
        ) else {
            rollback(hooks);
            return Vec::new();
        };
        hooks.push(detour);
    }

    match unsafe { SharedNumber::install(&floats, &doubles, DISCORD_MAX_VOLUME) } {
        Ok(max) => {
            set_slider_max(move |percent| max.set(percent));
            hooks
        }
        Err(error) => {
            tracing::warn!(%error, "volume sliders keep their 200%");
            rollback(hooks);
            Vec::new()
        }
    }
}

pub fn is_hook_quarantined(quarantined: &[String], name: &str) -> bool {
    quarantined.iter().any(|off| {
        off.eq_ignore_ascii_case(name) || find_hook(off).is_some_and(|hook| hook.group == name)
    })
}

fn set_active(boot_state: Option<&Arc<BootStateHandle>>, hook_id: u32, name: &str) {
    if let Some(bs) = boot_state {
        bs.set_active_hook(hook_id, name);
    }
}

fn clear_active(boot_state: Option<&Arc<BootStateHandle>>) {
    if let Some(bs) = boot_state {
        bs.clear_active_hook();
    }
}

pub(crate) fn resolve_host_fn<F: Copy>(
    module_base: usize,
    locators: &LocatorTable,
    key: &str,
) -> Option<F> {
    const {
        assert!(
            std::mem::size_of::<F>() == std::mem::size_of::<*const ()>(),
            "resolve_host_fn requires a function-pointer-sized type",
        );
    }
    let rva = locators.rva(key)?;
    if rva == 0 || module_base == 0 {
        return None;
    }
    let raw_va = module_base.wrapping_add(rva as usize);
    let safe_va = make_cfg_call_thunk(raw_va).ok()?;
    let ptr = safe_va as *const ();
    Some(unsafe { std::mem::transmute_copy::<*const (), F>(&ptr) })
}

fn resolve_native_settings_bindings(
    module_base: usize,
    locators: &LocatorTable,
) -> NativeSettingsBindings {
    NativeSettingsBindings {
        us_content: resolve_host_fn(module_base, locators, RVA_US_CONTENT),
        us_frame: resolve_host_fn(module_base, locators, RVA_US_FRAME),
        settings_row_wrap: resolve_host_fn(module_base, locators, RVA_SETTINGS_ROW_WRAP),
        node_v_flex: resolve_host_fn(module_base, locators, RVA_NODE_V_FLEX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct FakeDetour {
        id: usize,
        events: Rc<RefCell<Vec<String>>>,
    }

    impl Drop for FakeDetour {
        fn drop(&mut self) {
            self.events.borrow_mut().push(format!("drop:{}", self.id));
        }
    }

    #[test]
    fn install_detour_with_rollback_clears_trampoline_before_drop_on_error() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let orig = std::sync::atomic::AtomicUsize::new(0);
        let detour = FakeDetour {
            id: 1,
            events: events.clone(),
        };

        let result = install_detour_with_rollback(
            detour,
            0xDEAD_BEEF,
            |_| {
                events.borrow_mut().push("install:err".to_owned());
                Err::<(), _>("simulated patch failure")
            },
            |va| {
                orig.store(va, Ordering::Release);
                events.borrow_mut().push(format!("publish:{va:#x}"));
            },
        );

        assert!(result.is_none());
        assert_eq!(orig.load(Ordering::Acquire), 0);
        assert_eq!(
            *events.borrow(),
            vec![
                "publish:0xdeadbeef".to_owned(),
                "install:err".to_owned(),
                "publish:0x0".to_owned(),
                "drop:1".to_owned(),
            ]
        );
    }

    #[test]
    fn rollback_detour_group_removes_and_clears_origs_before_dropping_slabs() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let origs = [
            std::sync::atomic::AtomicUsize::new(0x1000),
            std::sync::atomic::AtomicUsize::new(0x2000),
        ];
        let detours = vec![
            FakeDetour {
                id: 0,
                events: events.clone(),
            },
            FakeDetour {
                id: 1,
                events: events.clone(),
            },
        ];

        rollback_detour_group(
            detours,
            |d| {
                events.borrow_mut().push(format!("remove:{}", d.id));
            },
            || {
                for orig in &origs {
                    orig.store(0, Ordering::Release);
                }
                events.borrow_mut().push("clear_origs".to_owned());
            },
        );

        assert_eq!(origs[0].load(Ordering::Acquire), 0);
        assert_eq!(origs[1].load(Ordering::Acquire), 0);
        assert_eq!(
            *events.borrow(),
            vec![
                "remove:0".to_owned(),
                "remove:1".to_owned(),
                "clear_origs".to_owned(),
                "drop:0".to_owned(),
                "drop:1".to_owned(),
            ]
        );
    }

    #[test]
    fn install_detour_group_rolls_back_first_hook_before_dropping_on_second_failure() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let origs = [
            std::sync::atomic::AtomicUsize::new(0),
            std::sync::atomic::AtomicUsize::new(0),
        ];

        let installed = install_detour_group(
            [0usize, 1],
            |id| {
                if id == 0 {
                    origs[id].store(0x1000, Ordering::Release);
                    events.borrow_mut().push("install:0".to_owned());
                    Some(FakeDetour {
                        id,
                        events: events.clone(),
                    })
                } else {
                    events.borrow_mut().push("install:1:err".to_owned());
                    None
                }
            },
            |d| {
                events.borrow_mut().push(format!("remove:{}", d.id));
            },
            || {
                for orig in &origs {
                    orig.store(0, Ordering::Release);
                }
                events.borrow_mut().push("clear_origs".to_owned());
            },
        );

        assert!(installed.is_empty());
        assert_eq!(origs[0].load(Ordering::Acquire), 0);
        assert_eq!(origs[1].load(Ordering::Acquire), 0);
        assert_eq!(
            *events.borrow(),
            vec![
                "install:0".to_owned(),
                "install:1:err".to_owned(),
                "remove:0".to_owned(),
                "clear_origs".to_owned(),
                "drop:0".to_owned(),
            ]
        );
    }

    #[test]
    fn install_detour_group_returns_all_handles_without_rollback_on_full_success() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let origs = [
            std::sync::atomic::AtomicUsize::new(0),
            std::sync::atomic::AtomicUsize::new(0),
        ];

        let installed = install_detour_group(
            [(0usize, 0x1000usize), (1, 0x2000)],
            |(id, tramp)| {
                origs[id].store(tramp, Ordering::Release);
                events.borrow_mut().push(format!("install:{id}"));
                Some(FakeDetour {
                    id,
                    events: events.clone(),
                })
            },
            |d| {
                events.borrow_mut().push(format!("remove:{}", d.id));
            },
            || {
                for orig in &origs {
                    orig.store(0, Ordering::Release);
                }
                events.borrow_mut().push("clear_origs".to_owned());
            },
        );

        assert_eq!(installed.len(), 2);
        assert_eq!(installed[0].id, 0);
        assert_eq!(installed[1].id, 1);
        assert_eq!(origs[0].load(Ordering::Acquire), 0x1000);
        assert_eq!(origs[1].load(Ordering::Acquire), 0x2000);
        assert_eq!(
            *events.borrow(),
            vec!["install:0".to_owned(), "install:1".to_owned()]
        );
        drop(installed);
    }

    #[test]
    fn install_detour_group_handles_first_hook_failure_with_empty_rollback() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let origs = [
            std::sync::atomic::AtomicUsize::new(0x1000),
            std::sync::atomic::AtomicUsize::new(0x2000),
        ];

        let installed: Vec<FakeDetour> = install_detour_group(
            [0usize, 1],
            |id| {
                events.borrow_mut().push(format!("install:{id}:err"));
                None::<FakeDetour>
            },
            |d: &FakeDetour| {
                events.borrow_mut().push(format!("remove:{}", d.id));
            },
            || {
                for orig in &origs {
                    orig.store(0, Ordering::Release);
                }
                events.borrow_mut().push("clear_origs".to_owned());
            },
        );

        assert!(installed.is_empty());
        assert_eq!(origs[0].load(Ordering::Acquire), 0);
        assert_eq!(origs[1].load(Ordering::Acquire), 0);
        assert_eq!(
            *events.borrow(),
            vec!["install:0:err".to_owned(), "clear_origs".to_owned()]
        );
    }

    #[test]
    fn post_install_veh_registration_leaves_zero_entries_on_failure_and_unregisters_on_rollback() {
        use sunrise_hooks::register_patched_prologue;

        let events = Rc::new(RefCell::new(Vec::new()));
        let target_ok = 0x1400_A000usize;
        let target_fail = 0x1400_B000usize;
        let orig_ok = std::sync::atomic::AtomicUsize::new(0);
        let orig_fail = std::sync::atomic::AtomicUsize::new(0);

        let installed_ok = install_detour_with_rollback(
            FakeDetour {
                id: 10,
                events: events.clone(),
            },
            0xCAFE_1000,
            |_| Ok::<(), &'static str>(()),
            |va| orig_ok.store(va, Ordering::Release),
        )
        .inspect(|_| {
            register_patched_prologue(target_ok, 16, 10, "test_ok").unwrap();
        });
        assert!(installed_ok.is_some());

        let installed_fail = install_detour_with_rollback(
            FakeDetour {
                id: 11,
                events: events.clone(),
            },
            0xCAFE_2000,
            |_| Err::<(), &'static str>("patch failed"),
            |va| orig_fail.store(va, Ordering::Release),
        )
        .inspect(|_| {
            register_patched_prologue(target_fail, 16, 11, "test_fail").unwrap();
        });
        assert!(installed_fail.is_none());
        assert_eq!(orig_fail.load(Ordering::Acquire), 0);
        // Failed install must never register a VEH prologue entry.
        assert!(!unregister_patched_prologue(target_fail));

        // Rollback removes the installed detour, unregisters its VEH entry, and clears orig before drop.
        rollback_detour_group(
            vec![installed_ok.unwrap()],
            |d| {
                events.borrow_mut().push(format!("remove:{}", d.id));
                assert!(unregister_patched_prologue(target_ok));
            },
            || {
                orig_ok.store(0, Ordering::Release);
                events.borrow_mut().push("clear_origs".to_owned());
            },
        );
        assert_eq!(orig_ok.load(Ordering::Acquire), 0);
        assert!(!unregister_patched_prologue(target_ok));
        assert_eq!(
            *events.borrow(),
            vec![
                "drop:11".to_owned(),
                "remove:10".to_owned(),
                "clear_origs".to_owned(),
                "drop:10".to_owned(),
            ]
        );
    }

    #[test]
    fn coupled_hook_groups_roll_back_completely_on_partial_failure() {
        use sunrise_hooks::register_patched_prologue;

        // Verify all five coupled groups: chat_commands (3), chat_edits (2),
        // title_bar (2), keep_messages (4 core), and install_sidebar_hooks (2).
        let groups: [(&str, usize, usize, usize); 5] = [
            ("chat_commands", 3, 2, 0x1401_0000),
            ("chat_edits", 2, 1, 0x1402_0000),
            ("title_bar", 2, 1, 0x1403_0000),
            ("keep_messages", 4, 3, 0x1404_0000),
            ("install_sidebar_hooks", 2, 1, 0x1405_0000),
        ];

        for (group_name, count, fail_at, base_va) in groups {
            let events = Rc::new(RefCell::new(Vec::new()));
            let origs: Vec<_> = (0..count)
                .map(|_| std::sync::atomic::AtomicUsize::new(0))
                .collect();
            let mut callbacks_registered = false;

            let installed = install_detour_group(
                0..count,
                |idx| {
                    let target_va = base_va + idx * 0x100;
                    let tramp_va = 0x7FF0_0000 + idx * 0x100;
                    let detour = install_detour_with_rollback(
                        FakeDetour {
                            id: idx,
                            events: events.clone(),
                        },
                        tramp_va,
                        |_| {
                            if idx == fail_at {
                                Err("simulated partial failure")
                            } else {
                                Ok(())
                            }
                        },
                        |va| origs[idx].store(va, Ordering::Release),
                    )?;
                    register_patched_prologue(target_va, 16, idx as u32, group_name).unwrap();
                    Some((idx, target_va, detour))
                },
                |(idx, target_va, _)| {
                    events.borrow_mut().push(format!("remove:{idx}"));
                    assert!(
                        unregister_patched_prologue(*target_va),
                        "{group_name}: expected VEH entry for slot {idx}"
                    );
                },
                || {
                    for orig in &origs {
                        orig.store(0, Ordering::Release);
                    }
                    events.borrow_mut().push("clear_origs".to_owned());
                },
            );

            if installed.len() == count {
                callbacks_registered = true;
            }

            assert!(
                installed.is_empty(),
                "{group_name}: partial failure must return zero active detours"
            );
            assert!(
                !callbacks_registered,
                "{group_name}: dependent callbacks must not register on partial failure"
            );
            for (idx, orig) in origs.iter().enumerate() {
                assert_eq!(
                    orig.load(Ordering::Acquire),
                    0,
                    "{group_name}: slot {idx} orig pointer must be cleared"
                );
                let target_va = base_va + idx * 0x100;
                assert!(
                    !unregister_patched_prologue(target_va),
                    "{group_name}: slot {idx} must have no stale VEH entry"
                );
            }
            // Verify clear_origs happened before dropping the rolled-back detours.
            let recorded = events.borrow();
            let clear_pos = recorded
                .iter()
                .position(|e| e == "clear_origs")
                .expect("clear_origs must run on rollback");
            for idx in 0..fail_at {
                let drop_pos = recorded
                    .iter()
                    .position(|e| e == &format!("drop:{idx}"))
                    .expect("rolled-back detour must be dropped");
                assert!(
                    clear_pos < drop_pos,
                    "{group_name}: origs must be cleared before dropping detour {idx}"
                );
            }
        }
    }

    #[test]
    fn resolve_host_fn_returns_none_for_missing_or_zero_rva_or_base() {
        type DummyFn = unsafe extern "C" fn();

        let empty = LocatorTable::default();
        assert!(resolve_host_fn::<DummyFn>(0x1_4000_0000, &empty, "missing").is_none());

        let mut locators = LocatorTable::default();
        locators.rvas.insert("zero_rva".to_owned(), 0);
        locators.rvas.insert("valid_rva".to_owned(), 0x1000);

        assert!(resolve_host_fn::<DummyFn>(0x1_4000_0000, &locators, "zero_rva").is_none());
        assert!(resolve_host_fn::<DummyFn>(0, &locators, "valid_rva").is_none());
    }

    #[test]
    fn build_live_bounds_snapshot_includes_open_drawer_rect_and_prepaint_modals() {
        use sunrise_gpui::dcomp::ClipRectF;
        use sunrise_gpui::prepaint::{
            clear_committed_hitboxes, install_div_prepaint_orig_ptr,
            list_committed_close_hitboxes, list_committed_hitboxes,
            list_committed_picker_elements, set_picker_active_fast,
        };
        use sunrise_gpui::test_support::{MockPrepaintDiv, mock_div_prepaint_noop};

        install_div_prepaint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
        clear_committed_hitboxes();
        set_picker_active_fast(true);

        let mut fake_app = [0u8; 64];
        let app_ptr = fake_app.as_mut_ptr() as *mut c_void;
        MockPrepaintDiv::new("user-settings-close", [900.0, 40.0, 32.0, 32.0]).prepaint(app_ptr);
        MockPrepaintDiv::new("popover-actions", [200.0, 200.0, 120.0, 80.0]).prepaint(app_ptr);
        MockPrepaintDiv::new("message-row-1", [40.0, 40.0, 300.0, 32.0]).prepaint(app_ptr);

        let gpui = GpuiSubsystem::new(LocatorTable::default(), None);
        {
            let mut drawer = gpui.drawer.lock();
            drawer.open = true;
            drawer.last_panel_rect = Some(ClipRectF::new(500.0, 100.0, 820.0, 600.0));
        }

        let actual = build_live_bounds_snapshot(&gpui);

        let mut expected = BoundsTreeSnapshot::new();
        let mut expected_modals = Vec::new();
        for entry in list_committed_picker_elements()
            .into_iter()
            .chain(list_committed_hitboxes())
            .chain(list_committed_close_hitboxes())
        {
            if entry.rect.width() <= 0.0 || entry.rect.height() <= 0.0 {
                continue;
            }
            let is_modal = entry.element_id.contains("modal")
                || entry.element_id.contains("popover")
                || entry.element_id.contains("dropdown")
                || entry.element_id.starts_with("us-");
            expected.insert_draw_rect(entry.rect, if is_modal { 10 } else { 1 });
            if is_modal {
                expected_modals.push(entry.rect);
            }
        }
        expected_modals.push(ClipRectF::new(500.0, 100.0, 820.0, 600.0));
        expected.set_modal_rects(expected_modals);

        for query in [
            ClipRectF::new(210.0, 210.0, 240.0, 240.0),
            ClipRectF::new(550.0, 150.0, 600.0, 200.0),
            ClipRectF::new(50.0, 45.0, 80.0, 60.0),
            ClipRectF::new(10.0, 500.0, 30.0, 520.0),
        ] {
            for order in [0u64, 1, 10, 100] {
                assert_eq!(
                    actual.is_occluded(query, order),
                    expected.is_occluded(query, order)
                );
            }
        }

        set_picker_active_fast(false);
        clear_committed_hitboxes();
    }
}
