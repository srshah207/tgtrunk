//! Per-OS user-scoped local socket endpoint resolution (named pipe on Windows, Unix socket on macOS/Linux).

use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use tgtrunk_model::TgTrunkError;

/// macOS limits `sockaddr_un.sun_path` to 104 bytes including the trailing NUL byte.
#[cfg(target_os = "macos")]
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 103;

/// Resolved local IPC endpoint for one OS user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEndpoint {
    #[cfg(target_os = "windows")]
    NamedPipe(String),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    UnixSocket(PathBuf),
}

impl IpcEndpoint {
    #[cfg(target_os = "windows")]
    pub fn from_test_name(name: String) -> Self {
        Self::NamedPipe(name)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn from_test_path(path: PathBuf) -> Self {
        Self::UnixSocket(path)
    }

    pub fn unix_socket_path(&self) -> Option<&Path> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let Self::UnixSocket(path) = self;
            return Some(path.as_path());
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            #[cfg(target_os = "windows")]
            Self::NamedPipe(name) => format!(r"\\.\pipe\{name}"),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Self::UnixSocket(path) => path.display().to_string(),
        }
    }
}

/// Resolves the deterministic user-scoped IPC endpoint for `tgtrunkd`.
pub fn resolve_ipc_endpoint(app_data_dir: &Path) -> Result<IpcEndpoint, TgTrunkError> {
    let mut hasher = Sha256::new();
    hasher.update(app_data_dir.to_string_lossy().as_bytes());
    let short_hash = &hex::encode(hasher.finalize())[..12];

    #[cfg(target_os = "windows")]
    {
        Ok(IpcEndpoint::NamedPipe(format!("tgtrunk-{short_hash}")))
    }

    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| app_data_dir.join("run"));
        let _ = short_hash;
        Ok(IpcEndpoint::UnixSocket(
            base.join("tgtrunk").join("tgtrunkd.sock"),
        ))
    }

    #[cfg(target_os = "macos")]
    {
        let _ = short_hash;
        let path = app_data_dir.join("run").join("tgtrunkd.sock");
        let len = path.to_string_lossy().len();
        if len > MAX_UNIX_SOCKET_PATH_BYTES {
            return Err(TgTrunkError::InvalidPath {
                path: path.display().to_string(),
                reason: format!(
                    "socket path exceeds macOS {MAX_UNIX_SOCKET_PATH_BYTES}-byte limit"
                ),
            });
        }
        Ok(IpcEndpoint::UnixSocket(path))
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = short_hash;
        Err(TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "local_ipc",
        })
    }
}
