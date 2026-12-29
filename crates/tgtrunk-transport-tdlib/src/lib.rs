//! `TDLib` `Transport` adapter backed by `tdlib-rs` with canonical staging-cache cleanup.

pub mod client;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use client::{
    TDLIB_LOG_VERBOSITY_LEVEL, ensure_tdlib_log_dir, sort_private_channels, tdlib_log_path,
    tdlib_stderr_log_path,
};
pub use client::{TdlibConfig, TdlibTransport};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use tdlib_rs::enums::{AuthenticationCodeType, AuthorizationState};
