//! Thin M1 CLI consumer over `tgtrunk-engine`.

mod tui;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use indicatif::{HumanBytes, MultiProgress, ProgressBar, ProgressStyle};
use tgtrunk_engine::SyncSummary;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_engine::{EngineConfig, TgTrunkEngine};
use tgtrunk_fs::{EchoGuard, LocalFs};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_meta::LoroMetadataStore;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
use tgtrunk_model::TgTrunkError;
use tgtrunk_model::{
    AppState as StoredAppState, DeviceId, FileSystem, LocalStore, SyncEvent, SyncSide,
    strip_verbatim_prefix,
};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_model::{ChannelId, Clock, SnapshotCaptionV1, Transport};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_secrets::{KEY_API_HASH, KEY_API_ID, KeyringSecretStore, get_or_create_tdlib_db_key};
use tgtrunk_store::SqliteLocalStore;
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
// Telegram free-account upload cap; matches `tgtrunk_sync::MAX_FILE_BYTES_FREE`.
const FREE_UPLOAD_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    name = "tgtrunk",
    version,
    about = "Two-way folder sync over a private Telegram channel"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
enum Command {
    /// Launch the interactive live terminal dashboard
    Tui,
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
    /// Configure the local folder to sync with the selected channel
    Init {
        /// Path to an existing local directory
        folder: PathBuf,
    },
    /// Run a single two-way sync pass
    Sync,
    /// Continuously watch local and remote changes until Ctrl+C
    Watch,
    /// Show configured channel, folder, checkpoint, and pending jobs
    Status,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
struct SystemClock;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        i64::try_from(secs).unwrap_or(i64::MAX)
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

async fn async_main() -> Result<()> {
    let cli = Cli::parse();
    let command = match cli.command {
        Some(cmd) => cmd,
        None if io::stdin().is_terminal() && io::stdout().is_terminal() => Command::Tui,
        None => {
            Cli::command()
                .print_help()
                .context("failed to print CLI help")?;
            println!();
            return Ok(());
        }
    };

    let data_dir = app_data_dir()?;
    fs::create_dir_all(&data_dir).with_context(|| {
        format!(
            "failed to create app data directory '{}'",
            data_dir.display()
        )
    })?;
    init_tracing(matches!(command, Command::Tui), &data_dir);

    match command {
        Command::Tui => run_tui_command(&data_dir).await,
        Command::Login => run_login_command(&data_dir, false).await,
        Command::Channel { create, select } => {
            run_channel_command(&data_dir, create, select, false).await
        }
        Command::Init { folder } => run_init_command(&data_dir, &folder, false).map(|_| ()),
        Command::Sync => run_sync_command(&data_dir).await,
        Command::Watch => run_watch_command(&data_dir).await,
        Command::Status => run_status_command(&data_dir),
    }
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

pub(crate) fn display_path(path: &Path) -> String {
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

fn os_keychain_name() -> &'static str {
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
fn open_url_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .status();
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(url).status();
    #[cfg(target_os = "linux")]
    let status = std::process::Command::new("xdg-open").arg(url).status();

    let status = status.with_context(|| format!("failed to open '{url}' in default browser"))?;
    if !status.success() {
        bail!("browser launcher exited with status {status}");
    }
    Ok(())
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
    let path = PathBuf::from(unquoted);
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
        .placeholder(r"D:\Sync\TgTrunk")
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
                if !run_init_command(data_dir, &folder, true)? {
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
async fn build_configured_engine(
    data_dir: &Path,
) -> Result<TgTrunkEngine<TdlibTransport, LoroMetadataStore, SqliteLocalStore, LocalFs, SystemClock>>
{
    let store = SqliteLocalStore::open(&local_db_path(data_dir))
        .with_context(|| format!("failed to open '{}'", local_db_path(data_dir).display()))?;
    let state = store
        .load_app_state()
        .context("failed to load local device state")?
        .context(
            "device not initialized; run `tgtrunk login`, `tgtrunk channel`, and `tgtrunk init <folder>`",
        )?;
    if state.channel_id.is_none() {
        bail!("no sync channel selected; run `tgtrunk channel` first");
    }
    let sync_root = state
        .sync_root
        .clone()
        .context("no local sync folder configured; run `tgtrunk init <folder>` first")?;

    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    let transport = start_authorized_transport(&secrets, data_dir).await?;

    let meta = LoroMetadataStore::new(peer_id_from_device(state.device_id))
        .context("failed to initialize CRDT metadata store")?;
    let fs_adapter = LocalFs::new(sync_root, Arc::new(EchoGuard::new()));
    Ok(TgTrunkEngine::new(
        transport,
        meta,
        store,
        fs_adapter,
        SystemClock,
        EngineConfig::default(),
    ))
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
        match open_url_in_browser(TELEGRAM_APPS_URL) {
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

fn ensure_sync_root_switch_allowed(
    state: &StoredAppState,
    new_root: &Path,
    has_synced_files: bool,
    db_path: &Path,
) -> Result<()> {
    if let Some(existing) = state.sync_root.as_deref()
        && existing != new_root
        && (state.checkpoint_msg_id.is_some() || has_synced_files)
    {
        bail!(
            "local state is already paired with folder '{}'; cannot switch to '{}' while checkpoint or synced_files remain. Remove '{}' to reset local state before pairing a different folder.",
            existing.display(),
            new_root.display(),
            db_path.display()
        );
    }
    Ok(())
}

fn run_init_command(data_dir: &Path, folder: &Path, in_wizard: bool) -> Result<bool> {
    if !folder.exists() {
        bail!("folder '{}' does not exist", folder.display());
    }
    if !folder.is_dir() {
        bail!("path '{}' is not a directory", folder.display());
    }
    let canonical = fs::canonicalize(folder)
        .with_context(|| format!("failed to canonicalize '{}'", folder.display()))?;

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
        .filter(|entry| !entry.is_dir && entry.size > FREE_UPLOAD_LIMIT_BYTES)
        .count();

    let mut preview = format!(
        "Folder:   {}\nContents: {file_count} files ({}) · {dir_count} folders\nSymlinks: {} skipped",
        display_path(&canonical),
        HumanBytes(total_bytes),
        scan.skipped_symlinks.len()
    );
    if over_2gb_count > 0 {
        preview.push_str(&format!(
            "\nWarning:  {over_2gb_count} file(s) exceed 2 GiB free limit (skipped unless Premium)"
        ));
    }
    if in_wizard {
        cliclack::note("Sync folder preview", preview)?;
    } else {
        println!("{preview}");
    }

    if io::stdin().is_terminal() {
        let confirmed = cliclack::confirm("Save this folder as the TgTrunk sync root?")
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
    let store = SqliteLocalStore::open(&db_path)
        .with_context(|| format!("failed to open '{}'", db_path.display()))?;
    let mut state = store
        .load_app_state()
        .context("failed to read local app state")?
        .unwrap_or_else(default_app_state);
    let has_synced_files = !store
        .list_synced_files()
        .context("failed to list synced files")?
        .is_empty();
    ensure_sync_root_switch_allowed(&state, &canonical, has_synced_files, &db_path)?;
    state.sync_root = Some(canonical.clone());
    store
        .save_app_state(&state)
        .context("failed to save sync folder to local.db")?;

    if in_wizard {
        cliclack::log::success(format!("Saved folder: {}", display_path(&canonical)))?;
    } else {
        println!("Saved sync folder: {}", display_path(&canonical));
        if state.channel_id.is_none() {
            println!("Next: run `tgtrunk` or `tgtrunk channel`");
        } else {
            println!("Next: run `tgtrunk` or `tgtrunk sync`");
        }
    }
    Ok(true)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_sync_command(data_dir: &Path) -> Result<()> {
    if !ensure_setup_ready(data_dir).await? {
        return Ok(());
    }
    let engine = build_configured_engine(data_dir).await?;
    if engine
        .status()
        .context("failed to read engine status")?
        .paused
    {
        println!("Sync is paused; open `tgtrunk tui` and press [p] to resume.");
        return Ok(());
    }
    let rx = engine.subscribe();
    let stop_progress = CancellationToken::new();
    let progress_task = spawn_progress_reporter(rx, stop_progress.clone(), "Syncing...");

    let summary_result = engine.sync_once().await;
    stop_progress.cancel();
    let _ = progress_task.await;

    let summary = summary_result.context("sync failed")?;
    print_sync_summary(&summary);
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_sync_command(_data_dir: &Path) -> Result<()> {
    Err(unsupported_tdlib_error("TDLib sync"))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn run_watch_command(data_dir: &Path) -> Result<()> {
    if !ensure_setup_ready(data_dir).await? {
        return Ok(());
    }
    let engine = build_configured_engine(data_dir).await?;
    let rx = engine.subscribe();
    let cancel = CancellationToken::new();
    let progress_task = spawn_progress_reporter(rx, cancel.clone(), "Watching (Ctrl+C to stop)...");

    let ctrl_c_cancel = cancel.clone();
    let signal_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            ctrl_c_cancel.cancel();
        }
    });

    let watch_result = engine.watch(cancel.clone()).await;
    cancel.cancel();
    signal_task.abort();
    let _ = progress_task.await;

    watch_result.context("watch loop failed")?;
    println!("Stopped watching.");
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
    if !ensure_setup_ready(data_dir).await? {
        return Ok(());
    }
    let engine = build_configured_engine(data_dir).await?;
    let cancel = CancellationToken::new();
    tui::run_tui(engine, cancel).await
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
async fn run_tui_command(_data_dir: &Path) -> Result<()> {
    Err(unsupported_tdlib_error("interactive TDLib dashboard"))
}

fn run_status_command(data_dir: &Path) -> Result<()> {
    let db_path = local_db_path(data_dir);
    if !db_path.exists() {
        // Avoid creating an empty local.db just by inspecting status before onboarding.
        print_status_lines(None, 0);
        println!("Next: run `tgtrunk` to complete setup.");
        return Ok(());
    }
    let store = SqliteLocalStore::open(&db_path)
        .with_context(|| format!("failed to open '{}'", db_path.display()))?;
    let state = store
        .load_app_state()
        .context("failed to read local app state")?;
    let pending_jobs = store
        .list_pending_jobs()
        .context("failed to list pending jobs")?
        .len();

    print_status_lines(state.as_ref(), pending_jobs);
    if state
        .as_ref()
        .is_none_or(|s| s.channel_id.is_none() || s.sync_root.is_none())
    {
        println!("Next: run `tgtrunk` to complete setup.");
    }
    Ok(())
}

fn print_status_lines(state: Option<&StoredAppState>, pending_jobs: usize) {
    let channel_id = state
        .and_then(|s| s.channel_id)
        .map_or_else(|| "not configured".to_owned(), |id| id.to_string());
    let sync_root = state
        .and_then(|s| s.sync_root.as_ref())
        .map_or_else(|| "not configured".to_owned(), |path| display_path(path));
    let checkpoint = state
        .and_then(|s| s.checkpoint_msg_id)
        .map_or_else(|| "none".to_owned(), |id| format!("#{id}"));
    let paused = state.is_some_and(|s| s.paused);

    println!("channel_id:        {channel_id}");
    println!("sync_root:         {sync_root}");
    println!("checkpoint_msg_id: {checkpoint}");
    println!("pending_jobs:      {pending_jobs}");
    println!("blocked_deletes:   0 (live delete-guard count is tracked while running)");
    println!("paused:            {paused}");
    println!("index_unavailable: false (checked against Telegram during sync)");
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
    mut rx: broadcast::Receiver<SyncEvent>,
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
        .map(|style| style.progress_chars("█░"))
        .unwrap_or_else(|_| ProgressStyle::default_bar());

        let mut bars: HashMap<String, ProgressBar> = HashMap::new();

        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                event_res = rx.recv() => {
                    match event_res {
                        Ok(event) => render_progress_event(&multi, &spinner, &bar_style, &mut bars, event),
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            let _ = multi.println(format!("progress lagged: dropped {skipped} events"));
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }

        while let Ok(event) = rx.try_recv() {
            render_progress_event(&multi, &spinner, &bar_style, &mut bars, event);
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
    bars: &mut HashMap<String, ProgressBar>,
    event: SyncEvent,
) {
    match event {
        SyncEvent::Started => spinner.set_message("Syncing..."),
        SyncEvent::Progress {
            rel_path,
            done,
            total,
        } => {
            let key = rel_path.as_str().to_owned();
            let bar = bars.entry(key.clone()).or_insert_with(|| {
                let pb = multi.add(ProgressBar::new(total));
                pb.set_style(bar_style.clone());
                pb.set_message(key);
                pb
            });
            bar.set_length(total);
            bar.set_position(done);
        }
        SyncEvent::Uploaded { rel_path, msg_id } => {
            if let Some(bar) = bars.remove(rel_path.as_str()) {
                bar.finish_and_clear();
            }
            let _ = multi.println(format!("uploaded {rel_path} (#{msg_id})"));
        }
        SyncEvent::Downloaded { rel_path, msg_id } => {
            if let Some(bar) = bars.remove(rel_path.as_str()) {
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
        SyncEvent::Finished => {}
    }
}

#[cfg(test)]
mod tests {
    use tgtrunk_model::MessageId;

    use super::*;

    #[test]
    fn status_command_does_not_create_local_db_when_missing() {
        let temp = tempfile::tempdir().expect("tempdir");
        run_status_command(temp.path()).expect("status on fresh dir must succeed");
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
        assert_eq!(parse_api_id(" 12345678 ").expect("valid api id"), 12345678);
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

        assert!(!os_keychain_name().is_empty());
    }

    #[test]
    fn sync_root_switch_guard_allows_safe_and_rejects_paired_changes() {
        let root_a = Path::new("/sync/folder-a");
        let root_b = Path::new("/sync/folder-b");
        let db_path = Path::new("/data/local.db");

        // Fresh DB with no existing root is always allowed.
        let fresh = default_app_state();
        assert!(ensure_sync_root_switch_allowed(&fresh, root_a, false, db_path).is_ok());

        // Same canonical root is allowed even with checkpoint and synced files.
        let mut paired = default_app_state();
        paired.sync_root = Some(root_a.to_path_buf());
        paired.checkpoint_msg_id = Some(MessageId::new(42));
        assert!(ensure_sync_root_switch_allowed(&paired, root_a, true, db_path).is_ok());

        // Switching to a different root is rejected when checkpoint_msg_id is set.
        let err_checkpoint = ensure_sync_root_switch_allowed(&paired, root_b, false, db_path)
            .expect_err("checkpoint must block root switch");
        let msg_cp = err_checkpoint.to_string();
        assert!(msg_cp.contains(&root_a.display().to_string()));
        assert!(msg_cp.contains(&root_b.display().to_string()));
        assert!(msg_cp.contains("local.db"));

        // Switching to a different root is rejected when synced_files is non-empty.
        let mut synced_only = default_app_state();
        synced_only.sync_root = Some(root_a.to_path_buf());
        let err_synced = ensure_sync_root_switch_allowed(&synced_only, root_b, true, db_path)
            .expect_err("synced_files must block root switch");
        let msg_sf = err_synced.to_string();
        assert!(msg_sf.contains(&root_a.display().to_string()));
        assert!(msg_sf.contains(&root_b.display().to_string()));
        assert!(msg_sf.contains("local.db"));

        // Switching to a different root is allowed when no checkpoint and no synced files exist.
        assert!(ensure_sync_root_switch_allowed(&synced_only, root_b, false, db_path).is_ok());
    }

    #[test]
    fn cli_command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_all_subcommands_and_flags() {
        let bare = Cli::try_parse_from(["tgtrunk"]).expect("bare invocation");
        assert_eq!(bare.command, None);

        let tui = Cli::try_parse_from(["tgtrunk", "tui"]).expect("tui");
        assert_eq!(tui.command, Some(Command::Tui));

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
            })
        );

        assert_eq!(
            Cli::try_parse_from(["tgtrunk", "sync"])
                .expect("sync")
                .command,
            Some(Command::Sync)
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
    }
}
