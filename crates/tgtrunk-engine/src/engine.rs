//! Core sync orchestrator wiring `tgtrunk-model` ports and `tgtrunk-sync` planner.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};

use tgtrunk_model::{
    AppState, CaptionV1, ChannelId, Clock, DeletePolicy, DeviceId, FileEntry, FileSystem,
    IMMUTABLE_SNAPSHOT_KIND, ImmutableSnapshotCaption, LocalStore, MessageId, MetadataStore,
    NodeId, QueueJobId, QueueJobKind, QueuedTransferItem, RelPath, RemoteMessage, RemoteUpdate,
    Sha256Hex, SyncEvent, SyncMode, SyncSide, TgTrunkError, TransferDirection, TransferProgress,
    Transport, TreeSnapshot, format_immutable_snapshot_name,
};
use tgtrunk_sync::{
    LocalFileInput, LocalState, MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM, PlanOptions,
    SyncAction, plan_sync,
};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::JoinSet;
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::concurrency::{
    DEFAULT_PARALLEL_TRANSFERS, MAX_PARALLEL_TRANSFERS, ResumeReservationGuard,
    TransferConcurrencyLimiter, normalized_local_path_key, pending_bytes_by_path,
};
use crate::snapshot_protocol::{
    classify_snapshot_message, hash_version_vector, plan_recovery_messages,
};
use crate::subtree_filter::SubtreeFilter;

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
pub(crate) const SNAPSHOT_HEADER: &str = "tgtrunk-snapshot: 1";
const DELTA_HEADER: &str = "tgtrunk-delta: 1";
const DELTA_HEADER_LINE: &str = "tgtrunk-delta: 1\n";
const DELTA_PREFIX: &str = "delta-";
const DELTA_SUFFIX: &str = ".loro";
const EVENT_CHANNEL_CAPACITY: usize = 256;
const MAX_SELF_MSG_IDS: usize = 512;
pub(crate) const REMOTE_UPDATE_COALESCE: Duration = Duration::from_millis(500);

pub(crate) type EventSink = Arc<dyn Fn(&SyncEvent) + Send + Sync>;

/// Scheduling, policy, and bounded-concurrency settings for `TgTrunkEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineConfig {
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub upload_debounce: Duration,
    pub checkpoint_debounce: Duration,
    pub bulk_flush_interval: Duration,
    pub bulk_flush_count: usize,
    pub remote_poll_interval: Duration,
    pub full_hash_audit_interval: Duration,
    pub max_concurrent_uploads: usize,
    pub max_concurrent_downloads: usize,
    pub max_concurrent_hashes: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::Mirror,
            upload_debounce: Duration::from_secs(2),
            checkpoint_debounce: Duration::from_secs(5),
            bulk_flush_interval: Duration::from_secs(60),
            bulk_flush_count: 25,
            remote_poll_interval: Duration::from_secs(60),
            full_hash_audit_interval: Duration::from_hours(6),
            max_concurrent_uploads: DEFAULT_PARALLEL_TRANSFERS,
            max_concurrent_downloads: DEFAULT_PARALLEL_TRANSFERS,
            max_concurrent_hashes: 4,
        }
    }
}

/// Counts and warnings produced by one `sync_once()` or `confirm_blocked_deletes()` pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncSummary {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted_local: usize,
    pub deleted_remote: usize,
    pub conflicts: usize,
    pub skipped: usize,
    pub blocked_deletes: usize,
    pub warnings: Vec<String>,
}

/// Read-only snapshot of engine configuration and safety state for UI/CLI frontends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineStatus {
    pub channel_id: Option<ChannelId>,
    pub sync_root: Option<PathBuf>,
    pub checkpoint_msg_id: Option<MessageId>,
    pub pending_jobs: usize,
    pub blocked_deletes: usize,
    pub paused: bool,
    pub index_unavailable: bool,
}

pub(crate) struct CachedSnapshot {
    pub(crate) msg_id: MessageId,
    pub(crate) remote_file_id: String,
    pub(crate) edit_date: i64,
}

impl CachedSnapshot {
    pub(crate) fn matches(&self, msg: &RemoteMessage, remote_file_id: &str) -> bool {
        self.msg_id == msg.msg_id
            && self.edit_date == msg.edit_date
            && self.remote_file_id == remote_file_id
    }
}

/// Shared replay and compaction state for bindings targeting the same `ChannelId`.
pub(crate) struct ChannelRuntimeState {
    pub(crate) index_unavailable: bool,
    pub(crate) meta_unsent: bool,
    pub(crate) cached_snapshot: Option<CachedSnapshot>,
    pub(crate) imported_snapshot_ids: HashSet<MessageId>,
    pub(crate) dirty_uploads_since_checkpoint: usize,
    pub(crate) checkpoint_dirty: bool,
    pub(crate) last_checkpoint_flush_request: Option<Instant>,
    pub(crate) last_checkpoint_at: Option<Instant>,
    pub(crate) replayed_high_water: MessageId,
}

impl ChannelRuntimeState {
    fn new() -> Self {
        Self {
            index_unavailable: false,
            meta_unsent: false,
            cached_snapshot: None,
            imported_snapshot_ids: HashSet::new(),
            dirty_uploads_since_checkpoint: 0,
            checkpoint_dirty: false,
            last_checkpoint_flush_request: None,
            last_checkpoint_at: None,
            replayed_high_water: MessageId::new(0),
        }
    }
}

/// Serializes remote replay and snapshot compaction across bindings sharing one channel.
pub(crate) struct ChannelRuntime {
    pub(crate) replay_lock: Arc<Mutex<()>>,
    pub(crate) state: Arc<StdMutex<ChannelRuntimeState>>,
}

impl ChannelRuntime {
    pub(crate) fn new() -> Self {
        Self {
            replay_lock: Arc::new(Mutex::new(())),
            state: Arc::new(StdMutex::new(ChannelRuntimeState::new())),
        }
    }

    pub(crate) fn lock_state(&self) -> Result<MutexGuard<'_, ChannelRuntimeState>, TgTrunkError> {
        self.state.lock().map_err(|err| {
            TgTrunkError::InvalidState(format!("channel runtime mutex poisoned: {err}"))
        })
    }
}

struct BindingRuntimeState {
    blocked_deletes: Vec<SyncAction>,
    last_full_hash_audit: Instant,
    recent_self_msg_ids: HashSet<MessageId>,
    recent_self_msg_order: VecDeque<MessageId>,
}

impl BindingRuntimeState {
    fn new() -> Self {
        Self {
            blocked_deletes: Vec::new(),
            last_full_hash_audit: Instant::now(),
            recent_self_msg_ids: HashSet::new(),
            recent_self_msg_order: VecDeque::new(),
        }
    }

    fn record_self_msg_id(&mut self, msg_id: MessageId) {
        if self.recent_self_msg_ids.insert(msg_id) {
            self.recent_self_msg_order.push_back(msg_id);
            while self.recent_self_msg_order.len() > MAX_SELF_MSG_IDS {
                if let Some(evicted) = self.recent_self_msg_order.pop_front() {
                    self.recent_self_msg_ids.remove(&evicted);
                }
            }
        }
    }

    fn is_self_update(&self, update: &RemoteUpdate) -> bool {
        match update {
            RemoteUpdate::NewMessage { message, .. }
            | RemoteUpdate::MessageEdited { message, .. } => {
                self.recent_self_msg_ids.contains(&message.msg_id)
            }
            RemoteUpdate::MessagesDeleted { msg_ids, .. } => {
                !msg_ids.is_empty()
                    && msg_ids
                        .iter()
                        .all(|id| self.recent_self_msg_ids.contains(id))
            }
        }
    }
}

struct SyncActivityGuard<'a> {
    events: &'a broadcast::Sender<SyncEvent>,
    event_sink: Option<&'a EventSink>,
    sync_in_flight: &'a AtomicBool,
}

impl Drop for SyncActivityGuard<'_> {
    fn drop(&mut self) {
        self.sync_in_flight.store(false, Ordering::SeqCst);
        let finished = SyncEvent::Finished;
        if let Some(sink) = self.event_sink {
            sink(&finished);
        }
        let _ = self.events.send(finished);
    }
}

struct ActiveTransferGuard(Arc<AtomicUsize>);

impl ActiveTransferGuard {
    fn enter(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(counter))
    }
}

impl Drop for ActiveTransferGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

// Restores taken confirmations on any early return or transient error before deletes execute.
struct RestoreBlockedOnDrop<'a> {
    binding_state: &'a StdMutex<BindingRuntimeState>,
    blocked: Option<Vec<SyncAction>>,
}

impl Drop for RestoreBlockedOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(blocked) = self.blocked.take()
            && let Ok(mut runtime) = self.binding_state.lock()
        {
            runtime.blocked_deletes = blocked;
        }
    }
}

enum ReplayOutcome {
    Ready {
        pinned_msg_id: Option<MessageId>,
        last_snapshot_edit_date: i64,
        replayed_high_water: MessageId,
    },
    IndexUnavailable {
        reason: String,
    },
}

struct PreparedRemote {
    pinned_msg_id: Option<MessageId>,
    last_snapshot_edit_date: i64,
    replayed_high_water: MessageId,
    pre_mutation_vv: Vec<u8>,
}

struct ActiveContext {
    state: AppState,
    channel_id: ChannelId,
}

struct ConfirmedDelete {
    node_id: NodeId,
    rel_path: RelPath,
    expected_msg_id: Option<MessageId>,
    is_remote: bool,
}

impl ConfirmedDelete {
    fn from_action(action: &SyncAction) -> Option<Self> {
        match action {
            SyncAction::DeleteLocal { node_id, rel_path } => Some(Self {
                node_id: *node_id,
                rel_path: rel_path.clone(),
                expected_msg_id: None,
                is_remote: false,
            }),
            SyncAction::DeleteRemote {
                node_id,
                rel_path,
                msg_id,
            } => Some(Self {
                node_id: *node_id,
                rel_path: rel_path.clone(),
                expected_msg_id: *msg_id,
                is_remote: true,
            }),
            _ => None,
        }
    }

    fn matches(&self, action: &SyncAction) -> bool {
        match (self.is_remote, action) {
            (false, SyncAction::DeleteLocal { node_id, rel_path }) => {
                *node_id == self.node_id && *rel_path == self.rel_path
            }
            (
                true,
                SyncAction::DeleteRemote {
                    node_id,
                    rel_path,
                    msg_id,
                },
            ) => {
                *node_id == self.node_id
                    && *rel_path == self.rel_path
                    && *msg_id == self.expected_msg_id
            }
            _ => false,
        }
    }
}

struct PendingUpload {
    job_id: QueueJobId,
    node_id: NodeId,
    rel_path: RelPath,
    old_msg_id: Option<MessageId>,
    size: u64,
    mtime: i64,
    sha256: Sha256Hex,
}

struct PendingDownload {
    job_id: QueueJobId,
    remote_entry: FileEntry,
    msg_id: MessageId,
    remote_file_id: Option<String>,
    sha256: Sha256Hex,
}

struct PendingJobCache {
    ids: HashMap<(QueueJobKind, RelPath, Option<MessageId>), QueueJobId>,
}

impl PendingJobCache {
    fn load<L: LocalStore>(local_store: &L) -> Result<Self, TgTrunkError> {
        let ids = local_store
            .list_pending_jobs()?
            .into_iter()
            .map(|job| ((job.kind, job.rel_path, job.target_msg_id), job.id))
            .collect();
        Ok(Self { ids })
    }

