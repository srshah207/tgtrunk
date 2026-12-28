//! Per-OS user-scoped local socket endpoint resolution (named pipe on Windows, Unix socket on macOS/Linux).

use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use tgtrunk_model::TgTrunkError;

/// macOS `sockaddr_un.sun_path` holds 104 bytes including NUL; Linux holds 108 bytes including NUL.
#[cfg(target_os = "macos")]
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 103;
#[cfg(target_os = "linux")]
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 107;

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
    if let Some(user) = std::env::var_os("USERNAME").or_else(|| std::env::var_os("USER")) {
        hasher.update(b":");
        hasher.update(user.to_string_lossy().as_bytes());
    }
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
        let path = base
            .join("tgtrunk")
            .join(format!("tgtrunkd-{short_hash}.sock"));
        validate_unix_path_len(&path, MAX_UNIX_SOCKET_PATH_BYTES, "Linux")?;
        Ok(IpcEndpoint::UnixSocket(path))
    }

    #[cfg(target_os = "macos")]
    {
        let path = app_data_dir
            .join("run")
            .join(format!("tgtrunkd-{short_hash}.sock"));
        validate_unix_path_len(&path, MAX_UNIX_SOCKET_PATH_BYTES, "macOS")?;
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

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn validate_unix_path_len(
    path: &Path,
    max_bytes: usize,
    os_label: &str,
) -> Result<(), TgTrunkError> {
    if path.to_string_lossy().len() > max_bytes {
        return Err(TgTrunkError::InvalidPath {
            path: path.display().to_string(),
            reason: format!("socket path exceeds {os_label} {max_bytes}-byte limit"),
        });
    }
    Ok(())
}
