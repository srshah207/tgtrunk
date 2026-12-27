//! TDLib `Transport` adapter backed by `tdlib-rs` with canonical staging-cache cleanup.

pub mod client;

pub use client::{TdlibConfig, TdlibTransport};
