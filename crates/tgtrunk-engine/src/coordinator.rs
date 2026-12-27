//! Multi-channel, multi-binding coordinator sharing one `Transport` and per-channel CRDT session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::Duration;

use tgtrunk_model::{
    AccountInfo, AppState, BindingEvent, BindingId, BindingStatus, ChannelId, ChannelRecord, Clock,
    DeletePolicy, DeviceId, DryRunPreview, FileEntry, FileSystem, LocalStore, MessageId,
    MetadataStore, NodeId, QueueJob, QueueJobId, QueueJobKind, RelPath, ScanResult, Sha256Hex,
    SnapshotCaptionV1, SyncBinding, SyncEvent, SyncMode, TgTrunkError, Transport, WorkspaceStore,
    strip_verbatim_prefix,
};
use tgtrunk_sync::{
    LocalFileInput, LocalState, MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM, PlanOptions,
    SyncAction, plan_sync,
};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::task::JoinSet;
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::engine::{
    ChannelRuntime, EngineConfig, EventSink, REMOTE_UPDATE_COALESCE, SNAPSHOT_HEADER, SyncSummary,
    TgTrunkEngine, empty_sha256, is_delta_message, read_and_remove_staged, recv_fs_event,
    sleep_until_opt,
};
use crate::subtree_filter::{SubtreeFilter, SubtreeMetadataStore};

const COORDINATOR_EVENT_CAPACITY: usize = 512;
const REMOTE_WAKE_CAPACITY: usize = 8;

struct SharedLocalStore(Arc<dyn LocalStore>);

impl LocalStore for SharedLocalStore {
    fn upsert_synced_file(&self, entry: &FileEntry) -> Result<(), TgTrunkError> {
        self.0.upsert_synced_file(entry)
    }

    fn get_synced_file_by_path(
        &self,
        rel_path: &RelPath,
    ) -> Result<Option<FileEntry>, TgTrunkError> {
        self.0.get_synced_file_by_path(rel_path)
    }

    fn get_synced_file_by_node(&self, node_id: &NodeId) -> Result<Option<FileEntry>, TgTrunkError> {
        self.0.get_synced_file_by_node(node_id)
    }

    fn delete_synced_file(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.0.delete_synced_file(node_id)
    }

    fn list_synced_files(&self) -> Result<Vec<FileEntry>, TgTrunkError> {
        self.0.list_synced_files()
    }

    fn enqueue_job(
        &self,
        kind: QueueJobKind,
        node_id: Option<NodeId>,
        rel_path: &RelPath,
        target_msg_id: Option<MessageId>,
    ) -> Result<QueueJobId, TgTrunkError> {
        self.0.enqueue_job(kind, node_id, rel_path, target_msg_id)
    }

    fn list_pending_jobs(&self) -> Result<Vec<QueueJob>, TgTrunkError> {
        self.0.list_pending_jobs()
    }

    fn record_job_failure(&self, job_id: QueueJobId, error: &str) -> Result<(), TgTrunkError> {
        self.0.record_job_failure(job_id, error)
    }

    fn complete_job(&self, job_id: QueueJobId) -> Result<(), TgTrunkError> {
        self.0.complete_job(job_id)
    }

    fn load_app_state(&self) -> Result<Option<AppState>, TgTrunkError> {
        self.0.load_app_state()
    }

    fn save_app_state(&self, state: &AppState) -> Result<(), TgTrunkError> {
        self.0.save_app_state(state)
    }

    fn save_pending_meta(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        self.0.save_pending_meta(bytes)
    }

    fn load_pending_meta(&self) -> Result<Option<Vec<u8>>, TgTrunkError> {
        self.0.load_pending_meta()
    }

    fn clear_pending_meta(&self) -> Result<(), TgTrunkError> {
        self.0.clear_pending_meta()
    }

    fn mark_os_skipped(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
        reason: &str,
    ) -> Result<(), TgTrunkError> {
        self.0.mark_os_skipped(node_id, rel_path, reason)
    }

    fn clear_os_skipped(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.0.clear_os_skipped(node_id)
    }

    fn list_os_skipped(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        self.0.list_os_skipped()
    }

    fn mark_local_dismissed(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
    ) -> Result<(), TgTrunkError> {
        self.0.mark_local_dismissed(node_id, rel_path)
    }

