use sunrise_abi::BridgeError;
use sunrise_css::CssError;
use sunrise_data::DataError;
use sunrise_gpui::error::GpuiError;
use sunrise_hooks::HooksError;
use sunrise_runtime::RuntimeError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("hooks error: {0}")]
    Hooks(#[from] HooksError),
    #[error("gpui error: {0}")]
    Gpui(#[from] GpuiError),
    #[error("css error: {0}")]
    Css(#[from] CssError),
    #[error("data error: {0}")]
    Data(#[from] DataError),
    #[error("runtime error: {0}")]
    Runtime(#[from] RuntimeError),
    #[error("bridge error: {0}")]
    Bridge(#[from] BridgeError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("bootstrap error: {0}")]
    Bootstrap(String),
    #[error("core runtime not initialized")]
    NotInitialized,
}
