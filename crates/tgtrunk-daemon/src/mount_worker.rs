//! Focused live mount watcher, disk-space pre-flight, cumulative delete flush, and paced upload worker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tgtrunk_engine::writeback::{
    CHANNEL_POST_SPACING, FloodWaitScheduler, MAX_GLOBAL_UPLOADS, TransferProgressThrottler,
    WRITEBACK_DEBOUNCE, WritebackCoalescer, WritebackFlushOutcome, check_free_disk_space,
    check_writeback_size_limit, is_file_too_big_error, is_ignored_temp_or_lock_path,
    is_sharing_violation_os_error, mount_conflict_rel_path, parse_flood_wait_secs,
    should_flush_delta_batch,
};
use tgtrunk_model::{
    BindingEvent, BindingId, ChannelId, DaemonEvent, DeviceId, FileEntry, HydrationState,
    MessageId, MetadataStore, MountNodeState, NodeId, QueueJobKind, RelPath, Sha256Hex, SyncEvent,
    TgTrunkError, TransferDirection, TransferProgress, Transport, WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tokio::sync::{Semaphore, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Classification of a file event on `mount_root` using NTFS reparse state on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountFileClassification {
    IgnoreInSync,
    DirtyPlaceholder,
    NewOrSwappedRegularFile,
    Missing,
    RetrySharingViolation,
}

/// Returns free disk space on the volume containing `path` (or its nearest existing ancestor).
pub fn available_disk_space_bytes(path: &Path) -> Result<u64, TgTrunkError> {
    let mut probe = Some(path);
    while let Some(dir) = probe {
        if dir.exists() {
            return fs4::available_space(dir).map_err(|err| {
                TgTrunkError::Filesystem(format!("disk space check failed: {err}"))
            });
        }
        probe = dir.parent();
    }
    Err(TgTrunkError::Filesystem(format!(
        "cannot resolve existing volume for '{}'",
        path.display()
    )))
}

/// Rejects large uploads/hydrations when free disk space falls below `needed_bytes + 256 MiB`.
pub fn check_mount_transfer_disk_space(path: &Path, needed_bytes: u64) -> Result<(), TgTrunkError> {
    let available = available_disk_space_bytes(path)?;
    check_free_disk_space(available, needed_bytes)
}

/// Returns `true` when an I/O or CFAPI error represents a transient sharing/lock violation.
pub fn is_sharing_violation_error(err: &TgTrunkError) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("os error 32")
        || lower.contains("os error 33")
        || lower.contains("0x80070020")
        || lower.contains("0x80070021")
        || lower.contains("sharing violation")
        || lower.contains("being used by another process")
}

/// Classifies a path under `mount_root` without hashing clean `IN_SYNC` placeholders.
pub fn classify_mount_file_change(full_path: &Path) -> MountFileClassification {
    if !full_path.exists() {
        return MountFileClassification::Missing;
    }
    #[cfg(target_os = "windows")]
    {
        match std::fs::File::open(full_path) {
            Err(err) if is_sharing_violation_os_error(err.raw_os_error()) => {
                return MountFileClassification::RetrySharingViolation;
            }
            Err(_) => return MountFileClassification::Missing,
            Ok(_) => {}
        }
        match tgtrunk_mount_windows::inspect_placeholder_state(full_path) {
            Ok(tgtrunk_mount_windows::PlaceholderDiskState::PlaceholderInSync) => {
                MountFileClassification::IgnoreInSync
            }
            Ok(tgtrunk_mount_windows::PlaceholderDiskState::PlaceholderDirty) => {
                MountFileClassification::DirtyPlaceholder
            }
            Ok(tgtrunk_mount_windows::PlaceholderDiskState::RegularFile) => {
                MountFileClassification::NewOrSwappedRegularFile
            }
            Ok(tgtrunk_mount_windows::PlaceholderDiskState::Missing) => {
                MountFileClassification::Missing
            }
            Err(err) if is_sharing_violation_error(&err) => {
                MountFileClassification::RetrySharingViolation
            }
            Err(_) => MountFileClassification::NewOrSwappedRegularFile,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = is_sharing_violation_os_error;
        if full_path.is_file() {
            MountFileClassification::NewOrSwappedRegularFile
        } else {
            MountFileClassification::Missing
        }
    }
}

/// Shared map of cumulative mount deletes paused by the Mass-Delete Guard per binding.
pub type BlockedDeleteMap = Arc<StdMutex<HashMap<BindingId, Vec<(NodeId, RelPath)>>>>;

/// Shared state for debounced write-back, blocked cumulative deletes, and throttled IPC progress.
#[derive(Clone)]
pub struct MountWritebackState {
    pub coalescer: Arc<StdMutex<WritebackCoalescer>>,
    pub blocked_deletes: BlockedDeleteMap,
    pub progress_throttler: Arc<StdMutex<TransferProgressThrottler>>,
    pub last_channel_post: Arc<StdMutex<HashMap<ChannelId, Instant>>>,
    pub upload_slots: Arc<Semaphore>,
}

impl Default for MountWritebackState {
    fn default() -> Self {
        Self {
            coalescer: Arc::new(StdMutex::new(WritebackCoalescer::new(WRITEBACK_DEBOUNCE))),
            blocked_deletes: Arc::new(StdMutex::new(HashMap::new())),
            progress_throttler: Arc::new(StdMutex::new(TransferProgressThrottler::default())),
            last_channel_post: Arc::new(StdMutex::new(HashMap::new())),
            upload_slots: Arc::new(Semaphore::new(MAX_GLOBAL_UPLOADS)),
        }
    }
}

/// Emits a throttled `DaemonEvent::TransferProgress` (`<= 4 Hz` plus start/end/error edges).
#[allow(clippy::too_many_arguments)]
pub fn emit_throttled_progress(
    events: &broadcast::Sender<DaemonEvent>,
    throttler: &Arc<StdMutex<TransferProgressThrottler>>,
    binding_id: BindingId,
    node_id: Option<NodeId>,
    rel_path: &RelPath,
    direction: TransferDirection,
    done_bytes: u64,
    total_bytes: u64,
    force: bool,
    now: Instant,
) -> bool {
    let bps = throttler
        .lock()
        .ok()
        .and_then(|mut t| t.should_emit(binding_id, rel_path, done_bytes, total_bytes, force, now));
    let Some(bytes_per_sec) = bps else {
        return false;
    };
    let _ = events.send(DaemonEvent::TransferProgress {
        binding_id,
        node_id,
        rel_path: rel_path.clone(),
        direction,
        done_bytes,
        total_bytes,
        bytes_per_sec,
    });
    true
}

/// Flushes expired coalescer items, enforcing cumulative Mass-Delete Guard and staging dirty uploads.
pub fn flush_coalesced_mount_events(
    ws: &SqliteWorkspaceStore,
    state: &MountWritebackState,
    events: &broadcast::Sender<DaemonEvent>,
    now_instant: Instant,
    now_unix: i64,
) -> Result<WritebackFlushOutcome, TgTrunkError> {
    let outcome = {
        let mut coalescer = state
            .coalescer
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("writeback coalescer poisoned".to_owned()))?;
        coalescer.drain_ready_checked(now_instant)
    };

    for batch in &outcome.blocked_mass_deletes {
        if let Ok(mut guard) = state.blocked_deletes.lock() {
            guard
                .entry(batch.binding_id)
                .or_default()
                .extend(batch.deletes.iter().cloned());
        }
        if let Ok(Some(binding)) = ws.get_mount_only_binding(batch.binding_id) {
            let _ = events.send(DaemonEvent::Binding(Box::new(BindingEvent {
                binding_id: batch.binding_id,
                channel_id: binding.channel_id,
                event: SyncEvent::DeleteGuardPaused {
                    count: batch.deletes.len(),
                    total_synced: batch.baseline_synced_count,
                },
            })));
        }
    }

    for action in &outcome.actions {
        match action {
            tgtrunk_engine::writeback::WritebackAction::Delete {
                binding_id,
                node_id,
                rel_path,
            } => {
                let store = ws.binding_store(*binding_id);
                let msg_id = store
                    .get_synced_file_by_node(node_id)?
                    .and_then(|e| e.msg_id);
                store.enqueue_job(QueueJobKind::DeleteRemote, Some(*node_id), rel_path, msg_id)?;
                let _ = ws.delete_mount_node_state(*binding_id, node_id);
            }
            tgtrunk_engine::writeback::WritebackAction::UploadNew {
                binding_id,
                rel_path,
            } => {
                let store = ws.binding_store(*binding_id);
                store.enqueue_job(QueueJobKind::Upload, None, rel_path, None)?;
            }
            tgtrunk_engine::writeback::WritebackAction::UploadEdit {
                binding_id,
                node_id,
                rel_path,
            } => {
                let store = ws.binding_store(*binding_id);
                let base_msg_id = store
                    .get_synced_file_by_node(node_id)?
                    .and_then(|e| e.msg_id);
                store.enqueue_job(QueueJobKind::Upload, Some(*node_id), rel_path, base_msg_id)?;
            }
        }
    }

    let _ = now_unix;
    Ok(outcome)
}

/// Runs one paced upload-drain pass honoring per-channel `FloodWait`, exact caps, 0-byte commits,
/// conflict copies, batched `delta-*.loro` flush, and post-commit `delete_messages`.
#[allow(clippy::too_many_arguments)]
pub async fn drain_mount_upload_queue_once<T, M>(
    ws: &Arc<SqliteWorkspaceStore>,
    transport: &Arc<T>,
    meta: &Arc<M>,
    mount_root: &Path,
    data_dir: &Path,
    device_id: DeviceId,
    is_premium: bool,
    wb: &MountWritebackState,
    flood_scheduler: &Arc<StdMutex<FloodWaitScheduler>>,
    events: &broadcast::Sender<DaemonEvent>,
    now_unix: i64,
    folder_to_binding: &HashMap<String, BindingId>,
) -> Result<usize, TgTrunkError>
where
    T: Transport + 'static,
    M: MetadataStore + 'static,
{
    let mount_bindings = ws.list_mount_only_bindings()?;
    let mut processed = 0_usize;
    let mut pending_deletes_by_channel: HashMap<ChannelId, Vec<MessageId>> = HashMap::new();
    let mut uploaded_since_batch: HashMap<ChannelId, (usize, Instant, Vec<u8>)> = HashMap::new();
    let _ = folder_to_binding;

    for binding in mount_bindings {
        if binding.paused {
            continue;
        }
        let can_write = flood_scheduler
            .lock()
            .ok()
            .is_none_or(|mut s| s.can_write(binding.channel_id, now_unix));
        if !can_write {
            continue;
        }
        let store = ws.binding_store(binding.binding_id);
        let due_jobs = ws.list_due_jobs(binding.binding_id, now_unix)?;
        let mut channel_delete_ids = Vec::new();
        for job in due_jobs {
            match job.kind {
                QueueJobKind::DeleteRemote => {
                    if let Some(msg_id) = job.target_msg_id {
                        channel_delete_ids.push(msg_id);
                    }
                    if let Some(nid) = job.node_id {
                        let _ = meta.delete_node(&nid);
                        let _ = store.delete_synced_file(&nid);
                    }
                    store.complete_job(job.id)?;
                    processed += 1;
                }
                QueueJobKind::Upload => {
                    let _permit = wb.upload_slots.clone().acquire_owned().await.map_err(|_| {
                        TgTrunkError::InvalidState("upload semaphore closed".to_owned())
                    })?;
                    enforce_channel_spacing(&wb.last_channel_post, binding.channel_id).await;
                    let full_path = resolve_mount_file_path(mount_root, &job.rel_path);
                    let meta_fs = match std::fs::metadata(&full_path) {
                        Ok(m) => m,
                        Err(err) if is_sharing_violation_os_error(err.raw_os_error()) => {
                            ws.record_job_backoff(
                                binding.binding_id,
                                job.id,
                                now_unix.saturating_add(3),
                                &err.to_string(),
                            )?;
                            continue;
                        }
                        Err(err) => {
                            ws.record_job_backoff(
                                binding.binding_id,
                                job.id,
                                now_unix.saturating_add(10),
                                &err.to_string(),
                            )?;
                            continue;
                        }
                    };
                    let size = meta_fs.len();
                    if let Err(err) = check_writeback_size_limit(size, is_premium) {
                        mark_mount_error(
                            ws,
                            binding.binding_id,
                            job.node_id,
                            size,
                            &err.to_string(),
                            now_unix,
                        );
                        store.complete_job(job.id)?;
                        continue;
                    }
                    if size > 0
                        && let Err(err) = check_mount_transfer_disk_space(data_dir, size)
                    {
                        mark_mount_error(
                            ws,
                            binding.binding_id,
                            job.node_id,
                            size,
                            &err.to_string(),
                            now_unix,
                        );
                        ws.record_job_backoff(
                            binding.binding_id,
                            job.id,
                            now_unix.saturating_add(30),
                            &err.to_string(),
                        )?;
                        continue;
                    }

                    let existing = job
                        .node_id
                        .and_then(|nid| store.get_synced_file_by_node(&nid).ok().flatten());
                    let base_vv = meta.version_vector();

                    // Zero-byte files never call TDLib upload_document (Telegram rejects empty docs).
                    if size == 0 {
                        let zero_sha = Sha256Hex::parse(EMPTY_SHA256)?;
                        let entry = FileEntry {
                            node_id: job.node_id.unwrap_or_else(NodeId::new),
                            rel_path: job.rel_path.clone(),
                            name: file_leaf_name(&job.rel_path),
                            size: 0,
                            mtime: now_unix,
                            sha256: zero_sha,
                            msg_id: None,
                            remote_file_id: None,
                            device_id,
                        };
                        meta.upsert_file(&entry)?;
                        store.upsert_synced_file(&entry)?;
                        store.complete_job(job.id)?;
                        uploaded_since_batch
                            .entry(binding.channel_id)
                            .and_modify(|(n, _, _)| *n += 1)
                            .or_insert((1, Instant::now(), base_vv));
                        if let Some(old_id) = existing.and_then(|e| e.msg_id) {
                            pending_deletes_by_channel
                                .entry(binding.channel_id)
                                .or_default()
                                .push(old_id);
                        }
                        processed += 1;
                        continue;
                    }

                    let sha = match tgtrunk_fs::sha256_path(&full_path) {
                        Ok(s) => s,
                        Err(err) if is_sharing_violation_error(&err) => {
                            ws.record_job_backoff(
                                binding.binding_id,
                                job.id,
                                now_unix.saturating_add(3),
                                &err.to_string(),
                            )?;
                            continue;
                        }
                        Err(err) => {
                            mark_mount_error(
                                ws,
                                binding.binding_id,
                                job.node_id,
                                size,
                                &err.to_string(),
                                now_unix,
                            );
                            continue;
                        }
                    };

                    // Detect peer edit conflict before overwriting when base_msg_id/sha diverged.
                    let target_rel = match existing.as_ref() {
                        Some(synced)
                            if job.target_msg_id.is_some()
                                && synced.msg_id != job.target_msg_id
                                && synced.sha256 != sha =>
                        {
                            mount_conflict_rel_path(&job.rel_path, &device_id, now_unix)
                        }
                        _ => job.rel_path.clone(),
                    };
                    let (ptx, mut prx) = mpsc::channel::<TransferProgress>(16);
                    let ev_clone = events.clone();
                    let th_clone = Arc::clone(&wb.progress_throttler);
                    let p_bid = binding.binding_id;
                    let p_nid = job.node_id;
                    let p_rel = target_rel.clone();
                    let p_task = tokio::spawn(async move {
                        while let Some(p) = prx.recv().await {
                            emit_throttled_progress(
                                &ev_clone,
                                &th_clone,
                                p_bid,
                                p_nid,
                                &p_rel,
                                TransferDirection::Upload,
                                p.done,
                                p.total,
                                false,
                                Instant::now(),
                            );
                        }
                    });
                    let upload_res = transport
                        .upload_document(
                            binding.channel_id,
                            &full_path,
                            &file_leaf_name(&target_rel),
                            "",
                            Some(ptx),
                        )
                        .await;
                    let _ = p_task.await;
                    record_channel_post(&wb.last_channel_post, binding.channel_id);

                    match upload_res {
                        Ok(msg) => {
                            emit_throttled_progress(
                                events,
                                &wb.progress_throttler,
                                binding.binding_id,
                                job.node_id,
                                &target_rel,
                                TransferDirection::Upload,
                                size,
                                size,
                                true,
                                Instant::now(),
                            );
                            let entry = FileEntry {
                                node_id: if target_rel == job.rel_path {
                                    job.node_id.unwrap_or_else(NodeId::new)
                                } else {
                                    NodeId::new()
                                },
                                rel_path: target_rel,
                                name: file_leaf_name(&job.rel_path),
                                size,
                                mtime: now_unix,
                                sha256: sha,
                                msg_id: Some(msg.msg_id),
                                remote_file_id: msg.remote_file_id,
                                device_id,
                            };
                            meta.upsert_file(&entry)?;
                            store.upsert_synced_file(&entry)?;
                            store.complete_job(job.id)?;
                            if let Some(old_id) = existing.and_then(|e| e.msg_id)
                                && old_id != msg.msg_id
                            {
                                pending_deletes_by_channel
                                    .entry(binding.channel_id)
                                    .or_default()
                                    .push(old_id);
                            }
                            uploaded_since_batch
                                .entry(binding.channel_id)
                                .and_modify(|(n, _, _)| *n += 1)
                                .or_insert((1, Instant::now(), base_vv));
                            processed += 1;
                        }
                        Err(err) => {
                            let err_text = err.to_string();
                            if is_file_too_big_error(&err_text) {
                                mark_mount_error(
                                    ws,
                                    binding.binding_id,
                                    job.node_id,
                                    size,
                                    &err_text,
                                    now_unix,
                                );
                                store.complete_job(job.id)?;
                            } else if let Some(wait_secs) = parse_flood_wait_secs(&err_text) {
                                let retry_at = flood_scheduler
                                    .lock()
                                    .map(|mut s| {
                                        s.record_flood_wait(
                                            binding.channel_id,
                                            now_unix,
                                            wait_secs,
                                            2,
                                        )
                                    })
                                    .unwrap_or(
                                        now_unix
                                            .saturating_add(i64::try_from(wait_secs).unwrap_or(30)),
                                    );
                                ws.record_job_backoff(
                                    binding.binding_id,
                                    job.id,
                                    retry_at,
                                    &err_text,
                                )?;
                                break;
                            } else {
                                ws.record_job_backoff(
                                    binding.binding_id,
                                    job.id,
                                    now_unix.saturating_add(15),
                                    &err_text,
                                )?;
                            }
                        }
                    }
                }
                QueueJobKind::DeleteSupersededMsg => {
                    if let Some(msg_id) = job.target_msg_id {
                        channel_delete_ids.push(msg_id);
                    }
                    store.complete_job(job.id)?;
                    processed += 1;
                }
                QueueJobKind::Download | QueueJobKind::DeleteLocal => {}
            }
        }

        if !channel_delete_ids.is_empty() {
            pending_deletes_by_channel
                .entry(binding.channel_id)
                .or_default()
                .extend(channel_delete_ids);
        }
    }

    // Flush batched delta-*.loro commits FIRST, then delete superseded messages strictly post-commit.
    let mut committed_channels = HashSet::new();
    let uploaded_channels: HashSet<ChannelId> = uploaded_since_batch.keys().copied().collect();
    for (channel_id, (count, first_at, base_vv)) in uploaded_since_batch {
        if !should_flush_delta_batch(count, first_at.elapsed())
            && !pending_deletes_by_channel.contains_key(&channel_id)
        {
            continue;
        }
        let delta = meta.export_delta_since(&base_vv)?;
        if !delta.is_empty() {
            let file_name = format!("delta-{now_unix}.loro");
            transport
                .upload_bytes(channel_id, &delta, &file_name, "tgtrunk-delta: 1")
                .await?;
            record_channel_post(&wb.last_channel_post, channel_id);
        }
        committed_channels.insert(channel_id);
    }

    for (channel_id, msg_ids) in pending_deletes_by_channel {
        if msg_ids.is_empty() {
            continue;
        }
        // Only delete superseded message IDs after the matching channel's metadata commit succeeded.
        if uploaded_channels.contains(&channel_id) && !committed_channels.contains(&channel_id) {
            continue;
        }
        transport.delete_messages(channel_id, &msg_ids).await?;
    }

    Ok(processed)
}

/// Spawns the live `notify-debouncer-full` watcher on `mount_root` ignoring editor temp files and
/// clean `IN_SYNC` placeholders.
pub fn spawn_mount_fs_watcher(
    mount_root: PathBuf,
    state: MountWritebackState,
    ws: Arc<SqliteWorkspaceStore>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::channel::<Vec<PathBuf>>(64);
        let root_for_cb = mount_root.clone();
        let watcher = notify_debouncer_full::new_debouncer(
            Duration::from_millis(500),
            None,
            move |res: notify_debouncer_full::DebounceEventResult| {
                let Ok(events) = res else {
                    debug!("mount fs watcher event error");
                    return;
                };
                let mut paths = Vec::new();
                for ev in events {
                    for p in &ev.paths {
                        if p.starts_with(&root_for_cb) {
                            paths.push(p.clone());
                        }
                    }
                }
                if !paths.is_empty() {
                    let _ = tx.blocking_send(paths);
                }
            },
        );
        let Ok(mut debouncer) = watcher else {
            warn!(
                "failed to start mount fs watcher on '{}'",
                mount_root.display()
            );
            return;
        };
        if let Err(err) = debouncer.watch(
            &mount_root,
            notify_debouncer_full::notify::RecursiveMode::Recursive,
        ) {
            warn!("mount fs watch registration failed: {err}");
            return;
        }
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                Some(paths) = rx.recv() => {
                    for full_path in paths {
                        let Ok(rel_os) = full_path.strip_prefix(&mount_root) else { continue };
                        let rel_str = rel_os.to_string_lossy().replace('\\', "/");
                        if is_ignored_temp_or_lock_path(&rel_str) {
                            continue;
                        }
                        if matches!(
                            classify_mount_file_change(&full_path),
                            MountFileClassification::IgnoreInSync
                                | MountFileClassification::RetrySharingViolation
                        ) {
                            continue;
                        }
                        let Ok(bindings) = ws.list_mount_only_bindings() else { continue };
                        let Some(first) = bindings.first() else { continue };
                        if let Ok(rel_path) = RelPath::parse(&rel_str)
                            && let Ok(mut coalescer) = state.coalescer.lock()
                        {
                            coalescer.push(
                                tgtrunk_engine::writeback::WritebackInput::Upsert {
                                    binding_id: first.binding_id,
                                    rel_path,
                                },
                                Instant::now(),
                            );
                        }
                    }
                }
            }
        }
    });
}

