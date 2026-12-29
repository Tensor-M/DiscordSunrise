use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use sunrise_abi::BootPhase;
use sunrise_gpui::avatar_dots::{avatar_counts, avatars_of_strangers, can_replace_dots};
use sunrise_gpui::animations::request_animation_frame_pace;
use sunrise_gpui::assets::asset_intercept_hits;
use sunrise_gpui::chat_edits::is_chat_edits_hook_installed;
use sunrise_gpui::chatbar::{
    chatbar_click_count, chatbar_splice_count, hovered_chatbar_button_id,
    is_any_chatbar_button_hovered, is_chatbar_animation_active, last_spliced_chatbar_angle_deg,
    last_spliced_chatbar_icon_id, last_spliced_chatbar_icon_size_px,
    last_spliced_chatbar_pill_alpha, set_chatbar_hovered_button, trigger_chatbar_button_click,
};
use sunrise_gpui::dcomp::set_root_fallback_count;
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::drawer::DrawerCommand;
use sunrise_gpui::node_tree::{can_draw_on_nodes, node_cost};
use sunrise_gpui::interaction::set_hovered_element;
use sunrise_gpui::live_overlay::query_hwnd_metrics;
use sunrise_gpui::native_settings::{
    NativeSettingsAction, SunriseSettingsTab, activate_sunrise_settings_page,
    active_custom_modal_id, active_modal_id, active_plugin_settings_modal_id, active_settings_tab,
    close_active_modal, close_marketplace_detail, current_settings_grid_columns,
    deactivate_sunrise_settings_page, gpui_app_refresh_count,
    invalidate_phoenix_window, is_native_settings_page_ready, is_settings_animation_active,
    is_sunrise_settings_page_active, last_copied_manifest_summary, marketplace_install_progress,
    native_nav_unstick_count, native_settings_action_clicks, native_settings_page_renders,
    open_marketplace_detail, open_plugin_settings_modal, open_select_id,
    selected_marketplace_detail_id, set_active_settings_tab, set_settings_search_query,
    settings_search_query,
};
use sunrise_gpui::prepaint::{
    committed_hitbox_count, dispatch_native_hitbox_by_id, hit_test_native_clickable,
    is_stateful_div_paint_hook_installed, list_committed_close_hitboxes, list_committed_hitboxes, list_committed_picker_elements,
    prepaint_recorded_hits,
};
use sunrise_gpui::read_all::{ReadMode, mark_read};
use sunrise_gpui::theme_colors::{can_change_colors, is_theme_waiting, palette_builds};
use sunrise_gpui::settings_nav::{settings_sidebar_click_count, settings_sidebar_splice_count};
use sunrise_gpui::slash_commands::{
    are_option_fields_installed, held_messages, hold_messages, is_command_list_hook_installed,
    TypedCommand, is_holding_messages, is_slash_commands_hook_installed, last_plan, submit_count,
};
use sunrise_gpui::title_bar_buttons::{title_bar_buttons, title_bar_clicks};
use sunrise_gpui::wndproc::{
    is_chatbar_anim_timer_running, post_ui_thread_task, request_chatbar_anim_timer_start,
    request_overlay_redraw, subclassed_hwnd,
};
use sunrise_hooks::{
    blocked_analytics_count, is_typing_drop_fast_path_active, list_endpoint_rules,
    should_drop_endpoint, suppressed_endpoint_count, unblocked_analytics,
};
use sunrise_hooks::update::get_update_source;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING,
    ERROR_PIPE_CONNECTED, FALSE, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, INVALID_HANDLE_VALUE,
    LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, GetLengthSid, GetTokenInformation,
    InitializeAcl, InitializeSecurityDescriptor, IsValidSid, MakeSelfRelativeSD,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
    ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BOTTOM, IsIconic, PostMessageW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SetWindowPos, ShowWindow, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
};
use windows::core::PCWSTR;

use crate::hooks_bridge::BootStateHandle;
use crate::session::SunriseCoreSession;
use crate::ui_worker::UiJob;

pub const QA_CONTROL_PIPE_NAME: &str = r"\\.\pipe\sunrise-qa-control";
pub const QA_PIPE_ENABLE_ENV: &str = "SUNRISE_ENABLE_QA_PIPE";

const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
const MK_LBUTTON_WPARAM: usize = 0x0001;
const PIPE_BUF_SIZE: u32 = 65536;
const MAX_REQUEST_BYTES: usize = 65536;
/// How long a request waits for the click it made to take effect.
const UI_JOB_TIMEOUT: Duration = Duration::from_secs(5);
const COUNT_TIMEOUT: Duration = Duration::from_secs(5);

pub fn should_enable_qa_pipe() -> bool {
    get_update_source().is_none() || std::env::var(QA_PIPE_ENABLE_ENV).is_ok_and(|value| value == "1")
}

#[derive(Debug, Clone, Deserialize)]
struct QaRequest {
    cmd: String,
    #[serde(default)]
    x: Option<f32>,
    #[serde(default)]
    y: Option<f32>,
    #[serde(default)]
    width: Option<i32>,
    #[serde(default)]
    height: Option<i32>,
    #[serde(default)]
    logical: Option<bool>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    value_json: Option<String>,
    #[serde(default)]
    vk: Option<u32>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    open: Option<bool>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    leave: Option<bool>,
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    query: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct QaResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl QaResponse {
    fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(msg.into()),
        }
    }
}

pub struct QaPipeServer {
    pipe_name: String,
    stop: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

impl QaPipeServer {
    pub fn start_named(
        pipe_name: String,
        session: Arc<SunriseCoreSession>,
        boot_state: Option<Arc<BootStateHandle>>,
    ) -> Result<Self, String> {
        let sd = OwnerOnlySecurityDescriptor::for_current_user()?;
        let stop_event = Arc::new(
            create_manual_reset_event()
                .map_err(|err| format!("failed to create QA pipe stop event: {err}"))?,
        );
        let wide = to_wide_null(&pipe_name);
        let first_pipe = match create_pipe_instance(&wide, true, &sd) {
            Ok(h) => OwnedHandle(h),
            Err(err) => {
                tracing::error!(
                    pipe = %pipe_name,
                    error = %err,
                    "aborting QA pipe startup: failed to create first pipe instance"
                );
                return Err(err);
            }
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let stop_event_bg = stop_event.clone();
        let name_bg = pipe_name.clone();
        let thread = match std::thread::Builder::new()
            .name("sunrise-qa-pipe".to_owned())
            .spawn(move || {
                run_pipe_loop(
                    &name_bg,
                    first_pipe,
                    sd,
                    &session,
                    boot_state.as_ref(),
                    &stop_bg,
                    stop_event_bg.0,
                );
            }) {
            Ok(handle) => handle,
            Err(err) => {
                return Err(format!("failed to spawn QA pipe thread: {err}"));
            }
        };
        Ok(Self {
            pipe_name,
            stop,
            stop_event,
            thread: Some(thread),
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn stop(&mut self) {
        if !self.stop.swap(true, Ordering::AcqRel) {
            unsafe {
                let _ = SetEvent(self.stop_event.0);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for QaPipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn resolve_target_hwnd(session: &SunriseCoreSession) -> Option<HWND> {
    subclassed_hwnd()
        .or_else(|| session.bridge().gpui().dcomp.lock().hwnd())
        .filter(|h| !h.0.is_null())
}

fn pack_client_xy_lparam(x: i32, y: i32) -> LPARAM {
    let lx = (x as i16) as u16 as isize;
    let ly = (y as i16) as u16 as isize;
    LPARAM((ly << 16) | lx)
}

fn post_background_click(hwnd: HWND, phys_x: i32, phys_y: i32) -> bool {
    let lp = pack_client_xy_lparam(phys_x, phys_y);
    unsafe {
        let m1 = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(0), lp).is_ok();
        let m2 = PostMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(MK_LBUTTON_WPARAM), lp).is_ok();
        let m3 = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), lp).is_ok();
        m1 && m2 && m3
    }
}

fn post_background_dblclick(hwnd: HWND, phys_x: i32, phys_y: i32) -> bool {
    let lp = pack_client_xy_lparam(phys_x, phys_y);
    unsafe {
        let m1 = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(0), lp).is_ok();
        let m2 = PostMessageW(hwnd, WM_LBUTTONDBLCLK, WPARAM(MK_LBUTTON_WPARAM), lp).is_ok();
        let m3 = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), lp).is_ok();
        m1 && m2 && m3
    }
}

fn post_background_key(hwnd: HWND, vk: u32) -> bool {
    unsafe {
        let k1 = PostMessageW(hwnd, WM_KEYDOWN, WPARAM(vk as usize), LPARAM(1)).is_ok();
        let k2 = PostMessageW(hwnd, WM_KEYUP, WPARAM(vk as usize), LPARAM(0xC000_0001u32 as isize)).is_ok();
        k1 && k2
    }
}

fn trigger_background_repaint(hwnd: Option<HWND>) {
    invalidate_phoenix_window();
    if let Some(h) = hwnd {
        if !h.0.is_null() {
            request_overlay_redraw(h);
            unsafe {
                let _ = InvalidateRect(h, None, false);
            }
        }
    }
}

pub fn dispatch_qa_command(
    session: &SunriseCoreSession,
    boot_state: Option<&Arc<BootStateHandle>>,
    raw_line: &str,
) -> String {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return serde_json::to_string(&QaResponse::err("empty request")).unwrap_or_default();
    }
    let req: QaRequest = match serde_json::from_str(trimmed) {
        Ok(r) => r,
        Err(err) => {
            return serde_json::to_string(&QaResponse::err(format!("invalid json: {err}")))
                .unwrap_or_default();
        }
    };