    fn enqueue_if_absent<L: LocalStore>(
        &mut self,
        local_store: &L,
        kind: QueueJobKind,
        node_id: Option<NodeId>,
        rel_path: &RelPath,
        target_msg_id: Option<MessageId>,
    ) -> Result<QueueJobId, TgTrunkError> {
        let key = (kind, rel_path.clone(), target_msg_id);
        if let Some(&id) = self.ids.get(&key) {
            return Ok(id);
        }
        let id = local_store.enqueue_job(kind, node_id, rel_path, target_msg_id)?;
        self.ids.insert(key, id);
        Ok(id)
    }

    fn has_kind(&self, kind: QueueJobKind) -> bool {
        self.ids.keys().any(|(job_kind, _, _)| *job_kind == kind)
    }
}

struct CommitState {
    dirty_uploads: usize,
    pending_jobs: PendingJobCache,
}

impl CommitState {
    fn load<L: LocalStore>(local_store: &L) -> Result<Self, TgTrunkError> {
        Ok(Self {
            dirty_uploads: 0,
            pending_jobs: PendingJobCache::load(local_store)?,
        })
    }
}

struct ExecutionBuckets {
    create_local_dirs: Vec<RelPath>,
    create_remote_dirs: Vec<RelPath>,
    skip_too_large: Vec<(RelPath, u64, u64)>,
    upload_zero_byte: Vec<(Option<NodeId>, RelPath, Option<MessageId>, i64)>,
    write_zero_byte: Vec<(NodeId, RelPath)>,
    uploads: Vec<SyncAction>,
    downloads: Vec<SyncAction>,
    conflicts: Vec<SyncAction>,
    deletes: Vec<SyncAction>,
}

impl ExecutionBuckets {
    fn partition(actions: Vec<SyncAction>) -> Self {
        let mut out = Self {
            create_local_dirs: Vec::new(),
            create_remote_dirs: Vec::new(),
            skip_too_large: Vec::new(),
            upload_zero_byte: Vec::new(),
            write_zero_byte: Vec::new(),
            uploads: Vec::new(),
            downloads: Vec::new(),
            conflicts: Vec::new(),
            deletes: Vec::new(),
        };
        for action in actions {
            match action {
                SyncAction::CreateLocalDir(rel) => out.create_local_dirs.push(rel),
                SyncAction::CreateRemoteDir(rel) => out.create_remote_dirs.push(rel),
                SyncAction::SkipTooLarge {
                    rel_path,
                    size,
                    limit,
                } => out.skip_too_large.push((rel_path, size, limit)),
                SyncAction::UploadZeroByteMeta {
                    node_id,
                    rel_path,
                    old_msg_id,
                    mtime,
                } => out
                    .upload_zero_byte
                    .push((node_id, rel_path, old_msg_id, mtime)),
                SyncAction::WriteZeroByteLocal { node_id, rel_path } => {
                    out.write_zero_byte.push((node_id, rel_path));
                }
                action @ (SyncAction::UploadNew { .. } | SyncAction::UploadEdit { .. }) => {
                    out.uploads.push(action);
                }
                action @ SyncAction::Download { .. } => out.downloads.push(action),
                action @ SyncAction::ConflictKeepBoth { .. } => out.conflicts.push(action),
                action @ (SyncAction::DeleteLocal { .. } | SyncAction::DeleteRemote { .. }) => {
                    out.deletes.push(action);
                }
            }
        }
        out
    }
}

/// Facade coordinating replay, planning, bounded concurrent transfers, and checkpointing.
pub struct TgTrunkEngine<T, M, L, F, C> {
    transport: Arc<T>,
    meta: Arc<M>,
    local_store: Arc<L>,
    fs: Arc<F>,
    clock: Arc<C>,
    config: EngineConfig,
    policy: Arc<StdMutex<(SyncMode, DeletePolicy)>>,
    remote_prefix: SubtreeFilter,
    events: broadcast::Sender<SyncEvent>,
    event_sink: Option<EventSink>,
    sync_lock: Arc<Mutex<()>>,
    channel_runtime: Arc<ChannelRuntime>,
    binding_state: Arc<StdMutex<BindingRuntimeState>>,
    sync_in_flight: Arc<AtomicBool>,
    active_transfers: Arc<AtomicUsize>,
    transfer_limiter: Arc<TransferConcurrencyLimiter>,
}

impl<T, M, L, F, C> Clone for TgTrunkEngine<T, M, L, F, C> {
    fn clone(&self) -> Self {
        Self {
            transport: Arc::clone(&self.transport),
            meta: Arc::clone(&self.meta),
            local_store: Arc::clone(&self.local_store),
            fs: Arc::clone(&self.fs),
            clock: Arc::clone(&self.clock),
            config: self.config.clone(),
            policy: Arc::clone(&self.policy),
            remote_prefix: self.remote_prefix.clone(),
            events: self.events.clone(),
            event_sink: self.event_sink.clone(),
            sync_lock: Arc::clone(&self.sync_lock),
            channel_runtime: Arc::clone(&self.channel_runtime),
            binding_state: Arc::clone(&self.binding_state),
            sync_in_flight: Arc::clone(&self.sync_in_flight),
            active_transfers: Arc::clone(&self.active_transfers),
            transfer_limiter: Arc::clone(&self.transfer_limiter),
        }
    }
}

