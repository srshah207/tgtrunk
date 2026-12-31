//! Multi-channel, multi-binding coordinator sharing one `Transport` and per-channel CRDT session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::Duration;

use tgtrunk_model::{
    AccountInfo, AppState, BindingEvent, BindingId, BindingStatus, BindingUpdate, ChannelId,
    ChannelRecord, Clock, DeletePolicy, DeviceId, DryRunPreview, FileEntry, FileSystem, LocalStore,
    MessageId, MetadataStore, NodeId, PendingUploadInfo, QueueJob, QueueJobId, QueueJobKind,
    RelPath, ScanResult, Sha256Hex, SyncBinding, SyncEvent, SyncMode, TgTrunkError, Transport,
    WorkspaceStore, strip_verbatim_prefix,
};
use tgtrunk_sync::{
    LocalFileInput, LocalState, MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM, PlanOptions,
    SyncAction, plan_sync,
};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::task::JoinSet;
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::concurrency::PipelineLimiters;
use crate::engine::{
    ChannelRuntime, EngineConfig, EventSink, REMOTE_UPDATE_COALESCE, SNAPSHOT_HEADER, SyncSummary,
    TgTrunkEngine, empty_sha256, is_delta_message, read_and_remove_staged, recv_fs_event,
    sleep_until_opt,
};
use crate::namespace::{
    plan_channel_binding, rename_subtree_in_meta, reparent_root_nodes_under_dir,
};
use crate::snapshot_protocol::{classify_snapshot_message, plan_recovery_messages};
use crate::subtree_filter::{SubtreeFilter, SubtreeMetadataStore};