    let resp = match req.cmd.as_str() {
        "ping" => QaResponse::ok(json!({
            "pong": true,
            "pid": std::process::id()
        })),
        "status" => build_status_response(session, boot_state),
        "hitboxes" => build_hitboxes_response(session),
        "post-click" => handle_post_click(session, &req),
        "post-dblclick" => handle_post_dblclick(session, &req),
        "post-hover" => handle_post_hover(session, &req),
        "post-leave" | "post-mouseleave" => handle_post_mouseleave(session),
        "click-id" => handle_click_id(session, &req),
        "post-key" => handle_post_key(session, &req),
        "toggle-sunrise-page" => handle_toggle_sunrise_page(session, req.active),
        "select-native-tab" => {
            deactivate_sunrise_settings_page();
            trigger_background_repaint(resolve_target_hwnd(session));
            QaResponse::ok(json!({
                "sunrise_page_active": is_sunrise_settings_page_active()
            }))
        }
        "toggle-silent-typing" => handle_toggle_silent_typing(session, req.enabled),
        "hold-messages" => {
            hold_messages(req.enabled.unwrap_or(true));
            QaResponse::ok(build_slash_commands_status(session))
        }
        "slash-commands" => QaResponse::ok(build_slash_commands_status(session)),
        "run-command" => handle_run_command(session, &req),
        "count-unread" => handle_count_unread(session),
        "toggle-drawer" => handle_toggle_drawer(session, req.open),
        "toggle-picker" => handle_toggle_picker(session, req.active),
        "close-overlay" => {
            let gpui = session.bridge().gpui();
            gpui.drawer.lock().set_open(false);
            gpui.picker.lock().set_active(false);
            gpui.studio.lock().close();
            let overlay_active = gpui.sync_post_command_state(false);
            trigger_background_repaint(resolve_target_hwnd(session));
            QaResponse::ok(json!({
                "drawer_open": false,
                "picker_active": false,
                "overlay_active": overlay_active
            }))
        }
        "invalidate" => {
            let hwnd = resolve_target_hwnd(session);
            trigger_background_repaint(hwnd);
            QaResponse::ok(json!({
                "hwnd": hwnd.map(|h| h.0 as usize).unwrap_or(0),
                "invalidated": true
            }))
        }
        "native-action" => handle_native_action(session, &req),
        "settings-tab" => handle_settings_tab(session, &req),
        "settings-search" => handle_settings_search(session, &req),
        "marketplace-list" => handle_marketplace_list(session),
        "marketplace-open" => handle_marketplace_open(session, &req),
        "marketplace-close" => {
            close_marketplace_detail();
            trigger_background_repaint(resolve_target_hwnd(session));
            QaResponse::ok(json!({ "selected_marketplace_detail_id": selected_marketplace_detail_id() }))
        }
        "marketplace-install" => handle_marketplace_install(session, &req),
        "marketplace-uninstall" => handle_marketplace_uninstall(session, &req),
        "resize-background" => handle_resize_background(session, &req),
        "open-plugin-modal" => handle_open_plugin_modal(session, &req),
        "close-modal" => {
            let closed = close_active_modal();
            trigger_background_repaint(resolve_target_hwnd(session));
            QaResponse::ok(json!({
                "closed": closed,
                "active_modal_id": active_modal_id()
            }))
        }
        other => QaResponse::err(format!("unknown cmd: {other}")),
    };
    serde_json::to_string(&resp).unwrap_or_else(|_| r#"{"ok":false,"error":"encode failed"}"#.to_owned())
}

fn build_outgoing_status(session: &SunriseCoreSession) -> Value {
    let (listeners, asked) = session.message_listeners();
    json!({
        "reaches_messages": is_slash_commands_hook_installed(),
        "reaches_edits": is_chat_edits_hook_installed(),
        "listeners": listeners,
        "asked": asked,
        "last_plan": last_plan(),
    })
}

fn build_slash_commands_status(session: &SunriseCoreSession) -> Value {
    let commands = session.runtime().list_commands();
    json!({
        "can_run": is_slash_commands_hook_installed(),
        "can_list": is_command_list_hook_installed(),
        "can_fill": are_option_fields_installed(),
        "commands": commands.into_iter().map(|c| c.name).collect::<Vec<_>>(),
        "submit_count": submit_count(),
        "is_holding": is_holding_messages(),
        "held": held_messages(),
        "outgoing": build_outgoing_status(session),
        "notices": session.bridge().notices().into_iter().map(|n| n.message).collect::<Vec<_>>(),
    })
}

fn build_status_response(
    session: &SunriseCoreSession,
    boot_state: Option<&Arc<BootStateHandle>>,
) -> QaResponse {
    let gpui = session.bridge().gpui();
    let hwnd = resolve_target_hwnd(session);
    let (client_w, client_h, dpi_scale) = hwnd
        .map(query_hwnd_metrics)
        .unwrap_or((0, 0, 1.0));
    let drawer_open = gpui.drawer.lock().open;
    let picker_active = gpui.picker.lock().active;
    let dcomp_attached = gpui.dcomp.lock().state.attached;
    let boot_phase = boot_state
        .and_then(|bs| bs.read())
        .map(|s| format!("{:?}", s.boot_phase()))
        .unwrap_or_else(|| format!("{:?}", BootPhase::Healthy));
    let chatbar_buttons: Vec<Value> = gpui
        .chatbar
        .list_buttons()
        .into_iter()
        .map(|b| {
            json!({
                "id": b.id,
                "plugin_id": b.plugin_id,
                "label": b.label,
                "tooltip": b.tooltip,
                "anchor": format!("{:?}", b.anchor),
                "icon_id": b.icon_id,
                "active": b.active,
            })
        })
        .collect();
    let typing_dropped = should_drop_endpoint("POST", "/channels/0/typing");
    let endpoint_rules_count = list_endpoint_rules().len();
    let installed_marketplace_ids: Vec<String> = session
        .marketplace()
        .list_installed()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.id)
        .collect();
    let marketplace_count = session
        .marketplace()
        .cached_index()
        .map(|i| i.plugins.len())
        .unwrap_or(0);
    let mut data = serde_json::Map::new();
    data.insert("pid".to_owned(), json!(std::process::id()));
    data.insert("hwnd".to_owned(), json!(hwnd.map(|h| h.0 as usize).unwrap_or(0)));
    data.insert("client_width".to_owned(), json!(client_w));
    data.insert("client_height".to_owned(), json!(client_h));
    data.insert("dpi_scale".to_owned(), json!(dpi_scale));
    data.insert("boot_phase".to_owned(), json!(boot_phase));
    data.insert("silent_typing".to_owned(), json!(typing_dropped));
    data.insert("typing_endpoint_dropped".to_owned(), json!(typing_dropped));
    data.insert("outgoing".to_owned(), build_outgoing_status(session));
    data.insert("typing_drop_fast_path".to_owned(), json!(is_typing_drop_fast_path_active()));
    data.insert("endpoint_rules_count".to_owned(), json!(endpoint_rules_count));
    data.insert("sunrise_page_active".to_owned(), json!(is_sunrise_settings_page_active()));
    data.insert("native_settings_ready".to_owned(), json!(is_native_settings_page_ready()));
    data.insert("active_settings_tab".to_owned(), json!(active_settings_tab().as_str()));
    data.insert("settings_search_query".to_owned(), json!(settings_search_query()));
    data.insert("selected_marketplace_detail_id".to_owned(), json!(selected_marketplace_detail_id()));
    data.insert("open_select_id".to_owned(), json!(open_select_id()));
    data.insert("active_modal_id".to_owned(), json!(active_modal_id()));
    data.insert("active_plugin_settings_modal_id".to_owned(), json!(active_plugin_settings_modal_id()));
    data.insert("active_custom_modal_id".to_owned(), json!(active_custom_modal_id()));
    data.insert("settings_grid_columns".to_owned(), json!(current_settings_grid_columns()));
    data.insert("settings_anim_active".to_owned(), json!(is_settings_animation_active()));
    data.insert("last_copied_manifest_summary".to_owned(), json!(last_copied_manifest_summary()));
    data.insert("drawer_open".to_owned(), json!(drawer_open));
    data.insert("picker_active".to_owned(), json!(picker_active));
    data.insert("settings_splices".to_owned(), json!(settings_sidebar_splice_count()));
    data.insert("settings_clicks".to_owned(), json!(settings_sidebar_click_count()));
    data.insert("native_page_renders".to_owned(), json!(native_settings_page_renders()));
    data.insert("native_action_clicks".to_owned(), json!(native_settings_action_clicks()));
    data.insert("native_nav_unstick_count".to_owned(), json!(native_nav_unstick_count()));
    data.insert("gpui_app_refresh_count".to_owned(), json!(gpui_app_refresh_count()));
    let ((nodes, ns_per_node), (drawings, ns_per_drawing)) =
        (node_cost(), global_decorations().cost());
    let decorators: Vec<Value> = global_decorations()
        .overview()
        .into_iter()
        .map(|(plugin_id, prefix, seen, drawn)| {
            json!({ "plugin_id": plugin_id, "prefix": prefix, "seen": seen, "drawn": drawn })
        })
        .collect();
    data.insert(
        "drawing_on_nodes".to_owned(),
        json!({
            "can_draw": can_draw_on_nodes(),
            "nodes": nodes,
            "ns_per_node": ns_per_node,
            "drawings": drawings,
            "ns_per_drawing": ns_per_drawing,
            "decorators": decorators,
        }),
    );
    let counts: Vec<Value> = avatar_counts()
        .into_iter()
        .map(|count| {
            json!({
                "function": count.function,
                "avatars": count.avatars,
                "with_a_dot": count.dots,
                "person_known": count.people,
                "drawn": count.drawn,
            })
        })
        .collect();
    data.insert(
        "avatar_dots".to_owned(),
        json!({
            "can_replace": can_replace_dots(),
            "counts": counts,
            "person_unknown": avatars_of_strangers(),
        }),
    );
    data.insert("chatbar_splices".to_owned(), json!(chatbar_splice_count()));
    data.insert("chatbar_clicks".to_owned(), json!(chatbar_click_count()));
    data.insert("chatbar_hovered".to_owned(), json!(is_any_chatbar_button_hovered()));
    data.insert("hovered_chatbar_button_id".to_owned(), json!(hovered_chatbar_button_id()));
    data.insert("chatbar_anim_active".to_owned(), json!(is_chatbar_animation_active()));
    data.insert("chatbar_anim_timer_running".to_owned(), json!(is_chatbar_anim_timer_running()));
    data.insert("last_spliced_chatbar_icon_id".to_owned(), json!(last_spliced_chatbar_icon_id()));
    data.insert("last_spliced_chatbar_icon_size_px".to_owned(), json!(last_spliced_chatbar_icon_size_px()));
    data.insert("last_spliced_chatbar_pill_alpha".to_owned(), json!(last_spliced_chatbar_pill_alpha()));
    data.insert("last_spliced_chatbar_angle_deg".to_owned(), json!(last_spliced_chatbar_angle_deg()));
    data.insert("typing_suppressed_count".to_owned(), json!(suppressed_endpoint_count()));
    data.insert("suppressed_endpoint_count".to_owned(), json!(suppressed_endpoint_count()));
    data.insert("blocked_analytics".to_owned(), json!(blocked_analytics_count()));
    data.insert("unblocked_analytics".to_owned(), json!(unblocked_analytics()));
    data.insert("asset_intercept_hits".to_owned(), json!(asset_intercept_hits()));
    data.insert("prepaint_hits".to_owned(), json!(prepaint_recorded_hits()));
    data.insert("stateful_div_paint_hook".to_owned(), json!(is_stateful_div_paint_hook_installed()));
    data.insert("committed_hitboxes".to_owned(), json!(committed_hitbox_count()));
    data.insert("dcomp_attached".to_owned(), json!(dcomp_attached));
    data.insert("dcomp_fallbacks".to_owned(), json!(set_root_fallback_count()));
    data.insert(
        "theme_colors".to_owned(),
        json!({
            "can_change": can_change_colors(),
            "is_waiting": is_theme_waiting(),
            "palettes_built": palette_builds(),
        }),
    );
    data.insert("plugins_loaded".to_owned(), json!(session.runtime().js_host().loaded_plugin_ids().len()));
    data.insert("loaded_plugin_ids".to_owned(), json!(session.runtime().js_host().loaded_plugin_ids()));
    data.insert("marketplace_count".to_owned(), json!(marketplace_count));
    data.insert("installed_marketplace_ids".to_owned(), json!(installed_marketplace_ids));
    data.insert("marketplace_status".to_owned(), json!(session.marketplace_status()));
    data.insert("chatbar_buttons".to_owned(), json!(chatbar_buttons));
    data.insert("title_bar_buttons".to_owned(), json!(title_bar_buttons()));
    let [mouse_downs, listener_calls, sent] = title_bar_clicks();
    let clicks = json!({ "mouse_downs": mouse_downs, "listener_calls": listener_calls, "sent": sent });
    data.insert("title_bar_clicks".to_owned(), clicks);
    QaResponse::ok(Value::Object(data))
}

fn build_hitboxes_response(session: &SunriseCoreSession) -> QaResponse {
    let hwnd = resolve_target_hwnd(session);
    let (_, _, dpi_scale) = hwnd.map(query_hwnd_metrics).unwrap_or((0, 0, 1.0));
    let hitboxes: Vec<Value> = list_committed_hitboxes()
        .into_iter()
        .map(|h| {
            json!({
                "id": h.element_id,
                "left": h.rect.left,
                "top": h.rect.top,
                "right": h.rect.right,
                "bottom": h.rect.bottom,
            })
        })
        .collect();
    let close_hitboxes: Vec<Value> = list_committed_close_hitboxes()
        .into_iter()
        .map(|h| {
            json!({
                "id": h.element_id,
                "left": h.rect.left,
                "top": h.rect.top,
                "right": h.rect.right,
                "bottom": h.rect.bottom,
            })
        })
        .collect();
    let picker_elements: Vec<Value> = list_committed_picker_elements()
        .into_iter()
        .map(|h| {
            json!({
                "id": h.element_id,
                "left": h.rect.left,
                "top": h.rect.top,
                "right": h.rect.right,
                "bottom": h.rect.bottom,
            })
        })
        .collect();
    QaResponse::ok(json!({
        "dpi_scale": dpi_scale,
        "committed_count": hitboxes.len(),
        "hitboxes": hitboxes,
        "close_hitboxes": close_hitboxes,
        "picker_elements": picker_elements
    }))
}

fn resolve_request_phys_xy(
    hwnd: HWND,
    req: &QaRequest,
) -> Result<(i32, i32, f32, Option<String>), String> {
    let (_, _, dpi_scale) = query_hwnd_metrics(hwnd);
    if let (Some(x), Some(y)) = (req.x, req.y) {
        let scale = if req.logical.unwrap_or(true) {
            dpi_scale.max(0.5)
        } else {
            1.0
        };
        return Ok((
            (x * scale).round() as i32,
            (y * scale).round() as i32,
            dpi_scale,
            None,
        ));
    }
    if let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(entry) = list_committed_hitboxes()
            .into_iter()
            .chain(list_committed_picker_elements())
            .find(|h| is_hitbox_id(&h.element_id, id))
        {
            let cx = (entry.rect.left + entry.rect.right) * 0.5;
            let cy = (entry.rect.top + entry.rect.bottom) * 0.5;
            let px = (cx * dpi_scale.max(0.5)).round() as i32;
            let py = (cy * dpi_scale.max(0.5)).round() as i32;
            return Ok((px, py, dpi_scale, Some(entry.element_id)));
        }
        return Err(format!("no hitbox matched '{id}'"));
    }
    Err("requires numeric x/y or hitbox id".to_owned())
}

