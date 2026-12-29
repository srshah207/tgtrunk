//! Single-instance OS advisory lockfile backed by stdlib `File::try_lock()`.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use tgtrunk_model::{DaemonHandshake, DaemonProtocolVersion, TgTrunkError};

pub const LOCK_FILE_NAME: &str = "tgtrunkd.lock";
const META_FILE_NAME: &str = "tgtrunkd.json";

/// Outcome of attempting to acquire `<data_dir>/tgtrunkd.lock`.
pub enum AcquireOutcome {
    Acquired(DaemonLock),
    AlreadyRunning(DaemonHandshake),
}

/// Held exclusive file lock ensuring only one `tgtrunkd` owns `TDLib` and `local.db`.
#[derive(Debug)]
pub struct DaemonLock {
    _file: File,
    path: PathBuf,
    meta_path: PathBuf,
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.meta_path);
    }
}

impl DaemonLock {
    /// Returns the lockfile path inside `data_dir`.
    pub fn path_in(data_dir: &Path) -> PathBuf {
        data_dir.join(LOCK_FILE_NAME)
    }

    /// Acquires the daemon lock exclusively, or returns the running owner's handshake metadata.
    pub fn acquire(data_dir: &Path, daemon_version: &str) -> Result<AcquireOutcome, TgTrunkError> {
        fs::create_dir_all(data_dir).map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
        let path = Self::path_in(data_dir);
        let meta_path = data_dir.join(META_FILE_NAME);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;

        match file.try_lock() {
            Ok(()) => {
                let info = DaemonHandshake {
                    protocol_version: DaemonProtocolVersion::CURRENT,
                    daemon_version: daemon_version.to_owned(),
                    pid: std::process::id(),
                };
                let json = serde_json::to_vec(&info)
                    .map_err(|err| TgTrunkError::InvalidState(err.to_string()))?;
                // Write sibling temp file and rename atomically so Windows mandatory locks and partial reads never collide.
                let tmp_path =
                    data_dir.join(format!("{META_FILE_NAME}.{}.tmp", std::process::id()));
                fs::write(&tmp_path, &json)
                    .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
                fs::rename(&tmp_path, &meta_path).map_err(|err| {
                    let _ = fs::remove_file(&tmp_path);
                    TgTrunkError::Filesystem(err.to_string())
                })?;
                Ok(AcquireOutcome::Acquired(Self {
                    _file: file,
                    path,
                    meta_path,
                }))
            }
            Err(TryLockError::WouldBlock) => {
                let owner = fs::read(&meta_path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<DaemonHandshake>(&bytes).ok())
                    .unwrap_or(DaemonHandshake {
                        protocol_version: DaemonProtocolVersion::CURRENT,
                        daemon_version: "unknown".to_owned(),
                        pid: 0,
                    });
                Ok(AcquireOutcome::AlreadyRunning(owner))
            }
            Err(TryLockError::Error(err)) => Err(TgTrunkError::Filesystem(err.to_string())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
