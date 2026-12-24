pub mod bootstrap;
pub mod bridge;
pub mod error;
pub mod hooks_bridge;
mod media;
mod plugin_settings;
pub mod qa_pipe;
pub mod session;
mod slow_plugins;
pub mod ui_worker;
pub mod updates;

pub use bootstrap::{
    DllMain, LiveCoreRuntime, active_session, resolve_sunrise_data_dir, sunrise_entrypoint_hook,
};
pub use bridge::{
    OfflineRestTransport, PluginLogEntry, SunriseBridgeConfig, SunriseHostBridge,
    json_to_expr_value,
};
pub use error::CoreError;
pub use hooks_bridge::{
    ActiveHooksBundle, BootStateHandle, CachedTelemetryChokes, is_hook_quarantined,
    load_cached_telemetry_chokes, save_cached_telemetry_chokes,
};
pub use qa_pipe::{
    QA_CONTROL_PIPE_NAME, QA_PIPE_ENABLE_ENV, QA_PIPE_TOKEN_ENV, QaPipeServer,
    dispatch_qa_command, should_enable_qa_pipe, should_enable_qa_pipe_for_config,
};
pub use session::{
    LoadedThemeInfo, SunriseCoreSession, SunriseSessionConfig, parse_permission_names,
};

pub fn crate_name() -> &'static str {
    "sunrise-core"
}