fn handle_post_click(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(hwnd) = resolve_target_hwnd(session) else {
        return QaResponse::err("no live Phoenix HWND attached");
    };
    let (px, py, dpi_scale, matched_id) = match resolve_request_phys_xy(hwnd, req) {
        Ok(v) => v,
        Err(e) => return QaResponse::err(format!("post-click {e}")),
    };
    let posted = post_background_click(hwnd, px, py);
    QaResponse::ok(json!({
        "posted": posted,
        "phys_x": px,
        "phys_y": py,
        "dpi_scale": dpi_scale,
        "id": matched_id
    }))
}

fn handle_post_dblclick(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(hwnd) = resolve_target_hwnd(session) else {
        return QaResponse::err("no live Phoenix HWND attached");
    };
    let (px, py, dpi_scale, matched_id) = match resolve_request_phys_xy(hwnd, req) {
        Ok(v) => v,
        Err(e) => return QaResponse::err(format!("post-dblclick {e}")),
    };
    let posted = post_background_dblclick(hwnd, px, py);
    QaResponse::ok(json!({
        "posted": posted,
        "dblclick": true,
        "phys_x": px,
        "phys_y": py,
        "dpi_scale": dpi_scale,
        "id": matched_id
    }))
}

fn match_chatbar_button_id(session: &SunriseCoreSession, raw_id: &str) -> Option<String> {
    let stripped = raw_id.strip_prefix("sunrise-chatbar-").unwrap_or(raw_id);
    session
        .bridge()
        .gpui()
        .chatbar
        .list_buttons()
        .into_iter()
        .map(|b| (b.scoped_id(), b.id))
        .find(|(scoped, id)| scoped == stripped || id == stripped || id == raw_id)
        .map(|(scoped, _)| scoped)
}

