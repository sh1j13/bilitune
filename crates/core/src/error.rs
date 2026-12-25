use thiserror::Error;

#[derive(Debug, Error)]
pub enum BiliError {
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("not authenticated: {0}")]
    NotAuthenticated(String),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("busy: {0}")]
    Busy(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("upstream error: {0}")]
    Upstream(String),

    #[error("risk control triggered: {0}")]
    RiskControl(String),

    #[error("charge-only preview: {0}")]
    ChargeOnlyPreview(String),

    #[error("playback error: {0}")]
    Playback(String),

    #[error("keyring error: {0}")]
    Keyring(String),

    #[error("config error: {0}")]
    Config(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, BiliError>;
