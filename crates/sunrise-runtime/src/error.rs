use thiserror::Error;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("plugin not found: {0}")]
    PluginNotFound(String),
    #[error("plugin error ({plugin_id}): {message}")]
    Plugin { plugin_id: String, message: String },
    #[error("quickjs error: {0}")]
    QuickJs(String),
    #[error("execution timed out after {timeout_ms}ms")]
    Timeout { timeout_ms: u64 },
    #[error("memory limit exceeded ({limit_bytes} bytes)")]
    MemoryLimitExceeded { limit_bytes: usize },
    #[error("typescript stripping feature is disabled")]
    TsStripDisabled,
    #[error("typescript transform failed: {0}")]
    TsStrip(String),
    #[error("wasm runtime error: {0}")]
    Wasm(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("command error: {0}")]
    Command(String),
    #[error("command '/{name}' is already registered by plugin '{owner}'")]
    CommandTaken { name: String, owner: String },
    #[error("ipc error: {0}")]
    Ipc(String),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("bridge error: {0}")]
    Bridge(#[from] sunrise_abi::BridgeError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
