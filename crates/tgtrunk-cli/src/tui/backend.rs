//! Async `TDLib` connection, channel loading, and `MultiBindingCoordinator` bootstrap workers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tgtrunk_engine::{EngineConfig, MultiBindingCoordinator};
use tgtrunk_fs::{EchoGuard, LocalFs};
use tgtrunk_meta::LoroMetadataStore;
use tgtrunk_model::{
    AccountInfo, BindingEvent, BindingId, ChannelSummary, DeviceId, DryRunPreview, FileSystem,
    MetadataStore, SnapshotIndexStore, TgTrunkError, Transport, WorkspaceStore,
};
use tgtrunk_secrets::{KEY_API_HASH, KEY_API_ID, KeyringSecretStore};
use tgtrunk_store::SqliteWorkspaceStore;
use tgtrunk_transport_tdlib::{AuthorizationState, TdlibTransport};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::release_updater::AvailableRelease;
use crate::{KEYRING_SERVICE, SystemClock, peer_id_from_device, start_tdlib_transport};

pub use super::backend_tasks::{
    AddBindingRequest, PreviewRequest, clear_dir_contents, dir_size_bytes,
    spawn_add_binding_with_promotion, spawn_add_bindings_with_promotion, spawn_apply_update,
    spawn_confirm_deletes, spawn_evict_binding, spawn_evict_single_file, spawn_fetch_node,
    spawn_preview_binding, spawn_restart_after_sign_out, spawn_rollback_update, spawn_sync_all,
    spawn_sync_all_user, spawn_sync_binding, spawn_update_binding, spawn_update_check,
};
use super::runtime::CachedSnapshot;
use super::state::ActiveScreen;

pub type CliFsFactory = Box<dyn Fn(&Path) -> Arc<dyn FileSystem> + Send + Sync>;
pub type CliMetaFactory =
    Box<dyn Fn() -> Result<Arc<dyn MetadataStore>, TgTrunkError> + Send + Sync>;
pub type CliCoordinator = MultiBindingCoordinator<
    TdlibTransport,
    SqliteWorkspaceStore,
    SystemClock,
    CliFsFactory,
    CliMetaFactory,
>;

pub const UPDATE_REPO_OWNER: &str = "srshah207";
pub const UPDATE_REPO_NAME: &str = "tgtrunk";
const AUTH_POLL_TIMEOUT: Duration = Duration::from_secs(120);

pub enum RuntimeMsg {
    TransportReady(Arc<TdlibTransport>),
    AuthState(AuthorizationState),
    AuthError(String),
    ChannelsLoaded(Vec<ChannelSummary>),
    ChannelCreated {
        channel: ChannelSummary,
        target_screen: ActiveScreen,
        submit_after_create: bool,
    },
    CoordinatorReady {
        coordinator: Arc<CliCoordinator>,
        watch_cancel: CancellationToken,
    },
    BindingEvent(Box<BindingEvent>),
    SnapshotLoaded(Option<Box<CachedSnapshot>>),
    LocalFolderScanned {
        binding_id: BindingId,
        entries: Vec<(tgtrunk_model::RelPath, super::file_index::LocalFileMeta)>,
    },
    CacheSizeUpdated(u64),
    AccountLoaded(Option<AccountInfo>),
    TitlesRefreshed,
    PreviewReady {
        generation: u64,
        preview: DryRunPreview,
    },
    FolderPicked {
        target_onboarding: bool,
        result: super::folder_picker_port::FolderPickResult,
    },
    TaskOk(String),
    TaskErr(String),
    UpdateChecked(Result<Option<AvailableRelease>, String>),
    UpdateApplied(Result<String, String>),
    UpdateRolledBack(Result<(), String>),
    CacheCleared(Result<u64, String>),
    SignedOut {
        restarted: Result<Arc<TdlibTransport>, String>,
    },
    Notice(String),
    Warning(String),
}

pub fn build_coordinator(
    transport: Arc<TdlibTransport>,
    ws: Arc<SqliteWorkspaceStore>,
) -> Result<Arc<CliCoordinator>, TgTrunkError> {
    let device_id = match ws.load_device_id()? {
        Some(id) => id,
        None => {
            let id = DeviceId::new();
            ws.save_device_id(id)?;
            id
        }
    };
    let peer_id = peer_id_from_device(device_id);
    let fs_factory: CliFsFactory = Box::new(|root: &Path| {
        Arc::new(LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new())))
            as Arc<dyn FileSystem>
    });
    let meta_factory: CliMetaFactory =
        Box::new(move || Ok(Arc::new(LoroMetadataStore::new(peer_id)?) as Arc<dyn MetadataStore>));
    Ok(Arc::new(
        MultiBindingCoordinator::new(
            transport,
            Arc::clone(&ws),
            Arc::new(SystemClock),
            fs_factory,
            meta_factory,
            EngineConfig::default(),
        )
        // Share the same SQLite snapshot index as `tgtrunkd` until Phase 4 removes TUI's coordinator.
        .with_snapshot_index(ws as Arc<dyn SnapshotIndexStore>),
    ))
}

pub fn spawn_tdlib_connect(
    data_dir: PathBuf,
    tx: mpsc::Sender<RuntimeMsg>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
        let transport = match start_tdlib_transport(&secrets, &data_dir).await {
            Ok(t) => Arc::new(t),
            Err(err) => {
                let _ = tx.send(RuntimeMsg::AuthError(err.to_string())).await;
                return;
            }
        };
        let auth_rx = transport.subscribe_auth_states();
        let initial = transport.authorization_state();
        let _ = tx
            .send(RuntimeMsg::TransportReady(Arc::clone(&transport)))
            .await;
        spawn_auth_state_forwarder(transport, auth_rx, initial, tx, cancel);
    });
}