    fn clear_local_dismissed(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.0.clear_local_dismissed(node_id)
    }

    fn list_local_dismissed(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        self.0.list_local_dismissed()
    }
}

struct SharedFileSystem(Arc<dyn FileSystem>);

impl FileSystem for SharedFileSystem {
    fn scan(&self) -> Result<ScanResult, TgTrunkError> {
        self.0.scan()
    }

    fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError> {
        self.0.sha256_file(rel_path)
    }

    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError> {
        self.0
            .commit_staged_file(staged_path, dest_rel, expected_sha256)
    }

    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
        self.0.watch(debounce)
    }

    fn create_dir_all(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.create_dir_all(rel_path)
    }

    fn write_empty_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.write_empty_file(rel_path)
    }

    fn rename_file(&self, from: &RelPath, to: &RelPath) -> Result<(), TgTrunkError> {
        self.0.rename_file(from, to)
    }

    fn remove_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.remove_file(rel_path)
    }

    fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.validate_rel_path(rel_path)
    }

    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        self.0.absolute_path(rel_path)
    }
}

type BindingEngine<T, C> = TgTrunkEngine<
    T,
    SubtreeMetadataStore<dyn MetadataStore>,
    SharedLocalStore,
    SharedFileSystem,
    C,
>;

struct ChannelSession {
    meta: Arc<dyn MetadataStore>,
    runtime: Arc<ChannelRuntime>,
}

struct BindingRuntime<T, C> {
    channel_id: ChannelId,
    engine: BindingEngine<T, C>,
    fs: Arc<dyn FileSystem>,
    paused: bool,
    watch_cancel: Option<CancellationToken>,
    remote_wake_tx: Option<mpsc::Sender<()>>,
}

type BindingRuntimeMap<T, C> = HashMap<BindingId, BindingRuntime<T, C>>;

/// Coordinates N:M folder↔channel bindings over one `Transport` and per-channel `ChannelSession`s.
pub struct MultiBindingCoordinator<T, W, C, FFactory, MFactory> {
    transport: Arc<T>,
    workspace_store: Arc<W>,
    clock: Arc<C>,
    fs_factory: Arc<FFactory>,
    meta_factory: Arc<MFactory>,
    base_config: EngineConfig,
    events: broadcast::Sender<BindingEvent>,
    channels: Arc<StdMutex<HashMap<ChannelId, Arc<ChannelSession>>>>,
    bindings: Arc<StdMutex<BindingRuntimeMap<T, C>>>,
    watch_reload: Arc<Notify>,
}

