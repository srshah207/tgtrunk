//! Shared local-socket IPC crate (Windows named pipe / Unix domain socket).

mod client;
mod endpoint;
#[cfg(feature = "test-support")]
mod fake;
mod framing;
mod server;

pub use client::IpcDaemonClient;
pub use endpoint::{IpcEndpoint, resolve_ipc_endpoint};
#[cfg(feature = "test-support")]
pub use fake::FakeDaemonClient;
pub use framing::{MAX_FRAME_BYTES, read_frame, write_frame};
pub use server::{DaemonRequestHandler, IpcDaemonServer};
