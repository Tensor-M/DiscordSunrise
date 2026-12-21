use sunrise_abi::BridgeError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DataError {
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("disallowed endpoint: {0}")]
    DisallowedEndpoint(String),
    #[error("disallowed host: {0}")]
    DisallowedHost(String),
    #[error("rate limited: retry after {retry_after_ms}ms")]
    RateLimited { retry_after_ms: u64 },
    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),
    #[error("wrong dispatch thread")]
    WrongThread,
    #[error("queue full")]
    QueueFull,
    #[error("codec error: {0}")]
    Codec(String),
    #[error("tls error: {0}")]
    Tls(String),
    #[error("proxy error: {0}")]
    Proxy(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("vault error: {0}")]
    Vault(String),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<DataError> for BridgeError {
    fn from(value: DataError) -> Self {
        match value {
            DataError::InvalidArgument(msg) => BridgeError::InvalidArgument(msg),
            DataError::DisallowedEndpoint(msg) => BridgeError::PermissionDenied(msg),
            DataError::DisallowedHost(msg) => BridgeError::PermissionDenied(msg),
            DataError::RateLimited { retry_after_ms } => {
                BridgeError::RateLimited { retry_after_ms }
            }
            DataError::QuotaExceeded(msg) => BridgeError::QuotaExceeded(msg),
            DataError::WrongThread => BridgeError::Unavailable(value.to_string()),
            DataError::QueueFull => BridgeError::Unavailable(value.to_string()),
            DataError::Io(err) => BridgeError::Io(err.to_string()),
            other => BridgeError::Internal(other.to_string()),
        }
    }
}
