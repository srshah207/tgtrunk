//! Background owner daemon library hosting `tgtrunkd`'s lockfile, autostart, and coordinator backend.

mod autostart;
mod backend;
mod lockfile;
pub mod log_rotation;
pub mod macos_mount;
pub mod mount_worker;

pub use autostart::{AutoStartRegistrar, OsAutoStartRegistrar, apply_autostart_preference};
pub use backend::{CoordinatorDaemonBackend, DaemonCoordinator, KEYRING_SERVICE, SystemClock};
pub use lockfile::{AcquireOutcome, DaemonLock, LOCK_FILE_NAME};
