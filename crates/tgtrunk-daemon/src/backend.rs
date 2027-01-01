//! `CoordinatorDaemonBackend` serving `tgtrunk-ipc` commands over one owned TDLib/SQLite runtime.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tgtrunk_engine::mount_state::{
    HydrationEvent, MountAction, MountBindingLabel, compute_mount_folder_names,
    partition_case_fold_collisions, plan_mount_delete, plan_mount_rename, transition_hydration,
};
use tgtrunk_engine::writeback::{FloodWaitScheduler, check_writeback_size_limit};
use tgtrunk_engine::{EngineConfig, MultiBindingCoordinator};
use tgtrunk_fs::{EchoGuard, LocalFs};
use tgtrunk_ipc::DaemonRequestHandler;
use tgtrunk_meta::LoroMetadataStore;
use tgtrunk_model::{
    AccountInfo, BindingId, CachedFileEntry, CachedFilePage, ChannelId, ChannelRecord, Clock,
    DaemonAuthStep, DaemonCommand, DaemonEvent, DaemonHandshake, DaemonHealth,
    DaemonProtocolVersion, DaemonResponse, DaemonStatus, DeletePolicy, DeviceId, FileSystem,
    HydrationState, MetadataStore, MountNodeState, NodeId, RelPath, SecretStore,
    SnapshotIndexStore, SyncBinding, SyncMode, TgTrunkError, Transport, VirtualDriveProvider,
    VirtualMountEntry, WorkspaceStore,
};
use tgtrunk_secrets::{KEY_API_HASH, KEY_API_ID, KeyringSecretStore, get_or_create_tdlib_db_key};
use tgtrunk_store::SqliteWorkspaceStore;
use tgtrunk_transport_tdlib::{AuthorizationState, HydrationRequest, TdlibConfig, TdlibTransport};
#[cfg(any(target_os = "windows", target_os = "linux"))]
use tgtrunk_transport_tdlib::{DEFAULT_HYDRATION_CACHE_BYTES, TdlibHydrationBroker};
use tokio::sync::{RwLock, broadcast};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::autostart::{AutoStartRegistrar, apply_autostart_preference};

pub const KEYRING_SERVICE: &str = "tgtrunk";
const AUTH_WAIT_POLL: Duration = Duration::from_secs(120);

type DaemonFsFactory = Box<dyn Fn(&Path) -> Arc<dyn FileSystem> + Send + Sync>;
type DaemonMetaFactory =
    Box<dyn Fn() -> Result<Arc<dyn MetadataStore>, TgTrunkError> + Send + Sync>;
pub type DaemonCoordinator = MultiBindingCoordinator<
    TdlibTransport,
    SqliteWorkspaceStore,
    SystemClock,
    DaemonFsFactory,
    DaemonMetaFactory,
>;

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        )
        .unwrap_or(i64::MAX)
    }
}

struct RuntimeState {
    transport: Option<Arc<TdlibTransport>>,
    coordinator: Option<Arc<DaemonCoordinator>>,
    live_mount: Option<Arc<dyn VirtualDriveProvider>>,
    mount_cancel: Option<CancellationToken>,
    watch_cancel: Option<CancellationToken>,
    watch_task: Option<tokio::task::JoinHandle<()>>,
    auth_step: DaemonAuthStep,
    account_info: Option<AccountInfo>,
}

/// Single-process owner coordinating `TDLib`, SQLite, autostart, virtual mount, and IPC fan-out.
#[derive(Clone)]
pub struct CoordinatorDaemonBackend {
    data_dir: PathBuf,
    version: String,
    ws: Arc<SqliteWorkspaceStore>,
    autostart: Arc<dyn AutoStartRegistrar>,
    mount_provider: Option<Arc<dyn VirtualDriveProvider>>,
    mount_root_override: Option<PathBuf>,
    active_hydrations: Arc<AtomicUsize>,
    mount_requests: Arc<std::sync::Mutex<std::collections::HashMap<NodeId, HydrationRequest>>>,
    flood_scheduler: Arc<std::sync::Mutex<FloodWaitScheduler>>,
    mount_wb: crate::mount_worker::MountWritebackState,
    runtime: Arc<RwLock<RuntimeState>>,
    lifecycle_lock: Arc<tokio::sync::Mutex<()>>,
    events: broadcast::Sender<DaemonEvent>,
    shutdown: CancellationToken,
}

fn default_mount_provider() -> Option<Arc<dyn VirtualDriveProvider>> {
    #[cfg(target_os = "windows")]
    {
        Some(Arc::new(tgtrunk_mount_windows::WindowsCfapiProvider::new()))
    }
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(tgtrunk_mount_linux::LinuxFuseProvider::new()))
    }
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(crate::macos_mount::MacOsFinderMountProvider::new()))
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

impl CoordinatorDaemonBackend {
    pub fn new(
        data_dir: PathBuf,
        version: impl Into<String>,
        ws: Arc<SqliteWorkspaceStore>,
        autostart: Arc<dyn AutoStartRegistrar>,
        shutdown: CancellationToken,
    ) -> Self {
        let (events, _) = broadcast::channel(128);
        Self {
            data_dir,
            version: version.into(),
            ws,
            autostart,
            mount_provider: default_mount_provider(),
            mount_root_override: None,
            active_hydrations: Arc::new(AtomicUsize::new(0)),
            mount_requests: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            flood_scheduler: Arc::new(std::sync::Mutex::new(FloodWaitScheduler::default())),
            mount_wb: crate::mount_worker::MountWritebackState::default(),
            runtime: Arc::new(RwLock::new(RuntimeState {
                transport: None,
                coordinator: None,
                live_mount: None,
                mount_cancel: None,
                watch_cancel: None,
                watch_task: None,
                auth_step: DaemonAuthStep::Starting,
                account_info: None,
            })),
            lifecycle_lock: Arc::new(tokio::sync::Mutex::new(())),
            events,
            shutdown,
        }
    }

    /// Overrides the OS virtual-mount provider (used by tests or custom mount setups).
    pub fn with_mount_provider(mut self, provider: Option<Arc<dyn VirtualDriveProvider>>) -> Self {
        self.mount_provider = provider;
        self
    }

    /// Overrides the canonical virtual mount root used for overlap guards and registration.
    pub fn with_mount_root(mut self, root: PathBuf) -> Self {
        self.mount_root_override = Some(root);
        self
    }

    fn effective_mount_root(&self) -> Option<PathBuf> {
        self.mount_root_override.clone().or_else(|| {
            directories::BaseDirs::new()
                .map(|d| d.home_dir().join(tgtrunk_model::DEFAULT_MOUNT_DIR_NAME))
        })
    }

    fn ensure_not_overlapping_mount_root(&self, local_root: &Path) -> Result<(), TgTrunkError> {
        let Some(mount_root) = self.effective_mount_root() else {
            return Ok(());
        };
        if tgtrunk_store::paths_overlap(local_root, &mount_root) {
            return Err(TgTrunkError::InvalidState(format!(
                "folder '{}' overlaps the TgTrunk virtual mount root '{}'",
                local_root.display(),
                mount_root.display()
            )));
        }
        Ok(())
    }

    /// Starts `TDLib` automatically when API credentials already exist in the OS keychain.
    pub async fn bootstrap(self: &Arc<Self>) {
        // Apply persisted start-at-login preference right on daemon boot so OS startup never drifts.
        if let Ok(prefs) = self.ws.load_ui_preferences()
            && let Err(err) = self.autostart.set_enabled(prefs.start_at_login)
        {
            warn!(enabled = prefs.start_at_login, error = %err, "failed to apply start_at_login on boot");
        }
        let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
        let has_creds = secrets.get(KEY_API_ID).ok().flatten().is_some()
            && secrets.get(KEY_API_HASH).ok().flatten().is_some();
        if !has_creds {
            self.set_auth_step(DaemonAuthStep::NeedsCredentials, None)
                .await;
            return;
        }
        if let Err(err) = self.start_transport(&secrets).await {
            self.set_auth_step(DaemonAuthStep::NeedsCredentials, Some(err.to_string()))
                .await;
        }
    }

    /// Cancels active watchers, awaits teardown, and closes `TDLib` before releasing `tgtrunkd.lock`.
    pub async fn stop_services(&self) {
        let _guard = self.lifecycle_lock.lock().await;
        let (wc, wt, mc, tr, live_mount) = {
            let mut rt = self.runtime.write().await;
            rt.coordinator = None;
            (
                rt.watch_cancel.take(),
                rt.watch_task.take(),
                rt.mount_cancel.take(),
                rt.transport.take(),
                rt.live_mount.take(),
            )
        };
        if let Some(cancel) = wc {
            cancel.cancel();
        }
        if let Some(cancel) = mc {
            cancel.cancel();
        }
        if let Some(task) = wt {
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        }
        // Disconnect mount callbacks only; never unregister Sync Root or delete pinned files.
        if let Some(provider) = live_mount.as_ref().or(self.mount_provider.as_ref()) {
            let _ = provider.disconnect_callbacks().await;
        }
        let _ = tr;
    }