impl<T, W, C, FFactory, MFactory> MultiBindingCoordinator<T, W, C, FFactory, MFactory>
where
    T: Transport + 'static,
    W: WorkspaceStore + 'static,
    C: Clock + 'static,
    FFactory: Fn(&Path) -> Arc<dyn FileSystem> + Send + Sync + 'static,
    MFactory: Fn() -> Result<Arc<dyn MetadataStore>, TgTrunkError> + Send + Sync + 'static,
{
    pub fn new(
        transport: Arc<T>,
        workspace_store: Arc<W>,
        clock: Arc<C>,
        fs_factory: FFactory,
        meta_factory: MFactory,
        base_config: EngineConfig,
    ) -> Self {
        let (events, _) = broadcast::channel(COORDINATOR_EVENT_CAPACITY);
        Self {
            transport,
            workspace_store,
            clock,
            fs_factory: Arc::new(fs_factory),
            meta_factory: Arc::new(meta_factory),
            base_config,
            events,
            channels: Arc::new(StdMutex::new(HashMap::new())),
            bindings: Arc::new(StdMutex::new(HashMap::new())),
            watch_reload: Arc::new(Notify::new()),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BindingEvent> {
        self.events.subscribe()
    }

    pub fn list_statuses(&self) -> Result<Vec<BindingStatus>, TgTrunkError> {
        let bindings = self.workspace_store.list_bindings()?;
        let channels: HashMap<ChannelId, ChannelRecord> = self
            .workspace_store
            .list_channels()?
            .into_iter()
            .map(|rec| (rec.channel_id, rec))
            .collect();
        let runtimes = self.lock_bindings()?;
        let mut statuses = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let channel = channels.get(&binding.channel_id);
            let channel_title = channel
                .map(|c| c.title.clone())
                .unwrap_or_else(|| format!("Channel {}", binding.channel_id));
            let checkpoint_msg_id = channel.and_then(|c| c.checkpoint_msg_id);
            let binding_store = self.workspace_store.binding_store(binding.binding_id);
            let pending_jobs = binding_store.list_pending_jobs()?.len();
            let synced_count = binding_store.list_synced_files()?.len();
            let (blocked_deletes, index_unavailable, sync_in_flight, active_transfers) = runtimes
                .get(&binding.binding_id)
                .map(|rt| rt.engine.live_status())
                .unwrap_or((0, false, false, 0));
            statuses.push(BindingStatus {
                binding,
                channel_title,
                checkpoint_msg_id,
                pending_jobs,
                blocked_deletes,
                index_unavailable,
                active_transfers,
                synced_count,
                sync_in_flight,
            });
        }
        Ok(statuses)
    }

    /// Refreshes titles for tracked bound channels from `Transport::list_channels`.
    pub async fn refresh_channel_titles(&self) -> Result<Vec<ChannelRecord>, TgTrunkError> {
        let summaries = self.transport.list_channels().await?;
        let now = self.clock.now_unix();
        for summary in summaries {
            if self.workspace_store.get_channel(summary.id)?.is_some() {
                self.workspace_store
                    .update_channel_title(summary.id, &summary.title, now)?;
            }
        }
        self.workspace_store.list_channels()
    }

    /// Computes a read-only dry-run plan without mutating `local.db`, disk, or Telegram.
    pub async fn preview_binding(
        &self,
        local_root: &Path,
        channel_id: ChannelId,
        remote_prefix: Option<&RelPath>,
        sync_mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<DryRunPreview, TgTrunkError> {
        let is_premium = self.transport.is_premium().await?;
        let size_limit = if is_premium {
            MAX_FILE_BYTES_PREMIUM
        } else {
            MAX_FILE_BYTES_FREE
        };

        let ephemeral_meta = self.load_readonly_channel_meta(channel_id).await?;
        let filter = SubtreeFilter::new(remote_prefix.cloned());
        let remote = filter.filter_snapshot(&ephemeral_meta.to_tree_snapshot()?);

        let normalized_root = strip_verbatim_prefix(local_root.to_path_buf());
        let fs = (self.fs_factory)(&normalized_root);
        let mut local = scan_local_for_preview(Arc::clone(&fs), size_limit).await?;

        let mut preview = DryRunPreview::default();
        for rem in &remote.files {
            if let Err(err) = fs.validate_rel_path(&rem.rel_path) {
                local.os_skipped_nodes.insert(rem.node_id);
                preview
                    .skipped_os
                    .push((rem.rel_path.clone(), err.to_string()));
            }
        }

        let plan_opts = PlanOptions {
            mode: sync_mode,
            delete_policy,
            device_id: self
                .workspace_store
                .load_device_id()?
                .unwrap_or_else(DeviceId::new),
            is_premium,
            now_unix: self.clock.now_unix(),
        };
        let plan = plan_sync(&local, &remote, &[], &plan_opts);

        let local_sizes: HashMap<&RelPath, u64> = local
            .files
            .iter()
            .map(|entry| (&entry.rel_path, entry.size))
            .collect();
        let remote_sizes: HashMap<&RelPath, u64> = remote
            .files
            .iter()
            .map(|entry| (&entry.rel_path, entry.size))
            .collect();

        for action in plan.actions {
            match action {
                SyncAction::UploadNew { size, .. } | SyncAction::UploadEdit { size, .. } => {
                    preview.uploads += 1;
                    preview.upload_bytes += size;
                }
                SyncAction::UploadZeroByteMeta { .. } => {
                    preview.uploads += 1;
                }
                SyncAction::Download { rel_path, .. } => {
                    preview.downloads += 1;
                    preview.download_bytes += remote_sizes.get(&rel_path).copied().unwrap_or(0);
                }
                SyncAction::WriteZeroByteLocal { .. } => {
                    preview.downloads += 1;
                }
                SyncAction::SkipTooLarge { rel_path, size, .. } => {
                    preview.skipped_too_large.push((rel_path, size));
                }
                SyncAction::ConflictKeepBoth { rel_path, .. } => {
                    preview.uploads += 1;
                    preview.upload_bytes += local_sizes.get(&rel_path).copied().unwrap_or(0);
                    preview.downloads += 1;
                    preview.download_bytes += remote_sizes.get(&rel_path).copied().unwrap_or(0);
                }
                SyncAction::CreateLocalDir(_)
                | SyncAction::CreateRemoteDir(_)
                | SyncAction::DeleteLocal { .. }
                | SyncAction::DeleteRemote { .. } => {}
            }
        }

        if sync_mode == SyncMode::OnDemand {
            let local_paths: HashSet<&RelPath> = local.files.iter().map(|f| &f.rel_path).collect();
            for rem in &remote.files {
                if !local.os_skipped_nodes.contains(&rem.node_id)
                    && !local_paths.contains(&rem.rel_path)
                {
                    preview.cloud_only += 1;
                    preview.cloud_bytes += rem.size;
                }
            }
        }

        Ok(preview)
    }

    pub fn add_binding(
        &self,
        local_root: &Path,
        channel_id: ChannelId,
        channel_title: &str,
        remote_prefix: Option<RelPath>,
        sync_mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<SyncBinding, TgTrunkError> {
        let now = self.clock.now_unix();
        if self.workspace_store.load_device_id()?.is_none() {
            self.workspace_store.save_device_id(DeviceId::new())?;
        }
        match self.workspace_store.get_channel(channel_id)? {
            None => {
                let title = if channel_title.trim().is_empty() {
                    format!("Channel {channel_id}")
                } else {
                    channel_title.to_owned()
                };
                self.workspace_store.upsert_channel(&ChannelRecord {
                    channel_id,
                    title,
                    checkpoint_msg_id: None,
                    last_loro_vv: None,
                    last_snapshot_edit_date: 0,
                    last_seen_at: Some(now),
                })?;
            }
            Some(existing)
                if !channel_title.trim().is_empty() && existing.title != channel_title =>
            {
                self.workspace_store
                    .update_channel_title(channel_id, channel_title, now)?;
            }
            Some(_) => {}
        }

        let binding = SyncBinding {
            binding_id: BindingId::new(),
            channel_id,
            local_root: strip_verbatim_prefix(local_root.to_path_buf()),
            remote_prefix,
            sync_mode,
            delete_policy,
            paused: false,
            created_at: now,
        };
        self.workspace_store.create_binding(&binding)?;
        self.watch_reload.notify_one();
        Ok(binding)
    }

    /// Updates `sync_mode`/`delete_policy` while preserving `local_dismissed_nodes`.
    pub fn update_binding_rules(
        &self,
        binding_id: BindingId,
        sync_mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<SyncBinding, TgTrunkError> {
        let mut binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;
        binding.sync_mode = sync_mode;
        binding.delete_policy = delete_policy;
        self.workspace_store.update_binding(&binding)?;
        if let Some(runtime) = self.lock_bindings()?.get(&binding_id) {
            runtime.engine.set_policy(sync_mode, delete_policy)?;
        }
        Ok(binding)
    }

    /// Clears all `local_dismissed_nodes` for one binding and returns how many were removed.
    pub fn clear_dismissed_nodes(&self, binding_id: BindingId) -> Result<usize, TgTrunkError> {
        if self.workspace_store.get_binding(binding_id)?.is_none() {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{binding_id}' not found"
            )));
        }
        let store = self.workspace_store.binding_store(binding_id);
        let dismissed = store.list_local_dismissed()?;
        let count = dismissed.len();
        for node_id in dismissed {
            store.clear_local_dismissed(&node_id)?;
        }
        Ok(count)
    }

    pub fn set_paused(&self, binding_id: BindingId, paused: bool) -> Result<(), TgTrunkError> {
        let mut binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;
        binding.paused = paused;
        self.workspace_store.update_binding(&binding)?;
        if let Some(runtime) = self.lock_bindings()?.get_mut(&binding_id) {
            runtime.paused = paused;
            if paused && let Some(cancel) = runtime.watch_cancel.take() {
                cancel.cancel();
                runtime.remote_wake_tx = None;
            }
        }
        self.watch_reload.notify_one();
        Ok(())
    }

    /// Removes a binding without touching local files or Telegram; drops unreferenced channel row.
    pub fn remove_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        let binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;
        if let Some(mut runtime) = self.lock_bindings()?.remove(&binding_id)
            && let Some(cancel) = runtime.watch_cancel.take()
        {
            cancel.cancel();
        }
        self.workspace_store.delete_binding(binding_id)?;
        if self
            .workspace_store
            .delete_channel_if_unreferenced(binding.channel_id)?
        {
            self.lock_channels()?.remove(&binding.channel_id);
        }
        self.watch_reload.notify_one();
        Ok(())
    }

    pub async fn sync_binding(&self, binding_id: BindingId) -> Result<SyncSummary, TgTrunkError> {
        let engine = self.ensure_binding_engine(binding_id)?;
        engine.sync_once().await
    }

    pub async fn sync_all(
        &self,
    ) -> Result<Vec<(BindingId, Result<SyncSummary, TgTrunkError>)>, TgTrunkError> {
        let bindings = self.workspace_store.list_bindings()?;
        let mut results = Vec::new();
        for binding in bindings {
            if binding.paused {
                continue;
            }
            let res = self.sync_binding(binding.binding_id).await;
            results.push((binding.binding_id, res));
        }
        Ok(results)
    }

    pub async fn fetch_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<RelPath, TgTrunkError> {
        let engine = self.ensure_binding_engine(binding_id)?;
        engine.fetch_node(node_id).await
    }

    pub async fn confirm_blocked_deletes(
        &self,
        binding_id: BindingId,
    ) -> Result<SyncSummary, TgTrunkError> {
        let engine = self.ensure_binding_engine(binding_id)?;
        engine.confirm_blocked_deletes().await
    }

    pub fn list_blocked_delete_paths(&self, binding_id: BindingId) -> Vec<RelPath> {
        let Ok(runtimes) = self.lock_bindings() else {
            return Vec::new();
        };
        runtimes
            .get(&binding_id)
            .map(|rt| rt.engine.list_blocked_delete_paths())
            .unwrap_or_default()
    }

    pub async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
        self.transport.account_info().await
    }

    pub async fn log_out(&self) -> Result<(), TgTrunkError> {
        self.transport.log_out().await
    }

    /// Runs one shared `Transport::subscribe_updates()` router and per-binding local watchers.
    pub async fn watch(&self, cancel: CancellationToken) -> Result<(), TgTrunkError> {
        let mut remote_rx = self.transport.subscribe_updates();
        let bindings_for_router = Arc::clone(&self.bindings);
        let router_cancel = cancel.child_token();
        let router_task_cancel = router_cancel.clone();
        let router_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = router_task_cancel.cancelled() => return,
                    recv = remote_rx.recv() => {
                        match recv {
                            Ok(update) => {
                                let channel_id = update.channel_id();
                                if let Ok(runtimes) = bindings_for_router.lock() {
                                    for rt in runtimes.values() {
                                        if rt.channel_id == channel_id
                                            && !rt.paused
                                            && !rt.engine.is_self_update(&update)
                                            && let Some(ref tx) = rt.remote_wake_tx
                                        {
                                            let _ = tx.try_send(());
                                        }
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                if let Ok(runtimes) = bindings_for_router.lock() {
                                    for rt in runtimes.values() {
                                        if !rt.paused && let Some(ref tx) = rt.remote_wake_tx {
                                            let _ = tx.try_send(());
                                        }
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => return,
                        }
                    }
                }
            }
        });

        let mut watcher_tokens: HashMap<BindingId, CancellationToken> = HashMap::new();
        let mut watcher_tasks = JoinSet::new();

        self.reconcile_watchers(&cancel, &mut watcher_tokens, &mut watcher_tasks)?;
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                () = self.watch_reload.notified() => {
                    self.reconcile_watchers(&cancel, &mut watcher_tokens, &mut watcher_tasks)?;
                }
            }
        }

        router_cancel.cancel();
        for token in watcher_tokens.values() {
            token.cancel();
        }
        let _ = router_task.await;
        while watcher_tasks.join_next().await.is_some() {}
        Ok(())
    }

    fn reconcile_watchers(
        &self,
        parent_cancel: &CancellationToken,
        watcher_tokens: &mut HashMap<BindingId, CancellationToken>,
        watcher_tasks: &mut JoinSet<()>,
    ) -> Result<(), TgTrunkError> {
        let bindings = self.workspace_store.list_bindings()?;
        let active_ids: HashSet<BindingId> = bindings
            .iter()
            .filter(|b| !b.paused)
            .map(|b| b.binding_id)
            .collect();

        watcher_tokens.retain(|id, token| {
            if active_ids.contains(id) {
                true
            } else {
                token.cancel();
                false
            }
        });

        for binding in bindings {
            if binding.paused || watcher_tokens.contains_key(&binding.binding_id) {
                continue;
            }
            self.ensure_binding_engine(binding.binding_id)?;
            let (remote_wake_tx, remote_wake_rx) = mpsc::channel(REMOTE_WAKE_CAPACITY);
            let child_cancel = parent_cancel.child_token();
            let (engine, fs) = {
                let mut runtimes = self.lock_bindings()?;
                let Some(rt) = runtimes.get_mut(&binding.binding_id) else {
                    continue;
                };
                rt.paused = false;
                rt.watch_cancel = Some(child_cancel.clone());
                rt.remote_wake_tx = Some(remote_wake_tx);
                (rt.engine.clone(), Arc::clone(&rt.fs))
            };
            let config = self.base_config.clone();
            let binding_id = binding.binding_id;
            let channel_id = binding.channel_id;
            let events = self.events.clone();
            watcher_tokens.insert(binding_id, child_cancel.clone());
            watcher_tasks.spawn(async move {
                watch_binding_loop(
                    binding_id,
                    channel_id,
                    engine,
                    fs,
                    config,
                    events,
                    remote_wake_rx,
                    child_cancel,
                )
                .await;
            });
        }
        Ok(())
    }

    fn ensure_binding_engine(
        &self,
        binding_id: BindingId,
    ) -> Result<BindingEngine<T, C>, TgTrunkError> {
        let binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;
        if let Some(existing) = self.lock_bindings()?.get(&binding_id) {
            existing
                .engine
                .set_policy(binding.sync_mode, binding.delete_policy)?;
            return Ok(existing.engine.clone());
        }

        let session = self.ensure_channel_session(binding.channel_id)?;
        let filter = SubtreeFilter::new(binding.remote_prefix.clone());
        let scoped_meta = Arc::new(SubtreeMetadataStore::new(
            Arc::clone(&session.meta),
            filter.clone(),
        ));
        let local_store = SharedLocalStore(self.workspace_store.binding_store(binding.binding_id));
        let fs_arc = (self.fs_factory)(&binding.local_root);
        let fs_wrapper = Arc::new(SharedFileSystem(Arc::clone(&fs_arc)));

        let mut config = self.base_config.clone();
        config.sync_mode = binding.sync_mode;
        config.delete_policy = binding.delete_policy;

        let tx = self.events.clone();
        let channel_id = binding.channel_id;
        let sink: EventSink = Arc::new(move |event: &SyncEvent| {
            let _ = tx.send(BindingEvent {
                binding_id,
                channel_id,
                event: event.clone(),
            });
        });

        let engine = TgTrunkEngine::new_with_shared_channel(
            Arc::clone(&self.transport),
            scoped_meta,
            local_store,
            fs_wrapper,
            Arc::clone(&self.clock),
            config,
            Arc::clone(&session.runtime),
            filter,
            Some(sink),
        );

        let mut runtimes = self.lock_bindings()?;
        let runtime = runtimes
            .entry(binding_id)
            .or_insert_with(|| BindingRuntime {
                channel_id,
                engine,
                fs: fs_arc,
                paused: binding.paused,
                watch_cancel: None,
                remote_wake_tx: None,
            });
        Ok(runtime.engine.clone())
    }

    fn ensure_channel_session(
        &self,
        channel_id: ChannelId,
    ) -> Result<Arc<ChannelSession>, TgTrunkError> {
        if let Some(session) = self.lock_channels()?.get(&channel_id) {
            return Ok(Arc::clone(session));
        }
        let meta = (self.meta_factory)()?;
        let mut channels = self.lock_channels()?;
        let session = channels.entry(channel_id).or_insert_with(|| {
            Arc::new(ChannelSession {
                meta,
                runtime: Arc::new(ChannelRuntime::new()),
            })
        });
        Ok(Arc::clone(session))
    }

    async fn load_readonly_channel_meta(
        &self,
        channel_id: ChannelId,
    ) -> Result<Arc<dyn MetadataStore>, TgTrunkError> {
        let ephemeral = (self.meta_factory)()?;
        let pinned = self.transport.get_pinned_message(channel_id).await?;

        let existing_session = self.lock_channels()?.get(&channel_id).cloned();
        if let Some(session) = existing_session {
            let _replay_guard = session.runtime.replay_lock.lock().await;
            let has_pending_meta = self
                .workspace_store
                .load_channel_pending_meta(channel_id)?
                .is_some();
            if !has_pending_meta {
                let (cache_hit, high_water) = {
                    let state = session.runtime.lock_state()?;
                    let hit = match (&pinned, &state.cached_snapshot) {
                        (Some(msg), Some(cached)) => msg
                            .remote_file_id
                            .as_deref()
                            .is_some_and(|fid| cached.matches(msg, fid)),
                        (None, None) => self
                            .workspace_store
                            .get_channel(channel_id)?
                            .and_then(|c| c.checkpoint_msg_id)
                            .is_none(),
                        _ => false,
                    };
                    (hit, state.replayed_high_water)
                };
                if cache_hit {
                    let newer = self
                        .transport
                        .list_messages_after(channel_id, high_water)
                        .await?;
                    // Reuse clean cached session bytes so preview avoids re-downloading snapshot.loro.
                    if !newer.iter().any(is_delta_message) {
                        ephemeral.import_bytes(&session.meta.export_snapshot()?)?;
                        return Ok(ephemeral);
                    }
                }
            }
        }

        let had_checkpoint = self
            .workspace_store
            .get_channel(channel_id)?
            .and_then(|c| c.checkpoint_msg_id)
            .is_some();
        let after_msg_id = match pinned {
            None => {
                if had_checkpoint {
                    return Err(TgTrunkError::IndexUnavailable(
                        "pinned snapshot.loro is missing from channel".to_owned(),
                    ));
                }
                MessageId::new(0)
            }
            Some(msg) => {
                let raw_caption = msg.caption.as_deref().unwrap_or("");
                let looks_like_snapshot = raw_caption.starts_with(SNAPSHOT_HEADER);
                match SnapshotCaptionV1::decode(raw_caption) {
                    Some(snap_caption) => {
                        let Some(remote_file_id) = msg.remote_file_id.as_deref() else {
                            return Err(TgTrunkError::IndexUnavailable(
                                "pinned snapshot.loro has no downloadable file_id".to_owned(),
                            ));
                        };
                        let bytes =
                            read_and_remove_staged(self.transport.as_ref(), remote_file_id).await?;
                        ephemeral.import_bytes(&bytes)?;
                        snap_caption.checkpoint_msg_id
                    }
                    None if had_checkpoint || looks_like_snapshot => {
                        return Err(TgTrunkError::IndexUnavailable(
                            "pinned snapshot.loro caption is invalid".to_owned(),
                        ));
                    }
                    None => MessageId::new(0),
                }
            }
        };

        for msg in self
            .transport
            .list_messages_after(channel_id, after_msg_id)
            .await?
        {
            if !is_delta_message(&msg) {
                continue;
            }
            let Some(remote_file_id) = msg.remote_file_id.as_deref() else {
                return Err(TgTrunkError::Transport(format!(
                    "delta message {} has no downloadable file_id",
                    msg.msg_id
                )));
            };
            let bytes = read_and_remove_staged(self.transport.as_ref(), remote_file_id).await?;
            ephemeral.import_bytes(&bytes)?;
        }
        Ok(ephemeral)
    }

    fn lock_channels(
        &self,
    ) -> Result<MutexGuard<'_, HashMap<ChannelId, Arc<ChannelSession>>>, TgTrunkError> {
        self.channels.lock().map_err(|err| {
            TgTrunkError::InvalidState(format!("coordinator channels mutex poisoned: {err}"))
        })
    }

    fn lock_bindings(&self) -> Result<MutexGuard<'_, BindingRuntimeMap<T, C>>, TgTrunkError> {
        self.bindings.lock().map_err(|err| {
            TgTrunkError::InvalidState(format!("coordinator bindings mutex poisoned: {err}"))
        })
    }
}