impl<T, M, L, F, C> TgTrunkEngine<T, M, L, F, C>
where
    T: Transport + 'static,
    M: MetadataStore + 'static,
    L: LocalStore + 'static,
    F: FileSystem + 'static,
    C: Clock + 'static,
{
    pub fn new(
        transport: T,
        meta: M,
        local_store: L,
        fs: F,
        clock: C,
        config: EngineConfig,
    ) -> Self {
        let limiter = Arc::new(TransferConcurrencyLimiter::new(
            config.max_concurrent_uploads,
        ));
        Self::new_with_shared_channel(
            Arc::new(transport),
            Arc::new(meta),
            local_store,
            Arc::new(fs),
            Arc::new(clock),
            config,
            Arc::new(ChannelRuntime::new()),
            SubtreeFilter::default(),
            None,
            limiter,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_shared_channel(
        transport: Arc<T>,
        meta: Arc<M>,
        local_store: L,
        fs: Arc<F>,
        clock: Arc<C>,
        config: EngineConfig,
        channel_runtime: Arc<ChannelRuntime>,
        remote_prefix: SubtreeFilter,
        event_sink: Option<EventSink>,
        transfer_limiter: Arc<TransferConcurrencyLimiter>,
    ) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let initial_policy = (config.sync_mode, config.delete_policy);
        Self {
            transport,
            meta,
            local_store: Arc::new(local_store),
            fs,
            clock,
            config,
            policy: Arc::new(StdMutex::new(initial_policy)),
            remote_prefix,
            events,
            event_sink,
            sync_lock: Arc::new(Mutex::new(())),
            channel_runtime,
            binding_state: Arc::new(StdMutex::new(BindingRuntimeState::new())),
            sync_in_flight: Arc::new(AtomicBool::new(false)),
            active_transfers: Arc::new(AtomicUsize::new(0)),
            transfer_limiter,
        }
    }

    pub(crate) fn set_policy(
        &self,
        sync_mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<(), TgTrunkError> {
        let mut policy = self.policy.lock().map_err(|err| {
            TgTrunkError::InvalidState(format!("engine policy mutex poisoned: {err}"))
        })?;
        *policy = (sync_mode, delete_policy);
        Ok(())
    }

    pub(crate) fn current_policy(&self) -> Result<(SyncMode, DeletePolicy), TgTrunkError> {
        self.policy.lock().map(|guard| *guard).map_err(|err| {
            TgTrunkError::InvalidState(format!("engine policy mutex poisoned: {err}"))
        })
    }

    pub(crate) fn list_blocked_delete_paths(&self) -> Vec<RelPath> {
        let Ok(state) = self.binding_state.lock() else {
            return Vec::new();
        };
        state
            .blocked_deletes
            .iter()
            .filter_map(|action| match action {
                SyncAction::DeleteLocal { rel_path, .. }
                | SyncAction::DeleteRemote { rel_path, .. } => Some(rel_path.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn live_status(&self) -> (usize, bool, bool, usize) {
        let blocked_deletes = self
            .binding_state
            .lock()
            .map_or(0, |state| state.blocked_deletes.len());
        let index_unavailable = self
            .channel_runtime
            .lock_state()
            .is_ok_and(|state| state.index_unavailable);
        (
            blocked_deletes,
            index_unavailable,
            self.sync_in_flight.load(Ordering::SeqCst),
            self.active_transfers.load(Ordering::SeqCst),
        )
    }

    pub(crate) fn is_self_update(&self, update: &RemoteUpdate) -> bool {
        self.binding_state
            .lock()
            .is_ok_and(|state| state.is_self_update(update))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SyncEvent> {
        self.events.subscribe()
    }

    pub fn status(&self) -> Result<EngineStatus, TgTrunkError> {
        let app_state = self.local_store.load_app_state()?;
        let pending_jobs = self.local_store.list_pending_jobs()?.len();
        let blocked_deletes = self.lock_binding_state()?.blocked_deletes.len();
        let index_unavailable = self.channel_runtime.lock_state()?.index_unavailable;
        Ok(EngineStatus {
            channel_id: app_state.as_ref().and_then(|s| s.channel_id),
            sync_root: app_state.as_ref().and_then(|s| s.sync_root.clone()),
            checkpoint_msg_id: app_state.as_ref().and_then(|s| s.checkpoint_msg_id),
            pending_jobs,
            blocked_deletes,
            paused: app_state.is_some_and(|s| s.paused),
            index_unavailable,
        })
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), TgTrunkError> {
        let mut state = self.load_initialized_state()?;
        state.paused = paused;
        self.local_store.save_app_state(&state)
    }

    /// Runs one replay -> scan -> plan -> transfer -> delta/checkpoint pass.
    /// Guard-blocked deletes are stored in memory and never executed automatically.
    pub async fn sync_once(&self) -> Result<SyncSummary, TgTrunkError> {
        self.sync_once_with_resumed(None, HashMap::new()).await
    }

    pub(crate) async fn sync_once_with_resumed(
        &self,
        preloaded_pending: Option<HashMap<String, u64>>,
        mut resume_guards: HashMap<String, ResumeReservationGuard>,
    ) -> Result<SyncSummary, TgTrunkError> {
        let _guard = self.sync_lock.lock().await;
        let Some(mut active) = self.load_active_context()? else {
            return Ok(SyncSummary::default());
        };
        let mut summary = SyncSummary::default();
        self.sync_in_flight.store(true, Ordering::SeqCst);
        self.emit(SyncEvent::Started);
        let _activity_guard = SyncActivityGuard {
            events: &self.events,
            event_sink: self.event_sink.as_ref(),
            sync_in_flight: &self.sync_in_flight,
        };

        // Hold `replay_lock` strictly for metadata replay/snapshot reads, never across hashing or uploads.
        let (mut prepared, remote) = {
            let _channel_guard = self.channel_runtime.replay_lock.lock().await;
            let Some(prepared) = self.prepare_remote_state(&mut active, &mut summary).await? else {
                return Ok(summary);
            };
            let remote = self.meta.to_tree_snapshot()?;
            self.revalidate_os_skipped(&remote)?;
            (prepared, remote)
        };

        let is_premium = self.transport.is_premium().await?;
        let size_limit = if is_premium {
            MAX_FILE_BYTES_PREMIUM
        } else {
            MAX_FILE_BYTES_FREE
        };
        let synced = self.local_store.list_synced_files()?;
        let mut local = self
            .build_local_state(&synced, size_limit, &mut summary)
            .await?;

        let (sync_mode, delete_policy) = self.current_policy()?;
        if sync_mode == SyncMode::Mirror && delete_policy == DeletePolicy::KeepRemote {
            self.mark_keep_remote_dismissed(&mut local, &remote, &synced)?;
        }

        let plan_opts = PlanOptions {
            mode: sync_mode,
            delete_policy,
            device_id: active.state.device_id,
            is_premium,
            now_unix: self.clock.now_unix(),
        };
        let plan = plan_sync(&local, &remote, &synced, &plan_opts);
        summary.warnings.extend(plan.warnings);

        let remote_by_path: HashMap<RelPath, FileEntry> = remote
            .files
            .iter()
            .map(|entry| (entry.rel_path.clone(), entry.clone()))
            .collect();
        let remote_dirs_by_path: HashMap<RelPath, NodeId> = remote
            .dirs
            .iter()
            .map(|entry| (entry.rel_path.clone(), entry.node_id))
            .collect();
        let mut commits = CommitState::load(self.local_store.as_ref())?;
        let buckets = ExecutionBuckets::partition(plan.actions);
        // Seed all planned uploads/downloads immediately so Live Sync shows real totals on frame 1.
        let mut seeded = Vec::with_capacity(buckets.uploads.len() + buckets.downloads.len());
        for action in &buckets.uploads {
            if let SyncAction::UploadNew { rel_path, size, .. }
            | SyncAction::UploadEdit { rel_path, size, .. } = action
            {
                seeded.push(QueuedTransferItem {
                    rel_path: rel_path.clone(),
                    total: *size,
                    direction: TransferDirection::Upload,
                });
            }
        }
        for action in &buckets.downloads {
            if let SyncAction::Download { rel_path, .. } = action {
                seeded.push(QueuedTransferItem {
                    rel_path: rel_path.clone(),
                    total: remote_by_path.get(rel_path).map_or(0, |e| e.size),
                    direction: TransferDirection::Download,
                });
            }
        }
        if !seeded.is_empty() {
            // Clear any finished Hashing phase on all planned uploads immediately (even beyond join_set cap).
            let queued_resets: Vec<(RelPath, u64, TransferDirection)> = seeded
                .iter()
                .filter(|it| it.direction == TransferDirection::Upload)
                .map(|it| (it.rel_path.clone(), it.total, it.direction))
                .collect();
            self.emit(SyncEvent::QueueSeeded { items: seeded });
            for (rel_path, total, direction) in queued_resets {
                self.emit(SyncEvent::WaitingForSlot {
                    rel_path,
                    total,
                    direction,
                });
            }
        }

        let skipped_dir_prefixes = {
            let _channel_guard = self.channel_runtime.replay_lock.lock().await;
            let skipped =
                self.execute_dir_and_skip_actions(&buckets, &remote_dirs_by_path, &mut summary)?;
            self.execute_zero_byte_actions(
                &buckets,
                active.state.device_id,
                &remote_by_path,
                &skipped,
                &mut commits,
                &mut summary,
            )?;
            skipped
        };
        let pending_by_path = match preloaded_pending {
            Some(map) => map,
            None => pending_bytes_by_path(
                self.transport
                    .list_pending_uploads(active.channel_id)
                    .await
                    .unwrap_or_default(),
            ),
        };
        self.execute_concurrent_uploads(
            active.channel_id,
            active.state.device_id,
            buckets.uploads,
            &pending_by_path,
            &mut resume_guards,
            &mut commits,
            &mut summary,
        )
        .await?;
        // Release any leftover reservations before downloads/conflicts wait on shared slots.
        resume_guards.clear();
        self.execute_concurrent_downloads(
            buckets.downloads,
            &remote_by_path,
            &skipped_dir_prefixes,
            &mut commits.pending_jobs,
            &mut summary,
        )
        .await?;
        let _channel_guard = self.channel_runtime.replay_lock.lock().await;
        self.execute_conflicts(
            active.channel_id,
            active.state.device_id,
            buckets.conflicts,
            &remote_by_path,
            &mut commits,
            &mut summary,
        )
        .await?;
        self.execute_deletes(buckets.deletes, &mut commits, &mut summary)?;

        self.record_blocked_deletes(plan.blocked_deletes, synced.len(), &mut summary)?;
        // Refresh shared snapshot hint in one lock acquisition so sibling flushes never go stale.
        {
            let rt = self.channel_runtime.lock_state()?;
            if let Some(cached) = rt.cached_snapshot.as_ref() {
                prepared.pinned_msg_id = Some(cached.msg_id);
                prepared.last_snapshot_edit_date = cached.edit_date;
                prepared.replayed_high_water = rt.replayed_high_water;
            }
        }
        self.flush_if_needed(&mut active, &mut prepared, &commits, &mut summary)
            .await?;
        Ok(summary)
    }

    /// Re-replays and re-plans before executing only still-matching guard-blocked deletes.
    pub async fn confirm_blocked_deletes(&self) -> Result<SyncSummary, TgTrunkError> {
        let _guard = self.sync_lock.lock().await;
        let _channel_guard = self.channel_runtime.replay_lock.lock().await;
        let Some(mut active) = self.load_active_context()? else {
            return Ok(SyncSummary::default());
        };
        if self.channel_runtime.lock_state()?.index_unavailable {
            return Err(TgTrunkError::IndexUnavailable(
                "cannot confirm deletes while remote index is unavailable".to_owned(),
            ));
        }
        let blocked = {
            let mut binding_state = self.lock_binding_state()?;
            std::mem::take(&mut binding_state.blocked_deletes)
        };
        if blocked.is_empty() {
            return Ok(SyncSummary::default());
        }
        let confirmed: Vec<ConfirmedDelete> = blocked
            .iter()
            .filter_map(ConfirmedDelete::from_action)
            .collect();
        let mut restore_guard = RestoreBlockedOnDrop {
            binding_state: &self.binding_state,
            blocked: Some(blocked),
        };

        let mut summary = SyncSummary::default();
        let Some(mut prepared) = self.prepare_remote_state(&mut active, &mut summary).await? else {
            return Ok(summary);
        };
        let remote = self.meta.to_tree_snapshot()?;
        self.revalidate_os_skipped(&remote)?;

        let is_premium = self.transport.is_premium().await?;
        let size_limit = if is_premium {
            MAX_FILE_BYTES_PREMIUM
        } else {
            MAX_FILE_BYTES_FREE
        };
        let synced = self.local_store.list_synced_files()?;
        let local = self
            .build_local_state(&synced, size_limit, &mut summary)
            .await?;
        let (sync_mode, delete_policy) = self.current_policy()?;
        let plan_opts = PlanOptions {
            mode: sync_mode,
            delete_policy,
            device_id: active.state.device_id,
            is_premium,
            now_unix: self.clock.now_unix(),
        };
        let plan = plan_sync(&local, &remote, &synced, &plan_opts);

        let matched_deletes: Vec<SyncAction> = plan
            .actions
            .into_iter()
            .chain(plan.blocked_deletes)
            .filter(|action| confirmed.iter().any(|target| target.matches(action)))
            .collect();

        let mut commits = CommitState::load(self.local_store.as_ref())?;
        // Disarm only once deletes begin so earlier failures never silently lose confirmations.
        restore_guard.blocked = None;
        self.execute_deletes(matched_deletes, &mut commits, &mut summary)?;
        self.flush_if_needed(&mut active, &mut prepared, &commits, &mut summary)
            .await?;
        Ok(summary)
    }

    /// Downloads one remote file by `NodeId` (used for `SyncMode::OnDemand` cloud-only rows).
    pub async fn fetch_node(&self, node_id: NodeId) -> Result<RelPath, TgTrunkError> {
        let _guard = self.sync_lock.lock().await;
        let _channel_guard = self.channel_runtime.replay_lock.lock().await;
        let Some(mut active) = self.load_active_context()? else {
            return Err(TgTrunkError::InvalidState("binding is paused".to_owned()));
        };
        let mut summary = SyncSummary::default();
        if self
            .prepare_remote_state(&mut active, &mut summary)
            .await?
            .is_none()
        {
            let reason = summary
                .warnings
                .pop()
                .unwrap_or_else(|| "remote index unavailable".to_owned());
            return Err(TgTrunkError::IndexUnavailable(reason));
        }

        let mut entry = self
            .meta
            .to_tree_snapshot()?
            .files
            .into_iter()
            .find(|file| file.node_id == node_id)
            .ok_or_else(|| TgTrunkError::NotFound(format!("remote node {node_id} not found")))?;

        if let Err(err) = self.fs.validate_rel_path(&entry.rel_path) {
            self.record_os_skip(entry.node_id, &entry.rel_path, &err.to_string())?;
            return Err(err);
        }

        let abs_path = self.fs.absolute_path(&entry.rel_path);
        let existing_meta = match fs::symlink_metadata(&abs_path) {
            Ok(meta) => Some(meta),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(TgTrunkError::Filesystem(format!(
                    "failed to read metadata for '{}': {err}",
                    abs_path.display()
                )));
            }
        };

        let mut downloaded = false;
        let (size, mtime) = if let Some(meta) = existing_meta {
            let target_sha = if entry.size == 0 {
                empty_sha256()?
            } else {
                entry.sha256.clone()
            };
            let local_sha = if meta.is_file() {
                let fs_adapter = Arc::clone(&self.fs);
                let rel_for_hash = entry.rel_path.clone();
                tokio::task::spawn_blocking(move || fs_adapter.sha256_file(&rel_for_hash))
                    .await
                    .map_err(|err| TgTrunkError::Filesystem(format!("fetch hash panicked: {err}")))?
                    .ok()
            } else {
                None
            };
            if local_sha.as_ref() != Some(&target_sha) {
                return Err(TgTrunkError::InvalidState(format!(
                    "local file already exists at '{}'; refusing to overwrite unsynced changes",
                    entry.rel_path
                )));
            }
            entry.sha256 = target_sha;
            file_size_and_mtime(&abs_path)?
        } else if entry.size == 0 {
            self.fs.write_empty_file(&entry.rel_path)?;
            entry.sha256 = empty_sha256()?;
            downloaded = true;
            file_size_and_mtime(&abs_path)?
        } else {
            if entry.msg_id.is_none() {
                return Err(TgTrunkError::Transport(format!(
                    "missing msg_id for remote file '{}'",
                    entry.rel_path
                )));
            }
            let _transfer_guard = ActiveTransferGuard::enter(&self.active_transfers);
            downloaded = true;
            download_commit_and_cleanup(
                Arc::clone(&self.transport),
                Arc::clone(&self.fs),
                self.events.clone(),
                self.event_sink.clone(),
                entry.rel_path.clone(),
                entry.remote_file_id.clone(),
                entry.sha256.clone(),
            )
            .await?
        };

        entry.size = size;
        entry.mtime = mtime;
        self.upsert_synced_file_replacing_path(&entry)?;
        self.local_store.clear_local_dismissed(&entry.node_id)?;
        self.local_store.clear_os_skipped(&entry.node_id)?;
        if downloaded && let Some(msg_id) = entry.msg_id {
            self.emit(SyncEvent::Downloaded {
                rel_path: entry.rel_path.clone(),
                msg_id,
            });
        }
        Ok(entry.rel_path)
    }

    /// Watches local filesystem, matching-channel updates, and compaction timers until cancelled.
    pub async fn watch(&self, cancel: CancellationToken) -> Result<(), TgTrunkError> {
        let state = self.load_initialized_state()?;
        let channel_id = state.channel_id.ok_or_else(|| {
            TgTrunkError::InvalidState("no channel configured; run channel/init first".to_owned())
        })?;

        let mut fs_rx = Some(self.fs.watch(self.config.upload_debounce)?);
        let mut remote_rx = self.transport.subscribe_updates();
        let mut remote_open = true;

        let mut poll_timer = time::interval(self.config.remote_poll_interval);
        poll_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        poll_timer.tick().await;

        let mut bulk_timer = time::interval(self.config.bulk_flush_interval);
        bulk_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        bulk_timer.tick().await;

        let mut pending_fs_deadline: Option<Instant> = None;
        let mut pending_remote_deadline: Option<Instant> = None;

        loop {
            let checkpoint_deadline = self.next_checkpoint_deadline()?;

            tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                maybe_paths = recv_fs_event(&mut fs_rx), if fs_rx.is_some() => {
                    if maybe_paths.is_some() {
                        pending_fs_deadline = Some(Instant::now() + self.config.upload_debounce);
                    } else {
                        fs_rx = None;
                        let message = "filesystem watcher closed; falling back to periodic polling".to_owned();
                        tracing::warn!("{message}");
                        self.emit(SyncEvent::Error { message });
                    }
                }
                update_res = remote_rx.recv(), if remote_open => {
                    match update_res {
                        Ok(update) => {
                            // Ignore unrelated chats and our own echoed writes; coalesce peer bursts.
                            if update.channel_id() == channel_id && !self.is_self_update(&update) {
                                pending_remote_deadline = Some(Instant::now() + REMOTE_UPDATE_COALESCE);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            pending_remote_deadline = Some(Instant::now() + REMOTE_UPDATE_COALESCE);
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            remote_open = false;
                        }
                    }
                }
                () = sleep_until_opt(pending_fs_deadline), if pending_fs_deadline.is_some() => {
                    pending_fs_deadline = None;
                    self.run_watch_sync().await;
                }
                () = sleep_until_opt(pending_remote_deadline), if pending_remote_deadline.is_some() => {
                    pending_remote_deadline = None;
                    self.run_watch_sync().await;
                }
                () = sleep_until_opt(checkpoint_deadline), if checkpoint_deadline.is_some() => {
                    self.run_watch_checkpoint_flush().await;
                }
                _ = poll_timer.tick() => {
                    self.run_watch_sync().await;
                }
                _ = bulk_timer.tick() => {
                    self.run_watch_checkpoint_flush().await;
                }
            }
        }
    }

    async fn prepare_remote_state(
        &self,
        active: &mut ActiveContext,
        summary: &mut SyncSummary,
    ) -> Result<Option<PreparedRemote>, TgTrunkError> {
        let (pinned_msg_id, last_snapshot_edit_date, replayed_high_water) = match self
            .replay_remote_state(active.channel_id, &active.state)
            .await?
        {
            ReplayOutcome::Ready {
                pinned_msg_id,
                last_snapshot_edit_date,
                replayed_high_water,
            } => {
                self.set_index_unavailable(false)?;
                (pinned_msg_id, last_snapshot_edit_date, replayed_high_water)
            }
            ReplayOutcome::IndexUnavailable { reason } => {
                {
                    let mut channel = self.channel_runtime.lock_state()?;
                    channel.index_unavailable = true;
                    channel.cached_snapshot = None;
                }
                summary.warnings.push(reason.clone());
                self.emit(SyncEvent::IndexUnavailable { reason });
                return Ok(None);
            }
        };

        // Merge any crash-persisted local metadata before planning or draining superseded deletes.
        if let Some(pending_bytes) = self.local_store.load_pending_meta()? {
            self.meta.import_bytes(&pending_bytes)?;
            self.set_meta_unsent(true)?;
        }

        let meta_unsent = {
            let mut channel = self.channel_runtime.lock_state()?;
            channel.replayed_high_water = replayed_high_water;
            channel.meta_unsent
        };
        let pre_mutation_vv = self.meta.version_vector();

        // Advance baseline VV after clean remote replays without masking unsent local ops.
        let snapshot_changed = pinned_msg_id.is_some()
            && (active.state.checkpoint_msg_id != pinned_msg_id
                || active.state.last_snapshot_edit_date != last_snapshot_edit_date);
        let baseline_missing =
            pinned_msg_id.is_some() && !meta_unsent && active.state.last_loro_vv.is_none();
        let replayed_remote_only = pinned_msg_id.is_some()
            && !meta_unsent
            && active.state.last_loro_vv.as_deref() != Some(pre_mutation_vv.as_slice());
        if snapshot_changed || baseline_missing || replayed_remote_only {
            active.state.checkpoint_msg_id = pinned_msg_id;
            active.state.last_snapshot_edit_date = last_snapshot_edit_date;
            if baseline_missing || replayed_remote_only {
                active.state.last_loro_vv = Some(pre_mutation_vv.clone());
            }
            self.local_store.save_app_state(&active.state)?;
        }

        Ok(Some(PreparedRemote {
            pinned_msg_id,
            last_snapshot_edit_date,
            replayed_high_water,
            pre_mutation_vv,
        }))
    }

    async fn flush_if_needed(
        &self,
        active: &mut ActiveContext,
        prepared: &mut PreparedRemote,
        commits: &CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        let has_unsent_metadata = self.channel_runtime.lock_state()?.meta_unsent;
        if has_unsent_metadata
            || commits
                .pending_jobs
                .has_kind(QueueJobKind::DeleteSupersededMsg)
        {
            self.flush_metadata_and_superseded(
                &mut active.state,
                active.channel_id,
                &prepared.pre_mutation_vv,
                &mut prepared.pinned_msg_id,
                &mut prepared.last_snapshot_edit_date,
                prepared.replayed_high_water,
                has_unsent_metadata,
                commits,
                summary,
            )
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn run_watch_sync(&self) {
        if let Err(err) = self.sync_once().await {
            tracing::warn!(error = %err, "watch sync pass failed");
            self.emit(SyncEvent::Error {
                message: err.to_string(),
            });
        }
    }

    pub(crate) async fn run_watch_checkpoint_flush(&self) {
        if let Err(err) = self.flush_checkpoint_if_dirty().await {
            tracing::warn!(error = %err, "watch checkpoint flush failed");
            self.emit(SyncEvent::Error {
                message: err.to_string(),
            });
        }
    }

    async fn flush_checkpoint_if_dirty(&self) -> Result<(), TgTrunkError> {
        let _guard = self.sync_lock.lock().await;
        let _channel_guard = self.channel_runtime.replay_lock.lock().await;
        let should_flush = {
            let channel = self.channel_runtime.lock_state()?;
            channel.checkpoint_dirty && !channel.index_unavailable
        };
        if !should_flush {
            return Ok(());
        }
        let Some(mut active) = self.load_active_context()? else {
            return Ok(());
        };
        let (mut pinned_msg_id, mut last_snapshot_edit_date, replayed_high_water) = {
            let channel = self.channel_runtime.lock_state()?;
            (
                active.state.checkpoint_msg_id,
                active.state.last_snapshot_edit_date,
                channel.replayed_high_water,
            )
        };
        if let Err(err) = self
            .write_snapshot_checkpoint(
                active.channel_id,
                &mut active.state,
                &mut pinned_msg_id,
                &mut last_snapshot_edit_date,
                replayed_high_water,
            )
            .await
        {
            // Push retry deadline forward so watch() backs off instead of spinning on editMessageMedia.
            let mut channel = self.channel_runtime.lock_state()?;
            channel.checkpoint_dirty = true;
            channel.last_checkpoint_flush_request = Some(Instant::now());
            return Err(err);
        }
        self.local_store.save_app_state(&active.state)
    }

    async fn replay_remote_state(
        &self,
        channel_id: ChannelId,
        state: &AppState,
    ) -> Result<ReplayOutcome, TgTrunkError> {
        let pinned = self.transport.get_pinned_message(channel_id).await?;
        let (cache_hit, cached_high_water) = match pinned.as_ref() {
            Some(msg) => match msg.remote_file_id.as_deref() {
                Some(remote_file_id) => {
                    let rt = self.channel_runtime.lock_state()?;
                    (
                        rt.cached_snapshot
                            .as_ref()
                            .is_some_and(|cached| cached.matches(msg, remote_file_id)),
                        rt.replayed_high_water,
                    )
                }
                None => {
                    if classify_snapshot_message(msg).is_some() || state.checkpoint_msg_id.is_some()
                    {
                        return Ok(ReplayOutcome::IndexUnavailable {
                            reason: "pinned snapshot has no downloadable file_id; deletes paused"
                                .to_owned(),
                        });
                    }
                    (false, MessageId::new(0))
                }
            },
            None => (false, MessageId::new(0)),
        };

        if cache_hit {
            let newer = self
                .transport
                .list_messages_after(channel_id, cached_high_water)
                .await?;
            let has_new_meta = newer
                .iter()
                .any(|m| is_delta_message(m) || classify_snapshot_message(m).is_some());
            if !has_new_meta {
                return Ok(ReplayOutcome::Ready {
                    pinned_msg_id: pinned.as_ref().map(|m| m.msg_id),
                    last_snapshot_edit_date: pinned.as_ref().map_or(0, |m| m.edit_date),
                    replayed_high_water: cached_high_water,
                });
            }
        }

        if pinned.is_none() && state.checkpoint_msg_id.is_some() {
            self.channel_runtime.lock_state()?.cached_snapshot = None;
            return Ok(ReplayOutcome::IndexUnavailable {
                reason: "pinned snapshot.loro is missing from channel; deletes paused".to_owned(),
            });
        }
        if let Some(msg) = pinned.as_ref() {
            let raw_caption = msg.caption.as_deref().unwrap_or("");
            let looks_like_snapshot = raw_caption.starts_with(SNAPSHOT_HEADER)
                || raw_caption.trim_start().starts_with('{');
            if classify_snapshot_message(msg).is_none()
                && (state.checkpoint_msg_id.is_some() || looks_like_snapshot)
            {
                return Ok(ReplayOutcome::IndexUnavailable {
                    reason: "pinned snapshot.loro caption is invalid; deletes paused".to_owned(),
                });
            }
        }

        let history = self
            .transport
            .list_messages_after(channel_id, MessageId::new(0))
            .await?;
        let (selected_snaps, replay_after) = plan_recovery_messages(pinned.as_ref(), &history);

        let mut high_water = replay_after;
        for (msg, desc) in &selected_snaps {
            if msg.msg_id > high_water {
                high_water = msg.msg_id;
            }
            let already_imported = desc.is_immutable
                && self
                    .channel_runtime
                    .lock_state()?
                    .imported_snapshot_ids
                    .contains(&msg.msg_id);
            if already_imported {
                continue;
            }
            let Some(remote_file_id) = msg.remote_file_id.as_deref() else {
                return Ok(ReplayOutcome::IndexUnavailable {
                    reason: "snapshot message has no downloadable file_id; deletes paused"
                        .to_owned(),
                });
            };
            let bytes = match read_and_remove_staged(self.transport.as_ref(), remote_file_id).await
            {
                Ok(bytes) => bytes,
                Err(err) => {
                    return Ok(ReplayOutcome::IndexUnavailable {
                        reason: format!("failed to download snapshot ({err}); deletes paused"),
                    });
                }
            };
            if let Err(err) = self.meta.import_bytes(&bytes) {
                return Ok(ReplayOutcome::IndexUnavailable {
                    reason: format!("failed to decode snapshot ({err}); deletes paused"),
                });
            }
            if desc.is_immutable {
                self.channel_runtime
                    .lock_state()?
                    .imported_snapshot_ids
                    .insert(msg.msg_id);
            }
        }

        for msg in &history {
            if msg.msg_id <= replay_after || !is_delta_message(msg) {
                continue;
            }
            let Some(remote_file_id) = msg.remote_file_id.as_deref() else {
                return Err(TgTrunkError::Transport(format!(
                    "delta message {} has no downloadable file_id",
                    msg.msg_id
                )));
            };
            let bytes = read_and_remove_staged(self.transport.as_ref(), remote_file_id).await?;
            self.meta.import_bytes(&bytes)?;
            if msg.msg_id > high_water {
                high_water = msg.msg_id;
            }
        }

        let cache_msg = pinned
            .as_ref()
            .filter(|m| classify_snapshot_message(m).is_some())
            .or_else(|| selected_snaps.first().map(|(m, _)| *m));
        if let Some(msg) = cache_msg
            && let Some(remote_file_id) = msg.remote_file_id.as_deref()
        {
            self.channel_runtime.lock_state()?.cached_snapshot = Some(CachedSnapshot {
                msg_id: msg.msg_id,
                remote_file_id: remote_file_id.to_owned(),
                edit_date: msg.edit_date,
            });
        }
        Ok(ReplayOutcome::Ready {
            pinned_msg_id: cache_msg.map(|m| m.msg_id),
            last_snapshot_edit_date: cache_msg.map_or(0, |m| m.edit_date),
            replayed_high_water: high_water,
        })
    }

    async fn build_local_state(
        &self,
        synced: &[FileEntry],
        size_limit: u64,
        summary: &mut SyncSummary,
    ) -> Result<LocalState, TgTrunkError> {
        let scan = self.fs.scan()?;
        for symlink in scan.skipped_symlinks {
            let reason = format!("skipped symlink '{}'", symlink.display());
            summary.warnings.push(reason.clone());
            if let Some(raw) = symlink.to_str()
                && let Ok(rel_path) = RelPath::parse(raw)
            {
                self.emit(SyncEvent::Skipped { rel_path, reason });
            }
        }

        let full_hash_audit_due = {
            let binding_state = self.lock_binding_state()?;
            binding_state.last_full_hash_audit.elapsed() >= self.config.full_hash_audit_interval
        };
        let synced_by_path: HashMap<&RelPath, &FileEntry> = synced
            .iter()
            .map(|entry| (&entry.rel_path, entry))
            .collect();

        let mut dirs = Vec::new();
        let mut files = Vec::new();
        let mut to_hash = Vec::new();
        let zero_hash = empty_sha256()?;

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
                // Skip hashing oversized files; planner emits SkipTooLarge directly from size.
                files.push(LocalFileInput {
                    rel_path: entry.rel_path,
                    size: entry.size,
                    mtime: entry.mtime,
                    sha256: None,
                });
                continue;
            }
            if !full_hash_audit_due
                && let Some(prev) = synced_by_path.get(&entry.rel_path)
                && prev.size == entry.size
                && prev.mtime == entry.mtime
            {
                files.push(LocalFileInput {
                    rel_path: entry.rel_path,
                    size: entry.size,
                    mtime: entry.mtime,
                    sha256: Some(prev.sha256.clone()),
                });
                continue;
            }
            to_hash.push((entry.rel_path, entry.size, entry.mtime));
        }

        self.hash_local_files(to_hash, &mut files).await?;
        if full_hash_audit_due {
            self.lock_binding_state()?.last_full_hash_audit = Instant::now();
        }

        Ok(LocalState {
            dirs,
            files,
            os_skipped_nodes: self.local_store.list_os_skipped()?,
            local_dismissed_nodes: self.local_store.list_local_dismissed()?,
        })
    }

    async fn hash_local_files(
        &self,
        to_hash: Vec<(RelPath, u64, i64)>,
        files: &mut Vec<LocalFileInput>,
    ) -> Result<(), TgTrunkError> {
        if !to_hash.is_empty() {
            let queued = to_hash
                .iter()
                .map(|(rel_path, size, _)| QueuedTransferItem {
                    rel_path: rel_path.clone(),
                    total: *size,
                    direction: TransferDirection::Upload,
                })
                .collect();
            self.emit(SyncEvent::QueueSeeded { items: queued });
        }
        let limit = self.config.max_concurrent_hashes.max(1);
        let mut hash_tasks = JoinSet::new();
        for (rel_path, size, mtime) in to_hash {
            while hash_tasks.len() >= limit {
                if let Some(joined) = hash_tasks.join_next().await {
                    let hashed = joined.map_err(|err| {
                        TgTrunkError::Filesystem(format!("hash task join failed: {err}"))
                    })??;
                    files.push(hashed);
                }
            }
            let fs_adapter = Arc::clone(&self.fs);
            let events = self.events.clone();
            let event_sink = self.event_sink.clone();
            hash_tasks.spawn(async move {
                let rel_for_task = rel_path.clone();
                let rel_for_ev = rel_path.clone();
                let digest = tokio::task::spawn_blocking(move || {
                    let mut on_progress = |done: u64, total: u64| {
                        emit_to(
                            &events,
                            event_sink.as_deref(),
                            SyncEvent::Preparing {
                                rel_path: rel_for_ev.clone(),
                                done,
                                total,
                            },
                        );
                    };
                    fs_adapter.sha256_file_with_progress(&rel_for_task, &mut on_progress)
                })
                .await
                .map_err(|err| TgTrunkError::Filesystem(format!("hash task panicked: {err}")))??;
                Ok::<LocalFileInput, TgTrunkError>(LocalFileInput {
                    rel_path,
                    size,
                    mtime,
                    sha256: Some(digest),
                })
            });
        }
        while let Some(joined) = hash_tasks.join_next().await {
            let hashed = joined.map_err(|err| {
                TgTrunkError::Filesystem(format!("hash task join failed: {err}"))
            })??;
            files.push(hashed);
        }
        Ok(())
    }

    fn mark_keep_remote_dismissed(
        &self,
        local: &mut LocalState,
        remote: &TreeSnapshot,
        synced: &[FileEntry],
    ) -> Result<(), TgTrunkError> {
        let local_paths: HashSet<&RelPath> =
            local.files.iter().map(|entry| &entry.rel_path).collect();
        let remote_by_path: HashMap<&RelPath, &FileEntry> = remote
            .files
            .iter()
            .map(|entry| (&entry.rel_path, entry))
            .collect();

        for syn in synced {
            if local_paths.contains(&syn.rel_path) {
                continue;
            }
            let Some(rem) = remote_by_path.get(&syn.rel_path) else {
                continue;
            };
            if local.os_skipped_nodes.contains(&rem.node_id)
                || local.local_dismissed_nodes.contains(&rem.node_id)
            {
                continue;
            }
            // Only dismiss unchanged remote files; remote edits still win over local deletes.
            if rem.sha256 == syn.sha256 && rem.size == syn.size {
                self.local_store
                    .mark_local_dismissed(&rem.node_id, &rem.rel_path)?;
                local.local_dismissed_nodes.insert(rem.node_id);
            }
        }
        Ok(())
    }

    fn execute_dir_and_skip_actions(
        &self,
        buckets: &ExecutionBuckets,
        remote_dirs_by_path: &HashMap<RelPath, NodeId>,
        summary: &mut SyncSummary,
    ) -> Result<Vec<RelPath>, TgTrunkError> {
        let mut skipped_dir_prefixes = Vec::new();
        for rel_path in &buckets.create_local_dirs {
            if is_under_dir_prefix(rel_path, &skipped_dir_prefixes) {
                continue;
            }
            if let Some(&dir_node_id) = remote_dirs_by_path.get(rel_path) {
                if !self.ensure_valid_remote_path(dir_node_id, rel_path, summary)? {
                    skipped_dir_prefixes.push(rel_path.clone());
                    continue;
                }
            } else if let Err(err) = self.fs.validate_rel_path(rel_path) {
                let reason = err.to_string();
                summary.skipped += 1;
                summary
                    .warnings
                    .push(format!("skipped '{rel_path}': {reason}"));
                self.emit(SyncEvent::Skipped {
                    rel_path: rel_path.clone(),
                    reason,
                });
                skipped_dir_prefixes.push(rel_path.clone());
                continue;
            }
            self.fs.create_dir_all(rel_path)?;
        }
        for rel_path in &buckets.create_remote_dirs {
            self.meta.upsert_dir(rel_path)?;
            self.persist_meta_unsent()?;
        }
        for (rel_path, size, limit) in &buckets.skip_too_large {
            summary.skipped += 1;
            self.emit(SyncEvent::Skipped {
                rel_path: rel_path.clone(),
                reason: format!("file size {size} bytes exceeds {limit}-byte Telegram limit"),
            });
        }
        Ok(skipped_dir_prefixes)
    }

    fn execute_zero_byte_actions(
        &self,
        buckets: &ExecutionBuckets,
        device_id: DeviceId,
        remote_by_path: &HashMap<RelPath, FileEntry>,
        skipped_dir_prefixes: &[RelPath],
        commits: &mut CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        let zero_hash = empty_sha256()?;
        for (opt_node_id, rel_path, old_msg_id, mtime) in &buckets.upload_zero_byte {
            let node_id = opt_node_id.unwrap_or_else(NodeId::new);
            let name = file_name_of(rel_path);
            let entry = FileEntry {
                node_id,
                rel_path: rel_path.clone(),
                name,
                size: 0,
                mtime: *mtime,
                sha256: zero_hash.clone(),
                msg_id: None,
                remote_file_id: None,
                device_id,
            };
            self.meta.upsert_file(&entry)?;
            self.persist_meta_unsent()?;
            self.upsert_synced_file_replacing_path(&entry)?;
            if opt_node_id.is_some() {
                self.local_store.clear_local_dismissed(&node_id)?;
            }
            summary.uploaded += 1;
            if let Some(old_id) = *old_msg_id {
                commits.pending_jobs.enqueue_if_absent(
                    self.local_store.as_ref(),
                    QueueJobKind::DeleteSupersededMsg,
                    Some(node_id),
                    rel_path,
                    Some(old_id),
                )?;
            }
        }

        for (node_id, rel_path) in &buckets.write_zero_byte {
            if is_under_dir_prefix(rel_path, skipped_dir_prefixes)
                || !self.ensure_valid_remote_path(*node_id, rel_path, summary)?
            {
                continue;
            }
            self.fs.write_empty_file(rel_path)?;
            let mtime = file_size_and_mtime(&self.fs.absolute_path(rel_path))?.1;
            let device = remote_by_path
                .get(rel_path)
                .map_or(device_id, |entry| entry.device_id);
            let entry = FileEntry {
                node_id: *node_id,
                rel_path: rel_path.clone(),
                name: file_name_of(rel_path),
                size: 0,
                mtime,
                sha256: zero_hash.clone(),
                msg_id: None,
                remote_file_id: None,
                device_id: device,
            };
            self.upsert_synced_file_replacing_path(&entry)?;
            self.local_store.clear_os_skipped(node_id)?;
            summary.downloaded += 1;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_concurrent_uploads(
        &self,
        channel_id: ChannelId,
        device_id: DeviceId,
        actions: Vec<SyncAction>,
        pending_by_path: &HashMap<String, u64>,
        resume_guards: &mut HashMap<String, ResumeReservationGuard>,
        commits: &mut CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        let mut pending = Vec::with_capacity(actions.len());
        for action in actions {
            let (node_id, rel_path, old_msg_id, size, mtime, sha256) = match action {
                SyncAction::UploadNew {
                    rel_path,
                    size,
                    mtime,
                    sha256,
                } => (NodeId::new(), rel_path, None, size, mtime, sha256),
                SyncAction::UploadEdit {
                    node_id,
                    rel_path,
                    old_msg_id,
                    size,
                    mtime,
                    sha256,
                } => (node_id, rel_path, old_msg_id, size, mtime, sha256),
                _ => continue,
            };
            let job_id = commits.pending_jobs.enqueue_if_absent(
                self.local_store.as_ref(),
                QueueJobKind::Upload,
                Some(node_id),
                &rel_path,
                old_msg_id,
            )?;
            pending.push(PendingUpload {
                job_id,
                node_id,
                rel_path,
                old_msg_id,
                size,
                mtime,
                sha256,
            });
        }
        // Prioritize already-resuming TDLib uploads (highest uploaded bytes first) over fresh files.
        let planned_keys: HashSet<String> = pending
            .iter()
            .map(|p| normalized_local_path_key(&self.fs.absolute_path(&p.rel_path)))
            .collect();
        resume_guards.retain(|key, _| planned_keys.contains(key));
        pending.sort_by_key(|item| {
            let key = normalized_local_path_key(&self.fs.absolute_path(&item.rel_path));
            let resumed = pending_by_path.get(&key).copied();
            (resumed.is_none(), std::cmp::Reverse(resumed.unwrap_or(0)))
        });

        let mut join_set = JoinSet::new();
        for item in pending {
            // Bound spawned tasks to the hard Telegram-safe ceiling; `transfer_limiter` enforces the live 1..=4 cap.
            while join_set.len() >= MAX_PARALLEL_TRANSFERS {
                if let Some(joined) = join_set.join_next().await {
                    let (done, file_name, result) = joined.map_err(|err| {
                        TgTrunkError::Transport(format!("upload task panicked: {err}"))
                    })?;
                    self.commit_upload_result(done, file_name, result, device_id, commits, summary)
                        .await?;
                }
            }
            let transport = Arc::clone(&self.transport);
            let fs_adapter = Arc::clone(&self.fs);
            let events = self.events.clone();
            let event_sink = self.event_sink.clone();
            let remote_prefix = self.remote_prefix.clone();
            let active_transfers = Arc::clone(&self.active_transfers);
            let transfer_limiter = Arc::clone(&self.transfer_limiter);
            let path_key = normalized_local_path_key(&self.fs.absolute_path(&item.rel_path));
            let resume_guard = resume_guards.remove(&path_key);
            join_set.spawn(async move {
                emit_to(
                    &events,
                    event_sink.as_deref(),
                    SyncEvent::WaitingForSlot {
                        rel_path: item.rel_path.clone(),
                        total: item.size,
                        direction: TransferDirection::Upload,
                    },
                );
                let _permit = transfer_limiter
                    .acquire_for_key(resume_guard.as_ref().map(|_| path_key.as_str()))
                    .await;
                drop(resume_guard);
                let _transfer_guard = ActiveTransferGuard::enter(&active_transfers);
                let file_name = file_name_of(&item.rel_path);
                let caption_path = match remote_prefix.apply(&item.rel_path) {
                    Ok(path) => path,
                    Err(err) => return (item, file_name, Err(err)),
                };
                let caption = CaptionV1 {
                    node_id: item.node_id,
                    name: file_name.clone(),
                    size: item.size,
                    sha256: item.sha256.clone(),
                    mtime: item.mtime,
                    device_id,
                    path: Some(caption_path),
                }
                .encode();
                let abs_path = fs_adapter.absolute_path(&item.rel_path);
                // Emit 0-byte upload start so UI leaves "Preparing (hashing)... 100%" immediately.
                emit_to(
                    &events,
                    event_sink.as_deref(),
                    SyncEvent::Progress {
                        rel_path: item.rel_path.clone(),
                        done: 0,
                        total: item.size,
                    },
                );
                let (progress_tx, progress_handle) =
                    spawn_progress_forwarder(events, event_sink, item.rel_path.clone());
                let result = transport
                    .upload_document(
                        channel_id,
                        &abs_path,
                        &file_name,
                        &caption,
                        Some(progress_tx),
                    )
                    .await;
                let _ = progress_handle.await;
                (item, file_name, result)
            });
        }

        while let Some(joined) = join_set.join_next().await {
            let (done, file_name, result) = joined
                .map_err(|err| TgTrunkError::Transport(format!("upload task panicked: {err}")))?;
            self.commit_upload_result(done, file_name, result, device_id, commits, summary)
                .await?;
        }
        Ok(())
    }

    async fn commit_upload_result(
        &self,
        item: PendingUpload,
        file_name: String,
        result: Result<RemoteMessage, TgTrunkError>,
        device_id: DeviceId,
        commits: &mut CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        match result {
            Ok(remote_msg) => {
                self.record_self_msg_id(remote_msg.msg_id)?;
                let entry = FileEntry {
                    node_id: item.node_id,
                    rel_path: item.rel_path.clone(),
                    name: file_name,
                    size: item.size,
                    mtime: item.mtime,
                    sha256: item.sha256,
                    msg_id: Some(remote_msg.msg_id),
                    remote_file_id: remote_msg.remote_file_id,
                    device_id,
                };
                {
                    // Serialize channel CRDT mutation briefly without holding `replay_lock` across uploads.
                    let _channel_guard = self.channel_runtime.replay_lock.lock().await;
                    self.meta.upsert_file(&entry)?;
                    self.persist_meta_unsent()?;
                }
                self.upsert_synced_file_replacing_path(&entry)?;
                self.local_store.clear_local_dismissed(&item.node_id)?;
                self.local_store.complete_job(item.job_id)?;
                commits.dirty_uploads += 1;
                summary.uploaded += 1;
                self.emit(SyncEvent::Uploaded {
                    rel_path: item.rel_path.clone(),
                    msg_id: remote_msg.msg_id,
                });
                if let Some(old_id) = item.old_msg_id
                    && old_id != remote_msg.msg_id
                {
                    commits.pending_jobs.enqueue_if_absent(
                        self.local_store.as_ref(),
                        QueueJobKind::DeleteSupersededMsg,
                        Some(item.node_id),
                        &item.rel_path,
                        Some(old_id),
                    )?;
                }
            }
            Err(err) => {
                let message = format!("upload failed for '{}': {err}", item.rel_path);
                self.local_store.record_job_failure(item.job_id, &message)?;
                summary.warnings.push(message.clone());
                self.emit(SyncEvent::Error { message });
            }
        }
        Ok(())
    }

    async fn execute_concurrent_downloads(
        &self,
        actions: Vec<SyncAction>,
        remote_by_path: &HashMap<RelPath, FileEntry>,
        skipped_dir_prefixes: &[RelPath],
        pending_jobs: &mut PendingJobCache,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        let mut pending = Vec::with_capacity(actions.len());
        for action in actions {
            let SyncAction::Download {
                node_id,
                rel_path,
                msg_id,
                remote_file_id,
                sha256,
            } = action
            else {
                continue;
            };
            let Some(remote_entry) = remote_by_path.get(&rel_path).cloned() else {
                summary.warnings.push(format!(
                    "skipped download for '{rel_path}': missing remote metadata entry"
                ));
                continue;
            };
            if is_under_dir_prefix(&rel_path, skipped_dir_prefixes)
                || !self.ensure_valid_remote_path(node_id, &rel_path, summary)?
            {
                continue;
            }
            let job_id = pending_jobs.enqueue_if_absent(
                self.local_store.as_ref(),
                QueueJobKind::Download,
                Some(node_id),
                &rel_path,
                Some(msg_id),
            )?;
            pending.push(PendingDownload {
                job_id,
                remote_entry,
                msg_id,
                remote_file_id,
                sha256,
            });
        }

        let mut join_set = JoinSet::new();
        for item in pending {
            while join_set.len() >= MAX_PARALLEL_TRANSFERS {
                if let Some(joined) = join_set.join_next().await {
                    let (done, result) = joined.map_err(|err| {
                        TgTrunkError::Transport(format!("download task panicked: {err}"))
                    })?;
                    self.commit_download_result(done, result, summary)?;
                }
            }
            let transport = Arc::clone(&self.transport);
            let fs_adapter = Arc::clone(&self.fs);
            let events = self.events.clone();
            let event_sink = self.event_sink.clone();
            let active_transfers = Arc::clone(&self.active_transfers);
            let transfer_limiter = Arc::clone(&self.transfer_limiter);
            join_set.spawn(async move {
                emit_to(
                    &events,
                    event_sink.as_deref(),
                    SyncEvent::WaitingForSlot {
                        rel_path: item.remote_entry.rel_path.clone(),
                        total: item.remote_entry.size,
                        direction: TransferDirection::Download,
                    },
                );
                let _permit = transfer_limiter.acquire().await;
                let _transfer_guard = ActiveTransferGuard::enter(&active_transfers);
                let res = download_commit_and_cleanup(
                    transport,
                    fs_adapter,
                    events,
                    event_sink,
                    item.remote_entry.rel_path.clone(),
                    item.remote_file_id.clone(),
                    item.sha256.clone(),
                )
                .await;
                (item, res)
            });
        }

        while let Some(joined) = join_set.join_next().await {
            let (done, result) = joined
                .map_err(|err| TgTrunkError::Transport(format!("download task panicked: {err}")))?;
            self.commit_download_result(done, result, summary)?;
        }
        Ok(())
    }

    fn commit_download_result(
        &self,
        item: PendingDownload,
        result: Result<(u64, i64), TgTrunkError>,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        match result {
            Ok((size, mtime)) => {
                let mut synced_entry = item.remote_entry;
                synced_entry.size = size;
                synced_entry.mtime = mtime;
                let rel_path = synced_entry.rel_path.clone();
                self.upsert_synced_file_replacing_path(&synced_entry)?;
                self.local_store.clear_os_skipped(&synced_entry.node_id)?;
                self.local_store.complete_job(item.job_id)?;
                summary.downloaded += 1;
                self.emit(SyncEvent::Downloaded {
                    rel_path,
                    msg_id: item.msg_id,
                });
            }
            Err(err) => {
                let message = format!(
                    "download failed for '{}': {err}",
                    item.remote_entry.rel_path
                );
                self.local_store.record_job_failure(item.job_id, &message)?;
                summary.warnings.push(message.clone());
                self.emit(SyncEvent::Error { message });
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_conflicts(
        &self,
        channel_id: ChannelId,
        device_id: DeviceId,
        actions: Vec<SyncAction>,
        remote_by_path: &HashMap<RelPath, FileEntry>,
        commits: &mut CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        let zero_hash = empty_sha256()?;
        for action in actions {
            let SyncAction::ConflictKeepBoth {
                node_id,
                rel_path,
                conflict_path,
                remote_msg_id,
                remote_file_id,
                remote_sha256,
            } = action
            else {
                continue;
            };

            let conflict_path = self.unique_conflict_path(&conflict_path);
            self.fs.rename_file(&rel_path, &conflict_path)?;
            let remote_fetch = match remote_msg_id {
                Some(_) => {
                    let _transfer_guard = ActiveTransferGuard::enter(&self.active_transfers);
                    download_commit_and_cleanup(
                        Arc::clone(&self.transport),
                        Arc::clone(&self.fs),
                        self.events.clone(),
                        self.event_sink.clone(),
                        rel_path.clone(),
                        remote_file_id.clone(),
                        remote_sha256.clone(),
                    )
                    .await
                }
                None => self
                    .fs
                    .write_empty_file(&rel_path)
                    .and_then(|()| file_size_and_mtime(&self.fs.absolute_path(&rel_path))),
            };
            let (remote_size, remote_mtime) = match remote_fetch {
                Ok(meta) => {
                    if let Some(job_id) = commits.pending_jobs.ids.remove(&(
                        QueueJobKind::Download,
                        rel_path.clone(),
                        remote_msg_id,
                    )) {
                        self.local_store.complete_job(job_id)?;
                    }
                    meta
                }
                Err(err) => {
                    // Roll back rename so local bytes stay at the original path on fetch failure.
                    let _ = self.fs.rename_file(&conflict_path, &rel_path);
                    let job_id = commits.pending_jobs.enqueue_if_absent(
                        self.local_store.as_ref(),
                        QueueJobKind::Download,
                        Some(node_id),
                        &rel_path,
                        remote_msg_id,
                    )?;
                    let message = format!("conflict fetch failed for '{rel_path}': {err}");
                    self.local_store.record_job_failure(job_id, &message)?;
                    summary.warnings.push(message.clone());
                    self.emit(SyncEvent::Error { message });
                    continue;
                }
            };

            let remote_entry = FileEntry {
                node_id,
                rel_path: rel_path.clone(),
                name: file_name_of(&rel_path),
                size: remote_size,
                mtime: remote_mtime,
                sha256: remote_sha256,
                msg_id: remote_msg_id,
                remote_file_id,
                device_id: remote_by_path
                    .get(&rel_path)
                    .map_or(device_id, |entry| entry.device_id),
            };
            self.upsert_synced_file_replacing_path(&remote_entry)?;

            let conflict_abs = self.fs.absolute_path(&conflict_path);
            let (conflict_size, conflict_mtime) = file_size_and_mtime(&conflict_abs)?;
            let conflict_node_id = NodeId::new();
            let conflict_name = file_name_of(&conflict_path);

            let conflict_entry = if conflict_size == 0 {
                FileEntry {
                    node_id: conflict_node_id,
                    rel_path: conflict_path.clone(),
                    name: conflict_name,
                    size: 0,
                    mtime: conflict_mtime,
                    sha256: zero_hash.clone(),
                    msg_id: None,
                    remote_file_id: None,
                    device_id,
                }
            } else {
                let job_id = commits.pending_jobs.enqueue_if_absent(
                    self.local_store.as_ref(),
                    QueueJobKind::Upload,
                    Some(conflict_node_id),
                    &conflict_path,
                    None,
                )?;
                let fs_adapter = Arc::clone(&self.fs);
                let rel_for_hash = conflict_path.clone();
                let sha256 = match tokio::task::spawn_blocking(move || {
                    fs_adapter.sha256_file(&rel_for_hash)
                })
                .await
                .map_err(|err| TgTrunkError::Filesystem(format!("conflict hash panicked: {err}")))
                .and_then(|res| res)
                {
                    Ok(hash) => hash,
                    Err(err) => {
                        let message =
                            format!("conflict copy hash failed for '{conflict_path}': {err}");
                        self.local_store.record_job_failure(job_id, &message)?;
                        summary.warnings.push(message.clone());
                        self.emit(SyncEvent::Error { message });
                        continue;
                    }
                };
                let caption_path = self.remote_prefix.apply(&conflict_path)?;
                let caption = CaptionV1 {
                    node_id: conflict_node_id,
                    name: conflict_name.clone(),
                    size: conflict_size,
                    sha256: sha256.clone(),
                    mtime: conflict_mtime,
                    device_id,
                    path: Some(caption_path),
                }
                .encode();
                let (progress_tx, progress_handle) = spawn_progress_forwarder(
                    self.events.clone(),
                    self.event_sink.clone(),
                    conflict_path.clone(),
                );
                let upload_res = {
                    let _transfer_guard = ActiveTransferGuard::enter(&self.active_transfers);
                    self.transport
                        .upload_document(
                            channel_id,
                            &conflict_abs,
                            &conflict_name,
                            &caption,
                            Some(progress_tx),
                        )
                        .await
                };
                let _ = progress_handle.await;
                let uploaded = match upload_res {
                    Ok(msg) => msg,
                    Err(err) => {
                        let message =
                            format!("conflict copy upload failed for '{conflict_path}': {err}");
                        self.local_store.record_job_failure(job_id, &message)?;
                        summary.warnings.push(message.clone());
                        self.emit(SyncEvent::Error { message });
                        continue;
                    }
                };
                self.record_self_msg_id(uploaded.msg_id)?;
                self.local_store.complete_job(job_id)?;
                self.emit(SyncEvent::Uploaded {
                    rel_path: conflict_path.clone(),
                    msg_id: uploaded.msg_id,
                });
                commits.dirty_uploads += 1;
                FileEntry {
                    node_id: conflict_node_id,
                    rel_path: conflict_path.clone(),
                    name: conflict_name,
                    size: conflict_size,
                    mtime: conflict_mtime,
                    sha256,
                    msg_id: Some(uploaded.msg_id),
                    remote_file_id: uploaded.remote_file_id,
                    device_id,
                }
            };

            self.meta.upsert_file(&conflict_entry)?;
            self.persist_meta_unsent()?;
            self.upsert_synced_file_replacing_path(&conflict_entry)?;
            summary.conflicts += 1;
            self.emit(SyncEvent::Conflict {
                rel_path,
                conflict_path,
            });
        }
        Ok(())
    }

    fn unique_conflict_path(&self, candidate: &RelPath) -> RelPath {
        if !self.fs.absolute_path(candidate).exists() {
            return candidate.clone();
        }
        let file_name = file_name_of(candidate);
        let (stem, ext) = split_file_name(&file_name);
        let mut suffix = 2usize;
        loop {
            let next_name = match ext {
                Some(ext) => format!("{stem} ({suffix}).{ext}"),
                None => format!("{stem} ({suffix})"),
            };
            let next = match candidate.parent() {
                Some(parent) => parent.join_segment(&next_name),
                None => RelPath::parse(&next_name),
            };
            match next {
                Ok(path) if !self.fs.absolute_path(&path).exists() => return path,
                Ok(_) => suffix += 1,
                Err(_) => return candidate.clone(),
            }
        }
    }

    fn execute_deletes(
        &self,
        actions: Vec<SyncAction>,
        commits: &mut CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        for action in actions {
            match action {
                SyncAction::DeleteLocal { node_id, rel_path } => {
                    let job_id = commits.pending_jobs.enqueue_if_absent(
                        self.local_store.as_ref(),
                        QueueJobKind::DeleteLocal,
                        Some(node_id),
                        &rel_path,
                        None,
                    )?;
                    self.fs.remove_file(&rel_path)?;
                    self.local_store.delete_synced_file(&node_id)?;
                    self.local_store.complete_job(job_id)?;
                    summary.deleted_local += 1;
                    self.emit(SyncEvent::Deleted {
                        rel_path,
                        side: SyncSide::Local,
                    });
                }
                SyncAction::DeleteRemote {
                    node_id,
                    rel_path,
                    msg_id,
                } => {
                    let job_id = commits.pending_jobs.enqueue_if_absent(
                        self.local_store.as_ref(),
                        QueueJobKind::DeleteRemote,
                        Some(node_id),
                        &rel_path,
                        msg_id,
                    )?;
                    self.meta.delete_node(&node_id)?;
                    self.persist_meta_unsent()?;
                    if let Some(old_msg_id) = msg_id {
                        commits.pending_jobs.enqueue_if_absent(
                            self.local_store.as_ref(),
                            QueueJobKind::DeleteSupersededMsg,
                            Some(node_id),
                            &rel_path,
                            Some(old_msg_id),
                        )?;
                    }
                    self.local_store.delete_synced_file(&node_id)?;
                    self.local_store.complete_job(job_id)?;
                    summary.deleted_remote += 1;
                    self.emit(SyncEvent::Deleted {
                        rel_path,
                        side: SyncSide::Remote,
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn record_blocked_deletes(
        &self,
        blocked_deletes: Vec<SyncAction>,
        total_synced: usize,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        let count = blocked_deletes.len();
        self.lock_binding_state()?.blocked_deletes = blocked_deletes;
        summary.blocked_deletes = count;
        if count > 0 {
            self.emit(SyncEvent::DeleteGuardPaused {
                count,
                total_synced,
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn flush_metadata_and_superseded(
        &self,
        state: &mut AppState,
        channel_id: ChannelId,
        pre_mutation_vv: &[u8],
        pinned_msg_id: &mut Option<MessageId>,
        last_snapshot_edit_date: &mut i64,
        replayed_high_water: MessageId,
        has_unsent_metadata: bool,
        commits: &CommitState,
        summary: &mut SyncSummary,
    ) -> Result<(), TgTrunkError> {
        if has_unsent_metadata {
            if pinned_msg_id.is_none() || state.last_loro_vv.is_none() {
                // Fresh channel or unsent first-sync metadata: publish merged snapshot.loro immediately.
                self.write_snapshot_checkpoint(
                    channel_id,
                    state,
                    pinned_msg_id,
                    last_snapshot_edit_date,
                    replayed_high_water,
                )
                .await?;
                self.local_store.save_app_state(state)?;
                self.local_store.clear_pending_meta()?;
                self.set_meta_unsent(false)?;
            } else {
                let base_vv = state.last_loro_vv.as_deref().unwrap_or(pre_mutation_vv);
                let delta_bytes = self.meta.export_delta_since(base_vv)?;
                if !delta_bytes.is_empty() {
                    let device_hex = state.device_id.to_string();
                    let delta_name = format!(
                        "{DELTA_PREFIX}{}-{}{DELTA_SUFFIX}",
                        &device_hex[..8],
                        self.clock.now_unix()
                    );
                    let delta_caption = format!(
                        "{DELTA_HEADER}\ndevice: {}\ncreated: {}",
                        state.device_id,
                        self.clock.now_unix()
                    );
                    let delta_msg = self
                        .transport
                        .upload_bytes(channel_id, &delta_bytes, &delta_name, &delta_caption)
                        .await?;
                    self.record_self_msg_id(delta_msg.msg_id)?;
                }
                // Commit delta baseline and clear pending_meta before compacting so a checkpoint error never re-uploads delta.
                state.last_loro_vv = Some(self.meta.version_vector());
                self.local_store.save_app_state(state)?;
                self.local_store.clear_pending_meta()?;
                self.set_meta_unsent(false)?;

                let should_compact = {
                    let mut channel = self.channel_runtime.lock_state()?;
                    channel.dirty_uploads_since_checkpoint += commits.dirty_uploads;
                    channel.checkpoint_dirty = true;
                    channel.last_checkpoint_flush_request = Some(Instant::now());
                    let count_reached =
                        channel.dirty_uploads_since_checkpoint >= self.config.bulk_flush_count;
                    let interval_reached = channel
                        .last_checkpoint_at
                        .is_some_and(|at| at.elapsed() >= self.config.bulk_flush_interval);
                    count_reached || interval_reached
                };
                if should_compact {
                    self.write_snapshot_checkpoint(
                        channel_id,
                        state,
                        pinned_msg_id,
                        last_snapshot_edit_date,
                        replayed_high_water,
                    )
                    .await?;
                    self.local_store.save_app_state(state)?;
                }
            }
        }

        // Drain persisted superseded deletes only after metadata delta/checkpoint persisted cleanly.
        let pending_superseded: Vec<_> = self
            .local_store
            .list_pending_jobs()?
            .into_iter()
            .filter(|job| job.kind == QueueJobKind::DeleteSupersededMsg)
            .collect();
        let ids: Vec<MessageId> = pending_superseded
            .iter()
            .filter_map(|job| job.target_msg_id)
            .collect();
        if ids.is_empty() {
            for job in &pending_superseded {
                self.local_store.complete_job(job.id)?;
            }
        } else {
            match self.transport.delete_messages(channel_id, &ids).await {
                Ok(()) => {
                    for &id in &ids {
                        self.record_self_msg_id(id)?;
                    }
                    for job in &pending_superseded {
                        self.local_store.complete_job(job.id)?;
                    }
                }
                Err(err) => {
                    let message = format!("failed to delete superseded messages: {err}");
                    for job in &pending_superseded {
                        let msg = format!("superseded delete failed for '{}': {err}", job.rel_path);
                        self.local_store.record_job_failure(job.id, &msg)?;
                    }
                    summary.warnings.push(message.clone());
                    self.emit(SyncEvent::Error { message });
                }
            }
        }
        Ok(())
    }

    fn persist_meta_unsent(&self) -> Result<(), TgTrunkError> {
        let snapshot = self.meta.export_snapshot()?;
        self.local_store.save_pending_meta(&snapshot)?;
        self.set_meta_unsent(true)
    }

    fn set_meta_unsent(&self, unsent: bool) -> Result<(), TgTrunkError> {
        self.channel_runtime.lock_state()?.meta_unsent = unsent;
        Ok(())
    }

    fn record_self_msg_id(&self, msg_id: MessageId) -> Result<(), TgTrunkError> {
        self.lock_binding_state()?.record_self_msg_id(msg_id);
        Ok(())
    }

    async fn write_snapshot_checkpoint(
        &self,
        channel_id: ChannelId,
        state: &mut AppState,
        pinned_msg_id: &mut Option<MessageId>,
        last_snapshot_edit_date: &mut i64,
        replayed_high_water: MessageId,
    ) -> Result<(), TgTrunkError> {
        let snapshot_bytes = self.meta.export_snapshot()?;
        let vv = self.meta.version_vector();
        let now = self.clock.now_unix();
        // Publish immutable epoch snapshots instead of editing in place so concurrent peers never lose ops.
        let file_name = format_immutable_snapshot_name(now, state.device_id);
        let caption = ImmutableSnapshotCaption {
            v: 1,
            kind: IMMUTABLE_SNAPSHOT_KIND.to_owned(),
            base_max_msg_id: replayed_high_water,
            vv_sha256: hash_version_vector(&vv),
            device_id: state.device_id,
            created_unix: now,
        }
        .encode()
        .map_err(|err| TgTrunkError::Metadata(format!("snapshot caption encode failed: {err}")))?;
        let snap_msg = self
            .transport
            .upload_bytes(channel_id, &snapshot_bytes, &file_name, &caption)
            .await?;
        // Pin strictly as an advisory fast-path read hint; recovery merges latest 3 snapshots.
        self.transport
            .pin_message(channel_id, snap_msg.msg_id)
            .await?;

        *pinned_msg_id = Some(snap_msg.msg_id);
        *last_snapshot_edit_date = snap_msg.edit_date;
        state.checkpoint_msg_id = Some(snap_msg.msg_id);
        state.last_snapshot_edit_date = snap_msg.edit_date;
        state.last_loro_vv = Some(vv);

        {
            let mut channel = self.channel_runtime.lock_state()?;
            channel.dirty_uploads_since_checkpoint = 0;
            channel.checkpoint_dirty = false;
            channel.last_checkpoint_flush_request = None;
            channel.last_checkpoint_at = Some(Instant::now());
        }
        self.emit(SyncEvent::CheckpointWritten {
            msg_id: snap_msg.msg_id,
            checkpoint_msg_id: replayed_high_water,
        });
        Ok(())
    }

    fn upsert_synced_file_replacing_path(&self, entry: &FileEntry) -> Result<(), TgTrunkError> {
        if let Some(existing) = self.local_store.get_synced_file_by_path(&entry.rel_path)?
            && existing.node_id != entry.node_id
        {
            self.local_store.delete_synced_file(&existing.node_id)?;
        }
        self.local_store.upsert_synced_file(entry)
    }

    fn record_os_skip(
        &self,
        node_id: NodeId,
        rel_path: &RelPath,
        reason: &str,
    ) -> Result<(), TgTrunkError> {
        self.local_store
            .mark_os_skipped(&node_id, rel_path, reason)?;
        self.emit(SyncEvent::Skipped {
            rel_path: rel_path.clone(),
            reason: reason.to_owned(),
        });
        Ok(())
    }

    fn ensure_valid_remote_path(
        &self,
        node_id: NodeId,
        rel_path: &RelPath,
        summary: &mut SyncSummary,
    ) -> Result<bool, TgTrunkError> {
        let Err(err) = self.fs.validate_rel_path(rel_path) else {
            return Ok(true);
        };
        let reason = err.to_string();
        self.record_os_skip(node_id, rel_path, &reason)?;
        summary.skipped += 1;
        summary
            .warnings
            .push(format!("skipped '{rel_path}': {reason}"));
        Ok(false)
    }

    // Clears stale skips once a remote rename makes the path valid on this OS.
    fn revalidate_os_skipped(&self, remote: &TreeSnapshot) -> Result<(), TgTrunkError> {
        let skipped = self.local_store.list_os_skipped()?;
        if skipped.is_empty() {
            return Ok(());
        }
        for (node_id, rel_path) in remote
            .files
            .iter()
            .map(|entry| (entry.node_id, &entry.rel_path))
            .chain(
                remote
                    .dirs
                    .iter()
                    .map(|entry| (entry.node_id, &entry.rel_path)),
            )
        {
            if skipped.contains(&node_id) && self.fs.validate_rel_path(rel_path).is_ok() {
                self.local_store.clear_os_skipped(&node_id)?;
            }
        }
        Ok(())
    }

    fn load_initialized_state(&self) -> Result<AppState, TgTrunkError> {
        self.local_store.load_app_state()?.ok_or_else(|| {
            TgTrunkError::InvalidState("device is not initialized; run init first".to_owned())
        })
    }

    fn load_active_context(&self) -> Result<Option<ActiveContext>, TgTrunkError> {
        let state = self.load_initialized_state()?;
        let channel_id = state.channel_id.ok_or_else(|| {
            TgTrunkError::InvalidState("no channel configured; run channel/init first".to_owned())
        })?;
        if state.paused {
            return Ok(None);
        }
        Ok(Some(ActiveContext { state, channel_id }))
    }

    pub(crate) fn next_checkpoint_deadline(&self) -> Result<Option<Instant>, TgTrunkError> {
        let channel = self.channel_runtime.lock_state()?;
        Ok(if channel.checkpoint_dirty {
            channel
                .last_checkpoint_flush_request
                .map(|at| at + self.config.checkpoint_debounce)
        } else {
            None
        })
    }

    fn set_index_unavailable(&self, unavailable: bool) -> Result<(), TgTrunkError> {
        self.channel_runtime.lock_state()?.index_unavailable = unavailable;
        Ok(())
    }

    fn lock_binding_state(&self) -> Result<MutexGuard<'_, BindingRuntimeState>, TgTrunkError> {
        self.binding_state.lock().map_err(|err| {
            TgTrunkError::InvalidState(format!("engine binding mutex poisoned: {err}"))
        })
    }

    fn emit(&self, event: SyncEvent) {
        emit_to(&self.events, self.event_sink.as_deref(), event);
    }
}

fn emit_to(
    events: &broadcast::Sender<SyncEvent>,
    event_sink: Option<&(dyn Fn(&SyncEvent) + Send + Sync)>,
    event: SyncEvent,
) {
    if let Some(sink) = event_sink {
        sink(&event);
    }
    let _ = events.send(event);
}

fn spawn_progress_forwarder(
    events: broadcast::Sender<SyncEvent>,
    event_sink: Option<EventSink>,
    rel_path: RelPath,
) -> (mpsc::Sender<TransferProgress>, tokio::task::JoinHandle<()>) {
    // 16 slots absorb bursty TDLib ticks so final 100% progress is not dropped on try_send.
    let (tx, mut rx) = mpsc::channel::<TransferProgress>(16);
    let handle = tokio::spawn(async move {
        while let Some(progress) = rx.recv().await {
            // Forward to both engine broadcast AND coordinator event_sink so Live Sync receives ticks.
            emit_to(
                &events,
                event_sink.as_deref(),
                SyncEvent::Progress {
                    rel_path: rel_path.clone(),
                    done: progress.done,
                    total: progress.total,
                },
            );
        }
    });
    (tx, handle)
}

async fn download_commit_and_cleanup<T: Transport, F: FileSystem + 'static>(
    transport: Arc<T>,
    fs_adapter: Arc<F>,
    events: broadcast::Sender<SyncEvent>,
    event_sink: Option<EventSink>,
    rel_path: RelPath,
    remote_file_id: Option<String>,
    expected_sha256: Sha256Hex,
) -> Result<(u64, i64), TgTrunkError> {
    let remote_file_id = remote_file_id.ok_or_else(|| {
        TgTrunkError::Transport(format!("missing remote_file_id for '{rel_path}'"))
    })?;
    let (progress_tx, progress_handle) =
        spawn_progress_forwarder(events, event_sink, rel_path.clone());
    let staged_res = transport
        .download_to_staging(&remote_file_id, None, Some(progress_tx))
        .await;
    let _ = progress_handle.await;
    let staged_path = staged_res?;
    let staged_for_commit = staged_path.clone();
    let rel_for_commit = rel_path.clone();
    let fs_for_commit = Arc::clone(&fs_adapter);
    let commit_res = tokio::task::spawn_blocking(move || {
        fs_for_commit.commit_staged_file(&staged_for_commit, &rel_for_commit, &expected_sha256)
    })
    .await
    .map_err(|err| TgTrunkError::Filesystem(format!("commit task panicked: {err}")))
    .and_then(|res| res);

    // Always delete the staged copy even if commit_staged_file failed to prevent cache leaks.
    let remove_res = transport.remove_staged_file(&staged_path).await;
    if let Err(ref err) = remove_res {
        tracing::warn!(
            path = %staged_path.display(),
            error = %err,
            "failed to remove staged file"
        );
    }
    commit_res?;
    remove_res?;
    file_size_and_mtime(&fs_adapter.absolute_path(&rel_path))
}

pub(crate) async fn recv_fs_event(
    rx: &mut Option<tokio::sync::mpsc::Receiver<Vec<RelPath>>>,
) -> Option<Vec<RelPath>> {
    match rx {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

pub(crate) async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

pub(crate) async fn read_and_remove_staged<T: Transport>(
    transport: &T,
    remote_file_id: &str,
) -> Result<Vec<u8>, TgTrunkError> {
    let staged_path = transport
        .download_to_staging(remote_file_id, None, None)
        .await?;
    let read_res = fs::read(&staged_path).map_err(|err| {
        TgTrunkError::Filesystem(format!(
            "failed to read staged metadata '{}': {err}",
            staged_path.display()
        ))
    });
    let remove_res = transport.remove_staged_file(&staged_path).await;
    if let Err(ref err) = remove_res {
        tracing::warn!(
            path = %staged_path.display(),
            error = %err,
            "failed to remove staged metadata file"
        );
    }
    let bytes = read_res?;
    remove_res?;
    Ok(bytes)
}

pub(crate) fn is_delta_message(msg: &RemoteMessage) -> bool {
    msg.file_name
        .as_deref()
        .is_some_and(|name| name.starts_with(DELTA_PREFIX) && name.ends_with(DELTA_SUFFIX))
        && msg
            .caption
            .as_deref()
            .is_some_and(|caption| caption.starts_with(DELTA_HEADER_LINE))
}

fn split_file_name(file_name: &str) -> (&str, Option<&str>) {
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (file_name, None),
    }
}

fn is_under_dir_prefix(path: &RelPath, prefixes: &[RelPath]) -> bool {
    let path_str = path.as_str();
    prefixes.iter().any(|prefix| {
        let prefix_str = prefix.as_str();
        // Segment-boundary check prevents "CON" from suppressing sibling "CONTROL".
        path_str == prefix_str
            || path_str
                .strip_prefix(prefix_str)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

pub(crate) fn empty_sha256() -> Result<Sha256Hex, TgTrunkError> {
    Sha256Hex::parse(EMPTY_SHA256)
}

fn file_name_of(rel_path: &RelPath) -> String {
    rel_path
        .file_name()
        .unwrap_or_else(|| rel_path.as_str())
        .to_owned()
}

fn file_size_and_mtime(path: &Path) -> Result<(u64, i64), TgTrunkError> {
    let meta = fs::metadata(path).map_err(|err| {
        TgTrunkError::Filesystem(format!(
            "failed to read metadata for '{}': {err}",
            path.display()
        ))
    })?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |dur| i64::try_from(dur.as_secs()).unwrap_or(i64::MAX));
    Ok((meta.len(), mtime))
}
