//! Windowless background owner binary (`tgtrunkd`) serving local IPC for `TgTrunk` clients.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tgtrunk_daemon::log_rotation::{
    LOG_FILE_NAME, MAX_LOG_BYTES, MAX_ROTATED_FILES, RotatingLogFile,
};
use tgtrunk_daemon::{AcquireOutcome, CoordinatorDaemonBackend, DaemonLock, OsAutoStartRegistrar};
use tgtrunk_ipc::{DaemonRequestHandler, IpcDaemonClient, IpcDaemonServer, resolve_ipc_endpoint};
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
use tgtrunk_model::TgTrunkError;
use tgtrunk_store::SqliteWorkspaceStore;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

// Match Linux/macOS 8 MiB default stack for `tdlib-rs` deserializers.
const TOKIO_WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> Result<()> {
    // Handle --version / -V before touching app_data_dir, lockfile, or Tokio so CI smoke checks exit cleanly.
    if std::env::args()
        .nth(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("tgtrunkd {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(TOKIO_WORKER_STACK_BYTES)
        .build()
        .context("failed to start tgtrunkd async runtime")?;
    runtime.block_on(async_main())
}

fn app_data_dir() -> Result<PathBuf> {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        let dirs = directories::ProjectDirs::from("", "", "tgtrunk")
            .context("could not determine OS app data directory for tgtrunk")?;
        Ok(dirs.data_local_dir().to_path_buf())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err(TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "background daemon",
        }
        .into())
    }
}

fn init_logging(data_dir: &std::path::Path) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if let Ok(file) =
        RotatingLogFile::open(data_dir, LOG_FILE_NAME, MAX_LOG_BYTES, MAX_ROTATED_FILES)
    {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(Mutex::new(file))
            .with_ansi(false)
            .try_init();
    }
}

async fn async_main() -> Result<()> {
    let data_dir = app_data_dir()?;
    fs::create_dir_all(&data_dir)?;
    init_logging(&data_dir);

    let version = env!("CARGO_PKG_VERSION");
    let endpoint = resolve_ipc_endpoint(&data_dir)?;
    let _lock = match DaemonLock::acquire(&data_dir, version)? {
        AcquireOutcome::Acquired(lock) => lock,
        AcquireOutcome::AlreadyRunning(_) => {
            // Second spawn is idempotent: verify winner is reachable, then exit 0 cleanly.
            let _ = IpcDaemonClient::connect(endpoint, version).await;
            return Ok(());
        }
    };

    let db_path = data_dir.join("local.db");
    let ws = Arc::new(
        SqliteWorkspaceStore::open(&db_path)
            .with_context(|| format!("failed to open '{}'", db_path.display()))?,
    );
    let exe_path = std::env::current_exe().context("failed to locate tgtrunkd executable")?;
    let autostart = Arc::new(OsAutoStartRegistrar::new("TgTrunk", exe_path));
    let shutdown = CancellationToken::new();

    let backend = Arc::new(CoordinatorDaemonBackend::new(
        data_dir,
        version,
        ws,
        autostart,
        shutdown.clone(),
    ));
    let handler: Arc<dyn DaemonRequestHandler> =
        Arc::clone(&backend) as Arc<dyn DaemonRequestHandler>;
    let server = IpcDaemonServer::bind(endpoint, handler, shutdown.clone()).await?;

    let sig_cancel = shutdown.clone();
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        sig_cancel.cancel();
    });

    let boot = Arc::clone(&backend);
    tokio::spawn(async move {
        boot.bootstrap().await;
    });

    let res = server.run().await;
    backend.stop_services().await;
    res?;
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(sig) = term.as_mut() {
                    let _ = sig.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        unimplemented!(
            "shutdown signal handling not implemented on {}: M4+",
            std::env::consts::OS
        );
    }
}