async fn scan_local_for_preview(
    fs: Arc<dyn FileSystem>,
    size_limit: u64,
) -> Result<LocalState, TgTrunkError> {
    let scan = fs.scan()?;
    let zero_hash = empty_sha256()?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in scan.entries {
        if entry.is_dir {
            dirs.push(entry.rel_path);
            continue;
        }
        if entry.size == 0 {
            files.push(LocalFileInput {
                rel_path: entry.rel_path,
                size: 0,
                mtime: entry.mtime,
                sha256: Some(zero_hash.clone()),
            });
            continue;
        }
        if entry.size > size_limit {
            files.push(LocalFileInput {
                rel_path: entry.rel_path,
                size: entry.size,
                mtime: entry.mtime,
                sha256: None,
            });
            continue;
        }
        let fs_for_hash = Arc::clone(&fs);
        let rel_for_hash = entry.rel_path.clone();
        let digest = tokio::task::spawn_blocking(move || fs_for_hash.sha256_file(&rel_for_hash))
            .await
            .map_err(|err| TgTrunkError::Filesystem(format!("preview hash panicked: {err}")))??;
        files.push(LocalFileInput {
            rel_path: entry.rel_path,
            size: entry.size,
            mtime: entry.mtime,
            sha256: Some(digest),
        });
    }
    Ok(LocalState {
        dirs,
        files,
        os_skipped_nodes: HashSet::new(),
        local_dismissed_nodes: HashSet::new(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn watch_binding_loop<T, C>(
    binding_id: BindingId,
    channel_id: ChannelId,
    engine: BindingEngine<T, C>,
    fs: Arc<dyn FileSystem>,
    config: EngineConfig,
    events: broadcast::Sender<BindingEvent>,
    mut remote_wake_rx: mpsc::Receiver<()>,
    cancel: CancellationToken,
) where
    T: Transport + 'static,
    C: Clock + 'static,
{
    let mut fs_rx = match fs.watch(config.upload_debounce) {
        Ok(rx) => Some(rx),
        Err(err) => {
            let message = format!("filesystem watcher unavailable ({err}); using polling");
            tracing::warn!(%binding_id, "{message}");
            let _ = events.send(BindingEvent {
                binding_id,
                channel_id,
                event: SyncEvent::Error { message },
            });
            None
        }
    };

    let mut poll_timer = time::interval(config.remote_poll_interval);
    poll_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    poll_timer.tick().await;

    let mut bulk_timer = time::interval(config.bulk_flush_interval);
    bulk_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    bulk_timer.tick().await;

    let mut pending_fs_deadline: Option<Instant> = None;
    let mut pending_remote_deadline: Option<Instant> = None;

    loop {
        let checkpoint_deadline = engine.next_checkpoint_deadline().unwrap_or(None);
        tokio::select! {
            () = cancel.cancelled() => return,
            maybe_paths = recv_fs_event(&mut fs_rx), if fs_rx.is_some() => {
                if maybe_paths.is_some() {
                    pending_fs_deadline = Some(Instant::now() + config.upload_debounce);
                } else {
                    fs_rx = None;
                    let message = "filesystem watcher closed; falling back to periodic polling".to_owned();
                    tracing::warn!(%binding_id, "{message}");
                    let _ = events.send(BindingEvent {
                        binding_id,
                        channel_id,
                        event: SyncEvent::Error { message },
                    });
                }
            }
            maybe_wake = remote_wake_rx.recv() => {
                if maybe_wake.is_some() {
                    pending_remote_deadline = Some(Instant::now() + REMOTE_UPDATE_COALESCE);
                } else {
                    return;
                }
            }
            () = sleep_until_opt(pending_fs_deadline), if pending_fs_deadline.is_some() => {
                pending_fs_deadline = None;
                engine.run_watch_sync().await;
            }
            () = sleep_until_opt(pending_remote_deadline), if pending_remote_deadline.is_some() => {
                pending_remote_deadline = None;
                engine.run_watch_sync().await;
            }
            () = sleep_until_opt(checkpoint_deadline), if checkpoint_deadline.is_some() => {
                engine.run_watch_checkpoint_flush().await;
            }
            _ = poll_timer.tick() => {
                engine.run_watch_sync().await;
            }
            _ = bulk_timer.tick() => {
                engine.run_watch_checkpoint_flush().await;
            }
        }
    }
}
