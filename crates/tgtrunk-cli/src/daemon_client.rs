//! Thin-client IPC connection, detached `tgtrunkd` launch, and safe update handoff helpers.

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tgtrunk_ipc::{IpcDaemonClient, resolve_ipc_endpoint};
#[cfg(test)]
use tgtrunk_model::SyncDaemonClient;
use tgtrunk_model::TgTrunkError;

pub const DAEMON_LOCK_FILE_NAME: &str = "tgtrunkd.lock";
pub const DAEMON_STOP_TIMEOUT: Duration = Duration::from_secs(10);
const DAEMON_SPAWN_TIMEOUT: Duration = Duration::from_secs(10);
const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Returns the platform binary name for the background owner daemon.
pub fn daemon_executable_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "tgtrunkd.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "tgtrunkd"
    }
}

/// Returns `<data_dir>/tgtrunkd.lock`.
pub fn daemon_lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DAEMON_LOCK_FILE_NAME)
}

/// Acquires `tgtrunkd.lock` exclusively for direct owners (`tgtrunk tui`) to block dual-owner DB/TDLib opens.
pub fn acquire_exclusive_daemon_lock(data_dir: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create '{}'", data_dir.display()))?;
    let lock_path = daemon_lock_path(data_dir);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("failed to open lockfile '{}'", lock_path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!(
                "tgtrunkd is running and owns local.db; run `tgtrunk daemon stop` first or use `tgtrunk sync`/`watch`/`status`"
            );
        }
        Err(std::fs::TryLockError::Error(err)) => {
            bail!("failed locking '{}': {err}", lock_path.display());
        }
    }
}

/// Returns `true` when `tgtrunkd.lock` is currently held by another process (even before IPC binds).
pub fn is_daemon_lock_held(data_dir: &Path) -> Result<bool> {
    let lock_path = daemon_lock_path(data_dir);
    let file = match OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            bail!(
                "failed to inspect lockfile '{}': {err}",
                lock_path.display()
            );
        }
    };
    match file.try_lock() {
        Ok(()) => {
            drop(file);
            Ok(false)
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(err)) => {
            bail!("failed checking lockfile '{}': {err}", lock_path.display());
        }
    }
}