    async fn start_transport(
        self: &Arc<Self>,
        secrets: &dyn SecretStore,
    ) -> Result<(), TgTrunkError> {
        let api_id: i32 = secrets
            .get(KEY_API_ID)?
            .ok_or_else(|| TgTrunkError::SecretStore("missing api_id".to_owned()))?
            .parse()
            .map_err(|_| TgTrunkError::SecretStore("invalid api_id".to_owned()))?;
        let api_hash = secrets
            .get(KEY_API_HASH)?
            .ok_or_else(|| TgTrunkError::SecretStore("missing api_hash".to_owned()))?;
        let db_encryption_key_hex = get_or_create_tdlib_db_key(secrets)?;
        let cfg = TdlibConfig {
            api_id,
            api_hash,
            db_dir: self.data_dir.join("tdlib").join("db"),
            files_dir: self.data_dir.join("tdlib").join("files"),
            db_encryption_key_hex,
        };
        let transport = Arc::new(TdlibTransport::start(cfg).await?);
        let auth_rx = transport.subscribe_auth_states();
        let initial = transport.authorization_state();
        self.runtime.write().await.transport = Some(Arc::clone(&transport));

        let backend = Arc::clone(self);
        let cancel = self.shutdown.child_token();
        tokio::spawn(async move {
            backend
                .forward_auth_loop(initial, auth_rx, transport, cancel)
                .await;
        });
        Ok(())
    }