fn is_hitbox_id(element_id: &str, id: &str) -> bool {
    let button = element_id.strip_prefix("sunrise-chatbar-");
    element_id == id
        || button.is_some_and(|button| {
            button == id || button.split_once("::").is_some_and(|(_, own_id)| own_id == id)
        })
}

fn handle_post_hover(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    if req.leave.unwrap_or(false) {
        return handle_post_mouseleave(session);
    }
    let hwnd = resolve_target_hwnd(session);
    if let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(btn_id) = match_chatbar_button_id(session, id) {
            let _ = set_chatbar_hovered_button(Some(&btn_id));
            request_chatbar_anim_timer_start();
            trigger_background_repaint(hwnd);
            let (px, py, dpi_scale, matched_id) = hwnd
                .and_then(|h| resolve_request_phys_xy(h, req).ok())
                .unwrap_or((0, 0, 1.0, Some(format!("sunrise-chatbar-{btn_id}"))));
            return QaResponse::ok(json!({
                "posted": true,
                "direct_hover": true,
                "hover": true,
                "phys_x": px,
                "phys_y": py,
                "dpi_scale": dpi_scale,
                "id": matched_id,
                "hovered_chatbar_button_id": hovered_chatbar_button_id(),
                "chatbar_anim_active": is_chatbar_animation_active()
            }));
        }
    }
    let Some(hwnd) = hwnd else {
        return QaResponse::err("no live Phoenix HWND attached");
    };
    let (px, py, dpi_scale, matched_id) = match resolve_request_phys_xy(hwnd, req) {
        Ok(v) => v,
        Err(e) => return QaResponse::err(format!("post-hover {e}")),
    };
    let scale = dpi_scale.max(0.5);
    let lx = (px as f32) / scale;
    let ly = (py as f32) / scale;
    let hit_chatbar = matched_id
        .as_deref()
        .and_then(|m| m.strip_prefix("sunrise-chatbar-"))
        .map(str::to_owned)
        .or_else(|| {
            list_committed_hitboxes().into_iter().find_map(|h| {
                let btn = h.element_id.strip_prefix("sunrise-chatbar-")?;
                if lx >= h.rect.left && lx <= h.rect.right && ly >= h.rect.top && ly <= h.rect.bottom
                {
                    Some(btn.to_owned())
                } else {
                    None
                }
            })
        });
    if let Some(btn_id) = hit_chatbar {
        let _ = set_chatbar_hovered_button(Some(&btn_id));
        request_chatbar_anim_timer_start();
        trigger_background_repaint(Some(hwnd));
        return QaResponse::ok(json!({
            "posted": true,
            "direct_hover": true,
            "hover": true,
            "phys_x": px,
            "phys_y": py,
            "dpi_scale": dpi_scale,
            "id": matched_id.or_else(|| Some(format!("sunrise-chatbar-{btn_id}"))),
            "hovered_chatbar_button_id": hovered_chatbar_button_id(),
            "chatbar_anim_active": is_chatbar_animation_active()
        }));
    }
    if set_hovered_element(hit_test_native_clickable(lx, ly).as_deref()) {
        let _ = post_ui_thread_task(hwnd, |_| request_animation_frame_pace());
    }
    trigger_background_repaint(Some(hwnd));
    QaResponse::ok(json!({
        "posted": true,
        "direct_hover": true,
        "hover": true,
        "phys_x": px,
        "phys_y": py,
        "dpi_scale": dpi_scale,
        "id": matched_id
    }))
}

fn handle_post_mouseleave(session: &SunriseCoreSession) -> QaResponse {
    let hwnd = resolve_target_hwnd(session);
    let chatbar_cleared = set_chatbar_hovered_button(None);
    let settings_cleared = set_hovered_element(None);
    if chatbar_cleared {
        request_chatbar_anim_timer_start();
    }
    trigger_background_repaint(hwnd);
    QaResponse::ok(json!({
        "posted": true,
        "mouseleave": true,
        "chatbar_cleared": chatbar_cleared,
        "settings_cleared": settings_cleared,
        "hovered_chatbar_button_id": hovered_chatbar_button_id(),
        "chatbar_anim_active": is_chatbar_animation_active()
    }))
}