pub(crate) fn spawn_auth_state_forwarder(
    transport: Arc<TdlibTransport>,
    auth_rx: broadcast::Receiver<AuthorizationState>,
    initial: Option<AuthorizationState>,
    tx: mpsc::Sender<RuntimeMsg>,
    cancel: CancellationToken,
) {
    tokio::spawn(forward_auth_states(
        initial,
        auth_rx,
        move || transport.authorization_state(),
        tx,
        cancel,
    ));
}

pub(crate) async fn forward_auth_states<F>(
    initial: Option<AuthorizationState>,
    mut auth_rx: broadcast::Receiver<AuthorizationState>,
    current_state: F,
    tx: mpsc::Sender<RuntimeMsg>,
    cancel: CancellationToken,
) where
    F: Fn() -> Option<AuthorizationState>,
{
    if let Some(st) = initial {
        let is_done = matches!(st, AuthorizationState::Closed);
        let _ = tx.send(RuntimeMsg::AuthState(st)).await;
        if is_done {
            return;
        }
    }
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            res = tokio::time::timeout(AUTH_POLL_TIMEOUT, auth_rx.recv()) => match res {
                Ok(Ok(st)) => {
                    let is_closed = matches!(st, AuthorizationState::Closed);
                    let _ = tx.send(RuntimeMsg::AuthState(st)).await;
                    if is_closed {
                        break;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    if let Some(st) = current_state() {
                        let is_closed = matches!(st, AuthorizationState::Closed);
                        let _ = tx.send(RuntimeMsg::AuthState(st)).await;
                        if is_closed {
                            break;
                        }
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                Err(_) => {}
            }
        }
    }
}

pub fn save_api_credentials(api_id: &str, api_hash: &str) -> Result<(), String> {
    use tgtrunk_model::SecretStore;

    let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
    secrets
        .set(KEY_API_ID, api_id.trim())
        .map_err(|e| e.to_string())?;
    secrets
        .set(KEY_API_HASH, api_hash.trim())
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn spawn_load_channels(transport: Arc<TdlibTransport>, tx: mpsc::Sender<RuntimeMsg>) {
    tokio::spawn(async move {
        match transport.list_channels().await {
            Ok(channels) => {
                let _ = tx.send(RuntimeMsg::ChannelsLoaded(channels)).await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::Warning(format!(
                        "Could not load channels: {err}"
                    )))
                    .await;
            }
        }
    });
}

pub fn spawn_create_channel(
    transport: Arc<TdlibTransport>,
    title: String,
    target_screen: ActiveScreen,
    submit_after_create: bool,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        match transport.create_private_channel(title.trim()).await {
            Ok(channel) => {
                let _ = tx
                    .send(RuntimeMsg::ChannelCreated {
                        channel,
                        target_screen,
                        submit_after_create,
                    })
                    .await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::Warning(format!(
                        "Could not create channel: {err}"
                    )))
                    .await;
            }
        }
    });
}

pub fn spawn_coordinator_bootstrap(
    transport: Arc<TdlibTransport>,
    ws: Arc<SqliteWorkspaceStore>,
    initial_sync_binding: Option<BindingId>,
    app_cancel: CancellationToken,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        let coordinator = match build_coordinator(Arc::clone(&transport), ws) {
            Ok(c) => c,
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::Warning(format!(
                        "Failed to initialize sync coordinator: {err}"
                    )))
                    .await;
                return;
            }
        };
        let watch_cancel = app_cancel.child_token();
        let mut events_rx = coordinator.subscribe();
        let ev_tx = tx.clone();
        let ev_cancel = watch_cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = ev_cancel.cancelled() => break,
                    res = events_rx.recv() => match res {
                        Ok(ev) => {
                            let _ = ev_tx.send(RuntimeMsg::BindingEvent(Box::new(ev))).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            let _ = ev_tx
                                .send(RuntimeMsg::Notice(format!("Skipped {n} rapid sync events")))
                                .await;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        });
        let watch_coord = Arc::clone(&coordinator);
        let wc = watch_cancel.clone();
        let watch_tx = tx.clone();
        tokio::spawn(async move {
            if let Err(err) = watch_coord.watch(wc).await {
                let _ = watch_tx
                    .send(RuntimeMsg::Warning(format!("Watch stopped: {err}")))
                    .await;
            }
        });
        let _ = tx
            .send(RuntimeMsg::CoordinatorReady {
                coordinator: Arc::clone(&coordinator),
                watch_cancel,
            })
            .await;
        match initial_sync_binding {
            Some(binding_id) => {
                spawn_sync_binding(Arc::clone(&coordinator), binding_id, tx.clone());
            }
            // Start draining all active bindings on connect instead of waiting 60s for poll_timer.
            None => spawn_sync_all(Arc::clone(&coordinator), tx.clone()),
        }
        if let Ok(info) = coordinator.account_info().await {
            let _ = tx.send(RuntimeMsg::AccountLoaded(Some(info))).await;
        }
        if coordinator.refresh_channel_titles().await.is_ok() {
            let _ = tx.send(RuntimeMsg::TitlesRefreshed).await;
        }
        if let Ok(channels) = transport.list_channels().await {
            let _ = tx.send(RuntimeMsg::ChannelsLoaded(channels)).await;
        }
    });
}
