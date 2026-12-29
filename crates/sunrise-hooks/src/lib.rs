mod account_actions;
pub mod actions;
pub mod allocator;
pub mod analytics;
mod avatars;
mod chat_commands;
mod chat_edits;
mod chat_reply;
pub mod detour;
pub mod error;
mod expressions;
pub mod gateway;
pub mod gateway_login;
pub mod cached_servers;
pub mod iat;
mod hook_check;
pub mod hook_list;
mod icon_table;
mod kept_messages;
mod loaded_messages;
mod image_element;
pub mod update;
pub mod net;
mod node_render;
pub mod pe;
mod menu_translate;
mod read_all;
mod removed_messages;
pub mod sandbox_shield;
mod scale_fade;
mod share_activity;
mod shared_number;
mod sidebar;
pub mod solver;
pub mod style_recovery;
pub mod telemetry_guard;
mod timeline;
mod unwind;
pub mod veh;
mod voice_volume;
mod zoom;

pub use actions::{
    ActionCtorFn, ActionDescriptor, ActionListNode, ActionListRegistrar, ProcessLaunchDecision,
    ProcessLaunchHook, classify_process_launch, classify_process_launch_with_env,
    has_crash_reporter_env, parse_windows_env_block, prepend_action_node, restart_through_launcher,
    walk_action_list,
};
pub use allocator::{
    TrackingAllocFn, TrackingAllocation, TrackingAllocatorBridge, TrackingDeallocFn,
    global_allocator, register_global_allocator,
};
pub use analytics::{AnalyticsBlock, AnalyticsSend, unblocked_analytics};
pub use detour::{
    ABS_JMP_LEN, CfgCallThunkTable, EntryCallbackFn, EntryPointDetour, ExecutableSlab,
    InlineDetour, RelocatedPrologue, build_entrypoint_trampoline_thunk, encode_abs_jmp_x64,
    make_cfg_call_thunk, prewarm_cfg_call_thunks, register_cfg_valid_target, relocate_prologue,
    restore_entrypoint_prologue, write_protected_code,
};
pub use error::HooksError;
pub use gateway::{
    GW_THUNK_CAPACITY, GW_THUNKS, GatewayFallbackRegistryHook, GatewayInterceptor,
    GatewaySingleHook, GwDispatchSingleFn, GwHandler, GwLookup, GwLookupFn, GwPayloadEnvelope,
    GwRegistryBuilderFn, HashbrownRawTable40, SKIPPED_DISPATCH_SRET, SyntheticReplayQueue,
    dispatch_single_with_fns, dispatch_thunk_slot, patch_gateway_hashbrown_table,
    register_gw_thunk_slot, reset_gw_thunk_slots, set_gateway_interceptor,
    validate_hashbrown_header,
};
pub use hook_list::{HOOKS, Hook, find_hook, missing_features};
pub use iat::{
    IatHook, IatHookTable, current_exe_module_base, find_iat_slot, find_iat_slots_any_dll,
};
pub use kept_messages::{
    can_keep_messages, forget_kept_messages, install_kept_messages, install_message_action_orig,
    install_message_slices_orig, install_timeline_rows_orig, install_timeline_update_orig,
    is_message_kept, keep_message, message_action_hook_target, message_slices_hook_target,
    set_shown_change_callback,
    timeline_rows_hook_target, timeline_update_hook_target,
};
pub use loaded_messages::{
    install_message_from_json_orig, message_from_json_hook_target, set_loaded_message_callback,
};
pub use removed_messages::{
    install_remove_message_orig, remove_message_hook_target, set_removed_message_callback,
};
pub use net::{
    CertVerifyPinHook, EndpointRuleRegistry, HttpPollHooks, HttpPollObserver, HttpTypingPollFn,
    HttpTypingPollHook, clear_all_endpoint_rules, clear_plugin_endpoint_rules,
    is_allowed_discord_host, is_typing_drop_fast_path_active, list_endpoint_rules,
    remove_endpoint_rule, report_dropped_request, reset_suppressed_endpoint_count,
    set_dropped_request_callback, set_http_poll_observer,
    set_pinned_loopback_ca_thumbprint, should_allow_pinned_loopback_cert, should_drop_endpoint,
    suppressed_endpoint_count, try_suppress_typing_future, upsert_endpoint_rule,
};
pub use pe::{
    DataDirectory, GuardCfInfo, ImportEntry, PeImage, PeSection, RuntimeFunction, RustLocation,
};
pub use sandbox_shield::{
    SANDBOX_PROFILE_GUID, SandboxShield, clear_sandbox_guard_events, clear_tracked_hkcu_handles,
    fill_wide_profile_buffer, format_guid_folder_name, is_readonly_system_known_folder,
    is_write_capable_reg_sam, record_hkcu_handle_open, resolve_hkcu_subkey_path,
    resolve_sandbox_known_folder, sandbox_guard_events, sandbox_profile_dir,
    should_block_hkcu_open, should_block_hkcu_registry, should_block_hkcu_set_key_value,
    should_block_hkcu_value_write, tracked_hkcu_handle_path, untrack_hkcu_handle,
};
pub use shared_number::SharedNumber;
pub use solver::{
    ResolveReport, StageTimingsMs, TelemetryChokePoints, read_cached_locators, resolve_binary,
    resolve_binary_with_report, resolve_telemetry_choke_points,
};
pub use style_recovery::{DivLayoutInfo, recover_div_layout, recover_style_offset_map};
pub use telemetry_guard::{
    ENV_DISABLE_CRASH_REPORTS, ENV_DISABLE_TELEMETRY, TelemetryBlockRecord, TelemetryGuard,
    blocked_analytics_count, blocked_telemetry_count, blocked_telemetry_records,
    clear_telemetry_block_records,
    is_blocked_telemetry_request, is_blocked_telemetry_url, is_crash_reporter_spawn,
    is_telemetry_guard_enabled, record_telemetry_block, set_telemetry_guard_enabled,
    should_enable_telemetry_guard_from_env, suppress_live_minidump_stub,
    suppress_sentry_hook_minidump_stub,
};
pub use veh::{
    STATUS_ACCESS_VIOLATION, STATUS_ILLEGAL_INSTRUCTION, STATUS_PRIV_INSTRUCTION,
    STATUS_STACK_BUFFER_OVERRUN, STATUS_STACK_OVERFLOW, VehGuard, attribute_fault_raw,
    configure_veh_context, is_fatal_exception_code, register_detour, register_patched_prologue,
    reset_prologue_registry,
};

pub fn crate_name() -> &'static str {
    "sunrise-hooks"
}
