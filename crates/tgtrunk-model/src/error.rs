//! Typed domain and port error enum shared across all library crates.

use thiserror::Error;

/// Error returned across `tgtrunk` library crates (converted to `anyhow` only in binaries).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TgTrunkError {
    #[error("invalid relative path '{path}': {reason}")]
    InvalidPath { path: String, reason: String },

    #[error("invalid sha256 digest '{value}': expected 64 hex characters")]
    InvalidSha256 { value: String },

    #[error("feature '{feature}' is not supported on OS '{os}'")]
    UnsupportedOs {
        os: &'static str,
        feature: &'static str,
    },

    #[error("transport error: {0}")]
    Transport(String),

    #[error("metadata error: {0}")]
    Metadata(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("filesystem error: {0}")]
    Filesystem(String),

    #[error("secret store error: {0}")]
    SecretStore(String),

    #[error("sha256 mismatch for '{rel_path}': expected {expected}, got {actual}")]
    HashMismatch {
        rel_path: String,
        expected: String,
        actual: String,
    },

    #[error("refusing to delete path outside staging directory: {path}")]
    UnsafeStagingPath { path: String },

    #[error("remote index unavailable: {0}")]
    IndexUnavailable(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid state: {0}")]
    InvalidState(String),

    #[error("background daemon version mismatch: running v{running}, expected v{expected}")]
    DaemonVersionMismatch { running: String, expected: String },

    #[error("background daemon unavailable: {0}")]
    DaemonUnavailable(String),

    #[error("transfer cancelled")]
    Cancelled,
}