/// Connects to an already-running `tgtrunkd` without spawning one.
pub async fn try_connect_running_daemon(
    data_dir: &Path,
) -> Result<Option<IpcDaemonClient>, TgTrunkError> {
    let endpoint = resolve_ipc_endpoint(data_dir)?;
    match IpcDaemonClient::connect(endpoint, env!("CARGO_PKG_VERSION")).await {
        Ok(client) => Ok(Some(client)),
        Err(TgTrunkError::DaemonUnavailable(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Spawns sibling `tgtrunkd` detached from this terminal session and process group.
pub fn spawn_detached_daemon(install_dir: &Path) -> Result<std::process::Child> {
    let daemon_path = install_dir.join(daemon_executable_name());
    if !daemon_path.is_file() {
        bail!(
            "background daemon binary '{}' was not found beside tgtrunk",
            daemon_path.display()
        );
    }
    let mut cmd = Command::new(&daemon_path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP so closing the terminal never stops tgtrunkd.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::process::CommandExt;
        // Own process group so Ctrl+C in `tgtrunk watch` never terminates `tgtrunkd`.
        cmd.process_group(0);
    }
    cmd.spawn()
        .with_context(|| format!("failed to launch '{}'", daemon_path.display()))
}

/// Connects to `tgtrunkd`, or spawns the sibling binary and polls handshake up to 10s.
pub async fn connect_or_spawn_daemon(
    data_dir: &Path,
    mut on_status: impl FnMut(&str),
) -> Result<IpcDaemonClient> {
    if let Some(client) = try_connect_running_daemon(data_dir).await? {
        return Ok(client);
    }
    on_status("Starting background sync...");
    let exe_path = std::env::current_exe().context("failed to locate tgtrunk executable")?;
    let install_dir = exe_path
        .parent()
        .context("current executable has no parent directory")?;
    let mut child = spawn_detached_daemon(install_dir)?;

    let endpoint = resolve_ipc_endpoint(data_dir)?;
    let deadline = Instant::now() + DAEMON_SPAWN_TIMEOUT;
    loop {
        match IpcDaemonClient::connect(endpoint.clone(), env!("CARGO_PKG_VERSION")).await {
            Ok(client) => return Ok(client),
            Err(TgTrunkError::DaemonVersionMismatch { running, expected }) => {
                return Err(TgTrunkError::DaemonVersionMismatch { running, expected }.into());
            }
            Err(_) => {
                if let Ok(Some(status)) = child.try_wait() {
                    bail!("background sync daemon exited early ({status})");
                }
                if Instant::now() >= deadline {
                    bail!(
                        "background sync daemon did not start within {}s",
                        DAEMON_SPAWN_TIMEOUT.as_secs()
                    );
                }
                tokio::time::sleep(DAEMON_POLL_INTERVAL).await;
            }
        }
    }
}

/// Polls until `tgtrunkd.lock` is released or missing; tolerates TOCTOU deletion between checks.
pub fn wait_for_lock_release(lock_path: &Path, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let file = match OpenOptions::new().read(true).write(true).open(lock_path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                bail!(
                    "failed to inspect lockfile '{}': {err}",
                    lock_path.display()
                );
            }
        };
        match file.try_lock() {
            Ok(()) => {
                drop(file);
                return Ok(());
            }
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(DAEMON_POLL_INTERVAL);
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                bail!(
                    "tgtrunkd lockfile '{}' stayed held after {}s; aborting swap",
                    lock_path.display(),
                    timeout.as_secs()
                );
            }
            Err(std::fs::TryLockError::Error(err)) => {
                bail!("failed checking lockfile '{}': {err}", lock_path.display());
            }
        }
    }
}

/// Requests graceful daemon shutdown and waits until `tgtrunkd.lock` is released.
#[cfg(test)]
pub async fn stop_daemon_before_swap(
    client: &dyn SyncDaemonClient,
    lock_path: &Path,
    timeout: Duration,
) -> Result<()> {
    client
        .shutdown_for_update()
        .await
        .context("failed to request tgtrunkd shutdown before swap")?;
    let path = lock_path.to_path_buf();
    tokio::task::spawn_blocking(move || wait_for_lock_release(&path, timeout))
        .await
        .context("lock release waiter task failed")?
}

/// Stops any running `tgtrunkd` even across version mismatch, returning `true` if one was stopped.
pub async fn stop_running_daemon_any_version(data_dir: &Path, timeout: Duration) -> Result<bool> {
    stop_running_daemon_any_version_inner(data_dir, timeout, false).await
}

/// Stops an external `tgtrunkd` without deadlocking when the caller itself holds `tgtrunkd.lock`.
pub async fn stop_external_daemon_any_version(data_dir: &Path, timeout: Duration) -> Result<bool> {
    stop_running_daemon_any_version_inner(data_dir, timeout, true).await
}

async fn stop_running_daemon_any_version_inner(
    data_dir: &Path,
    timeout: Duration,
    caller_holds_lock: bool,
) -> Result<bool> {
    let endpoint = resolve_ipc_endpoint(data_dir)?;
    let lock_path = daemon_lock_path(data_dir);
    let stopped_via_ipc = match IpcDaemonClient::send_shutdown_ignoring_version(&endpoint).await {
        Ok(()) => true,
        Err(TgTrunkError::DaemonUnavailable(_)) => false,
        Err(err) => return Err(err.into()),
    };
    let should_wait = stopped_via_ipc || (!caller_holds_lock && is_daemon_lock_held(data_dir)?);
    if should_wait {
        let path = lock_path.clone();
        tokio::task::spawn_blocking(move || wait_for_lock_release(&path, timeout))
            .await
            .context("lock release waiter task failed")??;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::thread;

    use tgtrunk_ipc::FakeDaemonClient;

    use super::*;

    #[test]
    fn daemon_executable_name_matches_target_os() {
        let expected = if cfg!(target_os = "windows") {
            "tgtrunkd.exe"
        } else {
            "tgtrunkd"
        };
        assert_eq!(daemon_executable_name(), expected);
    }

    #[test]
    fn daemon_lock_path_joins_lock_filename() {
        let dir = Path::new("data");
        assert_eq!(daemon_lock_path(dir), dir.join("tgtrunkd.lock"));
    }

    #[tokio::test]
    async fn try_connect_running_daemon_returns_none_without_spawning_when_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let client = try_connect_running_daemon(dir.path())
            .await
            .expect("absent daemon must return Ok(None)");
        assert!(client.is_none());
        assert!(!is_daemon_lock_held(dir.path()).expect("lock check"));
        assert!(
            !daemon_lock_path(dir.path()).exists(),
            "must not spawn or create a lockfile when probing"
        );
    }

    #[test]
    fn wait_for_lock_release_succeeds_when_lock_file_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        wait_for_lock_release(&daemon_lock_path(dir.path()), Duration::from_millis(50))
            .expect("missing lockfile counts as released");
    }

    #[tokio::test]
    async fn stop_daemon_before_swap_sends_shutdown_and_waits_for_lock_release() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = daemon_lock_path(dir.path());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .expect("create lockfile");
        file.try_lock().expect("hold exclusive lock");
        assert!(is_daemon_lock_held(dir.path()).expect("lock held"));

        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            drop(file);
        });

        let fake = FakeDaemonClient::new(env!("CARGO_PKG_VERSION"));
        stop_daemon_before_swap(&fake, &lock_path, Duration::from_secs(2))
            .await
            .expect("must succeed once lock is released");
        releaser.join().expect("join releaser");
        assert_eq!(fake.shutdown_calls().await, 1);
    }

    #[tokio::test]
    async fn stop_daemon_before_swap_refuses_swap_while_lock_stays_held() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = daemon_lock_path(dir.path());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .expect("create lockfile");
        file.try_lock().expect("hold exclusive lock");

        let fake = FakeDaemonClient::new(env!("CARGO_PKG_VERSION"));
        let err = stop_daemon_before_swap(&fake, &lock_path, Duration::from_millis(120))
            .await
            .expect_err("must refuse swap while lock stays held");
        assert_eq!(fake.shutdown_calls().await, 1);
        assert!(
            err.to_string().to_ascii_lowercase().contains("lock"),
            "error should mention lock: {err}"
        );
        drop(file);
    }

    #[test]
    fn acquire_exclusive_daemon_lock_fails_while_held_and_succeeds_after_drop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let held = acquire_exclusive_daemon_lock(dir.path()).expect("first lock succeeds");
        let err = acquire_exclusive_daemon_lock(dir.path())
            .expect_err("second lock must fail while tgtrunkd or TUI holds lock");
        assert!(err.to_string().contains("tgtrunkd"));
        drop(held);
        let reacquired =
            acquire_exclusive_daemon_lock(dir.path()).expect("lock succeeds after release");
        drop(reacquired);
    }

    #[tokio::test]
    async fn daemon_lock_stays_held_across_await_until_guard_drops() {
        let dir = tempfile::tempdir().expect("tempdir");
        {
            let _owner_lock = acquire_exclusive_daemon_lock(dir.path()).expect("acquire");
            tokio::task::yield_now().await;
            assert!(is_daemon_lock_held(dir.path()).expect("check held"));
        }
        assert!(!is_daemon_lock_held(dir.path()).expect("check released"));
    }

    #[tokio::test]
    async fn stop_external_daemon_any_version_does_not_wait_on_caller_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _tui_lock = acquire_exclusive_daemon_lock(dir.path()).expect("tui lock");
        let stopped = stop_external_daemon_any_version(dir.path(), Duration::from_millis(200))
            .await
            .expect("must not deadlock on caller lock");
        assert!(!stopped);
    }
}
