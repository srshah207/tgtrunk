//! Hexagonal port traits decoupling `tgtrunk` domain logic from I/O adapters.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{broadcast, mpsc};

use crate::daemon_types::{
    BindingDraft, CachedFileEntry, CachedFilePage, DaemonEvent, DaemonHandshake, DaemonStatus,
};
use crate::error::TgTrunkError;
use crate::mount_types::{MountRootConfig, VirtualMountEntry};
use crate::types::{
    AccountInfo, AppState, BindingId, BindingStatus, ChannelId, ChannelRecord, ChannelSummary,
    DeletePolicy, DeviceId, DryRunPreview, FileEntry, MessageId, NodeId, PendingUploadInfo,
    QueueJob, QueueJobId, QueueJobKind, RelPath, RemoteMessage, RemoteUpdate, ScanResult,
    Sha256Hex, SyncBinding, SyncMode, TransferProgress, TreeSnapshot, UiPreferences,
};

/// Remote channel transport port (implemented by `tgtrunk-transport-tdlib` and test fakes).
/// Takes `&self` so callers can run bounded concurrent transfers via `Semaphore` / `JoinSet`.
#[async_trait]
pub trait Transport: Send + Sync {
    async fn auth_login(&self) -> Result<(), TgTrunkError>;
    async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError>;
    async fn create_private_channel(&self, title: &str) -> Result<ChannelSummary, TgTrunkError>;
    async fn get_pinned_message(
        &self,
        channel_id: ChannelId,
    ) -> Result<Option<RemoteMessage>, TgTrunkError>;
    async fn list_messages_after(
        &self,
        channel_id: ChannelId,
        after_msg_id: MessageId,
    ) -> Result<Vec<RemoteMessage>, TgTrunkError>;
    /// Lists local unsent document uploads already resumed by the transport across restarts.
    async fn list_pending_uploads(
        &self,
        _channel_id: ChannelId,
    ) -> Result<Vec<PendingUploadInfo>, TgTrunkError> {
        Ok(Vec::new())
    }
    async fn upload_document(
        &self,
        channel_id: ChannelId,
        path: &Path,
        file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<RemoteMessage, TgTrunkError>;
    /// Uploads a raw document with cooperative cancellation (aborts wire upload when signal fires `true`).
    async fn upload_document_cancellable(
        &self,
        channel_id: ChannelId,
        path: &Path,
        file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
        _cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        self.upload_document(channel_id, path, file_name, caption, progress)
            .await
    }
    /// Best-effort abort/removal of a pending outgoing message (e.g. stale restart or Pause/Cancel).
    async fn abort_pending_upload(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<(), TgTrunkError> {
        self.delete_messages(channel_id, &[msg_id]).await
    }
    async fn upload_bytes(
        &self,
        channel_id: ChannelId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError>;
    /// Replaces a pinned metadata document in place; never call on user files.
    async fn edit_message_media_bytes(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError>;
    /// Downloads into transport staging dir; `file_id` avoids an extra lookup when already cached.
    async fn download_to_staging(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError>;
    /// Cancellable variant used by the download pipeline for live Pause/Cancel; defaults to blocking call.
    async fn download_to_staging_cancellable(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<TransferProgress>>,
        _cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<PathBuf, TgTrunkError> {
        self.download_to_staging(remote_file_id, file_id, progress)
            .await
    }
    /// Deletes a staged cache copy; adapters must refuse paths outside their staging directory.
    async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError>;
    async fn delete_messages(
        &self,
        channel_id: ChannelId,
        msg_ids: &[MessageId],
    ) -> Result<(), TgTrunkError>;
    async fn pin_message(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<(), TgTrunkError>;
    async fn is_premium(&self) -> Result<bool, TgTrunkError>;
    async fn account_info(&self) -> Result<AccountInfo, TgTrunkError>;
    async fn log_out(&self) -> Result<(), TgTrunkError>;
    fn subscribe_updates(&self) -> broadcast::Receiver<RemoteUpdate>;
}

/// Shared CRDT folder/file metadata port (implemented by `tgtrunk-meta` via `loro`).
pub trait MetadataStore: Send + Sync {
    fn export_snapshot(&self) -> Result<Vec<u8>, TgTrunkError>;
    fn export_delta_since(&self, vv_bytes: &[u8]) -> Result<Vec<u8>, TgTrunkError>;
    fn version_vector(&self) -> Vec<u8>;
    fn vv_strictly_dominates(&self, newer_vv: &[u8], older_vv: &[u8])
    -> Result<bool, TgTrunkError>;
    fn import_bytes(&self, bytes: &[u8]) -> Result<(), TgTrunkError>;
    fn upsert_dir(&self, rel_path: &RelPath) -> Result<NodeId, TgTrunkError>;
    fn upsert_file(&self, entry: &FileEntry) -> Result<NodeId, TgTrunkError>;
    fn move_node(
        &self,
        node_id: &NodeId,
        new_parent: Option<&NodeId>,
        new_name: &str,
    ) -> Result<(), TgTrunkError>;
    fn delete_node(&self, node_id: &NodeId) -> Result<(), TgTrunkError>;
    fn to_tree_snapshot(&self) -> Result<TreeSnapshot, TgTrunkError>;
}

/// Machine-local persistence port (implemented by `tgtrunk-store` via `rusqlite`).
pub trait LocalStore: Send + Sync {
    fn upsert_synced_file(&self, entry: &FileEntry) -> Result<(), TgTrunkError>;
    fn get_synced_file_by_path(
        &self,
        rel_path: &RelPath,
    ) -> Result<Option<FileEntry>, TgTrunkError>;
    fn get_synced_file_by_node(&self, node_id: &NodeId) -> Result<Option<FileEntry>, TgTrunkError>;
    fn delete_synced_file(&self, node_id: &NodeId) -> Result<(), TgTrunkError>;
    fn list_synced_files(&self) -> Result<Vec<FileEntry>, TgTrunkError>;

    fn enqueue_job(
        &self,
        kind: QueueJobKind,
        node_id: Option<NodeId>,
        rel_path: &RelPath,
        target_msg_id: Option<MessageId>,
    ) -> Result<QueueJobId, TgTrunkError>;
    fn list_pending_jobs(&self) -> Result<Vec<QueueJob>, TgTrunkError>;
    fn record_job_failure(&self, job_id: QueueJobId, error: &str) -> Result<(), TgTrunkError>;
    fn complete_job(&self, job_id: QueueJobId) -> Result<(), TgTrunkError>;

    fn load_app_state(&self) -> Result<Option<AppState>, TgTrunkError>;
    fn save_app_state(&self, state: &AppState) -> Result<(), TgTrunkError>;

    /// Crash-durable serialized CRDT state waiting to be uploaded to Telegram.
    fn save_pending_meta(&self, bytes: &[u8]) -> Result<(), TgTrunkError>;
    fn load_pending_meta(&self) -> Result<Option<Vec<u8>>, TgTrunkError>;
    fn clear_pending_meta(&self) -> Result<(), TgTrunkError>;
    /// Clears `pending_meta` only if stored bytes still equal `expected`, returning `true` when cleared.
    fn clear_pending_meta_if_matches(&self, expected: &[u8]) -> Result<bool, TgTrunkError> {
        if self.load_pending_meta()?.as_deref() == Some(expected) {
            self.clear_pending_meta()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Tracks nodes skipped on this OS (e.g. Windows reserved names) so sync never treats them as deleted.
    fn mark_os_skipped(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
        reason: &str,
    ) -> Result<(), TgTrunkError>;
    fn clear_os_skipped(&self, node_id: &NodeId) -> Result<(), TgTrunkError>;
    fn list_os_skipped(&self) -> Result<HashSet<NodeId>, TgTrunkError>;

    /// Tracks nodes deleted locally under `DeletePolicy::KeepRemote` so they are not re-downloaded.
    fn mark_local_dismissed(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
    ) -> Result<(), TgTrunkError>;
    fn clear_local_dismissed(&self, node_id: &NodeId) -> Result<(), TgTrunkError>;
    fn list_local_dismissed(&self) -> Result<HashSet<NodeId>, TgTrunkError>;
}

/// Local folder I/O and watcher port (implemented by `tgtrunk-fs`).
/// Takes `&self` so callers can hash and commit files concurrently without external locking.
pub trait FileSystem: Send + Sync {
    fn scan(&self) -> Result<ScanResult, TgTrunkError>;
    fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError>;
    /// Streams hashing progress via `on_progress(done, total)`; defaults to `sha256_file`.
    fn sha256_file_with_progress(
        &self,
        rel_path: &RelPath,
        _on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<Sha256Hex, TgTrunkError> {
        self.sha256_file(rel_path)
    }
    /// Verifies `expected_sha256`, writes atomically into `dest_rel`, and suppresses watcher echo.
    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError>;
    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError>;
    fn create_dir_all(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>;
    fn write_empty_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>;
    fn rename_file(&self, from: &RelPath, to: &RelPath) -> Result<(), TgTrunkError>;
    fn remove_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>;
    /// Removes a verified local file while suppressing watcher remove-event loops.
    fn evict_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.remove_file(rel_path)
    }
    fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>;
    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf;
}

/// Device-level persistence port spanning multiple channels, bindings, and UI preferences.
pub trait WorkspaceStore: Send + Sync {
    fn load_device_id(&self) -> Result<Option<DeviceId>, TgTrunkError>;
    fn save_device_id(&self, device_id: DeviceId) -> Result<(), TgTrunkError>;

    fn upsert_channel(&self, channel: &ChannelRecord) -> Result<(), TgTrunkError>;
    fn get_channel(&self, channel_id: ChannelId) -> Result<Option<ChannelRecord>, TgTrunkError>;
    fn list_channels(&self) -> Result<Vec<ChannelRecord>, TgTrunkError>;
    fn update_channel_title(
        &self,
        channel_id: ChannelId,
        title: &str,
        seen_at: i64,
    ) -> Result<(), TgTrunkError>;
    fn delete_channel_if_unreferenced(&self, channel_id: ChannelId) -> Result<bool, TgTrunkError>;
    fn save_channel_pending_meta(
        &self,
        channel_id: ChannelId,
        bytes: &[u8],
    ) -> Result<(), TgTrunkError>;
    fn load_channel_pending_meta(
        &self,
        channel_id: ChannelId,
    ) -> Result<Option<Vec<u8>>, TgTrunkError>;
    fn clear_channel_pending_meta(&self, channel_id: ChannelId) -> Result<(), TgTrunkError>;

    fn create_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError>;
    fn update_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError>;
    /// Atomically promotes a legacy Root (`/`) binding to `existing_new_prefix` and inserts `new_binding`.
    fn promote_root_and_create_binding(
        &self,
        existing_id: BindingId,
        existing_new_prefix: &RelPath,
        new_binding: &SyncBinding,
    ) -> Result<(), TgTrunkError> {
        let mut existing = self
            .get_binding(existing_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("binding '{existing_id}' not found")))?;
        existing.remote_prefix = Some(existing_new_prefix.clone());
        self.update_binding(&existing)?;
        self.create_binding(new_binding)
    }
    fn get_binding(&self, binding_id: BindingId) -> Result<Option<SyncBinding>, TgTrunkError>;
    fn list_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError>;
    /// Lists mount-only bindings (`local_root IS NULL`); defaults to empty for mirror-only fakes.
    fn list_mount_only_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
        Ok(Vec::new())
    }
    fn delete_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError>;
    fn binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore>;

    fn load_ui_preferences(&self) -> Result<UiPreferences, TgTrunkError>;
    fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<(), TgTrunkError>;
}

/// OS keychain port for API credentials and `TDLib` session DB key (implemented by `tgtrunk-secrets`).
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, TgTrunkError>;
    fn set(&self, key: &str, value: &str) -> Result<(), TgTrunkError>;
    fn delete(&self, key: &str) -> Result<(), TgTrunkError>;
}

/// Passive local record of one channel snapshot's encoded Loro `VersionVector` (`0007`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotIndexEntry {
    pub channel_id: ChannelId,
    pub msg_id: MessageId,
    pub base_max_msg_id: MessageId,
    /// Telegram server-assigned `message.date` (Unix seconds), never client `caption.created`.
    pub created_at: i64,
    pub vv_blob: Vec<u8>,
    pub is_legacy: bool,
}

/// Narrow hexagonal port caching snapshot `VersionVectors` locally for zero-download auto-GC.
pub trait SnapshotIndexStore: Send + Sync {
    fn upsert_snapshot_index_entry(&self, entry: &SnapshotIndexEntry) -> Result<(), TgTrunkError>;
    fn list_snapshot_index_entries(
        &self,
        channel_id: ChannelId,
    ) -> Result<Vec<SnapshotIndexEntry>, TgTrunkError>;
    fn delete_snapshot_index_entry(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<(), TgTrunkError>;
}

/// Wall-clock time port so conflict names and snapshot timestamps stay deterministic in tests.
pub trait Clock: Send + Sync {
    fn now_unix(&self) -> i64;
}

/// Thin-client control port talking to `tgtrunkd` over local IPC (or `FakeDaemonClient` in tests).
#[async_trait]
pub trait SyncDaemonClient: Send + Sync {
    async fn handshake(&self) -> Result<DaemonHandshake, TgTrunkError>;
    async fn status(&self) -> Result<DaemonStatus, TgTrunkError>;
    async fn list_bindings(&self) -> Result<Vec<BindingStatus>, TgTrunkError>;
    async fn list_cached_files_page(
        &self,
        binding_id: BindingId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<CachedFilePage, TgTrunkError>;
    async fn list_cached_files(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<CachedFileEntry>, TgTrunkError> {
        let mut cursor = None;
        let mut out = Vec::new();
        loop {
            let page = self.list_cached_files_page(binding_id, cursor, 500).await?;
            out.extend(page.entries);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(out),
            }
        }
    }
    async fn list_dismissed_counts(&self) -> Result<Vec<(BindingId, usize)>, TgTrunkError>;
    async fn get_ui_preferences(&self) -> Result<UiPreferences, TgTrunkError>;
    async fn subscribe_events(&self) -> Result<mpsc::Receiver<DaemonEvent>, TgTrunkError>;
    async fn sync_all(&self) -> Result<(), TgTrunkError>;
    async fn sync_all_user_requested(&self) -> Result<(), TgTrunkError>;
    async fn sync_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError>;
    async fn fetch_node(&self, binding_id: BindingId, node_id: NodeId) -> Result<(), TgTrunkError>;
    async fn pin_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
        pinned: bool,
    ) -> Result<(), TgTrunkError>;
    async fn dehydrate_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<(), TgTrunkError>;
    async fn rename_virtual_path(
        &self,
        from_binding: BindingId,
        to_binding: BindingId,
        node_id: NodeId,
        new_rel_path: RelPath,
    ) -> Result<(), TgTrunkError>;
    async fn delete_virtual_path(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<(), TgTrunkError>;
    async fn confirm_blocked_deletes(&self, binding_id: BindingId) -> Result<(), TgTrunkError>;
    async fn set_paused(&self, binding_id: BindingId, paused: bool) -> Result<(), TgTrunkError>;
    async fn set_all_paused(&self, paused: bool) -> Result<(), TgTrunkError>;
    async fn preview_binding(&self, draft: BindingDraft) -> Result<DryRunPreview, TgTrunkError>;
    async fn create_binding(&self, draft: BindingDraft) -> Result<SyncBinding, TgTrunkError>;
    async fn update_binding_rules(
        &self,
        binding_id: BindingId,
        mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<(), TgTrunkError>;
    async fn update_binding(
        &self,
        update: crate::types::BindingUpdate,
    ) -> Result<crate::types::BindingUpdateOutcome, TgTrunkError>;
    async fn list_remote_files(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<FileEntry>, TgTrunkError>;
    async fn list_blocked_delete_paths(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<RelPath>, TgTrunkError>;
    async fn resync_dismissed(&self, binding_id: BindingId) -> Result<(), TgTrunkError>;
    async fn remove_binding(&self, binding_id: BindingId) -> Result<bool, TgTrunkError>;
    async fn create_channel(&self, title: &str) -> Result<ChannelSummary, TgTrunkError>;
    async fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<(), TgTrunkError>;
    async fn set_autostart(&self, enabled: bool) -> Result<bool, TgTrunkError>;
    async fn clear_cache(&self) -> Result<u64, TgTrunkError>;
    async fn onboarding_submit_credentials(
        &self,
        api_id: i32,
        api_hash: &str,
    ) -> Result<(), TgTrunkError>;
    async fn onboarding_submit_phone(&self, phone: &str) -> Result<(), TgTrunkError>;
    async fn onboarding_submit_code(&self, code: &str) -> Result<(), TgTrunkError>;
    async fn onboarding_submit_password(&self, password: &str) -> Result<(), TgTrunkError>;
    async fn list_telegram_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError>;
    async fn sign_out(&self) -> Result<(), TgTrunkError>;
    async fn shutdown_for_update(&self) -> Result<(), TgTrunkError>;
}

/// In-process OS virtual-mount port hosted inside `tgtrunkd` (`cfapi`, `fuser`, macOS Finder tags).
#[async_trait]
pub trait VirtualDriveProvider: Send + Sync {
    async fn register_root(&self, cfg: &MountRootConfig) -> Result<(), TgTrunkError>;
    async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError>;
    async fn unregister_root(&self) -> Result<(), TgTrunkError>;
    async fn publish_entries(&self, entries: &[VirtualMountEntry]) -> Result<(), TgTrunkError>;
    async fn report_hydration_progress(
        &self,
        node_id: NodeId,
        done: u64,
        total: u64,
    ) -> Result<(), TgTrunkError>;
    async fn notify_entry_changed(&self, entry: &VirtualMountEntry) -> Result<(), TgTrunkError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync_dyn<T: Send + Sync + ?Sized>() {}

    #[test]
    fn port_traits_are_send_sync_and_dyn_compatible() {
        assert_send_sync_dyn::<dyn Transport>();
        assert_send_sync_dyn::<dyn MetadataStore>();
        assert_send_sync_dyn::<dyn LocalStore>();
        assert_send_sync_dyn::<dyn FileSystem>();
        assert_send_sync_dyn::<dyn SecretStore>();
        assert_send_sync_dyn::<dyn Clock>();
        assert_send_sync_dyn::<dyn WorkspaceStore>();
        assert_send_sync_dyn::<dyn SnapshotIndexStore>();
        assert_send_sync_dyn::<dyn SyncDaemonClient>();
    }
}