fn handle_click_id(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) else {
        return QaResponse::err("click-id requires non-empty id");
    };
    let chatbar_prefixed = format!("sunrise-chatbar-{id}");
    if let Some(hwnd) = resolve_target_hwnd(session) {
        let matched_rect = list_committed_hitboxes()
            .into_iter()
            .chain(list_committed_picker_elements())
            .find(|h| is_hitbox_id(&h.element_id, id));
        if let Some(entry) = matched_rect {
            let (_, _, dpi_scale) = query_hwnd_metrics(hwnd);
            let cx = (entry.rect.left + entry.rect.right) * 0.5;
            let cy = (entry.rect.top + entry.rect.bottom) * 0.5;
            let px = (cx * dpi_scale.max(0.5)).round() as i32;
            let py = (cy * dpi_scale.max(0.5)).round() as i32;
            let posted = post_background_click(hwnd, px, py);
            return QaResponse::ok(json!({
                "id": entry.element_id,
                "dispatched": "post_message_hitbox",
                "posted": posted,
                "logical_x": cx,
                "logical_y": cy,
                "phys_x": px,
                "phys_y": py
            }));
        }
    }
    if dispatch_native_hitbox_by_id(id) || dispatch_native_hitbox_by_id(&chatbar_prefixed) {
        session.wait_for_ui_jobs(UI_JOB_TIMEOUT);
        trigger_background_repaint(resolve_target_hwnd(session));
        return QaResponse::ok(json!({
            "id": id,
            "dispatched": "direct_hitbox_id",
            "sunrise_page_active": is_sunrise_settings_page_active(),
            "silent_typing": should_drop_endpoint("POST", "/channels/0/typing")
        }));
    }
    if trigger_chatbar_button_click(id) {
        session.wait_for_ui_jobs(UI_JOB_TIMEOUT);
        trigger_background_repaint(resolve_target_hwnd(session));
        return QaResponse::ok(json!({
            "id": id,
            "dispatched": "chatbar",
            "silent_typing": should_drop_endpoint("POST", "/channels/0/typing")
        }));
    }
    QaResponse::err(format!("no clickable hitbox or target matched '{id}'"))
}

fn handle_post_key(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(vk) = req.vk else {
        return QaResponse::err("post-key requires numeric vk");
    };
    let Some(hwnd) = resolve_target_hwnd(session) else {
        return QaResponse::err("no live Phoenix HWND attached");
    };
    let posted = post_background_key(hwnd, vk);
    QaResponse::ok(json!({ "posted": posted, "vk": vk }))
}

fn handle_toggle_sunrise_page(session: &SunriseCoreSession, active: Option<bool>) -> QaResponse {
    let target = active.unwrap_or_else(|| !is_sunrise_settings_page_active());
    let live_bytes = sunrise_hooks::global_allocator()
        .map(|a| a.read_live_bytes() as i64)
        .unwrap_or(0);
    session.refresh_drawer_diagnostics(BootPhase::Healthy, live_bytes);
    let ok = if target {
        activate_sunrise_settings_page()
    } else {
        deactivate_sunrise_settings_page();
        true
    };
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({
        "requested": target,
        "activated": ok,
        "sunrise_page_active": is_sunrise_settings_page_active()
    }))
}

fn handle_toggle_silent_typing(session: &SunriseCoreSession, enabled: Option<bool>) -> QaResponse {
    match enabled {
        None => {
            let buttons = session.bridge().gpui().chatbar.list_buttons();
            if let Some(btn) = buttons.first() {
                session.handle_chatbar_button_click_for_plugin(
                    &btn.plugin_id,
                    &btn.id,
                    btn.handler_id,
                );
            }
        }
        Some(target) => {
            let val_json = if target { "true" } else { "false" };
            let target_plugin = session
                .bridge()
                .gpui()
                .chatbar
                .list_buttons()
                .into_iter()
                .next()
                .map(|b| b.plugin_id)
                .unwrap_or_else(|| "silent-typing".to_owned());
            session.apply_drawer_command(&DrawerCommand::UpdatePluginSetting {
                plugin_id: target_plugin,
                key: "enabled".to_owned(),
                value_json: val_json.to_owned(),
            });
        }
    }
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({
        "silent_typing": should_drop_endpoint("POST", "/channels/0/typing"),
        "typing_suppressed_count": suppressed_endpoint_count()
    }))
}

fn handle_run_command(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let text = req.query.as_deref().unwrap_or_default();
    let Some(command) = session.runtime().find_command(text) else {
        return QaResponse::err("run-command needs a plugin's command as query, like /ml-clear");
    };
    let channel_id = req.id.as_deref().and_then(|id| id.parse().ok()).unwrap_or_default();
    let seen = session.bridge().notices().len();
    session.queue_ui_job(UiJob::RunCommand(TypedCommand::new(text, channel_id)));
    if !session.wait_for_ui_jobs(UI_JOB_TIMEOUT) {
        return QaResponse::err("the command is not done yet");
    }
    let notices = session.bridge().notices().into_iter().skip(seen);
    QaResponse::ok(json!({
        "command": command.name,
        "notices": notices.map(|notice| notice.message).collect::<Vec<_>>()
    }))
}

fn handle_count_unread(session: &SunriseCoreSession) -> QaResponse {
    let targets = session.bridge().read_targets(true, true);
    let (servers, dms) = (targets.servers.len(), targets.dms.len());
    let muted = servers - session.bridge().read_targets(false, false).servers.len();
    let (tell, told) = std::sync::mpsc::channel();
    let is_running = mark_read(targets, ReadMode::Count, move |marked| {
        let _ = tell.send(marked);
    });
    if !is_running {
        return QaResponse::err("this version of Discord cannot mark everything as read");
    }
    let Ok(Some(unread)) = told.recv_timeout(COUNT_TIMEOUT) else {
        return QaResponse::err("Discord is busy, or it is not clear which account this is for");
    };
    QaResponse::ok(json!({
        "servers": servers,
        "muted_servers": muted,
        "unread_servers": unread.servers,
        "possibly_unread_dms": dms
    }))
}

fn handle_toggle_drawer(session: &SunriseCoreSession, open: Option<bool>) -> QaResponse {
    let gpui = session.bridge().gpui();
    let now_open = match open {
        Some(true) => {
            gpui.open_drawer_live();
            true
        }
        Some(false) => {
            session.apply_drawer_command(&DrawerCommand::CloseDrawer);
            false
        }
        None => gpui.toggle_drawer_live(),
    };
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({ "drawer_open": now_open }))
}

fn handle_toggle_picker(session: &SunriseCoreSession, active: Option<bool>) -> QaResponse {
    let gpui = session.bridge().gpui();
    let target = active.unwrap_or_else(|| !gpui.picker.lock().active);
    if target {
        session.apply_drawer_command(&DrawerCommand::StartElementPicker);
    } else {
        gpui.picker.lock().set_active(false);
        let _ = gpui.sync_post_command_state(false);
    }
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({ "picker_active": gpui.picker.lock().active }))
}