    async fn forward_auth_loop(
        self: &Arc<Self>,
        initial: Option<AuthorizationState>,
        mut auth_rx: broadcast::Receiver<AuthorizationState>,
        transport: Arc<TdlibTransport>,
        cancel: CancellationToken,
    ) {
        if let Some(st) = initial {
            let done = matches!(st, AuthorizationState::Closed);
            self.handle_auth_state(st, &transport).await;
            if done {
                return;
            }
        }
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                res = tokio::time::timeout(AUTH_WAIT_POLL, auth_rx.recv()) => match res {
                    Ok(Ok(st)) => {
                        let done = matches!(st, AuthorizationState::Closed);
                        self.handle_auth_state(st, &transport).await;
                        if done {
                            break;
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                        if let Some(st) = transport.authorization_state() {
                            self.handle_auth_state(st, &transport).await;
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Err(_) => {}
                }
            }
        }
    }

    async fn handle_auth_state(
        self: &Arc<Self>,
        state: AuthorizationState,
        transport: &Arc<TdlibTransport>,
    ) {
        let step = match state {
            AuthorizationState::WaitPhoneNumber => DaemonAuthStep::WaitPhone,
            AuthorizationState::WaitCode(_) => DaemonAuthStep::WaitCode,
            AuthorizationState::WaitPassword(_) => DaemonAuthStep::WaitPassword,
            AuthorizationState::Ready => DaemonAuthStep::Ready,
            AuthorizationState::Closed => DaemonAuthStep::Closed,
            _ => DaemonAuthStep::Starting,
        };
        self.set_auth_step(step, None).await;
        if step == DaemonAuthStep::Ready {
            self.ensure_coordinator(Arc::clone(transport)).await;
        }
    }

    async fn set_auth_step(&self, step: DaemonAuthStep, error: Option<String>) {
        self.runtime.write().await.auth_step = step;
        let _ = self
            .events
            .send(DaemonEvent::AuthStateChanged { step, error });
    }

    async fn ensure_coordinator(self: &Arc<Self>, transport: Arc<TdlibTransport>) {
        // Serialize coordinator creation so concurrent `Ready` events never spawn duplicate watchers.
        let _init_guard = self.lifecycle_lock.lock().await;
        if self.runtime.read().await.coordinator.is_some() {
            return;
        }
        let device_id = match self.ws.load_device_id() {
            Ok(Some(id)) => id,
            Ok(None) => {
                let id = DeviceId::new();
                let _ = self.ws.save_device_id(id);
                id
            }
            Err(err) => {
                warn!("failed to load device id: {err}");
                return;
            }
        };
        let peer_id = (device_id.as_uuid().as_u128() as u64).max(1);
        let fs_factory: DaemonFsFactory = Box::new(|root: &Path| {
            Arc::new(LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new())))
                as Arc<dyn FileSystem>
        });
        let meta_factory: DaemonMetaFactory = Box::new(move || {
            Ok(Arc::new(LoroMetadataStore::new(peer_id)?) as Arc<dyn MetadataStore>)
        });
        let coord = Arc::new(
            MultiBindingCoordinator::new(
                transport,
                Arc::clone(&self.ws),
                Arc::new(SystemClock),
                fs_factory,
                meta_factory,
                EngineConfig::default(),
            )
            .with_snapshot_index(Arc::clone(&self.ws) as Arc<dyn SnapshotIndexStore>),
        );
        let wc = self.shutdown.child_token();
        {
            let mut rt = self.runtime.write().await;
            rt.coordinator = Some(Arc::clone(&coord));
            rt.watch_cancel = Some(wc.clone());
        }
        let mut ev_rx = coord.subscribe();
        let ev_tx = self.events.clone();
        let ev_cancel = wc.clone();
        let ev_backend = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = ev_cancel.cancelled() => break,
                    res = ev_rx.recv() => match res {
                        Ok(ev) => {
                            let should_refresh = matches!(
                                ev.event,
                                tgtrunk_model::SyncEvent::Finished
                                    | tgtrunk_model::SyncEvent::CheckpointWritten { .. }
                            );
                            let _ = ev_tx.send(DaemonEvent::Binding(Box::new(ev)));
                            if should_refresh
                                && let Err(err) = ev_backend.refresh_mount_entries().await
                            {
                                warn!("live mount refresh skipped: {err}");
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let _ = ev_tx.send(DaemonEvent::ResyncRequired);
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        });
        let watch_coord = Arc::clone(&coord);
        let watch_handle = tokio::spawn(async move {
            if let Err(err) = watch_coord.watch(wc).await {
                warn!("daemon watch exited: {err}");
            }
        });
        self.runtime.write().await.watch_task = Some(watch_handle);
        if let Ok(info) = coord.account_info().await {
            self.runtime.write().await.account_info = Some(info);
        }
        let _ = coord.refresh_channel_titles().await;
        if let Err(err) = self.activate_mount_if_needed().await {
            warn!("virtual mount activation skipped: {err}");
        }
        let is_premium = coord.account_info().await.is_ok_and(|i| i.is_premium);
        if let Err(err) = self.replay_dirty_mount_nodes(is_premium) {
            warn!("dirty mount replay skipped: {err}");
        }
        // Schedule low-frequency throttled immutable snapshot auto-GC (<= 5 deletes / 6h tick).
        let gc_backend = Arc::clone(self);
        let gc_cancel = self.shutdown.child_token();
        tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(tgtrunk_engine::snapshot_protocol::SNAPSHOT_GC_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                tokio::select! {
                    () = gc_cancel.cancelled() => break,
                    _ = interval.tick() => {
                        if let Err(err) = gc_backend.run_snapshot_gc_tick().await {
                            warn!("snapshot auto-GC tick skipped: {err}");
                        }
                    }
                }
            }
        });
    }

    /// Evaluates indexed snapshot VVs per active channel and deletes up to 5 dominated stale snapshots.
    pub async fn run_snapshot_gc_tick(&self) -> Result<usize, TgTrunkError> {
        let Some(transport) = self.runtime.read().await.transport.clone() else {
            return Ok(0);
        };
        let now = SystemClock.now_unix();
        let meta = LoroMetadataStore::new(1)?;
        let channels = self.ws.list_channels()?;
        let bindings = self.ws.list_bindings()?;
        let mount_bindings = self.ws.list_mount_only_bindings()?;
        let mut deleted_total = 0_usize;

        for ch in channels {
            let active = bindings
                .iter()
                .chain(mount_bindings.iter())
                .any(|b| b.channel_id == ch.channel_id && !b.paused);
            if !active {
                continue;
            }
            let can_write = self
                .flood_scheduler
                .lock()
                .ok()
                .is_none_or(|mut s| s.can_write(ch.channel_id, now));
            if !can_write {
                continue;
            }
            let indexed = self.ws.list_snapshot_index_entries(ch.channel_id)?;
            if indexed.len() < 3 {
                continue;
            }
            let snaps: Vec<tgtrunk_engine::snapshot_protocol::GcSnapshot> = indexed
                .iter()
                .map(|r| tgtrunk_engine::snapshot_protocol::GcSnapshot {
                    msg_id: r.msg_id,
                    base_max_msg_id: r.base_max_msg_id,
                    created_unix: r.created_at,
                    vv: r.vv_blob.clone(),
                })
                .collect();
            let cands: Vec<tgtrunk_engine::snapshot_protocol::GcCandidate> = indexed
                .iter()
                .map(|r| tgtrunk_engine::snapshot_protocol::GcCandidate {
                    msg_id: r.msg_id,
                    created_unix: r.created_at,
                    vv: r.vv_blob.clone(),
                })
                .collect();
            let to_delete = tgtrunk_engine::snapshot_protocol::select_gc_deletions_capped(
                &snaps,
                &cands,
                now,
                |newer, older| meta.vv_strictly_dominates(newer, older).unwrap_or(false),
            );
            if !to_delete.is_empty() {
                transport.delete_messages(ch.channel_id, &to_delete).await?;
                // Prune deleted snapshots locally so dead rows never inflate the >= 2 quorum.
                for msg_id in &to_delete {
                    let _ = self.ws.delete_snapshot_index_entry(ch.channel_id, *msg_id);
                }
                deleted_total += to_delete.len();
            }
        }
        Ok(deleted_total)
    }

    /// Scans `dirty_local` nodes after reboot, verifies SHA-256 + size cap, and queues uploads.
    pub fn replay_dirty_mount_nodes(&self, is_premium: bool) -> Result<usize, TgTrunkError> {
        let dirty_nodes = self.ws.list_dirty_mount_nodes()?;
        let mut replayed = 0_usize;
        for mut state in dirty_nodes {
            if let Err(err) = check_writeback_size_limit(state.size_bytes, is_premium) {
                state.hydration_state = HydrationState::Error;
                state.last_error = Some(err.to_string());
                state.updated_at = SystemClock.now_unix();
                self.ws.upsert_mount_node_state(&state)?;
                continue;
            }
            let Some(staged_path) = state.staged_path.clone() else {
                state.hydration_state = HydrationState::Error;
                state.last_error = Some("missing staged file for pending upload".to_owned());
                state.updated_at = SystemClock.now_unix();
                self.ws.upsert_mount_node_state(&state)?;
                continue;
            };
            // If the file vanished while offline, route through DeletePolicy + cumulative Mass-Delete Guard.
            if !staged_path.exists() {
                let _ = self.delete_virtual_node(state.binding_id, state.node_id);
                continue;
            }
            // Re-hash if the user kept editing while tgtrunkd was stopped instead of failing permanently.
            match tgtrunk_fs::sha256_path(&staged_path) {
                Ok(actual_sha) => {
                    if state.staged_sha256.as_ref() != Some(&actual_sha) {
                        state.staged_sha256 = Some(actual_sha);
                        state.updated_at = SystemClock.now_unix();
                        self.ws.upsert_mount_node_state(&state)?;
                    }
                }
                Err(err) if crate::mount_worker::is_sharing_violation_error(&err) => {
                    continue;
                }
                Err(err) => {
                    state.hydration_state = HydrationState::Error;
                    state.last_error = Some(err.to_string());
                    state.updated_at = SystemClock.now_unix();
                    self.ws.upsert_mount_node_state(&state)?;
                    continue;
                }
            }
            let store = self.ws.binding_store(state.binding_id);
            let rel_path = match store.get_synced_file_by_node(&state.node_id)? {
                Some(entry) => entry.rel_path,
                None => {
                    let Some(name) = staged_path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    RelPath::parse(name)?
                }
            };
            store.enqueue_job(
                tgtrunk_model::QueueJobKind::Upload,
                Some(state.node_id),
                &rel_path,
                None,
            )?;
            replayed += 1;
        }
        Ok(replayed)
    }

    /// Starts the OS virtual mount and publishes placeholders when mount-only bindings exist.
    async fn activate_mount_if_needed(&self) -> Result<(), TgTrunkError> {
        let mount_bindings = self.ws.list_mount_only_bindings()?;
        if mount_bindings.is_empty() {
            return Ok(());
        }
        let Some(home) = self.effective_mount_root() else {
            return Ok(());
        };
        for binding in self.ws.list_bindings()? {
            if let Some(local_root) = &binding.local_root
                && tgtrunk_store::paths_overlap(local_root, &home)
            {
                return Err(TgTrunkError::InvalidState(format!(
                    "mount root '{}' overlaps existing binding folder '{}'",
                    home.display(),
                    local_root.display()
                )));
            }
        }
        let (entries, hydration_map) = self.collect_mount_entries(&mount_bindings)?;
        if let Ok(mut guard) = self.mount_requests.lock() {
            *guard = hydration_map;
        }
        let transport = self.runtime.read().await.transport.clone();

        let transport_for_worker = transport.clone();
        #[cfg(target_os = "windows")]
        let win_cfapi_handle: Option<Arc<tgtrunk_mount_windows::WindowsCfapiProvider>>;
        #[cfg(target_os = "windows")]
        let provider: Option<Arc<dyn VirtualDriveProvider>> = match transport {
            Some(tr) => {
                let broker = Arc::new(TdlibHydrationBroker::new(
                    tr.range_fetcher(),
                    DEFAULT_HYDRATION_CACHE_BYTES,
                ));
                let requests = Arc::clone(&self.mount_requests);
                let cancels: Arc<
                    std::sync::Mutex<std::collections::HashMap<NodeId, CancellationToken>>,
                > = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
                let active_counter = Arc::clone(&self.active_hydrations);
                let handle = tokio::runtime::Handle::current();
                let cancels_fetch = Arc::clone(&cancels);
                let files_dir_win = self.data_dir.join("tdlib").join("files");
                let fetch: tgtrunk_mount_windows::HydrationCallback =
                    Arc::new(move |node_id, offset, dst| {
                        let req = requests
                            .lock()
                            .ok()
                            .and_then(|map| map.get(&node_id).cloned())
                            .ok_or_else(|| {
                                TgTrunkError::NotFound(format!(
                                    "mount node '{node_id}' not indexed"
                                ))
                            })?;
                        // Check TDLib's actual volume before downloading sparse prefetch bytes.
                        let check_bytes = req
                            .total_size
                            .min(tgtrunk_transport_tdlib::PREFETCH_WINDOW_BYTES);
                        crate::mount_worker::check_mount_transfer_disk_space(
                            &files_dir_win,
                            check_bytes,
                        )?;
                        let token = CancellationToken::new();
                        if let Ok(mut guard) = cancels_fetch.lock() {
                            guard.insert(node_id, token.clone());
                        }
                        active_counter.fetch_add(1, Ordering::Relaxed);
                        let res = handle.block_on(broker.read_chunk(&req, offset, dst, token));
                        active_counter.fetch_sub(1, Ordering::Relaxed);
                        if let Ok(mut guard) = cancels_fetch.lock() {
                            guard.remove(&node_id);
                        }
                        res
                    });
                let cancel_cb: tgtrunk_mount_windows::CancelCallback = Arc::new(move |node_id| {
                    if let Ok(guard) = cancels.lock()
                        && let Some(token) = guard.get(&node_id)
                    {
                        token.cancel();
                    }
                });
                // Sub-10ms local policy callbacks only — never call TDLib/network inside CFAPI callbacks.
                let backend_del = self.clone();
                let delete_cb: tgtrunk_mount_windows::DeleteCallback = Arc::new(move |node_id| {
                    let bindings = backend_del.ws.list_mount_only_bindings()?;
                    for b in bindings {
                        if backend_del
                            .ws
                            .binding_store(b.binding_id)
                            .get_synced_file_by_node(&node_id)?
                            .is_some()
                        {
                            return backend_del.delete_virtual_node(b.binding_id, node_id);
                        }
                    }
                    Ok(())
                });
                let backend_ren = self.clone();
                let rename_root = home.clone();
                let rename_cb: tgtrunk_mount_windows::RenameCallback =
                    Arc::new(move |node_id, target| {
                        let target_path = Path::new(target);
                        let maps = crate::mount_worker::build_mount_folder_maps(&backend_ren.ws)?;
                        let bindings = backend_ren.ws.list_mount_only_bindings()?;
                        for b in bindings {
                            let store = backend_ren.ws.binding_store(b.binding_id);
                            if let Some(entry) = store.get_synced_file_by_node(&node_id)? {
                                let new_rel = crate::mount_worker::evaluate_mount_rename(
                                    &rename_root,
                                    b.binding_id,
                                    target_path,
                                    &maps,
                                    true,
                                )?;
                                backend_ren.ws.rename_virtual_subtree(
                                    b.binding_id,
                                    Some(&node_id),
                                    &entry.rel_path,
                                    &new_rel,
                                )?;
                                return Ok(());
                            }
                        }
                        Ok(())
                    });
                let backend_dir_del = self.clone();
                let dir_delete_cb: tgtrunk_mount_windows::DirDeleteCallback =
                    Arc::new(move |rel_dir| {
                        let maps =
                            crate::mount_worker::build_mount_folder_maps(&backend_dir_del.ws)?;
                        let normalized = rel_dir.replace('\\', "/");
                        let Some((folder, inner)) = normalized.split_once('/') else {
                            return Err(TgTrunkError::InvalidState(
                                "channel root directory delete blocked".to_owned(),
                            ));
                        };
                        let Some(&bid) = maps.folder_to_binding.get(&folder.to_lowercase()) else {
                            return Err(TgTrunkError::InvalidState(
                                "unmapped directory delete blocked".to_owned(),
                            ));
                        };
                        let prefix = format!("{inner}/");
                        let files = backend_dir_del.ws.binding_store(bid).list_synced_files()?;
                        for file in files {
                            let path_str = file.rel_path.as_str();
                            if path_str == inner || path_str.starts_with(&prefix) {
                                backend_dir_del.delete_virtual_node(bid, file.node_id)?;
                            }
                        }
                        Ok(())
                    });
                let backend_dir_ren = self.clone();
                let dir_rename_root = home.clone();
                let dir_rename_cb: tgtrunk_mount_windows::DirRenameCallback =
                    Arc::new(move |rel_dir, target| {
                        let maps =
                            crate::mount_worker::build_mount_folder_maps(&backend_dir_ren.ws)?;
                        let normalized = rel_dir.replace('\\', "/");
                        let Some((folder, inner)) = normalized.split_once('/') else {
                            return Err(TgTrunkError::InvalidState(
                                "channel root directory rename blocked".to_owned(),
                            ));
                        };
                        let Some(&source_bid) = maps.folder_to_binding.get(&folder.to_lowercase())
                        else {
                            return Err(TgTrunkError::InvalidState(
                                "unmapped directory rename blocked".to_owned(),
                            ));
                        };
                        let old_rel = RelPath::parse(inner)?;
                        let new_rel = crate::mount_worker::evaluate_mount_rename(
                            &dir_rename_root,
                            source_bid,
                            Path::new(target),
                            &maps,
                            true,
                        )?;
                        backend_dir_ren
                            .ws
                            .rename_virtual_subtree(source_bid, None, &old_rel, &new_rel)?;
                        Ok(())
                    });
                let cfapi = Arc::new(
                    tgtrunk_mount_windows::WindowsCfapiProvider::new()
                        .with_hydration_callback(fetch)
                        .with_cancel_callback(cancel_cb)
                        .with_delete_callback(delete_cb)
                        .with_dir_delete_callback(dir_delete_cb)
                        .with_rename_callback(rename_cb)
                        .with_dir_rename_callback(dir_rename_cb),
                );
                win_cfapi_handle = Some(Arc::clone(&cfapi));
                Some(cfapi as Arc<dyn VirtualDriveProvider>)
            }
            None => {
                win_cfapi_handle = None;
                self.mount_provider.clone()
            }
        };
        #[cfg(target_os = "linux")]
        let provider: Option<Arc<dyn VirtualDriveProvider>> = match transport {
            Some(tr) => {
                // Bridge sync FUSE threads to Tokio via bounded channel so callbacks never call Handle::block_on.
                type FuseReadJob = (
                    HydrationRequest,
                    u64,
                    usize,
                    std::sync::mpsc::SyncSender<Result<Vec<u8>, TgTrunkError>>,
                );
                let broker = Arc::new(TdlibHydrationBroker::new(
                    tr.range_fetcher(),
                    DEFAULT_HYDRATION_CACHE_BYTES,
                ));
                let (job_tx, mut job_rx) = tokio::sync::mpsc::channel::<FuseReadJob>(16);
                let active_worker = Arc::clone(&self.active_hydrations);
                let worker_cancel = self.shutdown.child_token();
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            () = worker_cancel.cancelled() => break,
                            maybe_job = job_rx.recv() => {
                                let Some((req, offset, len, reply_tx)) = maybe_job else { break };
                                let broker = Arc::clone(&broker);
                                let active = Arc::clone(&active_worker);
                                tokio::spawn(async move {
                                    active.fetch_add(1, Ordering::Relaxed);
                                    let mut buf = vec![0_u8; len];
                                    let res = broker
                                        .read_chunk(&req, offset, &mut buf, CancellationToken::new())
                                        .await
                                        .map(|n| {
                                            buf.truncate(n);
                                            buf
                                        });
                                    active.fetch_sub(1, Ordering::Relaxed);
                                    let _ = reply_tx.send(res);
                                });
                            }
                        }
                    }
                });
                let requests = Arc::clone(&self.mount_requests);
                let files_dir_linux = self.data_dir.join("tdlib").join("files");
                let fetch: tgtrunk_mount_linux::HydrationCallback =
                    Arc::new(move |node_id, offset, dst| {
                        let req = requests
                            .lock()
                            .ok()
                            .and_then(|map| map.get(&node_id).cloned())
                            .ok_or_else(|| {
                                TgTrunkError::NotFound(format!(
                                    "mount node '{node_id}' not indexed"
                                ))
                            })?;
                        let check_bytes = req
                            .total_size
                            .min(tgtrunk_transport_tdlib::PREFETCH_WINDOW_BYTES);
                        crate::mount_worker::check_mount_transfer_disk_space(
                            &files_dir_linux,
                            check_bytes,
                        )?;
                        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
                        job_tx
                            .blocking_send((req, offset, dst.len(), reply_tx))
                            .map_err(|_| {
                                TgTrunkError::Transport("FUSE hydration worker closed".to_owned())
                            })?;
                        let bytes =
                            reply_rx
                                .recv_timeout(Duration::from_secs(65))
                                .map_err(|_| {
                                    TgTrunkError::Transport("FUSE hydration timed out".to_owned())
                                })??;
                        let n = bytes.len().min(dst.len());
                        dst[..n].copy_from_slice(&bytes[..n]);
                        Ok(n)
                    });
                Some(Arc::new(
                    tgtrunk_mount_linux::LinuxFuseProvider::new().with_hydration_callback(fetch),
                ))
            }
            None => self.mount_provider.clone(),
        };
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let provider = {
            let _ = transport;
            self.mount_provider.clone()
        };
        let Some(provider) = provider else {
            return Ok(());
        };
        tgtrunk_engine::mount_state::ensure_owned_mount_root(&home)?;
        #[cfg(target_os = "windows")]
        if let Ok(exe) = std::env::current_exe() {
            let _ = tgtrunk_mount_windows::write_root_desktop_ini(&home, &exe);
        }
        provider
            .register_root(&tgtrunk_model::MountRootConfig {
                mount_root: home.clone(),
                display_name: "TgTrunk".to_owned(),
                max_cache_bytes: 5 * 1024 * 1024 * 1024,
            })
            .await?;
        #[cfg(target_os = "windows")]
        if let Some(cfapi) = &win_cfapi_handle
            && let Err(err) = cfapi.seed_published_index(&entries)
        {
            warn!("failed seeding PublishedIndex on cold restart: {err}");
        }
        provider.publish_entries(&entries).await?;
        let wb_cancel = self.shutdown.child_token();
        {
            let mut rt = self.runtime.write().await;
            // Cancel any prior mount watcher/flush/drain loops before replacing live_mount.
            if let Some(prev) = rt.mount_cancel.replace(wb_cancel.clone()) {
                prev.cancel();
            }
            rt.live_mount = Some(provider);
        }
        crate::mount_worker::spawn_mount_fs_watcher(
            home.clone(),
            self.mount_wb.clone(),
            Arc::clone(&self.ws),
            wb_cancel.clone(),
        );
        let flush_backend = self.clone();
        let flush_cancel = wb_cancel.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(250));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    () = flush_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        if let Err(err) = flush_backend.flush_mount_writebacks(std::time::Instant::now()) {
                            warn!("mount writeback flush skipped: {err}");
                        }
                    }
                }
            }
        });
        if let Some(tr) = transport_for_worker {
            let drain_backend = self.clone();
            let drain_home = home;
            #[cfg(target_os = "windows")]
            let sync_marker: Option<crate::mount_worker::PlaceholderSyncMarker> =
                win_cfapi_handle.as_ref().map(|cfapi| {
                    let cf = Arc::clone(cfapi);
                    Arc::new(move |path: &Path, node_id: NodeId, is_existing: bool| {
                        if is_existing {
                            cf.mark_placeholder_in_sync(path)
                        } else {
                            cf.convert_file_to_placeholder(path, node_id)
                        }
                    }) as crate::mount_worker::PlaceholderSyncMarker
                });
            #[cfg(not(target_os = "windows"))]
            let sync_marker: Option<crate::mount_worker::PlaceholderSyncMarker> = None;
            tokio::spawn(async move {
                let device_id = drain_backend
                    .ws
                    .load_device_id()
                    .ok()
                    .flatten()
                    .unwrap_or_else(DeviceId::new);
                let peer_id = (device_id.as_uuid().as_u128() as u64).max(1);
                let Ok(meta_store) = LoroMetadataStore::new(peer_id) else {
                    return;
                };
                let meta = Arc::new(meta_store);
                let mut ticker = tokio::time::interval(Duration::from_secs(1));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        () = wb_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            let is_premium = drain_backend
                                .runtime
                                .read()
                                .await
                                .account_info
                                .as_ref()
                                .is_some_and(|i| i.is_premium);
                            let Ok(folder_maps) =
                                crate::mount_worker::build_mount_folder_maps(&drain_backend.ws)
                            else {
                                continue;
                            };
                            let ctx = crate::mount_worker::DrainMountContext {
                                mount_root: &drain_home,
                                data_dir: &drain_backend.data_dir,
                                device_id,
                                is_premium,
                                now_unix: SystemClock.now_unix(),
                                folder_maps: &folder_maps,
                                channel_spacing: crate::mount_worker::DEFAULT_CHANNEL_SPACING,
                                sync_marker: sync_marker.as_ref(),
                            };
                            if let Err(err) = crate::mount_worker::drain_mount_upload_queue_once(
                                &drain_backend.ws,
                                &tr,
                                &meta,
                                &drain_backend.mount_wb,
                                &drain_backend.flood_scheduler,
                                &drain_backend.events,
                                &ctx,
                            )
                            .await
                            {
                                warn!("mount upload drain skipped: {err}");
                            }
                        }
                    }
                }
            });
        }
        Ok(())
    }

    /// Flushes debounced mount edits/deletes, enforcing cumulative Mass-Delete Guard per binding.
    pub fn flush_mount_writebacks(
        &self,
        now: std::time::Instant,
    ) -> Result<tgtrunk_engine::writeback::WritebackFlushOutcome, TgTrunkError> {
        crate::mount_worker::flush_coalesced_mount_events(
            self.ws.as_ref(),
            &self.mount_wb,
            &self.events,
            now,
            SystemClock.now_unix(),
        )
    }

    /// Re-snapshots mount-only bindings and pushes diffs to the live virtual mount without restart.
    pub async fn refresh_mount_entries(&self) -> Result<(), TgTrunkError> {
        let live_mount = self.runtime.read().await.live_mount.clone();
        let Some(provider) = live_mount else {
            return self.activate_mount_if_needed().await;
        };
        let ws = Arc::clone(&self.ws);
        let backend = self.clone();
        let (entries, hydration_map) = run_blocking(move || {
            let mount_bindings = ws.list_mount_only_bindings()?;
            backend.collect_mount_entries(&mount_bindings)
        })
        .await?;
        if let Ok(mut guard) = self.mount_requests.lock() {
            *guard = hydration_map;
        }
        // Call OS mount adapter strictly outside SQLite locks.
        provider.publish_entries(&entries).await
    }

    fn collect_mount_entries(
        &self,
        mount_bindings: &[SyncBinding],
    ) -> Result<
        (
            Vec<VirtualMountEntry>,
            std::collections::HashMap<NodeId, HydrationRequest>,
        ),
        TgTrunkError,
    > {
        let channels: std::collections::HashMap<ChannelId, String> = self
            .ws
            .list_channels()?
            .into_iter()
            .map(|c| (c.channel_id, c.title))
            .collect();
        let labels: Vec<MountBindingLabel> = mount_bindings
            .iter()
            .map(|b| MountBindingLabel {
                binding_id: b.binding_id,
                channel_title: channels
                    .get(&b.channel_id)
                    .cloned()
                    .unwrap_or_else(|| "Untitled channel".to_owned()),
                remote_prefix: b.remote_prefix.clone(),
            })
            .collect();
        let folder_names = compute_mount_folder_names(&labels);
        let mut entries = Vec::new();
        let mut requests = std::collections::HashMap::new();
        for binding in mount_bindings {
            let Some(folder) = folder_names.get(&binding.binding_id) else {
                continue;
            };
            let title = channels
                .get(&binding.channel_id)
                .cloned()
                .unwrap_or_else(|| "Untitled channel".to_owned());
            let files = self
                .ws
                .binding_store(binding.binding_id)
                .list_synced_files()?;
            let raw_pairs: Vec<(NodeId, RelPath)> = files
                .iter()
                .map(|f| (f.node_id, f.rel_path.clone()))
                .collect();
            let (kept, collisions) = partition_case_fold_collisions(&raw_pairs);
            let allowed_nodes: HashSet<NodeId> = kept.into_iter().map(|(id, _)| id).collect();
            for (node_id, rel_path, reason) in collisions {
                warn!(
                    binding_id = %binding.binding_id,
                    %node_id,
                    path = %rel_path,
                    %reason,
                    "skipping colliding virtual mount entry"
                );
            }
            for file in files {
                if !allowed_nodes.contains(&file.node_id) {
                    continue;
                }
                let rel_str = format!("{}/{}", folder.as_str(), file.rel_path.as_str());
                let Ok(mount_rel_path) = RelPath::parse(&rel_str) else {
                    continue;
                };
                let hydration_state = self
                    .ws
                    .get_mount_node_state(binding.binding_id, &file.node_id)?
                    .map_or(HydrationState::Cloud, |s| s.hydration_state);
                requests.insert(
                    file.node_id,
                    HydrationRequest {
                        channel_id: binding.channel_id,
                        msg_id: file.msg_id,
                        remote_file_id: file.remote_file_id.clone(),
                        total_size: file.size,
                    },
                );
                entries.push(VirtualMountEntry {
                    binding_id: binding.binding_id,
                    node_id: file.node_id,
                    mount_rel_path,
                    size_bytes: file.size,
                    modified_at: file.mtime,
                    is_dir: false,
                    hydration_state,
                    channel_title: title.clone(),
                });
            }
        }
        Ok((entries, requests))
    }

    async fn build_status(&self) -> DaemonStatus {
        // Snapshot runtime handles and release the RwLock before SQLite/WalkDir/autostart I/O.
        let (coord, auth_step, account_info) = {
            let rt = self.runtime.read().await;
            (
                rt.coordinator.clone(),
                rt.auth_step,
                rt.account_info.clone(),
            )
        };
        let active_hydrations = self.active_hydrations.load(Ordering::Relaxed);
        let backend = self.clone();
        let (bindings, autostart_enabled, tdlib_cache_bytes) =
            tokio::task::spawn_blocking(move || {
                let bindings = backend
                    .coordinator_or_store_statuses(coord.as_deref())
                    .unwrap_or_default();
                let autostart = backend.autostart.is_enabled().unwrap_or_else(|_| {
                    backend
                        .ws
                        .load_ui_preferences()
                        .map_or(true, |p| p.start_at_login)
                });
                let cache_dir = backend.data_dir.join("tdlib").join("files");
                (bindings, autostart, dir_size_bytes(&cache_dir))
            })
            .await
            .unwrap_or_default();
        let paused_deletes_total: usize = bindings.iter().map(|b| b.blocked_deletes).sum();
        let active_transfers: usize = bindings
            .iter()
            .map(|b| b.active_transfers)
            .sum::<usize>()
            .saturating_add(active_hydrations);
        let syncing = bindings.iter().any(|b| b.sync_in_flight);
        let all_paused = !bindings.is_empty() && bindings.iter().all(|b| b.binding.paused);
        let health = if matches!(
            auth_step,
            DaemonAuthStep::NeedsCredentials
                | DaemonAuthStep::WaitPhone
                | DaemonAuthStep::WaitCode
                | DaemonAuthStep::WaitPassword
        ) {
            DaemonHealth::NeedsAuth
        } else if auth_step == DaemonAuthStep::Starting {
            DaemonHealth::Starting
        } else if syncing {
            DaemonHealth::Syncing
        } else if all_paused {
            DaemonHealth::Paused
        } else {
            DaemonHealth::Running
        };
        let flood_wait_secs = self
            .flood_scheduler
            .lock()
            .ok()
            .and_then(|mut s| s.max_remaining_secs(SystemClock.now_unix()));
        DaemonStatus {
            protocol_version: DaemonProtocolVersion::CURRENT,
            daemon_version: self.version.clone(),
            pid: std::process::id(),
            health,
            auth_step,
            autostart_enabled,
            account_info,
            bindings_count: bindings.len(),
            active_transfers,
            paused_deletes_total,
            tdlib_cache_bytes,
            flood_wait_secs,
        }
    }

    fn coordinator_or_store_statuses(
        &self,
        coord: Option<&DaemonCoordinator>,
    ) -> Result<Vec<tgtrunk_model::BindingStatus>, TgTrunkError> {
        let now = SystemClock.now_unix();
        let mut out = if let Some(c) = coord {
            c.list_statuses()?
        } else {
            let channels = self
                .ws
                .list_channels()?
                .into_iter()
                .map(|c| (c.channel_id, c))
                .collect::<std::collections::HashMap<_, _>>();
            let mut list = Vec::new();
            let mut bindings = self.ws.list_bindings()?;
            bindings.extend(self.ws.list_mount_only_bindings()?);
            for binding in bindings {
                let store = self.ws.binding_store(binding.binding_id);
                let ch = channels.get(&binding.channel_id);
                list.push(tgtrunk_model::BindingStatus {
                    checkpoint_msg_id: ch.and_then(|c| c.checkpoint_msg_id),
                    channel_title: ch
                        .map_or_else(|| "Untitled channel".to_owned(), |c| c.title.clone()),
                    pending_jobs: store.list_pending_jobs()?.len(),
                    blocked_deletes: 0,
                    index_unavailable: false,
                    active_transfers: 0,
                    synced_count: store.list_synced_files()?.len(),
                    sync_in_flight: false,
                    flood_wait_secs: None,
                    binding,
                });
            }
            list
        };
        for st in &mut out {
            st.flood_wait_secs = self
                .flood_scheduler
                .lock()
                .ok()
                .and_then(|mut s| s.remaining_secs(st.binding.channel_id, now));
            let mount_blocked = self
                .mount_wb
                .blocked_deletes
                .lock()
                .ok()
                .and_then(|m| m.get(&st.binding.binding_id).map(Vec::len))
                .unwrap_or(0);
            st.blocked_deletes = st.blocked_deletes.saturating_add(mount_blocked);
        }
        Ok(out)
    }

    fn ensure_channel_row(&self, channel_id: ChannelId, title: &str) -> Result<(), TgTrunkError> {
        let now = SystemClock.now_unix();
        match self.ws.get_channel(channel_id)? {
            None => self.ws.upsert_channel(&ChannelRecord {
                channel_id,
                title: if title.trim().is_empty() {
                    "Untitled channel".to_owned()
                } else {
                    title.to_owned()
                },
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                last_seen_at: Some(now),
            }),
            Some(existing) if !title.trim().is_empty() && existing.title != title => {
                self.ws.update_channel_title(channel_id, title, now)
            }
            Some(_) => Ok(()),
        }
    }

    fn resolve_binding_meta(
        &self,
        binding_id: BindingId,
    ) -> Result<(ChannelId, DeletePolicy), TgTrunkError> {
        let binding = self
            .ws
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound("binding not found".to_owned()))?;
        Ok((binding.channel_id, binding.delete_policy))
    }

    fn set_node_pinned(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
        pinned: bool,
    ) -> Result<(), TgTrunkError> {
        let mut state = self
            .ws
            .get_mount_node_state(binding_id, &node_id)?
            .unwrap_or(MountNodeState {
                binding_id,
                node_id,
                hydration_state: HydrationState::Cloud,
                pinned_offline: false,
                staged_path: None,
                staged_sha256: None,
                staged_mtime: None,
                size_bytes: 0,
                last_error: None,
                updated_at: SystemClock.now_unix(),
            });
        let target_event = if pinned {
            if state.hydration_state == HydrationState::PinnedOffline {
                return Ok(());
            }
            HydrationEvent::Pin
        } else {
            if state.hydration_state != HydrationState::PinnedOffline {
                return Ok(());
            }
            HydrationEvent::Unpin
        };
        state.hydration_state = transition_hydration(state.hydration_state, target_event)?;
        state.pinned_offline = pinned;
        state.updated_at = SystemClock.now_unix();
        self.ws.upsert_mount_node_state(&state)
    }

    fn dehydrate_mount_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<(), TgTrunkError> {
        let mut state = self
            .ws
            .get_mount_node_state(binding_id, &node_id)?
            .ok_or_else(|| TgTrunkError::NotFound("mount node state not found".to_owned()))?;
        state.hydration_state =
            transition_hydration(state.hydration_state, HydrationEvent::Dehydrate)?;
        if let Some(staged) = state.staged_path.take()
            && staged.exists()
        {
            let _ = fs::remove_file(&staged);
        }
        state.updated_at = SystemClock.now_unix();
        self.ws.upsert_mount_node_state(&state)
    }

    fn delete_virtual_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<(), TgTrunkError> {
        let (_, policy) = self.resolve_binding_meta(binding_id)?;
        let store = self.ws.binding_store(binding_id);
        let entry = store
            .get_synced_file_by_node(&node_id)?
            .ok_or_else(|| TgTrunkError::NotFound("file entry not found".to_owned()))?;
        match plan_mount_delete(policy) {
            MountAction::HideLocallyDismissed => {
                store.mark_local_dismissed(&node_id, &entry.rel_path)?;
                let _ = self.ws.delete_mount_node_state(binding_id, &node_id);
            }
            MountAction::EnqueueMirrorDelete => {
                // Stage into the 2.5s coalescer so sequential Explorer deletes evaluate cumulatively
                // against the pre-batch synced_count (and safe-save rename swaps collapse into edits).
                let total_synced = store.list_synced_files()?.len();
                let mut coalescer = self.mount_wb.coalescer.lock().map_err(|_| {
                    TgTrunkError::InvalidState("writeback coalescer poisoned".to_owned())
                })?;
                coalescer.push_delete_with_baseline(
                    binding_id,
                    node_id,
                    entry.rel_path,
                    total_synced,
                    std::time::Instant::now(),
                );
            }
        }
        Ok(())
    }

    fn list_cached_files_page(
        &self,
        binding_id: BindingId,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<CachedFilePage, TgTrunkError> {
        let Some(binding) = self.ws.get_binding(binding_id)? else {
            return Ok(CachedFilePage {
                entries: Vec::new(),
                next_cursor: None,
            });
        };
        let store = self.ws.binding_store(binding_id);
        let skipped: HashSet<_> = store.list_os_skipped()?;
        let files = store.list_synced_files()?;
        let page_size = usize::try_from(limit.clamp(1, 1000)).unwrap_or(500);
        let start = cursor
            .and_then(|raw| raw.parse::<usize>().ok())
            .unwrap_or(0)
            .min(files.len());
        let end = start.saturating_add(page_size).min(files.len());
        let next_cursor = (end < files.len()).then(|| end.to_string());
        let entries = files[start..end]
            .iter()
            .cloned()
            .map(|entry| {
                let local_present = binding
                    .local_root
                    .as_ref()
                    .is_some_and(|root| root.join(entry.rel_path.as_str()).exists());
                let os_skipped = skipped.contains(&entry.node_id);
                CachedFileEntry {
                    entry,
                    blocked_delete: false,
                    os_skipped,
                    local_present,
                }
            })
            .collect();
        Ok(CachedFilePage {
            entries,
            next_cursor,
        })
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "ergonomic helper called with both owned errors and &str literals"
)]
fn err_reply(err: impl ToString) -> DaemonResponse {
    DaemonResponse::Error {
        message: err.to_string(),
        version_mismatch: None,
    }
}

