use thiserror::Error;

#[derive(Debug, Error)]
pub enum HooksError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid pe image: {0}")]
    InvalidPe(String),
    #[error("section not found: {0}")]
    SectionNotFound(String),
    #[error("cache error: {0}")]
    Cache(String),
    #[error("manifest verification failed: {0}")]
    ManifestVerification(String),
    #[error("update failed: {0}")]
    Update(String),
    #[error("style recovery failed: {0}")]
    StyleRecovery(String),
    #[error("detour error: {0}")]
    Detour(String),
    #[error("iat hook error: {0}")]
    Iat(String),
    #[error("allocator error: {0}")]
    Allocator(String),
    #[error("cfg registration failed: {0}")]
    Cfg(String),
    #[error("gateway hook error: {0}")]
    Gateway(String),
    #[error("veh error: {0}")]
    Veh(String),
}