fn handle_native_action(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let action_name = req.action.as_deref().unwrap_or_default();
    let act = match action_name {
        "toggle-plugin" => {
            let Some(id) = req.id.clone() else {
                return QaResponse::err("toggle-plugin requires id");
            };
            NativeSettingsAction::TogglePlugin {
                plugin_id: id,
                next_enabled: req.enabled.unwrap_or(true),
            }
        }
        "toggle-theme" => {
            let Some(id) = req.id.clone() else {
                return QaResponse::err("toggle-theme requires id");
            };
            NativeSettingsAction::ToggleTheme {
                theme_id: id,
                next_enabled: req.enabled.unwrap_or(true),
            }
        }
        "install-plugin" => {
            let Some(id) = req.id.clone() else {
                return QaResponse::err("install-plugin requires id");
            };
            NativeSettingsAction::InstallMarketplacePlugin { plugin_id: id }
        }
        "uninstall-plugin" => {
            let Some(id) = req.id.clone() else {
                return QaResponse::err("uninstall-plugin requires id");
            };
            NativeSettingsAction::UninstallMarketplacePlugin { plugin_id: id }
        }
        "update-plugin-setting" => {
            let (Some(id), Some(key), Some(value_json)) =
                (req.id.clone(), req.key.clone(), req.value_json.clone())
            else {
                return QaResponse::err("update-plugin-setting requires id, key, and value_json");
            };
            NativeSettingsAction::UpdatePluginSetting {
                plugin_id: id,
                key,
                value_json,
            }
        }
        "reset-plugin-settings" => {
            let Some(id) = req.id.clone() else {
                return QaResponse::err("reset-plugin-settings requires id");
            };
            NativeSettingsAction::ResetPluginSettings { plugin_id: id }
        }
        "refresh-marketplace" => NativeSettingsAction::RefreshMarketplace,
        "open-drawer" => NativeSettingsAction::OpenSafeModeDrawer,
        "start-picker" => NativeSettingsAction::StartElementPicker,
        other => return QaResponse::err(format!("unknown native-action: {other}")),
    };
    session.handle_native_settings_action(&act);
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({ "action": action_name, "applied": true }))
}

fn handle_settings_tab(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let raw = req.tab.as_deref().unwrap_or("plugins");
    let Some(tab) = SunriseSettingsTab::from_name(raw) else {
        return QaResponse::err(format!("unknown settings tab: {raw}"));
    };
    set_active_settings_tab(tab);
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({ "active_settings_tab": active_settings_tab().as_str() }))
}

fn handle_settings_search(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let q = req.query.clone().unwrap_or_default();
    set_settings_search_query(q);
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({ "settings_search_query": settings_search_query() }))
}

fn handle_marketplace_list(session: &SunriseCoreSession) -> QaResponse {
    let installed_ids: Vec<String> = session
        .marketplace()
        .list_installed()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.id)
        .collect();
    let loaded_ids = session.runtime().js_host().loaded_plugin_ids();
    let entries: Vec<Value> = session
        .marketplace()
        .cached_index()
        .map(|idx| {
            idx.plugins
                .into_iter()
                .map(|e| {
                    let installed = installed_ids.iter().any(|i| i == &e.id)
                        || loaded_ids.iter().any(|i| i == &e.id);
                    json!({
                        "id": e.id,
                        "name": e.name,
                        "version": e.version,
                        "category": e.category.as_str(),
                        "installed": installed,
                        "source_path": e.source_path,
                        "discord_server": e.discord_server,
                        "authors": e.display_authors().into_iter().map(|a| a.name).collect::<Vec<_>>(),
                        "has_readme": !e.readme_markdown.trim().is_empty(),
                        "install_progress": marketplace_install_progress(&e.id),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    QaResponse::ok(json!({
        "count": entries.len(),
        "status": session.marketplace_status(),
        "entries": entries
    }))
}

fn handle_marketplace_open(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) else {
        return QaResponse::err("marketplace-open requires id");
    };
    let ok = open_marketplace_detail(id);
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({
        "opened": ok,
        "selected_marketplace_detail_id": selected_marketplace_detail_id()
    }))
}

fn handle_marketplace_install(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) else {
        return QaResponse::err("marketplace-install requires id");
    };
    match session.install_marketplace_plugin(id) {
        Ok(manifest) => {
            trigger_background_repaint(resolve_target_hwnd(session));
            QaResponse::ok(json!({
                "installed": true,
                "id": manifest.id,
                "name": manifest.name,
                "version": manifest.version,
                "plugins_loaded": session.runtime().js_host().loaded_plugin_ids().len()
            }))
        }
        Err(err) => QaResponse::err(format!("install failed: {err}")),
    }
}

fn handle_marketplace_uninstall(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) else {
        return QaResponse::err("marketplace-uninstall requires id");
    };
    match session.uninstall_marketplace_plugin(id) {
        Ok(removed) => {
            trigger_background_repaint(resolve_target_hwnd(session));
            QaResponse::ok(json!({
                "uninstalled": removed,
                "id": id,
                "plugins_loaded": session.runtime().js_host().loaded_plugin_ids().len()
            }))
        }
        Err(err) => QaResponse::err(format!("uninstall failed: {err}")),
    }
}

fn handle_resize_background(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let (Some(w), Some(h)) = (req.width, req.height) else {
        return QaResponse::err("resize-background requires numeric width and height");
    };
    let Some(hwnd) = resolve_target_hwnd(session) else {
        return QaResponse::err("no live Phoenix HWND attached");
    };
    let cw = w.clamp(320, 7680);
    let ch = h.clamp(240, 4320);
    let was_iconic = unsafe { IsIconic(hwnd) }.as_bool();
    if was_iconic {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    let ok = unsafe {
        if was_iconic {
            SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                cw,
                ch,
                SWP_NOMOVE | SWP_NOACTIVATE,
            )
            .is_ok()
        } else {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                cw,
                ch,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .is_ok()
        }
    };
    trigger_background_repaint(Some(hwnd));
    let (client_w, client_h, dpi_scale) = query_hwnd_metrics(hwnd);
    QaResponse::ok(json!({
        "resized": ok,
        "width": cw,
        "height": ch,
        "client_width": client_w,
        "client_height": client_h,
        "dpi_scale": dpi_scale,
        "settings_grid_columns": current_settings_grid_columns()
    }))
}

fn handle_open_plugin_modal(session: &SunriseCoreSession, req: &QaRequest) -> QaResponse {
    let Some(id) = req.id.as_deref().filter(|s| !s.is_empty()) else {
        return QaResponse::err("open-plugin-modal requires id");
    };
    let opened = open_plugin_settings_modal(id);
    trigger_background_repaint(resolve_target_hwnd(session));
    QaResponse::ok(json!({
        "opened": opened,
        "active_modal_id": active_modal_id(),
        "active_plugin_settings_modal_id": active_plugin_settings_modal_id()
    }))
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 kernel handles (events, named pipes, tokens) are process-wide OS objects
// that can be safely moved across threads and waited on or signaled concurrently.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn create_manual_reset_event() -> Result<OwnedHandle, windows::core::Error> {
    let handle = unsafe { CreateEventW(None, true, false, None) }?;
    Ok(OwnedHandle(handle))
}

/// Self-relative, heap-backed Windows `SECURITY_DESCRIPTOR` with a protected, owner-only DACL.
///
/// Grants `GENERIC_READ | GENERIC_WRITE` exclusively to the current user's SID and omits
/// all other principals, implicitly denying `FILE_CREATE_PIPE_INSTANCE` and all other pipe
/// access to other users. Because the descriptor is converted to self-relative form via
/// `MakeSelfRelativeSD`, all internal references are byte offsets within `buf` rather than
/// raw pointers into separate allocations.
struct OwnerOnlySecurityDescriptor {
    buf: Box<[u64]>,
}

impl OwnerOnlySecurityDescriptor {
    fn for_current_user() -> Result<Self, String> {
        let mut raw_token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }
            .map_err(|err| format!("OpenProcessToken failed: {err}"))?;
        let token = OwnedHandle(raw_token);

        let mut needed = 0u32;
        let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
        if needed == 0 {
            return Err("GetTokenInformation(TokenUser) returned 0 length".to_owned());
        }

        let word_len = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut token_buf = vec![0usize; word_len];
        unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(token_buf.as_mut_ptr().cast()),
                (word_len * std::mem::size_of::<usize>()) as u32,
                &mut needed,
            )
        }
        .map_err(|err| format!("GetTokenInformation(TokenUser) failed: {err}"))?;

        let user_sid: PSID = unsafe { (*(token_buf.as_ptr() as *const TOKEN_USER)).User.Sid };
        if user_sid.is_invalid() || !unsafe { IsValidSid(user_sid) }.as_bool() {
            return Err("current process token returned an invalid user SID".to_owned());
        }

        let sid_len = unsafe { GetLengthSid(user_sid) } as usize;
        if sid_len == 0 {
            return Err("GetLengthSid returned 0".to_owned());
        }

        let acl_bytes = std::mem::size_of::<ACL>()
            + std::mem::size_of::<ACCESS_ALLOWED_ACE>()
            - std::mem::size_of::<u32>()
            + sid_len;
        let acl_words = acl_bytes.div_ceil(std::mem::size_of::<u32>());
        let mut dacl_buf = vec![0u32; acl_words];
        let dacl_ptr = dacl_buf.as_mut_ptr() as *mut ACL;

        unsafe {
            InitializeAcl(
                dacl_ptr,
                (acl_words * std::mem::size_of::<u32>()) as u32,
                ACL_REVISION,
            )
            .map_err(|err| format!("InitializeAcl failed: {err}"))?;
            AddAccessAllowedAce(
                dacl_ptr,
                ACL_REVISION,
                GENERIC_READ.0 | GENERIC_WRITE.0,
                user_sid,
            )
            .map_err(|err| format!("AddAccessAllowedAce failed: {err}"))?;
        }

        let mut abs_sd = SECURITY_DESCRIPTOR::default();
        let abs_psd = PSECURITY_DESCRIPTOR((&mut abs_sd as *mut SECURITY_DESCRIPTOR).cast());
        unsafe {
            InitializeSecurityDescriptor(abs_psd, SECURITY_DESCRIPTOR_REVISION)
                .map_err(|err| format!("InitializeSecurityDescriptor failed: {err}"))?;
            SetSecurityDescriptorOwner(abs_psd, user_sid, false)
                .map_err(|err| format!("SetSecurityDescriptorOwner failed: {err}"))?;
            SetSecurityDescriptorDacl(abs_psd, true, Some(dacl_ptr as *const ACL), false)
                .map_err(|err| format!("SetSecurityDescriptorDacl failed: {err}"))?;
            SetSecurityDescriptorControl(abs_psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
                .map_err(|err| format!("SetSecurityDescriptorControl failed: {err}"))?;
        }

        let mut self_rel_len = 0u32;
        if let Err(err) = unsafe {
            MakeSelfRelativeSD(
                abs_psd,
                PSECURITY_DESCRIPTOR(std::ptr::null_mut()),
                &mut self_rel_len,
            )
        } && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
        {
            return Err(format!("MakeSelfRelativeSD size query failed: {err}"));
        }
        if self_rel_len == 0 {
            return Err("MakeSelfRelativeSD returned 0 length".to_owned());
        }

        let words = (self_rel_len as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; words].into_boxed_slice();
        let mut out_len = (buf.len() * std::mem::size_of::<u64>()) as u32;
        unsafe {
            MakeSelfRelativeSD(
                abs_psd,
                PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast()),
                &mut out_len,
            )
        }
        .map_err(|err| format!("MakeSelfRelativeSD failed: {err}"))?;

        drop(dacl_buf);
        drop(token_buf);

        Ok(Self { buf })
    }

    fn security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.buf.as_ptr() as *mut c_void,
            bInheritHandle: FALSE,
        }
    }
}

