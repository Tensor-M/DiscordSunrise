use thiserror::Error;
use windows::Win32::Foundation::WIN32_ERROR;

/// Normalizes a `windows::core::Error` into a raw Win32 error code when the
/// underlying `HRESULT` uses `FACILITY_WIN32`, falling back to the raw
/// `HRESULT` bits for non-Win32 errors.
pub fn win32_error_code(err: &windows::core::Error) -> u32 {
    WIN32_ERROR::from_error(err)
        .map(|code| code.0)
        .unwrap_or(err.code().0 as u32)
}

#[derive(Debug, Error)]
pub enum LauncherError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml parse error: {0}")]
    TomlParse(#[from] toml::de::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("phoenix install not found under {0}")]
    PhoenixNotFound(String),
    #[error("core dll not found: {0}")]
    DllNotFound(String),
    #[error("unsafe target rejected: {0}")]
    UnsafeTarget(String),
    #[error("sandbox contract violation: {0}")]
    SandboxViolation(String),
    #[error("hook solver error: {0}")]
    HookSolver(String),
    #[error("the new Discord turns features off, open sunrise.exe to choose")]
    AsksForVersion,
    #[error("{0}")]
    NotEverythingFound(String),
    #[error("win32 api failed ({api}): code {code}")]
    Win32 { api: &'static str, code: u32 },
    #[error("short write in {api}: wrote {written} of {expected} bytes")]
    ShortWrite {
        api: &'static str,
        written: usize,
        expected: usize,
    },
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("update error: {0}")]
    Update(#[from] sunrise_hooks::HooksError),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("failed to close Discord: {0}")]
    CloseDiscord(String),
}