type SyncAllBatch = Vec<(BindingId, Result<tgtrunk_engine::SyncSummary, TgTrunkError>)>;

fn format_sync_all_response(result: Result<SyncAllBatch, TgTrunkError>) -> DaemonResponse {
    match result {
        Ok(outcomes) => {
            let failed: Vec<_> = outcomes
                .into_iter()
                .filter_map(|(_, r)| r.err().map(|e| e.to_string()))
                .collect();
            if failed.is_empty() {
                DaemonResponse::Ack
            } else {
                err_reply(format!("sync failed: {}", failed.join("; ")))
            }
        }
        Err(err) => err_reply(err),
    }
}

async fn run_blocking<T, F>(work: F) -> Result<T, TgTrunkError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, TgTrunkError> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| TgTrunkError::InvalidState(format!("blocking task failed: {err}")))?
}

fn dir_size_bytes(dir: &Path) -> u64 {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .fold(0_u64, |acc, entry| {
            acc.saturating_add(entry.metadata().map_or(0, |m| m.len()))
        })
}

fn clear_dir_contents(dir: &Path) -> Result<(), TgTrunkError> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|e| TgTrunkError::Filesystem(e.to_string()))? {
        let path = entry
            .map_err(|e| TgTrunkError::Filesystem(e.to_string()))?
            .path();
        if path.is_dir() {
            fs::remove_dir_all(&path).map_err(|e| TgTrunkError::Filesystem(e.to_string()))?;
        } else {
            fs::remove_file(&path).map_err(|e| TgTrunkError::Filesystem(e.to_string()))?;
        }
    }
    Ok(())
}

