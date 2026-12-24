use std::path::PathBuf;

/// Errors returned by Lithium components.
#[derive(Debug, thiserror::Error)]
pub enum LithiumError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("authentication required")]
    Unauthorized,
    #[error("permission denied: {0}")]
    Forbidden(String),
    #[error("database error: {0}")]
    Database(String),
    #[error("i/o error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("i/o error: {0}")]
    PlainIo(std::io::Error),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("build error: {0}")]
    Build(String),
    #[error("privileged helper error: {0}")]
    Privileged(String),
    #[error("serialization error: {0}")]
    Serialization(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl LithiumError {
    /// HTTP status code that maps to this error class.
    pub fn status_code(&self) -> u16 {
        match self {
            Self::Invalid(_) | Self::Config(_) => 400,
            Self::Unauthorized => 401,
            Self::Forbidden(_) | Self::Privileged(_) => 403,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::Database(_) | Self::Io { .. } | Self::PlainIo(_) | Self::Internal(_) => 500,
            Self::Runtime(_) | Self::Build(_) | Self::Serialization(_) => 422,
        }
    }

    /// Short machine-readable code for API responses.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "config_error",
            Self::Invalid(_) => "invalid_input",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden(_) => "forbidden",
            Self::Database(_) => "database_error",
            Self::Io { .. } | Self::PlainIo(_) => "io_error",
            Self::Runtime(_) => "runtime_error",
            Self::Build(_) => "build_error",
            Self::Privileged(_) => "privileged_error",
            Self::Serialization(_) => "serialization_error",
            Self::Internal(_) => "internal_error",
        }
    }
}

impl From<serde_json::Error> for LithiumError {
    fn from(value: serde_json::Error) -> Self {
        Self::Serialization(value.to_string())
    }
}

impl From<rusqlite::Error> for LithiumError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Database(value.to_string())
    }
}

impl From<std::io::Error> for LithiumError {
    fn from(value: std::io::Error) -> Self {
        Self::PlainIo(value)
    }
}

/// Result alias used across the workspace.
pub type Result<T> = std::result::Result<T, LithiumError>;
