//! TDLib `Transport` adapter backed by `tdlib-rs` with canonical staging-cache cleanup.

pub mod client;

pub use client::{TdlibConfig, TdlibTransport};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use tdlib_rs::enums::{AuthenticationCodeType, AuthorizationState};
