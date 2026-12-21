use thiserror::Error;

#[derive(Debug, Error)]
pub enum GpuiError {
    #[error("direct composition error: {0}")]
    DirectComposition(String),
    #[error("d3d11 error: {0}")]
    D3D11(String),
    #[error("hlsl compilation failed ({stage}): {message}")]
    ShaderCompile { stage: String, message: String },
    #[error("directwrite error: {0}")]
    DirectWrite(String),
    #[error("wallpaper decode failed: {0}")]
    WallpaperDecode(String),
    #[error("window subclass failed: {0}")]
    WindowSubclass(String),
    #[error("locator missing: {0}")]
    MissingLocator(String),
    #[error("invalid style offset map: {0}")]
    InvalidStyleMap(String),
    #[error("allocator unavailable: {0}")]
    AllocatorUnavailable(String),
    #[error("webview2 error: {0}")]
    WebView2(String),
    #[error("clipboard error: {0}")]
    Clipboard(String),
    #[error("slot error: {0}")]
    Slot(String),
    #[error("capability disabled: {0}")]
    CapabilityDisabled(String),
}

impl From<windows::core::Error> for GpuiError {
    fn from(err: windows::core::Error) -> Self {
        Self::D3D11(err.to_string())
    }
}
