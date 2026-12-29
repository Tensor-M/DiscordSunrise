pub mod commands;
pub mod error;
mod events;
pub mod ipc_rpc;
pub mod js_host;
pub mod permissions;
pub mod runtime;
pub mod settings_ui;
pub mod slot_evaluator;
pub mod template_eval;
pub mod ts_strip;
pub mod wasm_host;
mod wasm_info;

pub use commands::{CommandHandler, CommandRegistry, tokenize_slash_command};
pub use error::RuntimeError;
pub use ipc_rpc::{
    ActivityAssets, ActivityButton, ActivityPayload, ActivityTimestamps, IPC_OP_CLOSE,
    IPC_OP_FRAME, IPC_OP_HANDSHAKE, IPC_OP_PING, IPC_OP_PONG, IpcFrame, IpcRpcClient,
    MAX_IPC_FRAME_LEN, RpcTransport, decode_ipc_frame, encode_ipc_frame,
};
pub use js_host::{
    DEFAULT_MAX_STACK_SIZE, DEFAULT_THIRD_PARTY_MEMORY_LIMIT, DEFAULT_WATCHDOG_TIMEOUT_MS,
    ExternalFetchHandler, FetchDone, JsHost, JsHostConfig, MessageVerdict, OnVerdict,
    PluginRuntimeStatus,
};
pub use permissions::{
    NetworkAccess, PermissionBroker, TypedServer, check_plugin_host, enforce_caller_scope,
    sanitize_ui_node, sanitize_ui_nodes, sanitize_ui_ops,
};
pub use runtime::{RuntimeConfig, SunriseRuntime};
pub use settings_ui::{
    ExtendedOptionType, GeneratedSettingsForm, PluginSettingSchema, SettingHandlerBinding,
    generate_settings_form, generate_settings_form_from_defs,
};
pub use slot_evaluator::{
    ArenaKey, DEFAULT_EVENT_QUEUE_CAPACITY, DEFAULT_VIEWPORT_LRU_CAPACITY, DispatchedUiEvent,
    GutterReservation, HandlerKey, HandlerRoute, LruArenaCache, SlotEvalResult, SlotEvaluator,
    UiArena, merge_style_props,
};
pub use template_eval::{
    CompactMetaEntry, CompiledExpr, CompiledTemplate, EvalRef, FastMetaLookup, FastMetaStore,
    FastTemplateEnv, KeyInterner, LockedTemplateEnv, RenderedTemplate, StoreFieldId,
    TemplateScratch, parse_color_value, parse_expr_value_json,
};
pub use ts_strip::{is_ts_strip_enabled, is_typescript_filename, strip_typescript};
pub use wasm_host::{
    DEFAULT_EPOCH_DEADLINE_TICKS, DEFAULT_EPOCH_TICK_MS, DEFAULT_WASM_MEMORY_GUARD_SIZE,
    DEFAULT_WASM_MEMORY_RESERVATION, DEFAULT_WASM_STORE_MEMORY_LIMIT,
    DEFAULT_WASM_TABLE_ELEMENT_LIMIT, MAX_CORE_PACKED_STRING_BYTES, WasmArtifactFormat, WasmHost,
    WasmHostConfig, compute_aot_cache_key, detect_wasm_format,
};
pub use wasm_info::WasmPluginInfo;

pub fn crate_name() -> &'static str {
    "sunrise-runtime"
}

pub const PLUGIN_STYLESHEET_PREFIX: &str = "plugin:";

/// Deterministically scopes a plugin stylesheet ID to `plugin:<plugin_id>:<style_id>`,
/// rejecting empty, reserved, or separator-colliding identifiers.
pub fn scoped_style_id(plugin_id: &str, style_id: &str) -> Result<String, RuntimeError> {
    if plugin_id.trim().is_empty() || plugin_id.contains(':') || plugin_id.contains('\0') {
        return Err(RuntimeError::InvalidArgument(format!(
            "invalid plugin id for stylesheet: {plugin_id:?}"
        )));
    }
    if style_id.trim().is_empty()
        || style_id.contains('\0')
        || style_id.starts_with(PLUGIN_STYLESHEET_PREFIX)
    {
        return Err(RuntimeError::InvalidArgument(format!(
            "invalid stylesheet id: {style_id:?}"
        )));
    }
    Ok(format!("{PLUGIN_STYLESHEET_PREFIX}{plugin_id}:{style_id}"))
}
