use thiserror::Error;

#[derive(Debug, Error)]
pub enum CssError {
    #[error("css parse error at line {line}: {message}")]
    Parse { line: usize, message: String },
    #[error("font decode error: {0}")]
    FontDecode(String),
    #[error("invalid alias map: {0}")]
    InvalidAliasMap(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("watch error: {0}")]
    Watch(String),
    #[error("custom property cycle detected: {0}")]
    Cycle(String),
}
