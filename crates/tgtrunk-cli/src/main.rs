//! Thin M1 CLI consumer over `tgtrunk-engine`.

mod daemon_client;
mod release_updater;
mod tui;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use indicatif::{HumanBytes, MultiProgress, ProgressBar, ProgressStyle};
use tgtrunk_engine::SyncSummary;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_engine::{EngineConfig, MultiBindingCoordinator};
use tgtrunk_fs::{EchoGuard, LocalFs};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_meta::LoroMetadataStore;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
use tgtrunk_model::TgTrunkError;
use tgtrunk_model::{
    AppState as StoredAppState, BindingEvent, BindingId, BindingStatus, ChannelId, ChannelRecord,
    DeletePolicy, DeviceId, FileSystem, LocalStore, SyncBinding, SyncEvent, SyncMode, SyncSide,
    WorkspaceStore, strip_verbatim_prefix,
};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_model::{Clock, MetadataStore, SnapshotCaptionV1, TgTrunkError, Transport};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_secrets::{KEY_API_HASH, KEY_API_ID, KeyringSecretStore, get_or_create_tdlib_db_key};
use tgtrunk_store::{SqliteLocalStore, SqliteWorkspaceStore};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_transport_tdlib::{TdlibConfig, TdlibTransport};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

// Match Linux/macOS 8 MiB default stack for `tdlib-rs` `Chat`/`Message`/`Update` deserializers.
const TOKIO_WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const KEYRING_SERVICE: &str = "tgtrunk";
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const AUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(60);
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const TELEGRAM_APPS_URL: &str = "https://my.telegram.org/apps";
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const MAX_AUTH_ATTEMPTS: usize = 3;
const UNTITLED_CHANNEL_TITLE: &str = "Untitled channel";

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
type FsFactory = Box<dyn Fn(&Path) -> Arc<dyn FileSystem> + Send + Sync>;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
type MetaFactory = Box<dyn Fn() -> Result<Arc<dyn MetadataStore>, TgTrunkError> + Send + Sync>;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
type CliCoordinator = MultiBindingCoordinator<
    TdlibTransport,
    SqliteWorkspaceStore,
    SystemClock,
    FsFactory,
    MetaFactory,
>;

#[derive(Debug, Parser)]
#[command(
    name = "tgtrunk",
    version,
    about = "Two-way folder sync over a private Telegram channel"
)]
struct Cli {
    /// Restore the previous executable and `TDLib` bundle from the update backup
    #[arg(long)]
    rollback: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
enum Command {
    /// Launch the interactive live terminal dashboard
    Tui {
        /// Preview Onboarding steps 1-3 with sample channels (no writes to keychain or local.db)
        #[arg(long, hide = true)]
        preview_onboarding: bool,
    },
    /// Save Telegram API credentials and sign in
    Login,
    /// Create or select the private Telegram sync channel
    Channel {
        /// Create a new private Telegram channel with this title
        #[arg(long, conflicts_with = "select")]
        create: Option<String>,
        /// Select an existing Telegram channel ID
        #[arg(long, allow_hyphen_values = true)]
        select: Option<i64>,
    },
    /// Bind a local folder to a Telegram channel
    Init {
        /// Path to an existing local directory
        folder: PathBuf,
        /// Target Telegram channel ID (defaults to the sole or most recently seen channel)
        #[arg(long, allow_hyphen_values = true)]
        channel: Option<i64>,
    },
    /// Run a single two-way sync pass across active bindings (or one binding)
    Sync {
        /// Sync only this binding UUID
        #[arg(long)]
        binding: Option<BindingId>,
    },
    /// Continuously watch local and remote changes until Ctrl+C
    Watch,
    /// Show configured bindings, channels, checkpoints, and pending jobs
    Status,
    /// Manage the background tgtrunkd sync daemon
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Manage virtual-mount bindings inside `~/TgTrunk`
    Mount {
        #[command(subcommand)]
        action: MountAction,
    },
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
enum MountAction {
    /// Mount a Telegram channel (or subfolder) on demand without a duplicate local folder
    Add {
        /// Telegram channel ID to mount inside the virtual drive
        #[arg(allow_hyphen_values = true)]
        channel: i64,
        /// Optional subfolder prefix inside the channel
        #[arg(long)]
        prefix: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum AutostartMode {
    On,
    Off,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
enum DaemonAction {
    /// Start the background tgtrunkd daemon
    Start,
    /// Stop the running background tgtrunkd daemon
    Stop,
    /// Show background tgtrunkd status
    Status,
    /// Restart the background tgtrunkd daemon
    Restart,
    /// Enable or disable starting tgtrunkd at login
    Autostart {
        #[arg(value_enum)]
        mode: AutostartMode,
    },
}

fn now_unix() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
struct SystemClock;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        now_unix()
    }
}

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(TOKIO_WORKER_STACK_BYTES)
        .build()
        .context("failed to start async runtime")?;
    runtime.block_on(async_main())
}

/// Routes bare `tgtrunk` to the TUI on interactive TTYs and prints help when piped.
fn resolve_default_command(command: Option<Command>, is_tty: bool) -> Option<Command> {
    match command {
        Some(cmd) => Some(cmd),
        None if is_tty => Some(Command::Tui {
            preview_onboarding: false,
        }),
        None => None,
    }
}

async fn async_main() -> Result<()> {
    let cli = Cli::parse();
    if cli.rollback {
        return run_rollback_command().await;
    }
    let Some(command) = resolve_default_command(
        cli.command,
        io::stdin().is_terminal() && io::stdout().is_terminal(),
    ) else {
        Cli::command()
            .print_help()
            .context("failed to print CLI help")?;
        println!();
        return Ok(());
    };

    let data_dir = app_data_dir()?;
    fs::create_dir_all(&data_dir).with_context(|| {
        format!(
            "failed to create app data directory '{}'",
            data_dir.display()
        )
    })?;
    if matches!(command, Command::Tui { .. })
        && let Some(exit_code) = maybe_redirect_tui_stderr(&data_dir)?
    {
        std::process::exit(exit_code);
    }
    init_tracing(matches!(command, Command::Tui { .. }), &data_dir);

    match command {
        Command::Tui { preview_onboarding } => {
            if preview_onboarding {
                tui::run_tui_preview_onboarding(CancellationToken::new()).await
            } else {
                run_tui_command(&data_dir).await
            }
        }
        Command::Login => run_login_command(&data_dir, false).await,
        Command::Channel { create, select } => {
            run_channel_command(&data_dir, create, select, false).await
        }
        Command::Init { folder, channel } => {
            run_init_command(&data_dir, &folder, channel, false).map(|_| ())
        }
        Command::Sync { binding } => run_sync_command(&data_dir, binding).await,
        Command::Watch => run_watch_command(&data_dir).await,
        Command::Status => run_status_command(&data_dir).await,
        Command::Daemon { action } => run_daemon_command(&data_dir, action).await,
        Command::Mount { action } => run_mount_command(&data_dir, action).await,
    }
}

async fn run_mount_command(data_dir: &Path, action: MountAction) -> Result<()> {
    match action {
        MountAction::Add { channel, prefix } => {
            let remote_prefix = prefix
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(tgtrunk_model::RelPath::parse)
                .transpose()
                .context("invalid --prefix path")?;
            let channel_id = ChannelId::new(channel);
            if let Some(client) = daemon_client::try_connect_running_daemon(data_dir).await? {
                use tgtrunk_model::SyncDaemonClient;
                let draft = tgtrunk_model::BindingDraft {
                    local_root: None,
                    channel_id,
                    channel_title: "Untitled channel".to_owned(),
                    remote_prefix,
                    mode: SyncMode::OnDemand,
                    delete_policy: DeletePolicy::KeepRemote,
                };
                let binding = client.create_binding(draft).await?;
                println!(
                    "Added virtual mount binding {} (published to live TgTrunk mount).",
                    binding.binding_id
                );
                return Ok(());
            }
            if daemon_client::is_daemon_lock_held(data_dir)? {
                bail!("tgtrunkd is starting up and holds local.db; retry in a moment");
            }
            let ws = SqliteWorkspaceStore::open(&local_db_path(data_dir))
                .context("failed to open local.db")?;
            if ws.get_channel(channel_id)?.is_none() {
                ws.upsert_channel(&ChannelRecord {
                    channel_id,
                    title: "Untitled channel".to_owned(),
                    checkpoint_msg_id: None,
                    last_loro_vv: None,
                    last_snapshot_edit_date: 0,
                    last_seen_at: Some(now_unix()),
                })?;
            }
            let binding = SyncBinding {
                binding_id: BindingId::new(),
                channel_id,
                local_root: None,
                remote_prefix,
                sync_mode: SyncMode::OnDemand,
                delete_policy: DeletePolicy::KeepRemote,
                paused: false,
                created_at: now_unix(),
            };
            ws.create_mount_only_binding(&binding)?;
            println!(
                "Added virtual mount binding {}. Next: run `tgtrunk daemon start`.",
                binding.binding_id
            );
            Ok(())
        }
    }
}

async fn run_daemon_command(data_dir: &Path, action: DaemonAction) -> Result<()> {
    use tgtrunk_model::SyncDaemonClient;

    match action {
        DaemonAction::Start => {
            let client =
                daemon_client::connect_or_spawn_daemon(data_dir, |msg| println!("{msg}")).await?;
            let status = client.status().await?;
            println!(
                "tgtrunkd v{} running (pid {}, {:?}).",
                status.daemon_version, status.pid, status.health
            );
            Ok(())
        }
        DaemonAction::Stop => {
            if daemon_client::stop_running_daemon_any_version(
                data_dir,
                daemon_client::DAEMON_STOP_TIMEOUT,
            )
            .await?
            {
                println!("tgtrunkd stopped.");
            } else {
                println!("tgtrunkd is not running.");
            }
            Ok(())
        }
        DaemonAction::Status => {
            match daemon_client::try_connect_running_daemon(data_dir).await {
                Ok(Some(client)) => {
                    let st = client.status().await?;
                    println!(
                        "tgtrunkd v{} running (pid {}, {:?}, autostart: {}).",
                        st.daemon_version,
                        st.pid,
                        st.health,
                        if st.autostart_enabled { "on" } else { "off" }
                    );
                }
                Ok(None) if daemon_client::is_daemon_lock_held(data_dir)? => {
                    println!("tgtrunkd is starting up (lock held).");
                }
                Ok(None) => println!("tgtrunkd is stopped."),
                Err(TgTrunkError::DaemonVersionMismatch { running, expected }) => {
                    println!(
                        "tgtrunkd v{running} running (CLI expects v{expected}); run `tgtrunk daemon restart`."
                    );
                }
                Err(err) => return Err(err.into()),
            }
            Ok(())
        }
        DaemonAction::Restart => {
            let _ = daemon_client::stop_running_daemon_any_version(
                data_dir,
                daemon_client::DAEMON_STOP_TIMEOUT,
            )
            .await?;
            let client =
                daemon_client::connect_or_spawn_daemon(data_dir, |msg| println!("{msg}")).await?;
            let st = client.status().await?;
            println!(
                "tgtrunkd v{} restarted (pid {}).",
                st.daemon_version, st.pid
            );
            Ok(())
        }
        DaemonAction::Autostart { mode } => {
            let enabled = matches!(mode, AutostartMode::On);
            match daemon_client::try_connect_running_daemon(data_dir).await {
                Ok(Some(client)) => {
                    let saved = client.set_autostart(enabled).await?;
                    println!(
                        "Start at login is now {}.",
                        if saved { "on" } else { "off" }
                    );
                }
                Ok(None) => {
                    let db_path = local_db_path(data_dir);
                    let ws = SqliteWorkspaceStore::open(&db_path)
                        .with_context(|| format!("failed to open '{}'", db_path.display()))?;
                    let mut prefs = ws.load_ui_preferences()?;
                    prefs.start_at_login = enabled;
                    ws.save_ui_preferences(&prefs)?;
                    println!(
                        "Saved start_at_login = {}; run `tgtrunk daemon start` to apply OS startup registration.",
                        if enabled { "on" } else { "off" }
                    );
                }
                Err(err) => return Err(err.into()),
            }
            Ok(())
        }
    }
}

async fn run_rollback_command() -> Result<()> {
    let exe_path = std::env::current_exe().context("failed to locate current executable")?;
    let install_dir = exe_path
        .parent()
        .context("current executable has no parent directory")?;
    let backup_dir = release_updater::backup_dir_for(install_dir);
    let data_dir = app_data_dir()?;
    let was_running = daemon_client::stop_running_daemon_any_version(
        &data_dir,
        daemon_client::DAEMON_STOP_TIMEOUT,
    )
    .await?;
    release_updater::rollback_from_backup(install_dir, &backup_dir)?;
    if was_running {
        let _ = daemon_client::spawn_detached_daemon(install_dir);
    }
    println!(
        "Restored previous version into '{}' from '{}'.",
        display_path(install_dir),
        display_path(&backup_dir)
    );
    Ok(())
}

fn app_data_dir() -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        desktop_project_data_dir()
    }
    #[cfg(target_os = "macos")]
    {
        desktop_project_data_dir()
    }
    #[cfg(target_os = "linux")]
    {
        desktop_project_data_dir()
    }
    #[cfg(any(
        target_os = "android",
        target_os = "ios",
        not(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "android",
            target_os = "ios"
        ))
    ))]
    {
        // M4+: Tauri app_data_dir() / native container.
        Err(TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "app data directory",
        }
        .into())
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn desktop_project_data_dir() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "tgtrunk")
        .context("could not determine OS app data directory for tgtrunk")?;
    Ok(dirs.data_local_dir().to_path_buf())
}