fn create_pipe_instance(
    wide: &[u16],
    first_instance: bool,
    sd: &OwnerOnlySecurityDescriptor,
) -> Result<HANDLE, String> {
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first_instance {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let sa = sd.security_attributes();
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            16,
            PIPE_BUF_SIZE,
            PIPE_BUF_SIZE,
            0,
            Some(&sa),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = std::io::Error::last_os_error();
        return Err(format!("CreateNamedPipeW failed: {err}"));
    }
    Ok(handle)
}

enum OverlappedWait {
    Completed(u32),
    Cancelled,
    Err(windows::core::Error),
}

/// Waits for a pending overlapped pipe I/O operation or a stop signal.
///
/// On stop (or unexpected wait failure), cancels the pending operation with `CancelIoEx` and
/// unconditionally waits for `GetOverlappedResult(..., true)` so the kernel finishes accessing
/// `overlapped` and any associated I/O buffer before they are dropped.
fn wait_overlapped(
    pipe: HANDLE,
    overlapped: &mut OVERLAPPED,
    io_event: HANDLE,
    stop_event: HANDLE,
) -> OverlappedWait {
    let handles = [stop_event, io_event];
    let wait_res = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
    let mut transferred = 0u32;
    if wait_res == WAIT_OBJECT_0 {
        unsafe {
            let _ = CancelIoEx(pipe, Some(overlapped as *const OVERLAPPED));
            let _ = GetOverlappedResult(pipe, overlapped, &mut transferred, true);
        }
        OverlappedWait::Cancelled
    } else if wait_res.0 == WAIT_OBJECT_0.0 + 1 {
        match unsafe { GetOverlappedResult(pipe, overlapped, &mut transferred, true) } {
            Ok(()) => OverlappedWait::Completed(transferred),
            Err(err) => OverlappedWait::Err(err),
        }
    } else {
        let err = windows::core::Error::from_win32();
        unsafe {
            let _ = CancelIoEx(pipe, Some(overlapped as *const OVERLAPPED));
            let _ = GetOverlappedResult(pipe, overlapped, &mut transferred, true);
        }
        OverlappedWait::Err(err)
    }
}

fn connect_pipe_overlapped(pipe: HANDLE, io_event: HANDLE, stop_event: HANDLE) -> bool {
    let _ = unsafe { ResetEvent(io_event) };
    let mut overlapped = OVERLAPPED {
        hEvent: io_event,
        ..Default::default()
    };
    match unsafe { ConnectNamedPipe(pipe, Some(&mut overlapped)) } {
        Ok(()) => true,
        Err(err) if err.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
        Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
            matches!(
                wait_overlapped(pipe, &mut overlapped, io_event, stop_event),
                OverlappedWait::Completed(_)
            )
        }
        Err(_) => false,
    }
}

fn read_pipe_overlapped(
    pipe: HANDLE,
    buf: &mut [u8],
    io_event: HANDLE,
    stop_event: HANDLE,
) -> OverlappedWait {
    let _ = unsafe { ResetEvent(io_event) };
    let mut overlapped = OVERLAPPED {
        hEvent: io_event,
        ..Default::default()
    };
    match unsafe { ReadFile(pipe, Some(buf), None, Some(&mut overlapped)) } {
        Ok(()) => {
            let mut transferred = 0u32;
            match unsafe { GetOverlappedResult(pipe, &overlapped, &mut transferred, true) } {
                Ok(()) => OverlappedWait::Completed(transferred),
                Err(err) => OverlappedWait::Err(err),
            }
        }
        Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
            wait_overlapped(pipe, &mut overlapped, io_event, stop_event)
        }
        Err(err) => OverlappedWait::Err(err),
    }
}