#[async_trait]
impl DaemonRequestHandler for CoordinatorDaemonBackend {
    async fn handle_command(&self, cmd: DaemonCommand) -> DaemonResponse {
        match cmd {
            DaemonCommand::Handshake(_) => DaemonResponse::Handshake(DaemonHandshake {
                protocol_version: DaemonProtocolVersion::CURRENT,
                daemon_version: self.version.clone(),
                pid: std::process::id(),
            }),
            DaemonCommand::Status => DaemonResponse::Status(self.build_status().await),
            DaemonCommand::ListBindings => {
                let coord = self.runtime.read().await.coordinator.clone();
                let backend = self.clone();
                match run_blocking(move || backend.coordinator_or_store_statuses(coord.as_deref()))
                    .await
                {
                    Ok(list) => DaemonResponse::Bindings(list),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ListCachedFiles {
                binding_id,
                cursor,
                limit,
            } => {
                let backend = self.clone();
                match run_blocking(move || {
                    backend.list_cached_files_page(binding_id, cursor.as_deref(), limit)
                })
                .await
                {
                    Ok(page) => DaemonResponse::CachedFiles(page),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ListDismissedCounts => {
                let backend = self.clone();
                match run_blocking(move || {
                    let mut binding_ids: Vec<BindingId> = backend
                        .ws
                        .list_bindings()
                        .map_or_default(|list| list.into_iter().map(|b| b.binding_id).collect());
                    if let Ok(mount_list) = backend.ws.list_mount_only_bindings() {
                        binding_ids.extend(mount_list.into_iter().map(|b| b.binding_id));
                    }
                    let counts = binding_ids
                        .into_iter()
                        .filter_map(|bid| {
                            let n = backend
                                .ws
                                .binding_store(bid)
                                .list_local_dismissed()
                                .ok()?
                                .len();
                            (n > 0).then_some((bid, n))
                        })
                        .collect();
                    Ok(counts)
                })
                .await
                {
                    Ok(counts) => DaemonResponse::DismissedCounts(counts),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::GetUiPreferences => {
                let ws = Arc::clone(&self.ws);
                match run_blocking(move || ws.load_ui_preferences()).await {
                    Ok(prefs) => DaemonResponse::UiPreferences(prefs),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::SaveUiPreferences(prefs) => {
                let ws = Arc::clone(&self.ws);
                match run_blocking(move || ws.save_ui_preferences(&prefs)).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::SetAutostart { enabled } => {
                let ws = Arc::clone(&self.ws);
                let autostart = Arc::clone(&self.autostart);
                match run_blocking(move || {
                    apply_autostart_preference(ws.as_ref(), autostart.as_ref(), enabled)
                })
                .await
                {
                    Ok(v) => DaemonResponse::Autostart(v),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::SyncAll => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                format_sync_all_response(coord.sync_all().await)
            }
            DaemonCommand::SyncAllUserRequested => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                // User-initiated sync clears in-session skips so cancelled files retry cleanly.
                format_sync_all_response(coord.sync_all_user_requested().await)
            }
            DaemonCommand::SyncBinding { binding_id } => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match coord.sync_binding(binding_id).await {
                    Ok(_) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::FetchNode {
                binding_id,
                node_id,
            } => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match coord.fetch_node(binding_id, node_id).await {
                    Ok(_) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::PinNode {
                binding_id,
                node_id,
                pinned,
            } => {
                let backend = self.clone();
                match run_blocking(move || backend.set_node_pinned(binding_id, node_id, pinned))
                    .await
                {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::DehydrateNode {
                binding_id,
                node_id,
            } => {
                let backend = self.clone();
                match run_blocking(move || backend.dehydrate_mount_node(binding_id, node_id)).await
                {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::RenameVirtualPath {
                from_binding,
                to_binding,
                node_id,
                new_rel_path,
            } => {
                let backend = self.clone();
                let res = run_blocking(move || {
                    let (from_ch, _) = backend.resolve_binding_meta(from_binding)?;
                    let (to_ch, _) = backend.resolve_binding_meta(to_binding)?;
                    plan_mount_rename(from_ch, to_ch)?;
                    if from_binding != to_binding {
                        return Err(TgTrunkError::InvalidState(
                            "moving across separate binding prefixes is not supported; copy instead"
                                .to_owned(),
                        ));
                    }
                    let old_rel = backend
                        .ws
                        .binding_store(from_binding)
                        .get_synced_file_by_node(&node_id)?
                        .map(|e| e.rel_path)
                        .ok_or_else(|| TgTrunkError::NotFound("file entry not found".to_owned()))?;
                    backend
                        .ws
                        .rename_virtual_subtree(
                            from_binding,
                            Some(&node_id),
                            &old_rel,
                            &new_rel_path,
                        )
                        .map(|_| ())
                })
                .await;
                match res {
                    Ok(()) => {
                        if let Err(err) = self.refresh_mount_entries().await {
                            warn!("mount refresh after rename skipped: {err}");
                        }
                        DaemonResponse::Ack
                    }
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::DeleteVirtualPath {
                binding_id,
                node_id,
            } => {
                let backend = self.clone();
                match run_blocking(move || backend.delete_virtual_node(binding_id, node_id)).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ConfirmBlockedDeletes { binding_id } => {
                if let Ok(mut blocked_map) = self.mount_wb.blocked_deletes.lock()
                    && let Some(deletes) = blocked_map.remove(&binding_id)
                {
                    let store = self.ws.binding_store(binding_id);
                    for (node_id, rel_path) in deletes {
                        let msg_id = store
                            .get_synced_file_by_node(&node_id)
                            .ok()
                            .flatten()
                            .and_then(|e| e.msg_id);
                        let _ = store.enqueue_job(
                            tgtrunk_model::QueueJobKind::DeleteRemote,
                            Some(node_id),
                            &rel_path,
                            msg_id,
                        );
                        let _ = self.ws.delete_mount_node_state(binding_id, &node_id);
                    }
                    return DaemonResponse::Ack;
                }
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match coord.confirm_blocked_deletes(binding_id).await {
                    Ok(_) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::SetPaused { binding_id, paused } => {
                let res = match self.runtime.read().await.coordinator.clone() {
                    Some(c) => c.set_paused(binding_id, paused),
                    None => self.ws.get_binding(binding_id).and_then(|opt| {
                        let Some(mut b) = opt else {
                            return Err(TgTrunkError::NotFound("binding not found".to_owned()));
                        };
                        b.paused = paused;
                        self.ws.update_binding(&b)
                    }),
                };
                match res {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::SetAllPaused { paused } => {
                let bindings = match self.ws.list_bindings() {
                    Ok(list) => list,
                    Err(err) => return err_reply(err),
                };
                let coord = self.runtime.read().await.coordinator.clone();
                for mut b in bindings {
                    let res = match &coord {
                        Some(c) => c.set_paused(b.binding_id, paused),
                        None => {
                            b.paused = paused;
                            self.ws.update_binding(&b)
                        }
                    };
                    if let Err(err) = res {
                        return err_reply(err);
                    }
                }
                if let Ok(mount_bindings) = self.ws.list_mount_only_bindings() {
                    for mb in mount_bindings {
                        if let Err(err) = self.ws.set_mount_binding_paused(mb.binding_id, paused) {
                            return err_reply(err);
                        }
                    }
                }
                DaemonResponse::Ack
            }
            DaemonCommand::PreviewBinding(draft) => {
                let Some(local_root) = draft.local_root.as_deref() else {
                    return err_reply("preview requires a local folder path");
                };
                if let Err(err) = self.ensure_not_overlapping_mount_root(local_root) {
                    return err_reply(err);
                }
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match coord
                    .preview_binding(
                        local_root,
                        draft.channel_id,
                        draft.remote_prefix.as_ref(),
                        draft.mode,
                        draft.delete_policy,
                    )
                    .await
                {
                    Ok(preview) => DaemonResponse::Preview(preview),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::CreateBinding(draft) => {
                if let Some(local_root) = draft.local_root.as_deref()
                    && let Err(err) = self.ensure_not_overlapping_mount_root(local_root)
                {
                    return err_reply(err);
                }
                if let Err(err) = self.ensure_channel_row(draft.channel_id, &draft.channel_title) {
                    return err_reply(err);
                }
                let res = match (
                    &draft.local_root,
                    self.runtime.read().await.coordinator.clone(),
                ) {
                    (Some(local_root), Some(c)) => {
                        c.add_binding_with_promotion(
                            local_root,
                            draft.channel_id,
                            &draft.channel_title,
                            draft.remote_prefix,
                            draft.mode,
                            draft.delete_policy,
                        )
                        .await
                    }
                    (local_root, _) => {
                        let binding = SyncBinding {
                            binding_id: BindingId::new(),
                            channel_id: draft.channel_id,
                            local_root: local_root.clone(),
                            remote_prefix: draft.remote_prefix,
                            sync_mode: draft.mode,
                            delete_policy: draft.delete_policy,
                            paused: false,
                            created_at: SystemClock.now_unix(),
                        };
                        if local_root.is_some() {
                            self.ws.create_binding(&binding).map(|()| binding)
                        } else {
                            self.ws
                                .create_mount_only_binding(&binding)
                                .map(|()| binding)
                        }
                    }
                };
                match res {
                    Ok(binding) => {
                        if binding.local_root.is_none()
                            && let Err(err) = self.refresh_mount_entries().await
                        {
                            warn!("dynamic mount refresh after CreateBinding skipped: {err}");
                        }
                        DaemonResponse::Binding(binding)
                    }
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::UpdateBindingRules {
                binding_id,
                mode,
                delete_policy,
            } => {
                let res = match self.runtime.read().await.coordinator.clone() {
                    Some(c) => c
                        .update_binding_rules(binding_id, mode, delete_policy)
                        .map(|_| ()),
                    None => self.ws.get_binding(binding_id).and_then(|opt| {
                        let Some(mut b) = opt else {
                            return Err(TgTrunkError::NotFound("binding not found".to_owned()));
                        };
                        b.sync_mode = mode;
                        b.delete_policy = delete_policy;
                        self.ws.update_binding(&b)
                    }),
                };
                match res {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::UpdateBinding(update) => {
                let coord = self.runtime.read().await.coordinator.clone();
                if let Some(c) = coord {
                    return match c.update_binding_with_summary(update).await {
                        Ok(out) => DaemonResponse::BindingUpdated(out),
                        Err(err) => err_reply(err),
                    };
                }
                let res = self.ws.get_binding(update.binding_id).and_then(|opt| {
                    let Some(mut b) = opt else {
                        return Err(TgTrunkError::NotFound("binding not found".to_owned()));
                    };
                    if b.remote_prefix != update.remote_prefix {
                        return Err(TgTrunkError::InvalidState(
                            "Telegram not connected yet".to_owned(),
                        ));
                    }
                    let switched_to_mirror =
                        b.sync_mode == SyncMode::OnDemand && update.sync_mode == SyncMode::Mirror;
                    b.sync_mode = update.sync_mode;
                    b.delete_policy = update.delete_policy;
                    self.ws.update_binding(&b)?;
                    Ok(tgtrunk_model::BindingUpdateOutcome {
                        binding: b,
                        prefix_changed: false,
                        switched_to_mirror,
                        eviction: None,
                    })
                });
                match res {
                    Ok(out) => DaemonResponse::BindingUpdated(out),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ListRemoteFiles { binding_id } => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                DaemonResponse::RemoteFiles(coord.list_remote_files(binding_id))
            }
            DaemonCommand::ListBlockedDeletePaths { binding_id } => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                DaemonResponse::BlockedDeletePaths(coord.list_blocked_delete_paths(binding_id))
            }
            DaemonCommand::ResyncDismissed { binding_id } => {
                let Some(coord) = self.runtime.read().await.coordinator.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match coord.clear_dismissed_nodes(binding_id) {
                    Ok(_) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::RemoveBinding { binding_id } => {
                let res = match self.runtime.read().await.coordinator.clone() {
                    Some(c) => c.remove_binding(binding_id).map(|()| true),
                    None => self.ws.delete_binding(binding_id).map(|()| true),
                };
                match res {
                    Ok(removed) => {
                        if removed && let Err(err) = self.refresh_mount_entries().await {
                            warn!("dynamic mount refresh after RemoveBinding skipped: {err}");
                        }
                        DaemonResponse::BindingRemoved(removed)
                    }
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::CreateChannel { title } => {
                let Some(tr) = self.runtime.read().await.transport.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match tr.create_private_channel(title.trim()).await {
                    Ok(ch) => {
                        let _ = self.ensure_channel_row(ch.id, &ch.title);
                        DaemonResponse::Channel(ch)
                    }
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ClearCache => {
                if self.runtime.read().await.transport.is_some() {
                    return err_reply(
                        "stop tgtrunkd before clearing live TDLib cache (`tgtrunk daemon stop`)",
                    );
                }
                let cache_dir = self.data_dir.join("tdlib").join("files");
                match clear_dir_contents(&cache_dir) {
                    Ok(()) => DaemonResponse::CacheCleared(dir_size_bytes(&cache_dir)),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::OnboardingSubmitCredentials { api_id, api_hash } => {
                let _guard = self.lifecycle_lock.lock().await;
                if self.runtime.read().await.transport.is_some() {
                    return err_reply("Telegram session already running; sign out first");
                }
                let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
                if let Err(err) = secrets.set(KEY_API_ID, &api_id.to_string()) {
                    return err_reply(err);
                }
                if let Err(err) = secrets.set(KEY_API_HASH, api_hash.trim()) {
                    return err_reply(err);
                }
                match Arc::new(self.clone()).start_transport(&secrets).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::OnboardingSubmitPhone { phone } => {
                let Some(tr) = self.runtime.read().await.transport.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match tr.submit_phone(phone.trim()).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::OnboardingSubmitCode { code } => {
                let Some(tr) = self.runtime.read().await.transport.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match tr.submit_code(code.trim()).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::OnboardingSubmitPassword { password } => {
                let Some(tr) = self.runtime.read().await.transport.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match tr.submit_password(&password).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ListTelegramChannels => {
                let Some(tr) = self.runtime.read().await.transport.clone() else {
                    return err_reply("Telegram not connected yet");
                };
                match tr.list_channels().await {
                    Ok(list) => DaemonResponse::Channels(list),
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::SignOut => {
                let _guard = self.lifecycle_lock.lock().await;
                let (wc, wt, mc, live_mount, tr) = {
                    let mut rt = self.runtime.write().await;
                    (
                        rt.watch_cancel.take(),
                        rt.watch_task.take(),
                        rt.mount_cancel.take(),
                        rt.live_mount.take(),
                        rt.transport.clone(),
                    )
                };
                if let Some(cancel) = wc {
                    cancel.cancel();
                }
                if let Some(cancel) = mc {
                    cancel.cancel();
                }
                if let Some(task) = wt {
                    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
                }
                if let Some(provider) = live_mount.as_ref().or(self.mount_provider.as_ref()) {
                    let _ = provider.disconnect_callbacks().await;
                }
                // Retain `rt.transport` until `log_out()` succeeds so errors never strand the daemon.
                if let Some(transport) = tr
                    && let Err(err) = transport.log_out().await
                {
                    return err_reply(err);
                }
                {
                    let mut rt = self.runtime.write().await;
                    rt.coordinator = None;
                    rt.account_info = None;
                    rt.transport = None;
                }
                self.set_auth_step(DaemonAuthStep::WaitPhone, None).await;
                let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
                match Arc::new(self.clone()).start_transport(&secrets).await {
                    Ok(()) => DaemonResponse::Ack,
                    Err(err) => err_reply(err),
                }
            }
            DaemonCommand::ShutdownForUpdate => {
                let _ = self.events.send(DaemonEvent::ShuttingDown);
                self.shutdown.cancel();
                DaemonResponse::Ack
            }
        }
    }

    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tgtrunk_model::{MountRootConfig, VirtualMountEntry};

    struct NoopAutostart;
    impl AutoStartRegistrar for NoopAutostart {
        fn is_enabled(&self) -> Result<bool, TgTrunkError> {
            Ok(false)
        }
        fn set_enabled(&self, _enabled: bool) -> Result<(), TgTrunkError> {
            Ok(())
        }
    }

    struct DisconnectSpyProvider {
        disconnected: AtomicBool,
    }

    #[async_trait::async_trait]
    impl VirtualDriveProvider for DisconnectSpyProvider {
        async fn register_root(&self, _cfg: &MountRootConfig) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn unregister_root(&self) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError> {
            self.disconnected
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn publish_entries(
            &self,
            _entries: &[VirtualMountEntry],
        ) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn report_hydration_progress(
            &self,
            _id: NodeId,
            _done: u64,
            _total: u64,
        ) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn notify_entry_changed(
            &self,
            _entry: &VirtualMountEntry,
        ) -> Result<(), TgTrunkError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn sign_out_disconnects_live_mount_even_without_fallback_provider() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
        let backend = CoordinatorDaemonBackend::new(
            temp.path().to_path_buf(),
            "0.1.0",
            ws,
            Arc::new(NoopAutostart),
            CancellationToken::new(),
        )
        .with_mount_provider(None);

        let spy = Arc::new(DisconnectSpyProvider {
            disconnected: AtomicBool::new(false),
        });
        let mount_cancel = CancellationToken::new();
        {
            let mut rt = backend.runtime.write().await;
            rt.live_mount = Some(Arc::clone(&spy) as Arc<dyn VirtualDriveProvider>);
            rt.mount_cancel = Some(mount_cancel.clone());
        }

        let _ = backend.handle_command(DaemonCommand::SignOut).await;
        assert!(
            mount_cancel.is_cancelled(),
            "SignOut must cancel mount watcher/flush/drain token"
        );
        assert!(
            spy.disconnected.load(std::sync::atomic::Ordering::SeqCst),
            "SignOut must disconnect rt.live_mount"
        );
        assert!(
            backend.runtime.read().await.live_mount.is_none(),
            "SignOut must clear rt.live_mount"
        );
    }

    #[derive(Default)]
    struct RecordingAutostart {
        calls: std::sync::Mutex<Vec<bool>>,
    }

    impl AutoStartRegistrar for RecordingAutostart {
        fn is_enabled(&self) -> Result<bool, TgTrunkError> {
            Ok(self
                .calls
                .lock()
                .expect("lock")
                .last()
                .copied()
                .unwrap_or(true))
        }
        fn set_enabled(&self, enabled: bool) -> Result<(), TgTrunkError> {
            self.calls.lock().expect("lock").push(enabled);
            Ok(())
        }
    }

    #[tokio::test]
    async fn bootstrap_applies_saved_start_at_login_preference() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
        let mut prefs = ws.load_ui_preferences().expect("load prefs");
        prefs.start_at_login = false;
        ws.save_ui_preferences(&prefs).expect("save prefs");
        let autostart = Arc::new(RecordingAutostart::default());
        let backend = Arc::new(
            CoordinatorDaemonBackend::new(
                temp.path().to_path_buf(),
                "0.1.0",
                ws,
                Arc::clone(&autostart) as Arc<dyn AutoStartRegistrar>,
                CancellationToken::new(),
            )
            .with_mount_provider(None),
        );

        backend.bootstrap().await;
        assert_eq!(
            *autostart.calls.lock().expect("lock"),
            vec![false],
            "daemon bootstrap must apply persisted start_at_login preference"
        );
    }

    #[tokio::test]
    async fn nm_and_rule_commands_enforce_offline_guards_and_persist_non_rename_updates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
        let ch_id = ChannelId::new(-100_999);
        ws.upsert_channel(&ChannelRecord {
            channel_id: ch_id,
            title: "Rules".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("channel");
        let bid = BindingId::new();
        ws.create_binding(&SyncBinding {
            binding_id: bid,
            channel_id: ch_id,
            local_root: Some(temp.path().to_path_buf()),
            remote_prefix: Some(RelPath::parse("Docs").expect("rel")),
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 1,
        })
        .expect("binding");
        let backend = CoordinatorDaemonBackend::new(
            temp.path().to_path_buf(),
            "0.1.0",
            Arc::clone(&ws),
            Arc::new(NoopAutostart),
            CancellationToken::new(),
        )
        .with_mount_provider(None);

        assert!(matches!(
            backend.handle_command(DaemonCommand::SyncAllUserRequested).await,
            DaemonResponse::Error { message, .. } if message.contains("not connected")
        ));
        assert!(matches!(
            backend
                .handle_command(DaemonCommand::ListRemoteFiles { binding_id: bid })
                .await,
            DaemonResponse::Error { message, .. } if message.contains("not connected")
        ));
        assert!(matches!(
            backend
                .handle_command(DaemonCommand::ListBlockedDeletePaths { binding_id: bid })
                .await,
            DaemonResponse::Error { message, .. } if message.contains("not connected")
        ));

        // Offline prefix rename must refuse (cannot update Loro metadata without coordinator).
        assert!(matches!(
            backend
                .handle_command(DaemonCommand::UpdateBinding(tgtrunk_model::BindingUpdate {
                    binding_id: bid,
                    sync_mode: SyncMode::OnDemand,
                    delete_policy: DeletePolicy::KeepRemote,
                    remote_prefix: Some(RelPath::parse("Renamed").expect("rel")),
                    evict_synced_local_now: false,
                }))
                .await,
            DaemonResponse::Error { message, .. } if message.contains("not connected")
        ));

        // Offline mode/policy update persists cleanly without requiring Telegram connection.
        match backend
            .handle_command(DaemonCommand::UpdateBinding(tgtrunk_model::BindingUpdate {
                binding_id: bid,
                sync_mode: SyncMode::OnDemand,
                delete_policy: DeletePolicy::Mirror,
                remote_prefix: Some(RelPath::parse("Docs").expect("rel")),
                evict_synced_local_now: false,
            }))
            .await
        {
            DaemonResponse::BindingUpdated(out) => {
                assert_eq!(out.binding.sync_mode, SyncMode::OnDemand);
                assert_eq!(out.binding.delete_policy, DeletePolicy::Mirror);
                assert!(!out.prefix_changed);
                assert!(!out.switched_to_mirror);
                assert!(out.eviction.is_none());
            }
            other => panic!("expected BindingUpdated, got {other:?}"),
        }
    }
}
