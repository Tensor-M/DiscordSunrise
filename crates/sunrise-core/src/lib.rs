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
    DllMain, LiveCoreRuntime, active_session, resolve_sunrise_data_dir, shutdown_live_runtime,
    sunrise_entrypoint_hook, sunrise_shutdown,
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
pub use qa_pipe::{QA_CONTROL_PIPE_NAME, QaPipeServer, dispatch_qa_command};
pub use session::{
    LoadedThemeInfo, SunriseCoreSession, SunriseSessionConfig, parse_permission_names,
};

pub fn crate_name() -> &'static str {
    "sunrise-core"
}