const TUI_STDERR_REDIRECT_ENV: &str = "TGTRUNK_TUI_STDERR_REDIRECTED";
const MAX_TUI_STDERR_LOG_BYTES: u64 = 10 * 1024 * 1024;

fn open_tui_stderr_log(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let truncate = fs::metadata(path).is_ok_and(|m| m.len() >= MAX_TUI_STDERR_LOG_BYTES);
    OpenOptions::new()
        .create(true)
        .write(true)
        .append(!truncate)
        .truncate(truncate)
        .open(path)
}

fn build_tui_stderr_reexec_command(
    exe: &Path,
    args: &[std::ffi::OsString],
    stderr_file: fs::File,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .env(TUI_STDERR_REDIRECT_ENV, "1")
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::from(stderr_file));
    cmd
}

// GOTCHA: `tdlib-rs 1.4.0` omits `td_execute` and workspace forbids `unsafe`, so re-exec TUI with
// OS-level `stderr` piped to `tdlib-stderr.log` before TDLib creates any client or prints logs.
fn maybe_redirect_tui_stderr(data_dir: &Path) -> Result<Option<i32>> {
    if std::env::var_os(TUI_STDERR_REDIRECT_ENV).is_some()
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
    {
        return Ok(None);
    }
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    let log_path =
        tgtrunk_transport_tdlib::tdlib_stderr_log_path(&data_dir.join("tdlib").join("db"));
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    let log_path = data_dir.join("tdlib").join("tdlib-stderr.log");
    let stderr_file = open_tui_stderr_log(&log_path)
        .with_context(|| format!("failed to open TUI stderr log '{}'", log_path.display()))?;
    let exe = std::env::current_exe().context("failed to locate current executable")?;
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut cmd = build_tui_stderr_reexec_command(&exe, &args, stderr_file);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::process::CommandExt;
        return Err(cmd.exec()).context("failed to re-exec TUI with redirected stderr");
    }
    #[cfg(target_os = "windows")]
    {
        let status = cmd
            .status()
            .context("failed to launch TUI process with redirected stderr")?;
        Ok(Some(status.code().unwrap_or(1)))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = cmd;
        Err(anyhow::anyhow!(
            "unsupported OS '{}' for TUI stderr re-exec (M4+)",
            std::env::consts::OS
        ))
    }
}

fn init_tracing(is_tui: bool, data_dir: &Path) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if is_tui {
        // Route logs to disk so tracing output never corrupts the alternate screen buffer.
        let log_path = data_dir.join("tgtrunk.log");
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(log_path) {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(Mutex::new(file))
                .with_ansi(false)
                .try_init();
        }
        return;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .without_time()
        .try_init();
}

fn local_db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("local.db")
}

pub(crate) fn display_binding_root(root: Option<&Path>) -> String {
    root.map_or_else(|| "TgTrunk mount".to_owned(), display_path)
}

pub(crate) fn default_mount_root() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().join(tgtrunk_model::DEFAULT_MOUNT_DIR_NAME))
}

/// Resolves an openable filesystem path for a binding (never returns the `"TgTrunk mount"` label).
pub(crate) fn binding_open_target(root: Option<&Path>) -> Option<String> {
    match root {
        Some(path) => Some(display_path(path)),
        None => default_mount_root().map(|p| display_path(&p)),
    }
}

fn display_path(path: &Path) -> String {
    strip_verbatim_prefix(path.to_path_buf())
        .display()
        .to_string()
}

fn default_app_state() -> StoredAppState {
    StoredAppState {
        device_id: DeviceId::new(),
        channel_id: None,
        sync_root: None,
        checkpoint_msg_id: None,
        last_loro_vv: None,
        last_snapshot_edit_date: 0,
        paused: false,
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn peer_id_from_device(device_id: DeviceId) -> u64 {
    let raw = device_id.as_uuid().as_u128() as u64;
    raw.max(1)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn start_tdlib_transport(
    secrets: &KeyringSecretStore,
    data_dir: &Path,
) -> Result<TdlibTransport> {
    use tgtrunk_model::SecretStore;

    let api_id_raw = secrets
        .get(KEY_API_ID)
        .context("failed to read API ID from OS keychain")?
        .context("Telegram credentials not found; run `tgtrunk login` first")?;
    let api_id: i32 = api_id_raw
        .parse()
        .context("stored Telegram API ID is invalid; run `tgtrunk login` again")?;
    let api_hash = secrets
        .get(KEY_API_HASH)
        .context("failed to read API hash from OS keychain")?
        .context("Telegram API hash not found; run `tgtrunk login` first")?;
    let db_encryption_key_hex = get_or_create_tdlib_db_key(secrets)
        .context("failed to load or create TDLib DB encryption key")?;

    let cfg = TdlibConfig {
        api_id,
        api_hash,
        db_dir: data_dir.join("tdlib").join("db"),
        files_dir: data_dir.join("tdlib").join("files"),
        db_encryption_key_hex,
    };
    TdlibTransport::start(cfg)
        .await
        .context("failed to start TDLib transport; verify credentials with `tgtrunk login`")
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn unsupported_tdlib_error(feature: &'static str) -> anyhow::Error {
    // M4+: Android NDK / iOS Xcode prebuilt libtdjson.
    TgTrunkError::UnsupportedOs {
        os: std::env::consts::OS,
        feature,
    }
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupStep {
    Login,
    Channel,
    InitFolder,
    Ready,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum ChannelChoice {
    CreateNew,
    Existing(ChannelId),
}

fn next_setup_step(has_credentials: bool, state: Option<&StoredAppState>) -> SetupStep {
    if !has_credentials {
        return SetupStep::Login;
    }
    match state {
        None => SetupStep::Channel,
        Some(s) if s.channel_id.is_none() => SetupStep::Channel,
        Some(s) if s.sync_root.is_none() => SetupStep::InitFolder,
        Some(_) => SetupStep::Ready,
    }
}

pub(crate) fn os_keychain_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows Credential Manager"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS Keychain"
    }
    #[cfg(target_os = "linux")]
    {
        "Linux Secret Service"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "OS keychain"
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn open_external(target: &str) -> Result<()> {
    open::that_detached(target).with_context(|| format!("failed to open '{target}'"))
}

fn parse_api_id(raw: &str) -> std::result::Result<i32, &'static str> {
    match raw.trim().parse::<i32>() {
        Ok(id) if id > 0 => Ok(id),
        _ => Err("enter the numeric App api_id from https://my.telegram.org/apps (e.g. 12345678)"),
    }
}

fn parse_api_hash(raw: &str) -> std::result::Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(trimmed.to_owned())
    } else {
        Err("App api_hash must be 32 hex characters from https://my.telegram.org/apps")
    }
}

fn parse_phone_number(raw: &str) -> std::result::Result<String, &'static str> {
    let normalized: String = raw
        .chars()
        .filter(|ch| !matches!(ch, ' ' | '-' | '(' | ')'))
        .collect();
    let Some(digits) = normalized.strip_prefix('+') else {
        return Err("include country code starting with '+' (e.g. +15551234567)");
    };
    if digits.len() >= 7 && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(normalized)
    } else {
        Err("enter '+' followed by at least 7 digits (e.g. +15551234567)")
    }
}

pub(crate) fn default_folder_placeholder() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        r"D:\Sync\TgTrunk"
    }
    #[cfg(target_os = "macos")]
    {
        "~/Documents/TgTrunk"
    }
    #[cfg(target_os = "linux")]
    {
        "~/Sync/TgTrunk"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "./TgTrunk"
    }
}

