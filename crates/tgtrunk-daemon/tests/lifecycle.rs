//! Lifecycle tests for `tgtrunkd`: single-instance lockfile, stale socket recovery, and autostart.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tgtrunk_daemon::{AcquireOutcome, AutoStartRegistrar, DaemonLock, apply_autostart_preference};
use tgtrunk_model::{TgTrunkError, WorkspaceStore};
use tgtrunk_store::SqliteWorkspaceStore;

#[derive(Default)]
struct FakeAutoStart {
    enabled: Mutex<bool>,
    calls: Mutex<Vec<bool>>,
}

impl AutoStartRegistrar for FakeAutoStart {
    fn is_enabled(&self) -> Result<bool, TgTrunkError> {
        Ok(*self.enabled.lock().expect("lock"))
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), TgTrunkError> {
        *self.enabled.lock().expect("lock") = enabled;
        self.calls.lock().expect("lock").push(enabled);
        Ok(())
    }
}

#[test]
fn daemon_lock_blocks_second_instance_and_releases_on_drop() {
    let temp = tempfile::tempdir().expect("tempdir");
    let first = match DaemonLock::acquire(temp.path(), "0.1.0").expect("first acquire") {
        AcquireOutcome::Acquired(lock) => lock,
        AcquireOutcome::AlreadyRunning(_) => panic!("expected Acquired"),
    };

    match DaemonLock::acquire(temp.path(), "0.1.0").expect("second acquire") {
        AcquireOutcome::AlreadyRunning(hs) => {
            assert_eq!(hs.daemon_version, "0.1.0");
            assert_eq!(hs.pid, std::process::id());
        }
        AcquireOutcome::Acquired(_) => panic!("expected AlreadyRunning while lock is held"),
    }

    drop(first);
    assert!(matches!(
        DaemonLock::acquire(temp.path(), "0.2.0").expect("re-acquire after drop"),
        AcquireOutcome::Acquired(_)
    ));
}

#[test]
fn autostart_toggle_updates_registrar_and_sqlite_preference() {
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
    let registrar = FakeAutoStart::default();

    assert!(ws.load_ui_preferences().expect("defaults").start_at_login);
    let enabled = apply_autostart_preference(ws.as_ref(), &registrar, false).expect("disable");
    assert!(!enabled);
    assert!(!registrar.is_enabled().expect("is_enabled"));
    assert!(!ws.load_ui_preferences().expect("reloaded").start_at_login);
    assert_eq!(*registrar.calls.lock().expect("lock"), vec![false]);

    let reenabled = apply_autostart_preference(ws.as_ref(), &registrar, true).expect("enable");
    assert!(reenabled);
    assert!(ws.load_ui_preferences().expect("reloaded").start_at_login);
    assert_eq!(*registrar.calls.lock().expect("lock"), vec![false, true]);
}

#[tokio::test]
async fn shutdown_releases_daemon_lock_within_timeout() {
    let temp = tempfile::tempdir().expect("tempdir");
    let lock = match DaemonLock::acquire(temp.path(), "0.1.0").expect("acquire") {
        AcquireOutcome::Acquired(l) => l,
        AcquireOutcome::AlreadyRunning(_) => panic!("expected Acquired"),
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let task_cancel = cancel.clone();
    let handle = tokio::spawn(async move {
        let _guard = lock;
        task_cancel.cancelled().await;
    });
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("daemon task exited")
        .expect("join ok");
    assert!(matches!(
        DaemonLock::acquire(temp.path(), "0.1.0").expect("re-acquire"),
        AcquireOutcome::Acquired(_)
    ));
}
