//! TDLib `Transport` adapter backed by `tdlib-rs` with canonical staging-cache cleanup.

pub mod client;

pub use client::{
    TdlibConfig, TdlibTransport, map_message, map_update, remove_validated_staged_file,
    validate_staging_path,
};