async fn enforce_channel_spacing(
    last_post: &Arc<StdMutex<HashMap<ChannelId, Instant>>>,
    channel_id: ChannelId,
) {
    let wait = last_post
        .lock()
        .ok()
        .and_then(|map| map.get(&channel_id).copied())
        .map(|prev| CHANNEL_POST_SPACING.saturating_sub(prev.elapsed()))
        .unwrap_or(Duration::ZERO);
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
}

fn record_channel_post(
    last_post: &Arc<StdMutex<HashMap<ChannelId, Instant>>>,
    channel_id: ChannelId,
) {
    if let Ok(mut map) = last_post.lock() {
        map.insert(channel_id, Instant::now());
    }
}

fn resolve_mount_file_path(mount_root: &Path, rel_path: &RelPath) -> PathBuf {
    let mut out = mount_root.to_path_buf();
    for seg in rel_path.as_str().split('/') {
        out.push(seg);
    }
    out
}

fn file_leaf_name(rel_path: &RelPath) -> String {
    rel_path
        .as_str()
        .rsplit('/')
        .next()
        .unwrap_or(rel_path.as_str())
        .to_owned()
}

fn mark_mount_error(
    ws: &SqliteWorkspaceStore,
    binding_id: BindingId,
    node_id: Option<NodeId>,
    size_bytes: u64,
    error: &str,
    now_unix: i64,
) {
    let Some(nid) = node_id else {
        return;
    };
    let _ = ws.upsert_mount_node_state(&MountNodeState {
        binding_id,
        node_id: nid,
        hydration_state: HydrationState::Error,
        pinned_offline: false,
        staged_path: None,
        staged_sha256: None,
        staged_mtime: None,
        size_bytes,
        last_error: Some(error.to_owned()),
        updated_at: now_unix,
    });
}