const COORDINATOR_EVENT_CAPACITY: usize = 512;
const REMOTE_WAKE_CAPACITY: usize = 8;
const UNTITLED_CHANNEL_TITLE: &str = "Untitled channel";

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

    fn clear_pending_meta_if_matches(&self, expected: &[u8]) -> Result<bool, TgTrunkError> {
        self.0.clear_pending_meta_if_matches(expected)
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

    fn sha256_file_with_progress(
        &self,
        rel_path: &RelPath,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<Sha256Hex, TgTrunkError> {
        self.0.sha256_file_with_progress(rel_path, on_progress)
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

    fn evict_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.evict_file(rel_path)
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
    pipeline: PipelineLimiters,
    snapshot_index: Option<Arc<dyn tgtrunk_model::SnapshotIndexStore>>,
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
        let pipeline = PipelineLimiters::new(base_config.max_concurrent_uploads);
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
            pipeline,
            snapshot_index: None,
        }
    }

    /// Propagates a narrow [`SnapshotIndexStore`] to every channel engine created by this coordinator.
    pub fn with_snapshot_index(
        mut self,
        store: Arc<dyn tgtrunk_model::SnapshotIndexStore>,
    ) -> Self {
        self.snapshot_index = Some(store);
        self
    }

    pub fn max_parallel_transfers(&self) -> usize {
        self.pipeline.limit()
    }

    /// Updates the shared Telegram-safe transfer limit (`1..=4`) live across all bindings.
    pub fn set_max_parallel_transfers(&self, limit: usize) -> usize {
        self.pipeline.set_limit(limit)
    }

    pub fn pause_transfer(&self, binding_id: BindingId, rel_path: &RelPath) {
        if let Ok(runtimes) = self.lock_bindings()
            && let Some(rt) = runtimes.get(&binding_id)
        {
            rt.engine.pause_transfer(rel_path);
        }
    }

    pub fn resume_transfer(&self, binding_id: BindingId, rel_path: &RelPath) {
        if let Ok(runtimes) = self.lock_bindings()
            && let Some(rt) = runtimes.get(&binding_id)
        {
            rt.engine.resume_transfer(rel_path);
        }
    }

    pub fn cancel_transfer(&self, binding_id: BindingId, rel_path: &RelPath) {
        if let Ok(runtimes) = self.lock_bindings()
            && let Some(rt) = runtimes.get(&binding_id)
        {
            rt.engine.cancel_transfer(rel_path);
        }
    }

    pub fn clear_session_skip(&self, binding_id: BindingId, rel_path: &RelPath) {
        if let Ok(runtimes) = self.lock_bindings()
            && let Some(rt) = runtimes.get(&binding_id)
        {
            rt.engine.clear_session_skip(rel_path);
        }
    }

    pub fn pause_all_transfers(&self) {
        if let Ok(runtimes) = self.lock_bindings() {
            for rt in runtimes.values() {
                rt.engine.pause_all_transfers();
            }
        }
    }

    pub fn resume_all_transfers(&self) {
        if let Ok(runtimes) = self.lock_bindings() {
            for rt in runtimes.values() {
                rt.engine.resume_all_transfers();
            }
        }
    }

    /// Explicit user `Sync All`: clears session-cancelled skips across all bindings and syncs.
    pub async fn sync_all_user_requested(
        &self,
    ) -> Result<Vec<(BindingId, Result<SyncSummary, TgTrunkError>)>, TgTrunkError> {
        if let Ok(runtimes) = self.lock_bindings() {
            for rt in runtimes.values() {
                rt.engine.clear_session_skips();
                rt.engine.resume_all_transfers();
            }
        }
        self.sync_all().await
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BindingEvent> {
        self.events.subscribe()
    }

    pub fn list_statuses(&self) -> Result<Vec<BindingStatus>, TgTrunkError> {
        let mut bindings = self.workspace_store.list_bindings()?;
        bindings.extend(self.workspace_store.list_mount_only_bindings()?);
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
            let channel_title =
                channel.map_or_else(|| UNTITLED_CHANNEL_TITLE.to_owned(), |c| c.title.clone());
            let checkpoint_msg_id = channel.and_then(|c| c.checkpoint_msg_id);
            let binding_store = self.workspace_store.binding_store(binding.binding_id);
            let pending_jobs = binding_store.list_pending_jobs()?.len();
            let synced_count = binding_store.list_synced_files()?.len();
            let (blocked_deletes, index_unavailable, sync_in_flight, active_transfers) = runtimes
                .get(&binding.binding_id)
                .map_or((0, false, false, 0), |rt| rt.engine.live_status());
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
                flood_wait_secs: None,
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

        let normalized_root = strip_verbatim_prefix(local_root.to_path_buf());
        let channel_bindings: Vec<SyncBinding> = self
            .workspace_store
            .list_bindings()?
            .into_iter()
            .filter(|b| b.channel_id == channel_id)
            .collect();
        let ns_plan = plan_channel_binding(&channel_bindings, &normalized_root, remote_prefix)?;

        let ephemeral_meta = self.load_readonly_channel_meta(channel_id).await?;
        if let Some(pending) = self.workspace_store.load_channel_pending_meta(channel_id)? {
            ephemeral_meta.import_bytes(&pending)?;
        }
        // Auto-namespace preview only when promoting a legacy Root binding; honor explicit `None` otherwise.
        let filter_prefix = if ns_plan.promotion.is_some() {
            ns_plan.effective_prefix.clone()
        } else {
            remote_prefix.cloned()
        };
        let filter = SubtreeFilter::new(filter_prefix);
        let remote = filter.filter_snapshot(&ephemeral_meta.to_tree_snapshot()?);

        let fs = (self.fs_factory)(&normalized_root);
        let mut local = scan_local_for_preview(Arc::clone(&fs), size_limit).await?;

        let mut preview = DryRunPreview {
            will_namespace_existing_root: ns_plan
                .promotion
                .map(|p| (p.existing_leaf.to_string(), p.new_prefix.to_string())),
            ..DryRunPreview::default()
        };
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
        // Hold `bindings` across channel check/upsert and insert so remove_binding cannot race FK.
        let binding = {
            let _bindings_guard = self.lock_bindings()?;
            if self.workspace_store.load_device_id()?.is_none() {
                self.workspace_store.save_device_id(DeviceId::new())?;
            }
            match self.workspace_store.get_channel(channel_id)? {
                None => {
                    let title = if channel_title.trim().is_empty() {
                        UNTITLED_CHANNEL_TITLE.to_owned()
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
                local_root: Some(strip_verbatim_prefix(local_root.to_path_buf())),
                remote_prefix,
                sync_mode,
                delete_policy,
                paused: false,
                created_at: now,
            };
            self.workspace_store.create_binding(&binding)?;
            binding
        };
        self.watch_reload.notify_one();
        Ok(binding)
    }

    /// Adds a binding for full N:M sync, auto-namespacing any legacy Root (`/`) binding without re-uploading.
    pub async fn add_binding_with_promotion(
        &self,
        local_root: &Path,
        channel_id: ChannelId,
        channel_title: &str,
        remote_prefix: Option<RelPath>,
        sync_mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<SyncBinding, TgTrunkError> {
        let normalized_root = strip_verbatim_prefix(local_root.to_path_buf());
        let channel_bindings: Vec<SyncBinding> = self
            .workspace_store
            .list_bindings()?
            .into_iter()
            .filter(|b| b.channel_id == channel_id)
            .collect();
        let ns_plan =
            plan_channel_binding(&channel_bindings, &normalized_root, remote_prefix.as_ref())?;
        let Some(promo) = ns_plan.promotion else {
            return self.add_binding(
                &normalized_root,
                channel_id,
                channel_title,
                ns_plan.effective_prefix,
                sync_mode,
                delete_policy,
            );
        };

        let now = self.clock.now_unix();
        let new_binding = SyncBinding {
            binding_id: BindingId::new(),
            channel_id,
            local_root: Some(normalized_root),
            remote_prefix: Some(promo.new_prefix),
            sync_mode,
            delete_policy,
            paused: false,
            created_at: now,
        };

        // Serialize promotion against active replay/upload cycles using `replay_lock` (never held inside std Mutexes).
        loop {
            let locked_session = self.lock_channels()?.get(&channel_id).cloned();
            let _replay_guard = match locked_session.as_ref() {
                Some(session) => Some(session.runtime.replay_lock.lock().await),
                None => None,
            };
            let meta = self
                .load_readonly_channel_meta_with_session(channel_id, locked_session.as_ref())
                .await?;
            if let Some(pending) = self.workspace_store.load_channel_pending_meta(channel_id)? {
                meta.import_bytes(&pending)?;
            }
            let _moved = reparent_root_nodes_under_dir(&*meta, &promo.existing_leaf)?;
            let promoted_bytes = meta.export_snapshot()?;

            // Lock order strictly matches `remove_binding`: bindings -> channels.
            let mut runtimes = self.lock_bindings()?;
            let channels = self.lock_channels()?;
            if locked_session.is_none() && channels.contains_key(&channel_id) {
                continue;
            }
            if self.workspace_store.load_device_id()?.is_none() {
                self.workspace_store.save_device_id(DeviceId::new())?;
            }
            if let Some(existing) = self.workspace_store.get_channel(channel_id)?
                && !channel_title.trim().is_empty()
                && existing.title != channel_title
            {
                self.workspace_store
                    .update_channel_title(channel_id, channel_title, now)?;
            }
            self.workspace_store
                .save_channel_pending_meta(channel_id, &promoted_bytes)?;
            if let Some(session) = channels.get(&channel_id) {
                session.meta.import_bytes(&promoted_bytes)?;
                session.runtime.lock_state()?.meta_unsent = true;
            }
            if let Some(mut rt) = runtimes.remove(&promo.existing_binding_id)
                && let Some(cancel) = rt.watch_cancel.take()
            {
                cancel.cancel();
            }
            self.workspace_store.promote_root_and_create_binding(
                promo.existing_binding_id,
                &promo.existing_leaf,
                &new_binding,
            )?;
            break;
        }
        self.watch_reload.notify_one();
        Ok(new_binding)
    }

    /// Updates an existing binding's mode, delete policy, and virtual subfolder without restart.
    pub async fn update_binding(&self, update: BindingUpdate) -> Result<SyncBinding, TgTrunkError> {
        self.update_binding_with_summary(update)
            .await
            .map(|out| out.binding)
    }

    /// Updates binding sync rules and returns transition flags plus any eviction summary.
    pub async fn update_binding_with_summary(
        &self,
        update: BindingUpdate,
    ) -> Result<tgtrunk_model::BindingUpdateOutcome, TgTrunkError> {
        let current = self
            .workspace_store
            .get_binding(update.binding_id)?
            .ok_or_else(|| {
                TgTrunkError::NotFound(format!("binding '{}' not found", update.binding_id))
            })?;
        let siblings: Vec<SyncBinding> = self
            .workspace_store
            .list_bindings()?
            .into_iter()
            .filter(|b| b.channel_id == current.channel_id && b.binding_id != current.binding_id)
            .collect();
        if update.remote_prefix.is_none() && !siblings.is_empty() {
            return Err(TgTrunkError::InvalidState(
                "subfolder name is required when other folders share this channel".to_owned(),
            ));
        }
        if let Some(req) = update.remote_prefix.as_ref() {
            for sib in &siblings {
                let sib_raw = sib.remote_prefix.as_ref().map_or("", RelPath::as_str);
                if tgtrunk_model::remote_prefixes_overlap(req.as_str(), sib_raw) {
                    let sib_norm = sib_raw.trim_matches('/').to_ascii_lowercase();
                    return Err(TgTrunkError::InvalidState(format!(
                        "channel subtree '/{req}' overlaps existing binding subtree '/{sib_norm}'"
                    )));
                }
            }
        }

        let prefix_changed = current.remote_prefix != update.remote_prefix;
        let switched_to_mirror =
            current.sync_mode == SyncMode::OnDemand && update.sync_mode == SyncMode::Mirror;
        let mut updated = current.clone();
        updated.sync_mode = update.sync_mode;
        updated.delete_policy = update.delete_policy;
        updated.remote_prefix = update.remote_prefix;

        if prefix_changed {
            // Serialize subtree rename against active replay/upload cycles using `replay_lock`.
            loop {
                let locked_session = self.lock_channels()?.get(&current.channel_id).cloned();
                let _replay_guard = match locked_session.as_ref() {
                    Some(session) => Some(session.runtime.replay_lock.lock().await),
                    None => None,
                };
                let meta = self
                    .load_readonly_channel_meta_with_session(
                        current.channel_id,
                        locked_session.as_ref(),
                    )
                    .await?;
                if let Some(pending) = self
                    .workspace_store
                    .load_channel_pending_meta(current.channel_id)?
                {
                    meta.import_bytes(&pending)?;
                }
                let _ = rename_subtree_in_meta(
                    &*meta,
                    current.remote_prefix.as_ref(),
                    updated.remote_prefix.as_ref(),
                )?;
                let promoted_bytes = meta.export_snapshot()?;

                // Lock order strictly matches `remove_binding`: bindings -> channels.
                let mut runtimes = self.lock_bindings()?;
                let channels = self.lock_channels()?;
                if locked_session.is_none() && channels.contains_key(&current.channel_id) {
                    continue;
                }
                self.workspace_store
                    .save_channel_pending_meta(updated.channel_id, &promoted_bytes)?;
                if let Some(session) = channels.get(&updated.channel_id) {
                    session.meta.import_bytes(&promoted_bytes)?;
                    session.runtime.lock_state()?.meta_unsent = true;
                }
                self.workspace_store.update_binding(&updated)?;
                if let Some(mut rt) = runtimes.remove(&updated.binding_id)
                    && let Some(cancel) = rt.watch_cancel.take()
                {
                    cancel.cancel();
                }
                break;
            }
        } else {
            // Lock order strictly matches `remove_binding`: bindings -> channels.
            let runtimes = self.lock_bindings()?;
            let _channels = self.lock_channels()?;
            self.workspace_store.update_binding(&updated)?;
            if let Some(runtime) = runtimes.get(&updated.binding_id) {
                runtime
                    .engine
                    .set_policy(updated.sync_mode, updated.delete_policy)?;
            }
        }
        if switched_to_mirror {
            self.prepare_missing_files_for_mirror_download(
                updated.binding_id,
                updated.local_root.as_deref(),
            )?;
            self.watch_reload.notify_one();
        }
        let eviction = if update.evict_synced_local_now && updated.sync_mode == SyncMode::OnDemand {
            Some(self.evict_binding_local_files(updated.binding_id, &HashSet::new())?)
        } else {
            None
        };
        Ok(tgtrunk_model::BindingUpdateOutcome {
            binding: updated,
            prefix_changed,
            switched_to_mirror,
            eviction,
        })
    }

    /// Clears stale synced rows and dismissals for missing files on `OnDemand -> Mirror` so planner downloads safely.
    fn prepare_missing_files_for_mirror_download(
        &self,
        binding_id: BindingId,
        local_root: Option<&Path>,
    ) -> Result<(), TgTrunkError> {
        let Some(root) = local_root else {
            return Ok(());
        };
        let fs_arc = (self.fs_factory)(root);
        let store = self.workspace_store.binding_store(binding_id);
        // Only clear dismissals tied to missing `synced_files` rows; preserve unrelated dismissals.
        for entry in store.list_synced_files()? {
            if !fs_arc.absolute_path(&entry.rel_path).exists() {
                store.delete_synced_file(&entry.node_id)?;
                store.clear_local_dismissed(&entry.node_id)?;
            }
        }
        Ok(())
    }

    /// Safely evicts verified local copies inside a binding's folder without deleting remote files.
    pub fn evict_binding_local_files(
        &self,
        binding_id: BindingId,
        active_transfer_paths: &HashSet<RelPath>,
    ) -> Result<tgtrunk_model::EvictionSummary, TgTrunkError> {
        self.evict_inner(binding_id, active_transfer_paths, None)
    }

    /// Safely evicts one verified local file without deleting its Telegram backup.
    pub fn evict_single_file(
        &self,
        binding_id: BindingId,
        rel_path: &RelPath,
        active_transfer_paths: &HashSet<RelPath>,
    ) -> Result<tgtrunk_model::EvictionSummary, TgTrunkError> {
        self.evict_inner(binding_id, active_transfer_paths, Some(rel_path))
    }

    fn evict_inner(
        &self,
        binding_id: BindingId,
        active_transfer_paths: &HashSet<RelPath>,
        only_rel: Option<&RelPath>,
    ) -> Result<tgtrunk_model::EvictionSummary, TgTrunkError> {
        let binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;
        let local_root = binding.local_root.as_deref().ok_or_else(|| {
            TgTrunkError::InvalidState(format!(
                "mount-only binding '{binding_id}' has no local folder root"
            ))
        })?;
        let fs_arc = (self.fs_factory)(local_root);
        let store = self.workspace_store.binding_store(binding_id);
        let summary = crate::eviction::evict_verified_local_files(
            binding_id,
            binding.sync_mode,
            local_root,
            fs_arc.as_ref(),
            store.as_ref(),
            active_transfer_paths,
            only_rel,
        )?;
        let _ = self.events.send(BindingEvent {
            binding_id,
            channel_id: binding.channel_id,
            event: SyncEvent::EvictionCompleted {
                evicted_files: summary.evicted_files,
                freed_bytes: summary.freed_bytes,
                kept_unsynced_files: summary.kept_unsynced_files,
            },
        });
        Ok(summary)
    }

    /// Updates `sync_mode`/`delete_policy` while preserving `local_dismissed_nodes`.
    pub fn update_binding_rules(
        &self,
        binding_id: BindingId,
        sync_mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<SyncBinding, TgTrunkError> {
        // Hold `bindings` across DB write and live update so concurrent edits cannot diverge.
        let runtimes = self.lock_bindings()?;
        let mut binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;
        binding.sync_mode = sync_mode;
        binding.delete_policy = delete_policy;
        self.workspace_store.update_binding(&binding)?;
        if let Some(runtime) = runtimes.get(&binding_id) {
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
        {
            // Hold `bindings` across DB write and runtime update (lock order: bindings -> store).
            let mut runtimes = self.lock_bindings()?;
            let mut binding = self
                .workspace_store
                .get_binding(binding_id)?
                .ok_or_else(|| {
                    TgTrunkError::NotFound(format!("binding '{binding_id}' not found"))
                })?;
            binding.paused = paused;
            self.workspace_store.update_binding(&binding)?;
            if let Some(runtime) = runtimes.get_mut(&binding_id) {
                runtime.paused = paused;
                if paused && let Some(cancel) = runtime.watch_cancel.take() {
                    cancel.cancel();
                    runtime.remote_wake_tx = None;
                }
            }
        }
        self.watch_reload.notify_one();
        Ok(())
    }

    /// Removes a binding without touching local files or Telegram; drops unreferenced channel row.
    pub fn remove_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        {
            // Hold `bindings` across delete and channel cleanup so add_binding cannot race FK.
            let mut runtimes = self.lock_bindings()?;
            let binding = self
                .workspace_store
                .get_binding(binding_id)?
                .ok_or_else(|| {
                    TgTrunkError::NotFound(format!("binding '{binding_id}' not found"))
                })?;
            if let Some(mut runtime) = runtimes.remove(&binding_id)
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
        let bindings: Vec<SyncBinding> = self
            .workspace_store
            .list_bindings()?
            .into_iter()
            .filter(|b| !b.paused)
            .collect();
        // Inspect local pending uploads once per channel so resumed files reserve slots before hashing.
        let mut pending_by_channel: HashMap<ChannelId, Vec<PendingUploadInfo>> = HashMap::new();
        for binding in &bindings {
            if pending_by_channel.contains_key(&binding.channel_id) {
                continue;
            }
            let list = self
                .transport
                .list_pending_uploads(binding.channel_id)
                .await
                .unwrap_or_default();
            pending_by_channel.insert(binding.channel_id, list);
        }

        let mut plan = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let pending_list = pending_by_channel
                .get(&binding.channel_id)
                .cloned()
                .unwrap_or_default();
            let pending_map = crate::concurrency::pending_bytes_by_path(pending_list.clone());
            let root_key = binding
                .local_root
                .as_deref()
                .map(crate::concurrency::normalized_local_path_key);
            let mut max_resumed = 0_u64;
            let mut guards = HashMap::new();
            if let Some(root_prefix) = root_key.as_deref() {
                for (path_key, &uploaded) in &pending_map {
                    let under_root = path_key == root_prefix
                        || path_key
                            .strip_prefix(root_prefix)
                            .is_some_and(|rest| rest.starts_with(['\\', '/']));
                    if under_root && uploaded > 0 {
                        max_resumed = max_resumed.max(uploaded);
                        guards.insert(
                            path_key.clone(),
                            self.pipeline.upload.reserve_resumed(path_key.clone()),
                        );
                    }
                }
            }
            plan.push((max_resumed, binding.binding_id, pending_list, guards));
        }
        plan.sort_by_key(|(max_resumed, _, _, _)| std::cmp::Reverse(*max_resumed));

        let mut join_set = JoinSet::new();
        let mut results = Vec::new();
        for (_, bid, pending_list, guards) in plan {
            match self.ensure_binding_engine(bid) {
                Ok(engine) => {
                    // Run folders concurrently so they share the global `1..=4` pipeline limiters.
                    join_set.spawn(async move {
                        (
                            bid,
                            engine
                                .sync_once_with_resumed(Some(pending_list), guards)
                                .await,
                        )
                    });
                }
                Err(err) => results.push((bid, Err(err))),
            }
        }
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok(item) => results.push(item),
                Err(err) => {
                    tracing::warn!(error = %err, "binding sync task panicked during sync_all");
                }
            }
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
            .map_or_default(|rt| rt.engine.list_blocked_delete_paths())
    }

    /// Returns cached remote `LoroTree` files for one binding without network I/O.
    pub fn list_remote_files(&self, binding_id: BindingId) -> Vec<FileEntry> {
        let Ok(Some(binding)) = self.workspace_store.get_binding(binding_id) else {
            return Vec::new();
        };
        let Ok(channels) = self.lock_channels() else {
            return Vec::new();
        };
        let Some(session) = channels.get(&binding.channel_id) else {
            return Vec::new();
        };
        let Ok(snap) = session.meta.to_tree_snapshot() else {
            return Vec::new();
        };
        SubtreeFilter::new(binding.remote_prefix)
            .filter_snapshot(&snap)
            .files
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

        let mut loop_res =
            self.reconcile_watchers(&cancel, &mut watcher_tokens, &mut watcher_tasks);
        if loop_res.is_ok() {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = self.watch_reload.notified() => {
                        if let Err(err) =
                            self.reconcile_watchers(&cancel, &mut watcher_tokens, &mut watcher_tasks)
                        {
                            loop_res = Err(err);
                            break;
                        }
                    }
                }
            }
        }

        // Always tear down router and per-binding watchers even when reconcile_watchers fails.
        router_cancel.cancel();
        for token in watcher_tokens.values() {
            token.cancel();
        }
        let _ = router_task.await;
        while watcher_tasks.join_next().await.is_some() {}
        loop_res
    }

    fn reconcile_watchers(
        &self,
        parent_cancel: &CancellationToken,
        watcher_tokens: &mut HashMap<BindingId, CancellationToken>,
        watcher_tasks: &mut JoinSet<()>,
    ) -> Result<(), TgTrunkError> {
        while watcher_tasks.try_join_next().is_some() {}
        let bindings = self.workspace_store.list_bindings()?;
        let active_ids: HashSet<BindingId> = bindings
            .iter()
            .filter(|b| !b.paused)
            .map(|b| b.binding_id)
            .collect();

        watcher_tokens.retain(|id, token| {
            // Drop already-cancelled tokens so rapid pause -> resume spawns a fresh watcher.
            if active_ids.contains(id) && !token.is_cancelled() {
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
            if let Err(err) = self.ensure_binding_engine(binding.binding_id) {
                if matches!(err, TgTrunkError::NotFound(_)) {
                    continue;
                }
                return Err(err);
            }
            let (remote_wake_tx, remote_wake_rx) = mpsc::channel(REMOTE_WAKE_CAPACITY);
            let child_cancel = parent_cancel.child_token();
            let (engine, fs) = {
                let mut runtimes = self.lock_bindings()?;
                let Some(rt) = runtimes.get_mut(&binding.binding_id) else {
                    continue;
                };
                if rt.paused {
                    continue;
                }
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
        {
            let mut runtimes = self.lock_bindings()?;
            if runtimes.contains_key(&binding_id) {
                return self.sync_runtime_from_store(&mut runtimes, binding_id);
            }
        }

        let binding = self
            .workspace_store
            .get_binding(binding_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{binding_id}' not found")))?;

        let session = self.ensure_channel_session(binding.channel_id)?;
        let filter = SubtreeFilter::new(binding.remote_prefix.clone());
        let scoped_meta = Arc::new(SubtreeMetadataStore::new(
            Arc::clone(&session.meta),
            filter.clone(),
        ));
        let local_store = SharedLocalStore(self.workspace_store.binding_store(binding.binding_id));
        let local_root = binding.local_root.as_deref().ok_or_else(|| {
            TgTrunkError::InvalidState(format!(
                "mount-only binding '{binding_id}' has no local folder root"
            ))
        })?;
        let fs_arc = (self.fs_factory)(local_root);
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

        let mut engine = TgTrunkEngine::new_with_shared_channel(
            Arc::clone(&self.transport),
            scoped_meta,
            local_store,
            fs_wrapper,
            Arc::clone(&self.clock),
            config,
            Arc::clone(&session.runtime),
            filter,
            Some(sink),
            self.pipeline.clone(),
        );
        if let Some(index) = &self.snapshot_index {
            let meta_factory = Arc::clone(&self.meta_factory);
            engine = engine.with_snapshot_index(Arc::clone(index), Some(meta_factory));
        }
        engine = engine
            .with_preferences_store(Arc::clone(&self.workspace_store) as Arc<dyn WorkspaceStore>);

        let mut runtimes = self.lock_bindings()?;
        runtimes
            .entry(binding_id)
            .or_insert_with(|| BindingRuntime {
                channel_id,
                engine,
                fs: fs_arc,
                paused: binding.paused,
                watch_cancel: None,
                remote_wake_tx: None,
            });
        self.sync_runtime_from_store(&mut runtimes, binding_id)
    }

    fn sync_runtime_from_store(
        &self,
        runtimes: &mut BindingRuntimeMap<T, C>,
        binding_id: BindingId,
    ) -> Result<BindingEngine<T, C>, TgTrunkError> {
        // Re-read under `bindings` lock so concurrent edits/deletes cannot revert newer state.
        let Some(latest) = self.workspace_store.get_binding(binding_id)? else {
            runtimes.remove(&binding_id);
            return Err(TgTrunkError::NotFound(format!(
                "binding '{binding_id}' not found"
            )));
        };
        let Some(runtime) = runtimes.get_mut(&binding_id) else {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{binding_id}' runtime not found"
            )));
        };
        runtime
            .engine
            .set_policy(latest.sync_mode, latest.delete_policy)?;
        runtime.paused = latest.paused;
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
        let existing_session = self.lock_channels()?.get(&channel_id).cloned();
        let _replay_guard = match existing_session.as_ref() {
            Some(session) => Some(session.runtime.replay_lock.lock().await),
            None => None,
        };
        self.load_readonly_channel_meta_with_session(channel_id, existing_session.as_ref())
            .await
    }

    /// Requires caller to hold `locked_session.runtime.replay_lock` when `Some`.
    async fn load_readonly_channel_meta_with_session(
        &self,
        channel_id: ChannelId,
        locked_session: Option<&Arc<ChannelSession>>,
    ) -> Result<Arc<dyn MetadataStore>, TgTrunkError> {
        let ephemeral = (self.meta_factory)()?;
        let pinned = self.transport.get_pinned_message(channel_id).await?;

        if let Some(session) = locked_session {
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
                    // Reuse clean cached session bytes so preview avoids re-downloading snapshots.
                    if !newer
                        .iter()
                        .any(|m| is_delta_message(m) || classify_snapshot_message(m).is_some())
                    {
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
        if pinned.is_none() && had_checkpoint {
            return Err(TgTrunkError::IndexUnavailable(
                "pinned snapshot.loro is missing from channel".to_owned(),
            ));
        }
        if let Some(msg) = pinned.as_ref() {
            let raw_caption = msg.caption.as_deref().unwrap_or("");
            let looks_like_snapshot = raw_caption.starts_with(SNAPSHOT_HEADER)
                || raw_caption.trim_start().starts_with('{');
            if classify_snapshot_message(msg).is_none() && (had_checkpoint || looks_like_snapshot) {
                return Err(TgTrunkError::IndexUnavailable(
                    "pinned snapshot.loro caption is invalid".to_owned(),
                ));
            }
        }

        let history = self
            .transport
            .list_messages_after(channel_id, MessageId::new(0))
            .await?;
        let (selected_snaps, after_msg_id) = plan_recovery_messages(pinned.as_ref(), &history);
        for (msg, _) in selected_snaps {
            let Some(remote_file_id) = msg.remote_file_id.as_deref() else {
                return Err(TgTrunkError::IndexUnavailable(
                    "snapshot message has no downloadable file_id".to_owned(),
                ));
            };
            let bytes = read_and_remove_staged(self.transport.as_ref(), remote_file_id).await?;
            ephemeral.import_bytes(&bytes)?;
        }

        for msg in history {
            if msg.msg_id <= after_msg_id || !is_delta_message(&msg) {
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

const MAX_PREVIEW_FILES: usize = 25_000;

async fn scan_local_for_preview(
    fs: Arc<dyn FileSystem>,
    size_limit: u64,
) -> Result<LocalState, TgTrunkError> {
    // INVARIANT: Preview is strictly metadata-only (zero file reads/hashing) so 1+ GiB folders return in < 20 ms.
    let scan = tokio::task::spawn_blocking(move || fs.scan())
        .await
        .map_err(|err| TgTrunkError::Filesystem(format!("preview scan panicked: {err}")))??;
    let placeholder_hash = empty_sha256()?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in scan.entries.into_iter().take(MAX_PREVIEW_FILES) {
        if entry.is_dir {
            dirs.push(entry.rel_path);
            continue;
        }
        let sha256 = (entry.size <= size_limit).then(|| placeholder_hash.clone());
        files.push(LocalFileInput {
            rel_path: entry.rel_path,
            size: entry.size,
            mtime: entry.mtime,
            sha256,
        });
    }
    Ok(LocalState {
        dirs,
        files,
        os_skipped_nodes: HashSet::new(),
        local_dismissed_nodes: HashSet::new(),
        skipped_paths: HashSet::new(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use tempfile::TempDir;
    use tgtrunk_fs::{EchoGuard, LocalFs};
    use tgtrunk_meta::LoroMetadataStore;
    use tgtrunk_model::{ChannelSummary, RemoteMessage, RemoteUpdate, TransferProgress};
    use tgtrunk_store::SqliteWorkspaceStore;

    struct StubClock;

    impl Clock for StubClock {
        fn now_unix(&self) -> i64 {
            1_766_800_000
        }
    }

    struct StubTransport {
        updates_tx: broadcast::Sender<RemoteUpdate>,
    }

    impl StubTransport {
        fn new() -> Self {
            let (updates_tx, _) = broadcast::channel(8);
            Self { updates_tx }
        }
    }

    #[async_trait]
    impl Transport for StubTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            Ok(Vec::new())
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            Ok(ChannelSummary {
                id: ChannelId::new(-100_999),
                title: title.to_owned(),
            })
        }
        async fn get_pinned_message(
            &self,
            _channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            Ok(None)
        }
        async fn list_messages_after(
            &self,
            _channel_id: ChannelId,
            _after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            Ok(Vec::new())
        }
        async fn upload_document(
            &self,
            _channel_id: ChannelId,
            _path: &Path,
            _file_name: &str,
            _caption: &str,
            _progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            Err(TgTrunkError::Transport("unused".to_owned()))
        }
        async fn upload_bytes(
            &self,
            _channel_id: ChannelId,
            _bytes: &[u8],
            _file_name: &str,
            _caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            Err(TgTrunkError::Transport("unused".to_owned()))
        }
        async fn edit_message_media_bytes(
            &self,
            _channel_id: ChannelId,
            _msg_id: MessageId,
            _bytes: &[u8],
            _file_name: &str,
            _caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            Err(TgTrunkError::Transport("unused".to_owned()))
        }
        async fn download_to_staging(
            &self,
            _remote_file_id: &str,
            _file_id: Option<i32>,
            _progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<PathBuf, TgTrunkError> {
            Err(TgTrunkError::Transport("unused".to_owned()))
        }
        async fn remove_staged_file(&self, _staged_path: &Path) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn delete_messages(
            &self,
            _channel_id: ChannelId,
            _msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn pin_message(
            &self,
            _channel_id: ChannelId,
            _msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            Ok(())
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            Ok(false)
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            Ok(AccountInfo {
                display_name: "Test".to_owned(),
                phone_hint: None,
                username: None,
                is_premium: false,
            })
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            Ok(())
        }
        fn subscribe_updates(&self) -> broadcast::Receiver<RemoteUpdate> {
            self.updates_tx.subscribe()
        }
    }

    struct MissingChannelWrapper {
        inner: SqliteWorkspaceStore,
    }

    impl WorkspaceStore for MissingChannelWrapper {
        fn load_device_id(&self) -> Result<Option<DeviceId>, TgTrunkError> {
            self.inner.load_device_id()
        }
        fn save_device_id(&self, device_id: DeviceId) -> Result<(), TgTrunkError> {
            self.inner.save_device_id(device_id)
        }
        fn upsert_channel(&self, channel: &ChannelRecord) -> Result<(), TgTrunkError> {
            self.inner.upsert_channel(channel)
        }
        fn get_channel(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<ChannelRecord>, TgTrunkError> {
            self.inner.get_channel(channel_id)
        }
        fn list_channels(&self) -> Result<Vec<ChannelRecord>, TgTrunkError> {
            Ok(Vec::new())
        }
        fn update_channel_title(
            &self,
            channel_id: ChannelId,
            title: &str,
            seen_at: i64,
        ) -> Result<(), TgTrunkError> {
            self.inner.update_channel_title(channel_id, title, seen_at)
        }
        fn delete_channel_if_unreferenced(
            &self,
            channel_id: ChannelId,
        ) -> Result<bool, TgTrunkError> {
            self.inner.delete_channel_if_unreferenced(channel_id)
        }
        fn save_channel_pending_meta(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
        ) -> Result<(), TgTrunkError> {
            self.inner.save_channel_pending_meta(channel_id, bytes)
        }
        fn load_channel_pending_meta(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<Vec<u8>>, TgTrunkError> {
            self.inner.load_channel_pending_meta(channel_id)
        }
        fn clear_channel_pending_meta(&self, channel_id: ChannelId) -> Result<(), TgTrunkError> {
            self.inner.clear_channel_pending_meta(channel_id)
        }
        fn create_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
            self.inner.create_binding(binding)
        }
        fn update_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
            self.inner.update_binding(binding)
        }
        fn get_binding(&self, binding_id: BindingId) -> Result<Option<SyncBinding>, TgTrunkError> {
            self.inner.get_binding(binding_id)
        }
        fn list_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
            self.inner.list_bindings()
        }
        fn delete_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
            self.inner.delete_binding(binding_id)
        }
        fn binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore> {
            self.inner.binding_store(binding_id)
        }
        fn load_ui_preferences(&self) -> Result<tgtrunk_model::UiPreferences, TgTrunkError> {
            self.inner.load_ui_preferences()
        }
        fn save_ui_preferences(
            &self,
            prefs: &tgtrunk_model::UiPreferences,
        ) -> Result<(), TgTrunkError> {
            self.inner.save_ui_preferences(prefs)
        }
    }

    fn local_fs_for(root: &Path) -> Arc<dyn FileSystem> {
        Arc::new(LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new())))
    }

    #[tokio::test]
    async fn reconcile_watchers_replaces_cancelled_token_after_pause_resume() {
        let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store"));
        let coord = MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            store,
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(1)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        );
        let dir = TempDir::new().expect("dir");
        let binding = coord
            .add_binding(
                dir.path(),
                ChannelId::new(-100_123),
                "Work",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add binding");

        let parent_cancel = CancellationToken::new();
        let mut tokens = HashMap::new();
        let mut tasks = JoinSet::new();

        coord
            .reconcile_watchers(&parent_cancel, &mut tokens, &mut tasks)
            .expect("initial reconcile");
        assert!(tokens.contains_key(&binding.binding_id));

        // Simulate rapid pause -> resume before reconcile_watchers wakes.
        coord
            .set_paused(binding.binding_id, true)
            .expect("pause binding");
        coord
            .set_paused(binding.binding_id, false)
            .expect("resume binding");

        coord
            .reconcile_watchers(&parent_cancel, &mut tokens, &mut tasks)
            .expect("post-resume reconcile");
        let active = tokens.get(&binding.binding_id).expect("token present");
        assert!(
            !active.is_cancelled(),
            "rapid pause -> resume must replace cancelled watcher token with a live one"
        );

        parent_cancel.cancel();
        while tasks.join_next().await.is_some() {}
    }

    #[test]
    fn ensure_binding_engine_applies_latest_rules_after_concurrent_update() {
        let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store"));
        let dir = TempDir::new().expect("dir");
        let binding_slot: Arc<StdMutex<Option<BindingId>>> = Arc::new(StdMutex::new(None));
        let store_in_factory = Arc::clone(&store);
        let slot_in_factory = Arc::clone(&binding_slot);

        let coord = MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            move || {
                // Simulate update_binding_rules completing between initial DB read and bindings insert.
                if let Some(binding_id) = *slot_in_factory.lock().expect("slot lock") {
                    let mut row = store_in_factory
                        .get_binding(binding_id)
                        .expect("get row")
                        .expect("row exists");
                    row.sync_mode = SyncMode::OnDemand;
                    row.delete_policy = DeletePolicy::Mirror;
                    store_in_factory.update_binding(&row).expect("update row");
                }
                Ok(Arc::new(LoroMetadataStore::new(2)?) as Arc<dyn MetadataStore>)
            },
            EngineConfig::default(),
        );

        let binding = coord
            .add_binding(
                dir.path(),
                ChannelId::new(-100_456),
                "Docs",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add binding");
        *binding_slot.lock().expect("slot lock") = Some(binding.binding_id);

        let engine = coord
            .ensure_binding_engine(binding.binding_id)
            .expect("ensure engine");
        assert_eq!(
            engine.current_policy().expect("policy"),
            (SyncMode::OnDemand, DeletePolicy::Mirror),
            "engine must re-read latest binding rules after insertion into bindings map"
        );
    }

    #[test]
    fn blank_and_missing_channel_titles_use_non_numeric_fallback() {
        let inner = SqliteWorkspaceStore::open_in_memory().expect("open store");
        let store = Arc::new(MissingChannelWrapper { inner });
        let coord = MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(3)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        );
        let dir = TempDir::new().expect("dir");
        let channel_id = ChannelId::new(-1_006_062_023_612);

        coord
            .add_binding(
                dir.path(),
                channel_id,
                "   ",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add binding");

        let stored = store
            .get_channel(channel_id)
            .expect("get channel")
            .expect("channel exists");
        assert_eq!(stored.title, "Untitled channel");
        assert!(!stored.title.contains("6062023612"));

        // MissingChannelWrapper returns empty list_channels() so list_statuses hits its fallback arm.
        let statuses = coord.list_statuses().expect("list statuses");
        assert_eq!(statuses[0].channel_title, "Untitled channel");
        assert!(!statuses[0].channel_title.contains("6062023612"));
    }

    struct PauseFirstGetStore {
        inner: SqliteWorkspaceStore,
        paused_once: std::sync::atomic::AtomicBool,
        hit_tx: mpsc::UnboundedSender<()>,
        release_rx: StdMutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl WorkspaceStore for PauseFirstGetStore {
        fn load_device_id(&self) -> Result<Option<DeviceId>, TgTrunkError> {
            self.inner.load_device_id()
        }
        fn save_device_id(&self, device_id: DeviceId) -> Result<(), TgTrunkError> {
            self.inner.save_device_id(device_id)
        }
        fn upsert_channel(&self, channel: &ChannelRecord) -> Result<(), TgTrunkError> {
            self.inner.upsert_channel(channel)
        }
        fn get_channel(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<ChannelRecord>, TgTrunkError> {
            self.inner.get_channel(channel_id)
        }
        fn list_channels(&self) -> Result<Vec<ChannelRecord>, TgTrunkError> {
            self.inner.list_channels()
        }
        fn update_channel_title(
            &self,
            channel_id: ChannelId,
            title: &str,
            seen_at: i64,
        ) -> Result<(), TgTrunkError> {
            self.inner.update_channel_title(channel_id, title, seen_at)
        }
        fn delete_channel_if_unreferenced(
            &self,
            channel_id: ChannelId,
        ) -> Result<bool, TgTrunkError> {
            self.inner.delete_channel_if_unreferenced(channel_id)
        }
        fn save_channel_pending_meta(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
        ) -> Result<(), TgTrunkError> {
            self.inner.save_channel_pending_meta(channel_id, bytes)
        }
        fn load_channel_pending_meta(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<Vec<u8>>, TgTrunkError> {
            self.inner.load_channel_pending_meta(channel_id)
        }
        fn clear_channel_pending_meta(&self, channel_id: ChannelId) -> Result<(), TgTrunkError> {
            self.inner.clear_channel_pending_meta(channel_id)
        }
        fn create_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
            self.inner.create_binding(binding)
        }
        fn update_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
            self.inner.update_binding(binding)
        }
        fn get_binding(&self, binding_id: BindingId) -> Result<Option<SyncBinding>, TgTrunkError> {
            let row = self.inner.get_binding(binding_id)?;
            if self
                .paused_once
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            {
                let _ = self.hit_tx.send(());
                if let Some(rx) = self.release_rx.lock().expect("release lock").take() {
                    let _ = rx.recv_timeout(Duration::from_millis(150));
                }
            }
            Ok(row)
        }
        fn list_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
            self.inner.list_bindings()
        }
        fn delete_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
            self.inner.delete_binding(binding_id)
        }
        fn binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore> {
            self.inner.binding_store(binding_id)
        }
        fn load_ui_preferences(&self) -> Result<tgtrunk_model::UiPreferences, TgTrunkError> {
            self.inner.load_ui_preferences()
        }
        fn save_ui_preferences(
            &self,
            prefs: &tgtrunk_model::UiPreferences,
        ) -> Result<(), TgTrunkError> {
            self.inner.save_ui_preferences(prefs)
        }
    }

    #[test]
    fn ensure_binding_engine_fast_path_does_not_revert_concurrent_rule_update() {
        let (hit_tx, mut hit_rx) = mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let store = Arc::new(PauseFirstGetStore {
            inner: SqliteWorkspaceStore::open_in_memory().expect("open store"),
            paused_once: std::sync::atomic::AtomicBool::new(true),
            hit_tx,
            release_rx: StdMutex::new(Some(release_rx)),
        });
        let coord = Arc::new(MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(4)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        ));
        let dir = TempDir::new().expect("dir");
        let binding = coord
            .add_binding(
                dir.path(),
                ChannelId::new(-100_789),
                "Notes",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add binding");

        // Warm runtime cache so next ensure_binding_engine takes the existing-runtime fast path.
        let engine = coord
            .ensure_binding_engine(binding.binding_id)
            .expect("warm engine");
        assert_eq!(
            engine.current_policy().expect("initial policy"),
            (SyncMode::Mirror, DeletePolicy::KeepRemote)
        );

        // Arm one pause right after get_binding returns the stale row.
        store
            .paused_once
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let coord_ensure = Arc::clone(&coord);
        let ensure_handle =
            std::thread::spawn(move || coord_ensure.ensure_binding_engine(binding.binding_id));

        hit_rx.blocking_recv().expect("hit get_binding");
        let coord_update = Arc::clone(&coord);
        let update_handle = std::thread::spawn(move || {
            let res = coord_update.update_binding_rules(
                binding.binding_id,
                SyncMode::OnDemand,
                DeletePolicy::Mirror,
            );
            let _ = release_tx.send(());
            res
        });

        let ensure_res = ensure_handle.join().expect("join ensure");
        assert!(ensure_res.is_ok());
        update_handle
            .join()
            .expect("join update")
            .expect("update ok");

        let db_row = store
            .inner
            .get_binding(binding.binding_id)
            .expect("db read")
            .expect("db row");
        assert_eq!(
            engine.current_policy().expect("final policy"),
            (db_row.sync_mode, db_row.delete_policy),
            "live engine policy must stay in sync with persisted DB row"
        );
    }

    struct HookWorkspaceStore {
        inner: SqliteWorkspaceStore,
        after_delete_binding: StdMutex<Option<Box<dyn FnOnce() + Send>>>,
        after_update_binding: StdMutex<Option<Box<dyn FnOnce() + Send>>>,
        on_load_pending_meta: StdMutex<Option<Box<dyn FnMut() + Send>>>,
        on_save_pending_meta: StdMutex<Option<Box<dyn FnMut() + Send>>>,
        skip_get_binding: StdMutex<Option<BindingId>>,
    }

    impl HookWorkspaceStore {
        fn new(inner: SqliteWorkspaceStore) -> Self {
            Self {
                inner,
                after_delete_binding: StdMutex::new(None),
                after_update_binding: StdMutex::new(None),
                on_load_pending_meta: StdMutex::new(None),
                on_save_pending_meta: StdMutex::new(None),
                skip_get_binding: StdMutex::new(None),
            }
        }
    }

    impl WorkspaceStore for HookWorkspaceStore {
        fn load_device_id(&self) -> Result<Option<DeviceId>, TgTrunkError> {
            self.inner.load_device_id()
        }
        fn save_device_id(&self, device_id: DeviceId) -> Result<(), TgTrunkError> {
            self.inner.save_device_id(device_id)
        }
        fn upsert_channel(&self, channel: &ChannelRecord) -> Result<(), TgTrunkError> {
            self.inner.upsert_channel(channel)
        }
        fn get_channel(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<ChannelRecord>, TgTrunkError> {
            self.inner.get_channel(channel_id)
        }
        fn list_channels(&self) -> Result<Vec<ChannelRecord>, TgTrunkError> {
            self.inner.list_channels()
        }
        fn update_channel_title(
            &self,
            channel_id: ChannelId,
            title: &str,
            seen_at: i64,
        ) -> Result<(), TgTrunkError> {
            self.inner.update_channel_title(channel_id, title, seen_at)
        }
        fn delete_channel_if_unreferenced(
            &self,
            channel_id: ChannelId,
        ) -> Result<bool, TgTrunkError> {
            self.inner.delete_channel_if_unreferenced(channel_id)
        }
        fn save_channel_pending_meta(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
        ) -> Result<(), TgTrunkError> {
            if let Some(hook) = self
                .on_save_pending_meta
                .lock()
                .expect("save pending hook")
                .as_mut()
            {
                hook();
            }
            self.inner.save_channel_pending_meta(channel_id, bytes)
        }
        fn load_channel_pending_meta(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<Vec<u8>>, TgTrunkError> {
            if let Some(hook) = self
                .on_load_pending_meta
                .lock()
                .expect("load pending hook")
                .as_mut()
            {
                hook();
            }
            self.inner.load_channel_pending_meta(channel_id)
        }
        fn clear_channel_pending_meta(&self, channel_id: ChannelId) -> Result<(), TgTrunkError> {
            self.inner.clear_channel_pending_meta(channel_id)
        }
        fn create_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
            self.inner.create_binding(binding)
        }
        fn update_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
            self.inner.update_binding(binding)?;
            if let Some(hook) = self
                .after_update_binding
                .lock()
                .expect("update hook")
                .take()
            {
                hook();
            }
            Ok(())
        }
        fn get_binding(&self, binding_id: BindingId) -> Result<Option<SyncBinding>, TgTrunkError> {
            if self.skip_get_binding.lock().expect("skip lock").as_ref() == Some(&binding_id) {
                return Ok(None);
            }
            self.inner.get_binding(binding_id)
        }
        fn list_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
            self.inner.list_bindings()
        }
        fn delete_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
            self.inner.delete_binding(binding_id)?;
            if let Some(hook) = self
                .after_delete_binding
                .lock()
                .expect("delete hook")
                .take()
            {
                hook();
            }
            Ok(())
        }
        fn binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore> {
            self.inner.binding_store(binding_id)
        }
        fn load_ui_preferences(&self) -> Result<tgtrunk_model::UiPreferences, TgTrunkError> {
            self.inner.load_ui_preferences()
        }
        fn save_ui_preferences(
            &self,
            prefs: &tgtrunk_model::UiPreferences,
        ) -> Result<(), TgTrunkError> {
            self.inner.save_ui_preferences(prefs)
        }
    }

    #[test]
    fn set_paused_is_serialized_with_update_binding_rules() {
        let store = Arc::new(HookWorkspaceStore::new(
            SqliteWorkspaceStore::open_in_memory().expect("open store"),
        ));
        let coord = Arc::new(MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(5)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        ));
        let dir = TempDir::new().expect("dir");
        let binding = coord
            .add_binding(
                dir.path(),
                ChannelId::new(-100_321),
                "Work",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add binding");
        let _ = coord
            .ensure_binding_engine(binding.binding_id)
            .expect("warm engine");

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *store.after_update_binding.lock().expect("hook lock") = Some(Box::new(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_millis(300));
        }));

        let coord_pause = Arc::clone(&coord);
        let pause_handle =
            std::thread::spawn(move || coord_pause.set_paused(binding.binding_id, true));
        entered_rx.recv().expect("entered after_update_binding");

        let (rules_started_tx, rules_started_rx) = std::sync::mpsc::channel();
        let (rules_done_tx, rules_done_rx) = std::sync::mpsc::channel();
        let coord_rules = Arc::clone(&coord);
        let rules_handle = std::thread::spawn(move || {
            let _ = rules_started_tx.send(());
            let res = coord_rules.update_binding_rules(
                binding.binding_id,
                SyncMode::OnDemand,
                DeletePolicy::Mirror,
            );
            let _ = rules_done_tx.send(());
            res
        });

        rules_started_rx.recv().expect("rules thread started");
        assert!(
            rules_done_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "update_binding_rules must block until set_paused releases bindings lock"
        );
        let _ = release_tx.send(());

        pause_handle.join().expect("join pause").expect("pause ok");
        rules_handle.join().expect("join rules").expect("rules ok");
    }

    #[tokio::test]
    async fn reconcile_watchers_ignores_not_found_without_aborting() {
        let store = Arc::new(HookWorkspaceStore::new(
            SqliteWorkspaceStore::open_in_memory().expect("open store"),
        ));
        let coord = MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(6)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        );
        let dir_gone = TempDir::new().expect("dir_gone");
        let dir_live = TempDir::new().expect("dir_live");
        let gone = coord
            .add_binding(
                dir_gone.path(),
                ChannelId::new(-100_501),
                "Gone",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add gone");
        let live = coord
            .add_binding(
                dir_live.path(),
                ChannelId::new(-100_502),
                "Live",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add live");
        *store.skip_get_binding.lock().expect("skip lock") = Some(gone.binding_id);

        let parent_cancel = CancellationToken::new();
        let mut tokens = HashMap::new();
        let mut tasks = JoinSet::new();
        coord
            .reconcile_watchers(&parent_cancel, &mut tokens, &mut tasks)
            .expect("NotFound must not abort reconcile_watchers");
        assert!(!tokens.contains_key(&gone.binding_id));
        assert!(tokens.contains_key(&live.binding_id));

        parent_cancel.cancel();
        while tasks.join_next().await.is_some() {}
    }

    #[test]
    fn add_binding_is_serialized_with_remove_binding_on_last_binding() {
        let store = Arc::new(HookWorkspaceStore::new(
            SqliteWorkspaceStore::open_in_memory().expect("open store"),
        ));
        let coord = Arc::new(MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(7)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        ));
        let dir_1 = TempDir::new().expect("dir_1");
        let dir_2 = TempDir::new().expect("dir_2");
        let ch_id = ChannelId::new(-100_654);
        let b1 = coord
            .add_binding(
                dir_1.path(),
                ch_id,
                "Solo",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add b1");

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *store.after_delete_binding.lock().expect("hook lock") = Some(Box::new(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_millis(300));
        }));

        let coord_remove = Arc::clone(&coord);
        let remove_handle = std::thread::spawn(move || coord_remove.remove_binding(b1.binding_id));
        entered_rx.recv().expect("entered after_delete_binding");

        let (add_started_tx, add_started_rx) = std::sync::mpsc::channel();
        let (add_done_tx, add_done_rx) = std::sync::mpsc::channel();
        let coord_add = Arc::clone(&coord);
        let dir_2_path = dir_2.path().to_path_buf();
        let add_handle = std::thread::spawn(move || {
            let _ = add_started_tx.send(());
            let res = coord_add.add_binding(
                &dir_2_path,
                ch_id,
                "Solo",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            );
            let _ = add_done_tx.send(());
            res
        });

        add_started_rx.recv().expect("add thread started");
        assert!(
            add_done_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "add_binding must block until remove_binding finishes channel cleanup"
        );
        let _ = release_tx.send(());

        remove_handle
            .join()
            .expect("join remove")
            .expect("remove ok");
        add_handle.join().expect("join add").expect("add ok");
        assert!(store.get_channel(ch_id).expect("get ch").is_some());
    }

    #[tokio::test]
    async fn add_binding_with_promotion_holds_replay_lock_during_meta_mutation() {
        let store = Arc::new(HookWorkspaceStore::new(
            SqliteWorkspaceStore::open_in_memory().expect("open store"),
        ));
        let coord = Arc::new(MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(11)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        ));
        let dir_1 = TempDir::new().expect("dir_1");
        let dir_2 = TempDir::new().expect("dir_2");
        let ch_id = ChannelId::new(-100_777);
        let b1 = coord
            .add_binding(
                dir_1.path(),
                ch_id,
                "Shared",
                None,
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add root binding");
        coord
            .sync_binding(b1.binding_id)
            .await
            .expect("prime session");
        let session = coord
            .lock_channels()
            .expect("channels")
            .get(&ch_id)
            .cloned()
            .expect("session created");

        let save_locked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let load_locked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let save_flag = Arc::clone(&save_locked);
        let load_flag = Arc::clone(&load_locked);
        let s1 = Arc::clone(&session);
        let s2 = Arc::clone(&session);
        *store.on_save_pending_meta.lock().expect("hook") = Some(Box::new(move || {
            save_flag.store(
                s1.runtime.replay_lock.try_lock().is_err(),
                std::sync::atomic::Ordering::SeqCst,
            );
        }));
        *store.on_load_pending_meta.lock().expect("hook") = Some(Box::new(move || {
            load_flag.store(
                s2.runtime.replay_lock.try_lock().is_err(),
                std::sync::atomic::Ordering::SeqCst,
            );
        }));

        coord
            .add_binding_with_promotion(
                dir_2.path(),
                ch_id,
                "Shared",
                Some(RelPath::parse("Work").expect("rel")),
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .await
            .expect("promote");

        assert!(
            load_locked.load(std::sync::atomic::Ordering::SeqCst),
            "load_channel_pending_meta during promotion must hold replay_lock"
        );
        assert!(
            save_locked.load(std::sync::atomic::Ordering::SeqCst),
            "save_channel_pending_meta during promotion must hold replay_lock"
        );
    }

    #[tokio::test]
    async fn update_binding_prefix_rename_holds_replay_lock_during_meta_mutation() {
        let store = Arc::new(HookWorkspaceStore::new(
            SqliteWorkspaceStore::open_in_memory().expect("open store"),
        ));
        let coord = Arc::new(MultiBindingCoordinator::new(
            Arc::new(StubTransport::new()),
            Arc::clone(&store),
            Arc::new(StubClock),
            local_fs_for,
            || Ok(Arc::new(LoroMetadataStore::new(12)?) as Arc<dyn MetadataStore>),
            EngineConfig::default(),
        ));
        let dir_1 = TempDir::new().expect("dir_1");
        let ch_id = ChannelId::new(-100_778);
        let b1 = coord
            .add_binding(
                dir_1.path(),
                ch_id,
                "Renamed",
                Some(RelPath::parse("Docs").expect("rel")),
                SyncMode::Mirror,
                DeletePolicy::KeepRemote,
            )
            .expect("add binding");
        coord
            .sync_binding(b1.binding_id)
            .await
            .expect("prime session");
        let session = coord
            .lock_channels()
            .expect("channels")
            .get(&ch_id)
            .cloned()
            .expect("session created");

        let save_locked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let load_locked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let save_flag = Arc::clone(&save_locked);
        let load_flag = Arc::clone(&load_locked);
        let s1 = Arc::clone(&session);
        let s2 = Arc::clone(&session);
        *store.on_save_pending_meta.lock().expect("hook") = Some(Box::new(move || {
            save_flag.store(
                s1.runtime.replay_lock.try_lock().is_err(),
                std::sync::atomic::Ordering::SeqCst,
            );
        }));
        *store.on_load_pending_meta.lock().expect("hook") = Some(Box::new(move || {
            load_flag.store(
                s2.runtime.replay_lock.try_lock().is_err(),
                std::sync::atomic::Ordering::SeqCst,
            );
        }));

        coord
            .update_binding(BindingUpdate {
                binding_id: b1.binding_id,
                sync_mode: SyncMode::Mirror,
                delete_policy: DeletePolicy::KeepRemote,
                remote_prefix: Some(RelPath::parse("Archive").expect("rel")),
                evict_synced_local_now: false,
            })
            .await
            .expect("rename prefix");

        assert!(
            load_locked.load(std::sync::atomic::Ordering::SeqCst),
            "load_channel_pending_meta during prefix rename must hold replay_lock"
        );
        assert!(
            save_locked.load(std::sync::atomic::Ordering::SeqCst),
            "save_channel_pending_meta during prefix rename must hold replay_lock"
        );
    }
}