pub(crate) fn expand_home_dir(raw: &str, home: Option<&Path>) -> PathBuf {
    let Some(home_dir) = home else {
        return PathBuf::from(raw);
    };
    if raw == "~" {
        return home_dir.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix(r"~\")) {
        return home_dir.join(rest);
    }
    PathBuf::from(raw)
}

fn expand_folder_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    expand_home_dir(raw, home.as_deref())
}

fn parse_folder_input(raw: &str) -> std::result::Result<PathBuf, &'static str> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    if unquoted.is_empty() {
        return Err("folder path cannot be empty");
    }
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    let path = expand_home_dir(unquoted, home.as_deref());
    if !path.exists() {
        return Err("folder does not exist");
    }
    if !path.is_dir() {
        return Err("path is not a directory");
    }
    Ok(path)
}

fn is_interactive_tty() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn has_stored_credentials(secrets: &KeyringSecretStore) -> Result<bool> {
    use tgtrunk_model::SecretStore;

    let api_id_ok = secrets
        .get(KEY_API_ID)
        .context("failed to read API ID from OS keychain")?
        .is_some_and(|raw| raw.trim().parse::<i32>().is_ok_and(|id| id > 0));
    let api_hash_ok = secrets
        .get(KEY_API_HASH)
        .context("failed to read API hash from OS keychain")?
        .is_some_and(|raw| !raw.trim().is_empty());
    Ok(api_id_ok && api_hash_ok)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn prompt_sync_folder() -> Result<PathBuf> {
    let raw: String = cliclack::input("Local folder to sync")
        .placeholder(default_folder_placeholder())
        .validate(|input: &String| parse_folder_input(input).map(|_| ()))
        .interact()?;
    parse_folder_input(&raw).map_err(|msg| anyhow::anyhow!("{msg}"))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn ensure_setup_ready(data_dir: &Path) -> Result<bool> {
    if !is_interactive_tty() {
        return Ok(true);
    }

    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    let db_path = local_db_path(data_dir);
    let mut started_wizard = false;

    for _ in 0..4 {
        let store = SqliteLocalStore::open(&db_path)
            .with_context(|| format!("failed to open '{}'", db_path.display()))?;
        let state = store
            .load_app_state()
            .context("failed to read local app state")?;
        drop(store);

        let has_creds = has_stored_credentials(&secrets)?;
        let step = next_setup_step(has_creds, state.as_ref());
        if step != SetupStep::Ready && !started_wizard {
            cliclack::intro("TgTrunk Setup")?;
            cliclack::log::remark(
                "One-time setup · files always stay raw & unencrypted, byte for byte.",
            )?;
            started_wizard = true;
        }

        match step {
            SetupStep::Login => {
                cliclack::log::step("Step 1/3 · Telegram Login")?;
                run_login_command(data_dir, true).await?;
            }
            SetupStep::Channel => {
                cliclack::log::step("Step 2/3 · Private Sync Channel")?;
                run_channel_command(data_dir, None, None, true).await?;
            }
            SetupStep::InitFolder => {
                cliclack::log::step("Step 3/3 · Local Folder")?;
                let folder = prompt_sync_folder()?;
                if !run_init_command(data_dir, &folder, None, true)? {
                    cliclack::outro_cancel("Setup cancelled. Run `tgtrunk` again when ready.")?;
                    return Ok(false);
                }
            }
            SetupStep::Ready => {
                if started_wizard {
                    cliclack::outro("All set! Launching TgTrunk...")?;
                }
                return Ok(true);
            }
        }
    }

    bail!(
        "setup did not complete; run `tgtrunk login`, `tgtrunk channel`, and `tgtrunk init <folder>`"
    )
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn start_authorized_transport(
    secrets: &KeyringSecretStore,
    data_dir: &Path,
) -> Result<TdlibTransport> {
    let transport = start_tdlib_transport(secrets, data_dir).await?;
    match transport.auth_login().await {
        Ok(()) => Ok(transport),
        Err(err) if is_interactive_tty() => {
            let sign_in =
                cliclack::confirm("Telegram session is not authorized or expired. Sign in now?")
                    .initial_value(true)
                    .interact()?;
            if !sign_in {
                let _ = transport.close().await;
                return Err(err)
                    .context("Telegram session is not authorized; run `tgtrunk login` first");
            }
            let _ = transport.close().await;
            run_login_command(data_dir, false).await?;
            let retry = start_tdlib_transport(secrets, data_dir).await?;
            retry
                .auth_login()
                .await
                .context("Telegram session is still not authorized; run `tgtrunk login` again")?;
            Ok(retry)
        }
        Err(err) => {
            let _ = transport.close().await;
            Err(err).context("Telegram session is not authorized; run `tgtrunk login` first")
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn ensure_nm_setup_ready(data_dir: &Path) -> Result<bool> {
    if !is_interactive_tty() {
        return Ok(true);
    }
    let db_path = local_db_path(data_dir);
    let has_bindings = db_path.exists()
        && SqliteWorkspaceStore::open(&db_path)
            .with_context(|| format!("failed to open '{}'", db_path.display()))?
            .list_bindings()
            .context("failed to list configured bindings")?
            .iter()
            .any(|_| true);
    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    if has_bindings && has_stored_credentials(&secrets)? {
        return Ok(true);
    }
    ensure_setup_ready(data_dir).await
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn build_configured_coordinator(data_dir: &Path) -> Result<Arc<CliCoordinator>> {
    let db_path = local_db_path(data_dir);
    let ws = Arc::new(
        SqliteWorkspaceStore::open(&db_path)
            .with_context(|| format!("failed to open '{}'", db_path.display()))?,
    );
    let device_id = match ws.load_device_id().context("failed to load device ID")? {
        Some(id) => id,
        None => {
            let id = DeviceId::new();
            ws.save_device_id(id).context("failed to save device ID")?;
            id
        }
    };
    if ws
        .list_bindings()
        .context("failed to list configured bindings")?
        .is_empty()
    {
        bail!("no sync folders configured; run `tgtrunk init <folder> [--channel <id>]` first");
    }

    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    let transport = Arc::new(start_authorized_transport(&secrets, data_dir).await?);
    let peer_id = peer_id_from_device(device_id);
    let fs_factory: FsFactory = Box::new(|root: &Path| {
        Arc::new(LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new())))
            as Arc<dyn FileSystem>
    });
    let meta_factory: MetaFactory =
        Box::new(move || Ok(Arc::new(LoroMetadataStore::new(peer_id)?) as Arc<dyn MetadataStore>));
    Ok(Arc::new(MultiBindingCoordinator::new(
        transport,
        ws,
        Arc::new(SystemClock),
        fs_factory,
        meta_factory,
        EngineConfig::default(),
    )))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn prompt_and_save_api_credentials(secrets: &KeyringSecretStore) -> Result<()> {
    use tgtrunk_model::SecretStore;

    let keychain = os_keychain_name();
    let guide = format!(
        "1. Open:  {TELEGRAM_APPS_URL}\n\
         2. Log in with your Telegram phone number\n\
         3. Open \"API development tools\" (any app title works, e.g. TgTrunk)\n\
         4. Copy App api_id (digits) and App api_hash (32 hex chars)\n\
         \n\
         Privacy: saved only in {keychain} — never written to plain files."
    );
    cliclack::note(
        "Get your Telegram API credentials (one-time, ~1 min)",
        guide,
    )?;

    let should_open = cliclack::confirm(format!("Open {TELEGRAM_APPS_URL} in your browser?"))
        .initial_value(false)
        .interact()?;
    if should_open {
        match open_external(TELEGRAM_APPS_URL) {
            Ok(()) => cliclack::log::info(format!("Opened {TELEGRAM_APPS_URL}"))?,
            Err(err) => {
                cliclack::log::warning(format!("Could not open browser automatically: {err}"))?;
                cliclack::log::info(format!("Open manually: {TELEGRAM_APPS_URL}"))?;
            }
        }
    }

    let api_id_str: String = cliclack::input("Telegram App api_id")
        .placeholder("12345678")
        .validate(|raw: &String| parse_api_id(raw).map(|_| ()))
        .interact()?;
    let api_hash: String = cliclack::password("Telegram App api_hash (hidden)")
        .mask('•')
        .validate(|raw: &String| parse_api_hash(raw).map(|_| ()))
        .interact()?;

    let api_id = parse_api_id(&api_id_str).map_err(|msg| anyhow::anyhow!("{msg}"))?;
    let clean_hash = parse_api_hash(&api_hash).map_err(|msg| anyhow::anyhow!("{msg}"))?;
    secrets
        .set(KEY_API_ID, &api_id.to_string())
        .context("failed to save Telegram API ID to OS keychain")?;
    secrets
        .set(KEY_API_HASH, &clean_hash)
        .context("failed to save Telegram API hash to OS keychain")?;
    cliclack::log::success(format!("Saved API credentials in {keychain}"))?;
    Ok(())
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_login_command(data_dir: &Path, in_wizard: bool) -> Result<()> {
    use tgtrunk_transport_tdlib::AuthorizationState;

    if !io::stdin().is_terminal() {
        bail!("`tgtrunk login` requires an interactive terminal");
    }

    if !in_wizard {
        cliclack::intro("TgTrunk Login")?;
    }

    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    let reuse_saved = has_stored_credentials(&secrets)?
        && cliclack::confirm(format!(
            "Reuse saved API credentials from {}?",
            os_keychain_name()
        ))
        .initial_value(true)
        .interact()?;
    if !reuse_saved {
        prompt_and_save_api_credentials(&secrets)?;
    }

    let _ = get_or_create_tdlib_db_key(&secrets)
        .context("failed to initialize TDLib DB encryption key in OS keychain")?;

    let connect_spinner = cliclack::spinner();
    connect_spinner.start("Connecting to Telegram...");
    let transport = match start_tdlib_transport(&secrets, data_dir).await {
        Ok(transport) => {
            connect_spinner.stop("Connected to Telegram");
            transport
        }
        Err(err) => {
            connect_spinner.error("Failed to connect to Telegram");
            return Err(err);
        }
    };

    let mut auth_rx = transport.subscribe_auth_states();
    let mut current_state = transport.authorization_state();
    let mut code_attempts = 0usize;
    let mut password_attempts = 0usize;

    loop {
        let state = match current_state.take() {
            Some(state) => state,
            None => tokio::time::timeout(AUTH_WAIT_TIMEOUT, auth_rx.recv())
                .await
                .context("timed out waiting for Telegram authorization state")?
                .context("TDLib authorization update channel closed")?,
        };

        let retry_state = state.clone();
        match state {
            AuthorizationState::WaitPhoneNumber => {
                let phone_raw: String = cliclack::input("Phone number (with country code)")
                    .placeholder("+15551234567")
                    .validate(|raw: &String| parse_phone_number(raw).map(|_| ()))
                    .interact()?;
                let phone =
                    parse_phone_number(&phone_raw).map_err(|msg| anyhow::anyhow!("{msg}"))?;
                let sp = cliclack::spinner();
                sp.start("Requesting login code from Telegram...");
                match transport.submit_phone(&phone).await {
                    Ok(()) => sp.stop("Code requested — check your Telegram app or SMS"),
                    Err(err) => {
                        sp.error("Failed to submit phone number");
                        return Err(err).context("failed to submit phone number");
                    }
                }
            }
            AuthorizationState::WaitCode(_) => {
                code_attempts += 1;
                let code: String = cliclack::input("Telegram login code")
                    .validate(|raw: &String| {
                        if raw.trim().is_empty() {
                            Err("login code cannot be empty")
                        } else {
                            Ok(())
                        }
                    })
                    .interact()?;
                let sp = cliclack::spinner();
                sp.start("Verifying login code...");
                match transport.submit_code(code.trim()).await {
                    Ok(()) => sp.stop("Login code accepted"),
                    Err(err) if code_attempts < MAX_AUTH_ATTEMPTS => {
                        sp.error("Login code rejected");
                        cliclack::log::warning(format!(
                            "Try again ({}/{}): {err}",
                            code_attempts + 1,
                            MAX_AUTH_ATTEMPTS
                        ))?;
                        current_state = Some(retry_state);
                    }
                    Err(err) => {
                        sp.error("Login code rejected");
                        return Err(err).context("failed to verify login code");
                    }
                }
            }
            AuthorizationState::WaitPassword(_) => {
                password_attempts += 1;
                let password: String = cliclack::password("Two-factor password")
                    .mask('•')
                    .interact()?;
                let sp = cliclack::spinner();
                sp.start("Verifying two-factor password...");
                match transport.submit_password(&password).await {
                    Ok(()) => sp.stop("Two-factor password accepted"),
                    Err(err) if password_attempts < MAX_AUTH_ATTEMPTS => {
                        sp.error("Password rejected");
                        cliclack::log::warning(format!(
                            "Try again ({}/{}): {err}",
                            password_attempts + 1,
                            MAX_AUTH_ATTEMPTS
                        ))?;
                        current_state = Some(retry_state);
                    }
                    Err(err) => {
                        sp.error("Password rejected");
                        return Err(err).context("failed to verify two-factor password");
                    }
                }
            }
            AuthorizationState::Ready => {
                let _ = transport.close().await;
                if in_wizard {
                    cliclack::log::success(format!(
                        "Signed in — credentials stored in {}",
                        os_keychain_name()
                    ))?;
                } else {
                    cliclack::outro(format!(
                        "Signed in! Stored in {}. Next: run `tgtrunk` or `tgtrunk channel`",
                        os_keychain_name()
                    ))?;
                }
                return Ok(());
            }
            AuthorizationState::Closed => {
                bail!("Telegram client closed before login completed; run `tgtrunk login` again");
            }
            _ => {}
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_login_command(_data_dir: &Path, _in_wizard: bool) -> Result<()> {
    Err(unsupported_tdlib_error("interactive TDLib login"))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn prompt_new_private_channel(
    transport: &TdlibTransport,
) -> Result<tgtrunk_model::ChannelSummary> {
    let title: String = cliclack::input("New private channel name")
        .default_input("TgTrunk Sync")
        .validate(|raw: &String| {
            if raw.trim().is_empty() {
                Err("channel name cannot be empty")
            } else {
                Ok(())
            }
        })
        .interact()?;
    let trimmed = title.trim();
    let sp = cliclack::spinner();
    sp.start(format!("Creating private channel '{trimmed}'..."));
    match transport.create_private_channel(trimmed).await {
        Ok(channel) => {
            sp.stop(format!("Created '{trimmed}'"));
            Ok(channel)
        }
        Err(err) => {
            sp.error("Failed to create channel");
            Err(err).with_context(|| format!("failed to create private channel '{trimmed}'"))
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_channel_command(
    data_dir: &Path,
    create: Option<String>,
    select: Option<i64>,
    in_wizard: bool,
) -> Result<()> {
    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    if create.is_none()
        && select.is_none()
        && is_interactive_tty()
        && !has_stored_credentials(&secrets)?
    {
        cliclack::log::info("Sign in to Telegram before choosing a sync channel.")?;
        run_login_command(data_dir, in_wizard).await?;
    }
    let transport = start_authorized_transport(&secrets, data_dir).await?;

    let selected = match (create, select) {
        (Some(title), None) => {
            let sp = cliclack::spinner();
            sp.start(format!("Creating private channel '{title}'..."));
            match transport.create_private_channel(&title).await {
                Ok(ch) => {
                    sp.stop(format!("Created '{title}'"));
                    ch
                }
                Err(err) => {
                    sp.error("Failed to create channel");
                    return Err(err)
                        .with_context(|| format!("failed to create private channel '{title}'"));
                }
            }
        }
        (None, Some(raw_id)) => {
            let id = ChannelId::new(raw_id);
            let title = match transport.list_channels().await {
                Ok(channels) => channels
                    .into_iter()
                    .find(|ch| ch.id == id)
                    .map_or_else(|| format!("channel {id}"), |ch| ch.title),
                Err(err) => {
                    tracing::warn!(
                        channel_id = %id,
                        error = %err,
                        "failed to list channels while resolving title"
                    );
                    format!("channel {id}")
                }
            };
            tgtrunk_model::ChannelSummary { id, title }
        }
        (None, None) => {
            if !is_interactive_tty() {
                bail!("specify `--create <name>` or `--select <id>` in non-interactive mode");
            }
            let sp = cliclack::spinner();
            sp.start("Loading your Telegram channels...");
            let channels = match transport.list_channels().await {
                Ok(channels) => {
                    sp.stop(format!("Found {} channel(s)", channels.len()));
                    channels
                }
                Err(err) => {
                    sp.error("Failed to load channels");
                    return Err(err).context("failed to list Telegram channels");
                }
            };
            if channels.is_empty() {
                prompt_new_private_channel(&transport).await?
            } else {
                let mut picker = cliclack::select("Select or create a private Telegram channel")
                    .item(
                        ChannelChoice::CreateNew,
                        "Create a new private channel...",
                        "recommended for a fresh sync",
                    );
                for channel in &channels {
                    picker = picker.item(
                        ChannelChoice::Existing(channel.id),
                        &channel.title,
                        format!("id {}", channel.id),
                    );
                }
                match picker.interact()? {
                    ChannelChoice::CreateNew => prompt_new_private_channel(&transport).await?,
                    ChannelChoice::Existing(chosen_id) => channels
                        .into_iter()
                        .find(|ch| ch.id == chosen_id)
                        .context("selected channel disappeared from list")?,
                }
            }
        }
        (Some(_), Some(_)) => bail!("pass either `--create` or `--select`, not both"),
    };

    let pinned = transport
        .get_pinned_message(selected.id)
        .await
        .context("failed to inspect pinned channel message")?;
    let existing_snapshot = pinned
        .as_ref()
        .and_then(|msg| msg.caption.as_deref())
        .and_then(SnapshotCaptionV1::decode);

    let store = SqliteLocalStore::open(&local_db_path(data_dir))
        .with_context(|| format!("failed to open '{}'", local_db_path(data_dir).display()))?;
    let mut state = store
        .load_app_state()
        .context("failed to read local app state")?
        .unwrap_or_else(default_app_state);
    if let Some(existing) = state.channel_id
        && existing != selected.id
    {
        let _ = transport.close().await;
        bail!(
            "local state is already paired with channel {existing}; cannot switch to {} while stale checkpoint and synced_files remain. Remove '{}' to reset local state before pairing a different channel.",
            selected.id,
            local_db_path(data_dir).display()
        );
    }
    state.channel_id = Some(selected.id);
    store
        .save_app_state(&state)
        .context("failed to save selected channel to local.db")?;
    drop(store);

    let ws = SqliteWorkspaceStore::open(&local_db_path(data_dir))
        .with_context(|| format!("failed to open '{}'", local_db_path(data_dir).display()))?;
    ws.update_channel_title(selected.id, &selected.title, now_unix())
        .context("failed to save selected channel title to local.db")?;

    let _ = transport.close().await;

    let snapshot_note = match existing_snapshot {
        Some(snapshot) => format!(
            "Existing TgTrunk index detected (checkpoint #{}).",
            snapshot.checkpoint_msg_id
        ),
        None => "Fresh channel — first sync will initialize snapshot.loro.".to_owned(),
    };
    if in_wizard {
        cliclack::log::success(format!(
            "Channel: {} ({}) · {snapshot_note}",
            selected.title, selected.id
        ))?;
    } else {
        println!("Selected channel: {} ({})", selected.title, selected.id);
        println!("{snapshot_note}");
        println!("Next: run `tgtrunk` or `tgtrunk init <folder>`");
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_channel_command(
    _data_dir: &Path,
    _create: Option<String>,
    _select: Option<i64>,
    _in_wizard: bool,
) -> Result<()> {
    Err(unsupported_tdlib_error("TDLib channel setup"))
}

fn resolve_channel_for_init(
    store: &SqliteWorkspaceStore,
    channel_arg: Option<i64>,
    now: i64,
) -> Result<ChannelRecord> {
    if let Some(raw_id) = channel_arg {
        let channel_id = ChannelId::new(raw_id);
        if let Some(existing) = store
            .get_channel(channel_id)
            .context("failed to look up channel in local.db")?
        {
            return Ok(existing);
        }
        let record = ChannelRecord {
            channel_id,
            title: UNTITLED_CHANNEL_TITLE.to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(now),
        };
        store
            .upsert_channel(&record)
            .context("failed to save channel record to local.db")?;
        return Ok(record);
    }

    let mut channels = store
        .list_channels()
        .context("failed to list channels from local.db")?;
    if channels.is_empty() {
        bail!(
            "no Telegram channel configured; run `tgtrunk channel` first or pass `--channel <id>`"
        );
    }
    if channels.len() == 1 {
        return Ok(channels.remove(0));
    }
    // Tie-break deterministically when multiple channels share last_seen_at.
    channels.sort_by_key(|ch| (ch.last_seen_at.unwrap_or(0), ch.channel_id.get()));
    channels
        .pop()
        .context("no Telegram channel available in local.db")
}

fn bind_folder_in_store(
    store: &SqliteWorkspaceStore,
    canonical_root: &Path,
    channel_arg: Option<i64>,
    now: i64,
) -> Result<(SyncBinding, String)> {
    let channel = resolve_channel_for_init(store, channel_arg, now)?;
    if store
        .load_device_id()
        .context("failed to load device ID")?
        .is_none()
    {
        store
            .save_device_id(DeviceId::new())
            .context("failed to save device ID")?;
    }
    let default_delete_policy = store
        .load_ui_preferences()
        .map_or(DeletePolicy::KeepRemote, |prefs| {
            prefs.default_delete_policy
        });
    let binding = SyncBinding {
        binding_id: BindingId::new(),
        channel_id: channel.channel_id,
        local_root: Some(strip_verbatim_prefix(canonical_root.to_path_buf())),
        remote_prefix: None,
        sync_mode: SyncMode::Mirror,
        delete_policy: default_delete_policy,
        paused: false,
        created_at: now,
    };
    store
        .create_binding(&binding)
        .context("failed to save sync binding to local.db")?;
    Ok((binding, channel.title))
}

fn run_init_command(
    data_dir: &Path,
    folder: &Path,
    channel_arg: Option<i64>,
    in_wizard: bool,
) -> Result<bool> {
    let expanded = expand_folder_path(folder);
    if !expanded.exists() {
        bail!("folder '{}' does not exist", expanded.display());
    }
    if !expanded.is_dir() {
        bail!("path '{}' is not a directory", expanded.display());
    }
    let canonical = strip_verbatim_prefix(
        fs::canonicalize(&expanded)
            .with_context(|| format!("failed to canonicalize '{}'", expanded.display()))?,
    );

    let scan = LocalFs::new(canonical.clone(), Arc::new(EchoGuard::new()))
        .scan()
        .with_context(|| format!("failed to scan '{}'", canonical.display()))?;
    let file_count = scan.entries.iter().filter(|entry| !entry.is_dir).count();
    let dir_count = scan.entries.iter().filter(|entry| entry.is_dir).count();
    let total_bytes: u64 = scan
        .entries
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.size)
        .sum();
    let over_2gb_count = scan
        .entries
        .iter()
        .filter(|entry| !entry.is_dir && entry.size > tgtrunk_model::MAX_FILE_BYTES_FREE)
        .count();

    let mut preview = format!(
        "Folder:   {}\nContents: {file_count} files ({}) · {dir_count} folders\nSymlinks: {} skipped",
        display_path(&canonical),
        HumanBytes(total_bytes),
        scan.skipped_symlinks.len()
    );
    if over_2gb_count > 0 {
        let _ = std::fmt::Write::write_fmt(
            &mut preview,
            format_args!(
                "\nWarning:  {over_2gb_count} file(s) exceed 2 GiB free limit (skipped unless Premium)"
            ),
        );
    }
    if in_wizard {
        cliclack::note("Sync folder preview", preview)?;
    } else {
        println!("{preview}");
    }

    if io::stdin().is_terminal() {
        let confirmed = cliclack::confirm("Save this folder binding in TgTrunk?")
            .initial_value(true)
            .interact()?;
        if !confirmed {
            if !in_wizard {
                println!("Cancelled; local.db was not modified.");
            }
            return Ok(false);
        }
    }

    let db_path = local_db_path(data_dir);
    let ws = SqliteWorkspaceStore::open(&db_path)
        .with_context(|| format!("failed to open '{}'", db_path.display()))?;
    let (binding, channel_title) = bind_folder_in_store(&ws, &canonical, channel_arg, now_unix())?;
    drop(ws);

    if in_wizard {
        cliclack::log::success(format!(
            "Saved binding: {} -> {channel_title}",
            display_binding_root(binding.local_root.as_deref())
        ))?;
    } else {
        println!(
            "Saved binding {}: {} -> {channel_title}",
            binding.binding_id,
            display_binding_root(binding.local_root.as_deref())
        );
        println!("Next: run `tgtrunk` or `tgtrunk sync`");
    }
    Ok(true)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_sync_command(data_dir: &Path, target_binding: Option<BindingId>) -> Result<()> {
    if let Some(client) = daemon_client::try_connect_running_daemon(data_dir).await? {
        use tgtrunk_model::SyncDaemonClient;
        match target_binding {
            Some(id) => client.sync_binding(id).await?,
            None => client.sync_all().await?,
        }
        println!("Sync completed on running tgtrunkd.");
        return Ok(());
    }
    if daemon_client::is_daemon_lock_held(data_dir)? {
        bail!("tgtrunkd is starting up and holds local.db; retry in a moment");
    }
    if !ensure_nm_setup_ready(data_dir).await? {
        return Ok(());
    }
    let coordinator = build_configured_coordinator(data_dir).await?;
    if let Err(err) = coordinator.refresh_channel_titles().await {
        tracing::warn!(error = %err, "failed to refresh channel titles before sync");
    }
    let labels: HashMap<BindingId, (String, String)> = coordinator
        .list_statuses()
        .unwrap_or_default()
        .into_iter()
        .map(|s| {
            (
                s.binding.binding_id,
                (
                    s.channel_title,
                    display_binding_root(s.binding.local_root.as_deref()),
                ),
            )
        })
        .collect();

    let rx = coordinator.subscribe();
    let stop_progress = CancellationToken::new();
    let progress_task = spawn_progress_reporter(rx, stop_progress.clone(), "Syncing...");

    match target_binding {
        Some(binding_id) => {
            let summary_result = coordinator.sync_binding(binding_id).await;
            stop_progress.cancel();
            let _ = progress_task.await;
            let summary =
                summary_result.with_context(|| format!("sync failed for {binding_id}"))?;
            if let Some((title, folder)) = labels.get(&binding_id) {
                println!("[{title} · {folder}]");
            }
            print_sync_summary(&summary);
            Ok(())
        }
        None => {
            let outcomes_result = coordinator.sync_all().await;
            stop_progress.cancel();
            let _ = progress_task.await;
            let outcomes = outcomes_result.context("sync failed")?;
            if outcomes.is_empty() {
                println!("All bindings are paused; resume a binding before syncing.");
                return Ok(());
            }
            let mut failures = 0usize;
            for (binding_id, outcome) in outcomes {
                let header = labels.get(&binding_id).map_or_else(
                    || binding_id.to_string(),
                    |(title, folder)| format!("{title} · {folder}"),
                );
                match outcome {
                    Ok(summary) => {
                        println!("[{header}]");
                        print_sync_summary(&summary);
                    }
                    Err(err) => {
                        failures += 1;
                        eprintln!("[{header}] sync failed: {err}");
                    }
                }
            }
            if failures > 0 {
                bail!("{failures} binding(s) failed to sync");
            }
            Ok(())
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_sync_command(_data_dir: &Path, _target_binding: Option<BindingId>) -> Result<()> {
    Err(unsupported_tdlib_error("TDLib sync"))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_watch_command(data_dir: &Path) -> Result<()> {
    use tgtrunk_model::{DaemonEvent, SyncDaemonClient};

    if !ensure_nm_setup_ready(data_dir).await? {
        return Ok(());
    }
    let client = daemon_client::connect_or_spawn_daemon(data_dir, |msg| println!("{msg}")).await?;
    let mut events = client.subscribe_events().await?;
    let status = client.status().await?;
    println!(
        "Attached to tgtrunkd v{} (pid {}, Ctrl+C detaches; background sync continues).",
        status.daemon_version, status.pid
    );
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            ev = events.recv() => match ev {
                Some(DaemonEvent::Binding(b)) => match b.event {
                    SyncEvent::Started => println!("Sync started"),
                    SyncEvent::Uploaded { rel_path, .. } => {
                        println!("Uploaded {}", rel_path.as_str());
                    }
                    SyncEvent::Downloaded { rel_path, .. } => {
                        println!("Downloaded {}", rel_path.as_str());
                    }
                    SyncEvent::Skipped { rel_path, reason } => {
                        println!("Skipped {} ({reason})", rel_path.as_str());
                    }
                    SyncEvent::Deleted { rel_path, side } => {
                        println!("Deleted {} ({side:?})", rel_path.as_str());
                    }
                    SyncEvent::Conflict {
                        rel_path,
                        conflict_path,
                    } => {
                        println!(
                            "Conflict kept both: {} / {}",
                            rel_path.as_str(),
                            conflict_path.as_str()
                        );
                    }
                    SyncEvent::DeleteGuardPaused {
                        count,
                        total_synced,
                    } => {
                        println!("Deletes paused ({count} of {total_synced} files); review in TUI");
                    }
                    SyncEvent::IndexUnavailable { reason } => {
                        eprintln!("Remote index unavailable: {reason}");
                    }
                    SyncEvent::Error { message } => eprintln!("Sync error: {message}"),
                    SyncEvent::Finished => println!("Sync finished"),
                    SyncEvent::QueueSeeded { .. }
                    | SyncEvent::Preparing { .. }
                    | SyncEvent::WaitingForSlot { .. }
                    | SyncEvent::EvictionCompleted { .. }
                    | SyncEvent::Progress { .. }
                    | SyncEvent::CheckpointWritten { .. } => {}
                },
                Some(DaemonEvent::ResyncRequired) => println!("(events lagged; state still syncing)"),
                Some(DaemonEvent::ShuttingDown) => {
                    println!("tgtrunkd is shutting down.");
                    break;
                }
                Some(DaemonEvent::AuthStateChanged { step, error }) => {
                    if let Some(err) = error {
                        eprintln!("Auth ({step:?}): {err}");
                    } else {
                        println!("Auth state: {step:?}");
                    }
                }
                Some(DaemonEvent::StatusChanged(st)) => println!("Status: {:?}", st.health),
                Some(DaemonEvent::TransferProgress { .. }) => {}
                None => break,
            }
        }
    }
    println!("Detached. Background sync keeps running (`tgtrunk daemon stop` to stop).");
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_watch_command(_data_dir: &Path) -> Result<()> {
    Err(unsupported_tdlib_error("TDLib watch"))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_tui_command(data_dir: &Path) -> Result<()> {
    if !is_interactive_tty() {
        bail!("interactive dashboard requires a TTY; use `tgtrunk sync`, `watch`, or `status`");
    }
    let _owner_lock = daemon_client::acquire_exclusive_daemon_lock(data_dir)?;
    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    let has_creds = has_stored_credentials(&secrets).unwrap_or(false);
    let cancel = CancellationToken::new();
    tui::run_tui_live(data_dir, has_creds, cancel).await
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_tui_command(_data_dir: &Path) -> Result<()> {
    Err(unsupported_tdlib_error("interactive TDLib dashboard"))
}

async fn run_status_command(data_dir: &Path) -> Result<()> {
    match daemon_client::try_connect_running_daemon(data_dir).await {
        Ok(Some(client)) => {
            use tgtrunk_model::SyncDaemonClient;
            let statuses = client.list_bindings().await?;
            print!("{}", format_status_lines(&statuses));
            return Ok(());
        }
        Ok(None) if daemon_client::is_daemon_lock_held(data_dir)? => {
            bail!("tgtrunkd is starting up and holds local.db; run `tgtrunk daemon status`");
        }
        Ok(None) => {}
        Err(TgTrunkError::DaemonVersionMismatch { running, expected }) => {
            bail!(
                "tgtrunkd v{running} running (CLI expects v{expected}); run `tgtrunk daemon restart`"
            );
        }
        Err(err) => return Err(err.into()),
    }
    let db_path = local_db_path(data_dir);
    if !db_path.exists() {
        // Avoid creating an empty local.db just by inspecting status before onboarding.
        print!("{}", format_status_lines(&[]));
        println!("Next: run `tgtrunk` to complete setup.");
        return Ok(());
    }
    let ws = SqliteWorkspaceStore::open(&db_path)
        .with_context(|| format!("failed to open '{}'", db_path.display()))?;
    let channels: HashMap<ChannelId, ChannelRecord> = ws
        .list_channels()
        .context("failed to list channels")?
        .into_iter()
        .map(|record| (record.channel_id, record))
        .collect();
    let bindings = ws.list_bindings().context("failed to list bindings")?;
    let mut statuses = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let channel = channels.get(&binding.channel_id);
        let channel_title =
            channel.map_or_else(|| UNTITLED_CHANNEL_TITLE.to_owned(), |c| c.title.clone());
        let checkpoint_msg_id = channel.and_then(|c| c.checkpoint_msg_id);
        let binding_store = ws.binding_store(binding.binding_id);
        let pending_jobs = binding_store
            .list_pending_jobs()
            .context("failed to list pending jobs")?
            .len();
        let synced_count = binding_store
            .list_synced_files()
            .context("failed to list synced files")?
            .len();
        statuses.push(BindingStatus {
            binding,
            channel_title,
            checkpoint_msg_id,
            pending_jobs,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count,
            sync_in_flight: false,
            flood_wait_secs: None,
        });
    }

    print!("{}", format_status_lines(&statuses));
    if statuses.is_empty() {
        println!("Next: run `tgtrunk` or `tgtrunk init <folder> [--channel <id>]`.");
    }
    Ok(())
}

fn sync_mode_label(mode: SyncMode) -> &'static str {
    tgtrunk_model::policy_labels::storage_mode_pill(mode)
}

fn delete_policy_label(policy: DeletePolicy) -> &'static str {
    tgtrunk_model::policy_labels::delete_policy_pill(policy)
}

fn format_status_lines(statuses: &[BindingStatus]) -> String {
    if statuses.is_empty() {
        return "No sync bindings configured.\n".to_owned();
    }
    let mut out = String::new();
    for (idx, status) in statuses.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let folder = display_binding_root(status.binding.local_root.as_deref());
        let prefix = status
            .binding
            .remote_prefix
            .as_ref()
            .map_or_else(String::new, |p| format!(" -> /{p}"));
        let checkpoint = status
            .checkpoint_msg_id
            .map_or_else(|| "none".to_owned(), |id| format!("#{id}"));
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "channel:      {}{prefix}\n\
                 folder:       {folder}\n\
                 binding_id:   {}\n\
                 mode:         {} ({})\n\
                 paused:       {}\n\
                 checkpoint:   {checkpoint}\n\
                 synced_files: {}\n\
                 pending_jobs: {}\n",
                status.channel_title,
                status.binding.binding_id,
                sync_mode_label(status.binding.sync_mode),
                delete_policy_label(status.binding.delete_policy),
                status.binding.paused,
                status.synced_count,
                status.pending_jobs
            ),
        );
    }
    out
}

fn print_sync_summary(summary: &SyncSummary) {
    println!(
        "Sync complete: {} uploaded, {} downloaded, {} deleted local, {} deleted remote, {} conflicts, {} skipped, {} blocked",
        summary.uploaded,
        summary.downloaded,
        summary.deleted_local,
        summary.deleted_remote,
        summary.conflicts,
        summary.skipped,
        summary.blocked_deletes,
    );
    for warning in &summary.warnings {
        println!("warning: {warning}");
    }
    if summary.blocked_deletes > 0 {
        println!(
            "Deletes remain paused ({} files protected by the delete guard). No files were removed; review the warnings above before confirming.",
            summary.blocked_deletes
        );
    }
}

fn spawn_progress_reporter(
    mut rx: broadcast::Receiver<BindingEvent>,
    cancel: CancellationToken,
    initial_message: &'static str,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let multi = MultiProgress::new();
        let spinner = multi.add(ProgressBar::new_spinner());
        let spinner_style = ProgressStyle::with_template("{spinner:.cyan} {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_spinner());
        spinner.set_style(spinner_style);
        spinner.enable_steady_tick(Duration::from_millis(120));
        spinner.set_message(initial_message);

        let bar_style = ProgressStyle::with_template(
            "{msg:.bold} [{bar:24.cyan/blue}] {bytes}/{total_bytes} ({bytes_per_sec})",
        )
        .map_or_else(
            |_| ProgressStyle::default_bar(),
            |style| style.progress_chars("█░"),
        );

        let mut bars: HashMap<(BindingId, String), ProgressBar> = HashMap::new();

        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                event_res = rx.recv() => {
                    match event_res {
                        Ok(binding_event) => render_progress_event(
                            &multi,
                            &spinner,
                            &bar_style,
                            &mut bars,
                            binding_event.binding_id,
                            binding_event.event,
                        ),
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            let _ = multi.println(format!("progress lagged: dropped {skipped} events"));
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }

        while let Ok(binding_event) = rx.try_recv() {
            render_progress_event(
                &multi,
                &spinner,
                &bar_style,
                &mut bars,
                binding_event.binding_id,
                binding_event.event,
            );
        }
        for (_, bar) in bars.drain() {
            bar.finish_and_clear();
        }
        spinner.finish_and_clear();
    })
}

fn render_progress_event(
    multi: &MultiProgress,
    spinner: &ProgressBar,
    bar_style: &ProgressStyle,
    bars: &mut HashMap<(BindingId, String), ProgressBar>,
    binding_id: BindingId,
    event: SyncEvent,
) {
    match event {
        SyncEvent::Started => spinner.set_message("Syncing..."),
        SyncEvent::Progress {
            rel_path,
            done,
            total,
        } => {
            let display_name = rel_path.as_str().to_owned();
            let key = (binding_id, display_name.clone());
            let bar = bars.entry(key).or_insert_with(|| {
                let pb = multi.add(ProgressBar::new(total));
                pb.set_style(bar_style.clone());
                pb.set_message(display_name);
                pb
            });
            bar.set_length(total);
            bar.set_position(done);
        }
        SyncEvent::Uploaded { rel_path, msg_id } => {
            if let Some(bar) = bars.remove(&(binding_id, rel_path.as_str().to_owned())) {
                bar.finish_and_clear();
            }
            let _ = multi.println(format!("uploaded {rel_path} (#{msg_id})"));
        }
        SyncEvent::Downloaded { rel_path, msg_id } => {
            if let Some(bar) = bars.remove(&(binding_id, rel_path.as_str().to_owned())) {
                bar.finish_and_clear();
            }
            let _ = multi.println(format!("downloaded {rel_path} (#{msg_id})"));
        }
        SyncEvent::Skipped { rel_path, reason } => {
            let _ = multi.println(format!("skipped {rel_path}: {reason}"));
        }
        SyncEvent::Conflict {
            rel_path,
            conflict_path,
        } => {
            let _ = multi.println(format!("conflict: {rel_path} -> kept {conflict_path}"));
        }
        SyncEvent::Deleted { rel_path, side } => {
            let side_label = match side {
                SyncSide::Local => "local",
                SyncSide::Remote => "remote",
            };
            let _ = multi.println(format!("deleted {side_label}: {rel_path}"));
        }
        SyncEvent::DeleteGuardPaused {
            count,
            total_synced,
        } => {
            let _ = multi.println(format!(
                "delete guard paused {count} of {total_synced} synced files"
            ));
        }
        SyncEvent::IndexUnavailable { reason } => {
            spinner.set_message("Index unavailable — deletes paused");
            let _ = multi.println(format!("index unavailable: {reason}"));
        }
        SyncEvent::CheckpointWritten {
            msg_id,
            checkpoint_msg_id,
        } => {
            spinner.set_message(format!("Checkpoint #{msg_id} (after #{checkpoint_msg_id})"));
        }
        SyncEvent::Error { message } => {
            let _ = multi.println(format!("error: {message}"));
        }
        SyncEvent::QueueSeeded { .. }
        | SyncEvent::Preparing { .. }
        | SyncEvent::WaitingForSlot { .. }
        | SyncEvent::EvictionCompleted { .. }
        | SyncEvent::Finished => {}
    }
}

#[cfg(test)]
mod tests {
    use tgtrunk_model::MessageId;

    use super::*;

    #[test]
    fn expand_home_dir_expands_tilde_variants() {
        let home = Path::new(if cfg!(target_os = "windows") {
            r"C:\Users\alice"
        } else {
            "/home/alice"
        });
        assert_eq!(expand_home_dir("~", Some(home)), home);
        assert_eq!(expand_home_dir("~/Photos", Some(home)), home.join("Photos"));
        assert_eq!(
            expand_home_dir(r"~\Photos", Some(home)),
            home.join("Photos")
        );
        assert_eq!(expand_home_dir("/abs", Some(home)), PathBuf::from("/abs"));
        assert_eq!(expand_home_dir(r"D:\x", Some(home)), PathBuf::from(r"D:\x"));
        assert_eq!(
            expand_home_dir("~other/Photos", Some(home)),
            PathBuf::from("~other/Photos")
        );
        assert_eq!(expand_home_dir("~/Photos", None), PathBuf::from("~/Photos"));
    }

    #[test]
    fn default_folder_placeholder_matches_current_os() {
        #[cfg(target_os = "windows")]
        let expected = r"D:\Sync\TgTrunk";
        #[cfg(target_os = "macos")]
        let expected = "~/Documents/TgTrunk";
        #[cfg(target_os = "linux")]
        let expected = "~/Sync/TgTrunk";
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        let expected = "./TgTrunk";

        assert_eq!(default_folder_placeholder(), expected);
    }

    #[tokio::test]
    async fn status_command_does_not_create_local_db_when_missing() {
        let temp = tempfile::tempdir().expect("tempdir");
        run_status_command(temp.path())
            .await
            .expect("status on fresh dir must succeed");
        assert!(
            !local_db_path(temp.path()).exists(),
            "status must not create an empty local.db on first run"
        );
    }

    #[test]
    fn next_setup_step_guides_missing_requirements_in_order() {
        let fresh = default_app_state();
        assert_eq!(next_setup_step(false, None), SetupStep::Login);
        assert_eq!(next_setup_step(false, Some(&fresh)), SetupStep::Login);
        assert_eq!(next_setup_step(true, None), SetupStep::Channel);
        assert_eq!(next_setup_step(true, Some(&fresh)), SetupStep::Channel);

        let mut with_channel = default_app_state();
        with_channel.channel_id = Some(ChannelId::new(-100_123));
        assert_eq!(
            next_setup_step(true, Some(&with_channel)),
            SetupStep::InitFolder
        );

        let mut ready = with_channel;
        ready.sync_root = Some(PathBuf::from("sync-root"));
        assert_eq!(next_setup_step(true, Some(&ready)), SetupStep::Ready);
    }

    #[test]
    fn parse_folder_input_trims_quotes_and_validates_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir_str = temp.path().display().to_string();
        let quoted = format!("  \"{dir_str}\"  ");
        assert_eq!(
            parse_folder_input(&quoted).expect("quoted existing dir must pass"),
            temp.path()
        );
        let single_quoted = format!("'{dir_str}'");
        assert_eq!(
            parse_folder_input(&single_quoted).expect("single-quoted dir must pass"),
            temp.path()
        );

        assert!(parse_folder_input("   ").is_err());
        let missing = temp.path().join("does-not-exist");
        assert!(parse_folder_input(&missing.display().to_string()).is_err());

        let file_path = temp.path().join("plain.txt");
        fs::write(&file_path, b"hi").expect("write file");
        assert!(parse_folder_input(&file_path.display().to_string()).is_err());
    }

    #[test]
    fn parse_api_credentials_and_phone_validate_user_input() {
        assert_eq!(
            parse_api_id(" 12345678 ").expect("valid api id"),
            12_345_678
        );
        assert!(parse_api_id("0").is_err());
        assert!(parse_api_id("-5").is_err());
        assert!(parse_api_id("abc").is_err());

        let hash = "0123456789abcdef0123456789ABCDEF";
        assert_eq!(
            parse_api_hash(&format!("  {hash}  ")).expect("valid api hash"),
            hash
        );
        assert!(parse_api_hash("too-short").is_err());
        assert!(parse_api_hash(&"z".repeat(32)).is_err());

        assert_eq!(
            parse_phone_number(" +1 555-123-4567 ").expect("valid phone"),
            "+15551234567"
        );
        assert!(parse_phone_number("15551234567").is_err());
        assert!(parse_phone_number("+123").is_err());
        assert!(parse_phone_number("+1555abc4567").is_err());

        assert_ne!(os_keychain_name(), "");
    }

    #[test]
    fn bind_folder_adds_multiple_bindings_and_defaults_to_sole_or_latest_channel() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("in-memory workspace db");
        let dir_a = tempfile::tempdir().expect("dir a");
        let dir_b = tempfile::tempdir().expect("dir b");
        let dir_c = tempfile::tempdir().expect("dir c");

        // Fails with actionable error when no channel exists and --channel is omitted.
        assert!(bind_folder_in_store(&ws, dir_a.path(), None, 100).is_err());

        // Sole channel is picked automatically when --channel is omitted.
        let ch_old = ChannelRecord {
            channel_id: ChannelId::new(-100_100),
            title: "Archive".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(10),
        };
        ws.upsert_channel(&ch_old).expect("insert old channel");
        let (first, title_first) =
            bind_folder_in_store(&ws, dir_a.path(), None, 100).expect("bind first folder");
        assert_eq!(first.channel_id, ch_old.channel_id);
        assert_eq!(title_first, "Archive");

        // Canonical subtree rule (0006) rejects a second binding on the same channel root.
        let dup_err = bind_folder_in_store(&ws, dir_b.path(), Some(ch_old.channel_id.get()), 101)
            .expect_err("duplicate channel root binding must be rejected");
        assert!(format!("{dup_err:#}").contains("overlaps"));

        // When multiple channels exist, omitting --channel picks the most recently seen.
        let ch_new = ChannelRecord {
            channel_id: ChannelId::new(-100_200),
            title: "Work Docs".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(50),
        };
        ws.upsert_channel(&ch_new).expect("insert newer channel");
        let (third, title_third) =
            bind_folder_in_store(&ws, dir_c.path(), None, 102).expect("bind third folder");
        assert_eq!(third.channel_id, ch_new.channel_id);
        assert_eq!(title_third, "Work Docs");
        assert_eq!(ws.list_bindings().expect("list bindings").len(), 2);
    }

    #[test]
    fn status_lines_print_channel_titles_without_numeric_channel_ids() {
        let binding = SyncBinding {
            binding_id: BindingId::new(),
            channel_id: ChannelId::new(-100_987_654_321),
            local_root: Some(PathBuf::from(r"D:\Photos")),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 100,
        };
        let status = BindingStatus {
            binding,
            channel_title: "Family Photos".to_owned(),
            checkpoint_msg_id: Some(MessageId::new(42)),
            pending_jobs: 2,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 15,
            sync_in_flight: false,
            flood_wait_secs: None,
        };
        let rendered = format_status_lines(&[status]);
        assert!(rendered.contains("Family Photos"));
        assert!(
            !rendered.contains("-100987654321"),
            "status output must not expose raw numeric channel IDs"
        );
        assert!(rendered.contains("pending_jobs: 2"));
        assert!(rendered.contains("synced_files: 15"));
    }

    #[test]
    fn status_lines_use_single_source_policy_labels() {
        let make = |sync_mode, delete_policy| BindingStatus {
            binding: SyncBinding {
                binding_id: BindingId::new(),
                channel_id: ChannelId::new(-100_123),
                local_root: Some(PathBuf::from(r"D:\Docs")),
                remote_prefix: None,
                sync_mode,
                delete_policy,
                paused: false,
                created_at: 100,
            },
            channel_title: "Docs".to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 0,
            sync_in_flight: false,
            flood_wait_secs: None,
        };
        let mirror_keep = format_status_lines(&[make(SyncMode::Mirror, DeletePolicy::KeepRemote)]);
        assert!(
            mirror_keep.contains("Keep on both (Keep Backup)"),
            "expected SSOT labels, got:\n{mirror_keep}"
        );
        let cloud_del = format_status_lines(&[make(SyncMode::OnDemand, DeletePolicy::Mirror)]);
        assert!(
            cloud_del.contains("Cloud only (Delete Both)"),
            "expected SSOT labels, got:\n{cloud_del}"
        );
    }

    #[test]
    fn cli_defaults_to_tui_when_no_subcommand_on_tty_and_keeps_explicit_subcommands() {
        let bare = Cli::try_parse_from(["tgtrunk"]).expect("bare invocation");
        assert_eq!(bare.command, None);
        assert_eq!(
            resolve_default_command(None, true),
            Some(Command::Tui {
                preview_onboarding: false
            })
        );
        assert_eq!(resolve_default_command(None, false), None);

        for (argv, expected) in [
            (
                vec!["tgtrunk", "tui"],
                Command::Tui {
                    preview_onboarding: false,
                },
            ),
            (vec!["tgtrunk", "status"], Command::Status),
        ] {
            let parsed = Cli::try_parse_from(argv).expect("explicit subcommand");
            assert_eq!(
                resolve_default_command(parsed.command, false),
                Some(expected)
            );
        }
        assert!(Cli::try_parse_from(["tgtrunk", "--help"]).is_err());
    }

    #[test]
    fn cli_command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_all_subcommands_and_flags() {
        let bare = Cli::try_parse_from(["tgtrunk"]).expect("bare invocation");
        assert!(!bare.rollback);
        assert_eq!(bare.command, None);

        let rollback = Cli::try_parse_from(["tgtrunk", "--rollback"]).expect("rollback flag");
        assert!(rollback.rollback);
        assert_eq!(rollback.command, None);

        let tui = Cli::try_parse_from(["tgtrunk", "tui"]).expect("tui");
        assert_eq!(
            tui.command,
            Some(Command::Tui {
                preview_onboarding: false
            })
        );

        let login = Cli::try_parse_from(["tgtrunk", "login"]).expect("login");
        assert_eq!(login.command, Some(Command::Login));

        let channel_picker = Cli::try_parse_from(["tgtrunk", "channel"]).expect("channel picker");
        assert_eq!(
            channel_picker.command,
            Some(Command::Channel {
                create: None,
                select: None,
            })
        );

        let channel_create =
            Cli::try_parse_from(["tgtrunk", "channel", "--create", "Photos"]).expect("create");
        assert_eq!(
            channel_create.command,
            Some(Command::Channel {
                create: Some("Photos".to_owned()),
                select: None,
            })
        );

        let channel_select =
            Cli::try_parse_from(["tgtrunk", "channel", "--select", "-100123"]).expect("select");
        assert_eq!(
            channel_select.command,
            Some(Command::Channel {
                create: None,
                select: Some(-100_123),
            })
        );

        assert!(
            Cli::try_parse_from([
                "tgtrunk", "channel", "--create", "Photos", "--select", "-100123"
            ])
            .is_err()
        );

        let init = Cli::try_parse_from(["tgtrunk", "init", "sync-dir"]).expect("init");
        assert_eq!(
            init.command,
            Some(Command::Init {
                folder: PathBuf::from("sync-dir"),
                channel: None,
            })
        );

        let init_channel =
            Cli::try_parse_from(["tgtrunk", "init", "sync-dir", "--channel", "-100456"])
                .expect("init with channel");
        assert_eq!(
            init_channel.command,
            Some(Command::Init {
                folder: PathBuf::from("sync-dir"),
                channel: Some(-100_456),
            })
        );

        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "sync"])
                .expect("sync")
                .command,
            Some(Command::Sync { binding: None })
        );

        let id = BindingId::new();
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "sync", "--binding", &id.to_string()])
                .expect("sync with binding")
                .command,
            Some(Command::Sync { binding: Some(id) })
        );

        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "watch"])
                .expect("watch")
                .command,
            Some(Command::Watch)
        );
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "status"])
                .expect("status")
                .command,
            Some(Command::Status)
        );

        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "daemon", "start"])
                .expect("daemon start")
                .command,
            Some(Command::Daemon {
                action: DaemonAction::Start,
            })
        );
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "daemon", "stop"])
                .expect("daemon stop")
                .command,
            Some(Command::Daemon {
                action: DaemonAction::Stop,
            })
        );
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "daemon", "status"])
                .expect("daemon status")
                .command,
            Some(Command::Daemon {
                action: DaemonAction::Status,
            })
        );
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "daemon", "restart"])
                .expect("daemon restart")
                .command,
            Some(Command::Daemon {
                action: DaemonAction::Restart,
            })
        );
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "daemon", "autostart", "on"])
                .expect("daemon autostart on")
                .command,
            Some(Command::Daemon {
                action: DaemonAction::Autostart {
                    mode: AutostartMode::On,
                },
            })
        );
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "daemon", "autostart", "off"])
                .expect("daemon autostart off")
                .command,
            Some(Command::Daemon {
                action: DaemonAction::Autostart {
                    mode: AutostartMode::Off,
                },
            })
        );
        assert!(Cli::try_parse_from(["tgtrunk", "daemon", "autostart", "invalid"]).is_err());
        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "mount", "add", "-100123", "--prefix", "Courses"])
                .expect("mount add")
                .command,
            Some(Command::Mount {
                action: MountAction::Add {
                    channel: -100_123,
                    prefix: Some("Courses".to_owned()),
                },
            })
        );
    }

    #[test]
    fn render_progress_event_keeps_independent_bars_per_binding_for_same_path() {
        let multi = MultiProgress::with_draw_target(indicatif::ProgressDrawTarget::hidden());
        let spinner = multi.add(ProgressBar::hidden());
        let bar_style = ProgressStyle::default_bar();
        let mut bars: HashMap<(BindingId, String), ProgressBar> = HashMap::new();

        let binding_a = BindingId::new();
        let binding_b = BindingId::new();
        let rel = tgtrunk_model::RelPath::parse("notes.txt").expect("valid rel path");
        let key_a = (binding_a, "notes.txt".to_owned());
        let key_b = (binding_b, "notes.txt".to_owned());

        render_progress_event(
            &multi,
            &spinner,
            &bar_style,
            &mut bars,
            binding_a,
            SyncEvent::Progress {
                rel_path: rel.clone(),
                done: 10,
                total: 100,
            },
        );
        render_progress_event(
            &multi,
            &spinner,
            &bar_style,
            &mut bars,
            binding_b,
            SyncEvent::Progress {
                rel_path: rel.clone(),
                done: 50,
                total: 200,
            },
        );
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[&key_a].position(), 10);
        assert_eq!(bars[&key_b].position(), 50);

        render_progress_event(
            &multi,
            &spinner,
            &bar_style,
            &mut bars,
            binding_a,
            SyncEvent::Uploaded {
                rel_path: rel.clone(),
                msg_id: MessageId::new(1),
            },
        );
        assert_eq!(bars.len(), 1);
        assert!(!bars.contains_key(&key_a));
        assert_eq!(bars[&key_b].position(), 50);

        render_progress_event(
            &multi,
            &spinner,
            &bar_style,
            &mut bars,
            binding_b,
            SyncEvent::Downloaded {
                rel_path: rel,
                msg_id: MessageId::new(2),
            },
        );
        assert!(bars.is_empty());
    }

    #[test]
    fn tdlib_logging_configured_synchronously_before_client_creation() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let log_path = dir.path().join("tdlib").join("tdlib-stderr.log");
        let file = open_tui_stderr_log(&log_path).expect("create stderr log");
        assert!(log_path.is_file());

        #[cfg(target_os = "windows")]
        let (exe, args) = (
            Path::new("cmd"),
            vec![
                std::ffi::OsString::from("/C"),
                std::ffi::OsString::from("echo tdlib-startup-noise 1>&2"),
            ],
        );
        #[cfg(not(target_os = "windows"))]
        let (exe, args) = (
            Path::new("sh"),
            vec![
                std::ffi::OsString::from("-c"),
                std::ffi::OsString::from("echo tdlib-startup-noise >&2"),
            ],
        );

        let mut cmd = build_tui_stderr_reexec_command(exe, &args, file);
        // Use `spawn()` instead of `output()` because `output()` overwrites `stderr` with a pipe.
        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child");
        let status = child.wait().expect("wait child");
        assert!(status.success());
        assert_eq!(
            child.stdout.take().map(|mut s| {
                let mut buf = Vec::new();
                std::io::Read::read_to_end(&mut s, &mut buf).expect("read stdout");
                buf
            }),
            Some(Vec::new()),
            "stdout must be empty"
        );
        let captured = fs::read_to_string(&log_path).expect("read stderr log");
        assert!(
            captured.contains("tdlib-startup-noise"),
            "captured stderr log missing noise: {captured:?}"
        );
    }
}