fn run_pipe_loop(
    pipe_name: &str,
    first_pipe: OwnedHandle,
    sd: OwnerOnlySecurityDescriptor,
    session: &Arc<SunriseCoreSession>,
    boot_state: Option<&Arc<BootStateHandle>>,
    stop: &AtomicBool,
    stop_event: HANDLE,
) {
    let io_event = match create_manual_reset_event() {
        Ok(h) => h,
        Err(err) => {
            tracing::error!(pipe = %pipe_name, error = %err, "failed to create QA pipe I/O event");
            return;
        }
    };
    let wide = to_wide_null(pipe_name);
    let mut next_pipe = Some(first_pipe);

    while !stop.load(Ordering::Acquire) {
        let pipe = match next_pipe.take() {
            Some(h) => h,
            None => match create_pipe_instance(&wide, false, &sd) {
                Ok(h) => OwnedHandle(h),
                Err(err) => {
                    tracing::warn!(pipe = %pipe_name, error = %err, "failed to create subsequent QA pipe instance");
                    if unsafe { WaitForSingleObject(stop_event, 100) } == WAIT_OBJECT_0 {
                        break;
                    }
                    continue;
                }
            },
        };

        let connected = connect_pipe_overlapped(pipe.0, io_event.0, stop_event);
        if !connected || stop.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(pipe.0);
            }
            drop(pipe);
            continue;
        }

        next_pipe = match create_pipe_instance(&wide, false, &sd) {
            Ok(h) => Some(OwnedHandle(h)),
            Err(err) => {
                tracing::warn!(pipe = %pipe_name, error = %err, "failed to pre-create next QA pipe instance");
                None
            }
        };

        handle_pipe_client(pipe.0, session, boot_state, stop, io_event.0, stop_event);

        unsafe {
            if !stop.load(Ordering::Acquire) {
                let _ = FlushFileBuffers(pipe.0);
            }
            let _ = DisconnectNamedPipe(pipe.0);
        }
        drop(pipe);
    }

    drop(next_pipe);
}

fn handle_pipe_client(
    pipe: HANDLE,
    session: &Arc<SunriseCoreSession>,
    boot_state: Option<&Arc<BootStateHandle>>,
    stop: &AtomicBool,
    io_event: HANDLE,
    stop_event: HANDLE,
) {
    let mut acc = Vec::<u8>::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    while !stop.load(Ordering::Acquire) {
        match read_pipe_overlapped(pipe, &mut chunk, io_event, stop_event) {
            OverlappedWait::Completed(bytes_read) if bytes_read > 0 => {
                let slice = &chunk[..bytes_read as usize];
                if acc.len() + slice.len() > MAX_REQUEST_BYTES {
                    acc.clear();
                    let _ = write_pipe_line(
                        pipe,
                        r#"{"ok":false,"error":"request exceeded 64 KiB limit"}"#,
                        stop,
                        io_event,
                        stop_event,
                    );
                    continue;
                }
                acc.extend_from_slice(slice);
                while let Some(pos) = acc.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = acc.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    let reply = dispatch_qa_command(session, boot_state, &line);
                    if !write_pipe_line(pipe, &reply, stop, io_event, stop_event) {
                        return;
                    }
                }
            }
            OverlappedWait::Completed(_) => {
                if !acc.is_empty() {
                    let line = String::from_utf8_lossy(&acc);
                    let reply = dispatch_qa_command(session, boot_state, &line);
                    let _ = write_pipe_line(pipe, &reply, stop, io_event, stop_event);
                }
                break;
            }
            OverlappedWait::Cancelled => {
                break;
            }
            OverlappedWait::Err(err) => {
                if err.code() == ERROR_BROKEN_PIPE.to_hresult() && !acc.is_empty() {
                    let line = String::from_utf8_lossy(&acc);
                    let reply = dispatch_qa_command(session, boot_state, &line);
                    let _ = write_pipe_line(pipe, &reply, stop, io_event, stop_event);
                }
                break;
            }
        }
    }
}

fn write_pipe_line(
    pipe: HANDLE,
    line: &str,
    stop: &AtomicBool,
    io_event: HANDLE,
    stop_event: HANDLE,
) -> bool {
    let mut payload = Vec::with_capacity(line.len() + 1);
    payload.extend_from_slice(line.as_bytes());
    payload.push(b'\n');
    let mut written_total = 0usize;
    while written_total < payload.len() {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let rem = &payload[written_total..];
        let _ = unsafe { ResetEvent(io_event) };
        let mut overlapped = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };
        let written = match unsafe { WriteFile(pipe, Some(rem), None, Some(&mut overlapped)) } {
            Ok(()) => {
                let mut transferred = 0u32;
                match unsafe { GetOverlappedResult(pipe, &overlapped, &mut transferred, true) } {
                    Ok(()) => transferred,
                    Err(_) => return false,
                }
            }
            Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
                match wait_overlapped(pipe, &mut overlapped, io_event, stop_event) {
                    OverlappedWait::Completed(transferred) => transferred,
                    OverlappedWait::Cancelled | OverlappedWait::Err(_) => return false,
                }
            }
            Err(_) => return false,
        };
        if written == 0 {
            return false;
        }
        written_total += written as usize;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SunriseSessionConfig;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::mpsc;
    use windows::Win32::Security::{
        GetSecurityDescriptorControl, IsValidSecurityDescriptor, SE_SELF_RELATIVE,
    };

    #[test]
    fn owner_only_security_descriptor_is_self_relative_and_movable() {
        let sd = OwnerOnlySecurityDescriptor::for_current_user()
            .expect("build owner-only self-relative security descriptor");

        let assert_valid = |desc: &OwnerOnlySecurityDescriptor| {
            let sa = desc.security_attributes();
            let psd = PSECURITY_DESCRIPTOR(sa.lpSecurityDescriptor);
            assert!(
                unsafe { IsValidSecurityDescriptor(psd) }.as_bool(),
                "security descriptor must be valid"
            );
            let mut control = 0u16;
            let mut revision = 0u32;
            unsafe { GetSecurityDescriptorControl(psd, &mut control, &mut revision) }
                .expect("GetSecurityDescriptorControl");
            assert!(
                (control & SE_SELF_RELATIVE.0) != 0,
                "security descriptor must be self-relative"
            );
            assert!(
                (control & SE_DACL_PROTECTED.0) != 0,
                "security descriptor must have protected DACL"
            );
        };

        assert_valid(&sd);

        // Move across a thread boundary, validate again, and drop on the worker thread.
        let handle = std::thread::spawn(move || {
            assert_valid(&sd);
            drop(sd);
        });
        handle.join().expect("security descriptor thread join");
    }

    #[test]
    fn qa_pipe_server_stop_returns_promptly_with_idle_connected_client() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
            .expect("headless session");
        let pipe_name = format!(r"\\.\pipe\sunrise-qa-stop-test-{}", std::process::id());
        let mut server = QaPipeServer::start_named(pipe_name.clone(), session, None)
            .expect("start QA pipe server");

        let mut client = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pipe_name)
            .expect("connect client to QA pipe");
        writeln!(client, r#"{{"cmd":"ping"}}"#).expect("write ping");
        client.flush().expect("flush ping");

        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read ping reply");
        let reply: Value = serde_json::from_str(&line).expect("parse ping reply");
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["data"]["pong"], true);

        // Keep `reader` (holding the connected client pipe handle) open and idle while stopping.
        let (done_tx, done_rx) = mpsc::channel();
        let stop_thread = std::thread::spawn(move || {
            server.stop();
            let _ = done_tx.send(());
        });

        let stop_result = done_rx.recv_timeout(Duration::from_secs(2));
        drop(reader);
        stop_thread.join().expect("stop thread join");
        assert!(
            stop_result.is_ok(),
            "QaPipeServer::stop must return promptly even while a client handle stays connected and idle"
        );
    }

    #[test]
    fn qa_pipe_server_stop_returns_promptly_while_waiting_for_connection() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
            .expect("headless session");
        let pipe_name = format!(r"\\.\pipe\sunrise-qa-idle-stop-test-{}", std::process::id());
        let mut server = QaPipeServer::start_named(pipe_name, session, None)
            .expect("start QA pipe server");

        // Give the worker thread a moment to enter overlapped ConnectNamedPipe.
        std::thread::sleep(Duration::from_millis(50));

        let (done_tx, done_rx) = mpsc::channel();
        let stop_thread = std::thread::spawn(move || {
            server.stop();
            let _ = done_tx.send(());
        });

        let stop_result = done_rx.recv_timeout(Duration::from_secs(2));
        stop_thread.join().expect("stop thread join");
        assert!(
            stop_result.is_ok(),
            "QaPipeServer::stop must return promptly while waiting for ConnectNamedPipe"
        );
    }
}
