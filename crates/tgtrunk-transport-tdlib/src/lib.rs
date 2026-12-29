//! TDLib `Transport` adapter backed by `tdlib-rs` with canonical staging-cache cleanup.

pub mod client;
pub mod hydration_broker;

pub use client::{TdlibConfig, TdlibTransport};
pub use hydration_broker::{
    DEFAULT_HYDRATION_CACHE_BYTES, DOWNLOAD_POLL_FALLBACK, DOWNLOAD_STALL_TIMEOUT, FileNotifiers,
    HydrationRequest, MAX_CONCURRENT_HYDRATIONS, PREFETCH_WINDOW_BYTES, RangeFetcher, ReaderLease,
    TdlibHydrationBroker, poll_range_until_covered,
};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use tdlib_rs::enums::AuthorizationState;
