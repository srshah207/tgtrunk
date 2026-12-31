//! `SqliteWorkspaceStore` and binding-scoped `SqliteBindingStore` over `local.db`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type};
use tgtrunk_model::{
    AppState, BindingId, ChannelId, ChannelRecord, DeletePolicy, DesktopNotifyMode, DeviceId,
    FileEntry, LocalStore, MessageId, NodeId, QueueJob, QueueJobId, QueueJobKind, RelPath,
    SyncBinding, SyncMode, TgTrunkError, ThemeAccent, ThemeBase, UiCorners, UiDensity,
    UiPreferences, WorkspaceStore, strip_verbatim_prefix,
};

use crate::sqlite_store::{
    clear_channel_pending_meta_conn, clear_channel_pending_meta_if_matches_conn,
    clear_local_dismissed_for_binding, clear_os_skipped_for_binding, complete_job_for_binding,
    delete_synced_file_for_binding, enqueue_job_for_binding, get_synced_file_by_node_for_binding,
    get_synced_file_by_path_for_binding, list_local_dismissed_for_binding,
    list_os_skipped_for_binding, list_pending_jobs_for_binding, list_synced_files_for_binding,
    load_channel_pending_meta_conn, lock_connection, mark_local_dismissed_for_binding,
    mark_os_skipped_for_binding, open_disk_connection, open_memory_connection, parse_from_sql,
    path_to_utf8, record_job_failure_for_binding, save_channel_pending_meta_conn, storage_err,
    upsert_synced_file_for_binding,
};

#[derive(Debug, PartialEq, Eq)]
enum PathRoot {
    Relative,
    PosixRoot,
    Unc,
    Drive(char),
}

#[derive(Debug, PartialEq, Eq)]
struct NormalizedPath {
    root: PathRoot,
    segments: Vec<String>,
}

/// Returns `true` when two local root paths are identical or ancestor/descendant of each other.
pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    let norm_a = normalize_path(a);
    let norm_b = normalize_path(b);
    if norm_a.root == PathRoot::Relative && norm_a.segments.is_empty() {
        return false;
    }
    if norm_b.root == PathRoot::Relative && norm_b.segments.is_empty() {
        return false;
    }
    norm_a.root == norm_b.root
        && (norm_a.segments.starts_with(&norm_b.segments)
            || norm_b.segments.starts_with(&norm_a.segments))
}

fn normalize_path(path: &Path) -> NormalizedPath {
    let stripped = strip_verbatim_prefix(path.to_path_buf());
    let unified = stripped.to_string_lossy().replace('\\', "/");

    let (root, rest) = if unified.starts_with("//") && !unified.starts_with("///") {
        (PathRoot::Unc, unified.trim_start_matches('/'))
    } else if unified.starts_with('/') {
        (PathRoot::PosixRoot, unified.trim_start_matches('/'))
    } else if has_drive_prefix(&unified) {
        let drive = unified.chars().next().map_or(' ', normalize_drive_case);
        (PathRoot::Drive(drive), unified[2..].trim_start_matches('/'))
    } else {
        (PathRoot::Relative, unified.as_str())
    };

    // UNC stores server and share as the first two segments, so clamp ".." there.
    let min_depth = match root {
        PathRoot::Unc => 2,
        PathRoot::Relative | PathRoot::PosixRoot | PathRoot::Drive(_) => 0,
    };
    let mut segments = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => match segments.last().map(String::as_str) {
                Some("..") => segments.push("..".to_owned()),
                Some(_) if segments.len() > min_depth => {
                    segments.pop();
                }
                None if root == PathRoot::Relative => segments.push("..".to_owned()),
                Some(_) | None => {}
            },
            _ => segments.push(normalize_segment_case(segment)),
        }
    }
    NormalizedPath { root, segments }
}

fn has_drive_prefix(unified: &str) -> bool {
    let bytes = unified.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/')
}

#[cfg(target_os = "windows")]
fn normalize_drive_case(drive: char) -> char {
    drive.to_ascii_lowercase()
}

#[cfg(target_os = "macos")]
fn normalize_drive_case(drive: char) -> char {
    drive
}

#[cfg(target_os = "linux")]
fn normalize_drive_case(drive: char) -> char {
    drive
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn normalize_drive_case(drive: char) -> char {
    drive
}

#[cfg(target_os = "windows")]
fn normalize_segment_case(segment: &str) -> String {
    segment.to_lowercase()
}

#[cfg(target_os = "macos")]
fn normalize_segment_case(segment: &str) -> String {
    segment.to_owned()
}

#[cfg(target_os = "linux")]
fn normalize_segment_case(segment: &str) -> String {
    segment.to_owned()
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn normalize_segment_case(segment: &str) -> String {
    segment.to_owned()
}

/// Multi-channel, multi-binding SQLite adapter backed by one shared `local.db` connection.
pub struct SqliteWorkspaceStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
}

impl SqliteWorkspaceStore {
    /// Opens or creates a persistent `local.db` on disk with WAL mode and foreign keys enabled.
    pub fn open(path: &Path) -> Result<Self, TgTrunkError> {
        Ok(Self {
            conn: Arc::new(Mutex::new(open_disk_connection(path)?)),
        })
    }

    /// Opens an isolated in-memory `local.db` for unit and integration tests.
    pub fn open_in_memory() -> Result<Self, TgTrunkError> {
        Ok(Self {
            conn: Arc::new(Mutex::new(open_memory_connection()?)),
        })
    }
}

impl WorkspaceStore for SqliteWorkspaceStore {
    fn load_device_id(&self) -> Result<Option<DeviceId>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        load_device_id_conn(&conn)
    }

    fn save_device_id(&self, device_id: DeviceId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "INSERT INTO app_state (singleton_id, device_id, last_snapshot_edit_date, paused)
             VALUES (1, ?1, 0, 0)
             ON CONFLICT(singleton_id) DO UPDATE SET device_id = excluded.device_id",
            params![device_id.to_string()],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn upsert_channel(&self, channel: &ChannelRecord) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        // Leave pending_meta untouched so checkpoint refreshes never wipe staged deltas.
        conn.execute(
            "INSERT INTO channels (
                channel_id, title, checkpoint_msg_id, last_loro_vv,
                last_snapshot_edit_date, last_seen_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(channel_id) DO UPDATE SET
                title = excluded.title,
                checkpoint_msg_id = excluded.checkpoint_msg_id,
                last_loro_vv = excluded.last_loro_vv,
                last_snapshot_edit_date = excluded.last_snapshot_edit_date,
                last_seen_at = excluded.last_seen_at",
            params![
                channel.channel_id.get(),
                channel.title,
                channel.checkpoint_msg_id.map(MessageId::get),
                channel.last_loro_vv,
                channel.last_snapshot_edit_date,
                channel.last_seen_at,
            ],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn get_channel(&self, channel_id: ChannelId) -> Result<Option<ChannelRecord>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.query_row(
            "SELECT channel_id, title, checkpoint_msg_id, last_loro_vv,
                    last_snapshot_edit_date, last_seen_at
             FROM channels WHERE channel_id = ?1",
            params![channel_id.get()],
            row_to_channel,
        )
        .optional()
        .map_err(storage_err)
    }

    fn list_channels(&self) -> Result<Vec<ChannelRecord>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT channel_id, title, checkpoint_msg_id, last_loro_vv,
                        last_snapshot_edit_date, last_seen_at
                 FROM channels ORDER BY title COLLATE NOCASE ASC, channel_id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt.query_map([], row_to_channel).map_err(storage_err)?;
        let mut channels = Vec::new();
        for row in rows {
            channels.push(row.map_err(storage_err)?);
        }
        Ok(channels)
    }

    fn update_channel_title(
        &self,
        channel_id: ChannelId,
        title: &str,
        seen_at: i64,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "UPDATE channels SET title = ?2, last_seen_at = ?3 WHERE channel_id = ?1",
            params![channel_id.get(), title, seen_at],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn delete_channel_if_unreferenced(&self, channel_id: ChannelId) -> Result<bool, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let deleted = conn
            .execute(
                "DELETE FROM channels
                 WHERE channel_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM sync_bindings WHERE channel_id = ?1)",
                params![channel_id.get()],
            )
            .map_err(storage_err)?;
        Ok(deleted > 0)
    }

    fn save_channel_pending_meta(
        &self,
        channel_id: ChannelId,
        bytes: &[u8],
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        save_channel_pending_meta_conn(&conn, channel_id, bytes)
    }

    fn load_channel_pending_meta(
        &self,
        channel_id: ChannelId,
    ) -> Result<Option<Vec<u8>>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        load_channel_pending_meta_conn(&conn, channel_id)
    }

    fn clear_channel_pending_meta(&self, channel_id: ChannelId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        clear_channel_pending_meta_conn(&conn, channel_id)
    }

    fn create_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
        let local_root = binding
            .local_root
            .as_deref()
            .map(path_to_utf8)
            .transpose()?;
        let remote_prefix = binding.remote_prefix.as_ref().map(RelPath::as_str);
        let remote_prefix_norm = remote_prefix.unwrap_or("");
        let mut conn = lock_connection(&self.conn)?;
        // IMMEDIATE acquires the write lock before checking overlaps across connections.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;

        ensure_no_overlap(
            &tx,
            binding.channel_id,
            binding.local_root.as_deref(),
            remote_prefix_norm,
            None,
        )?;
        tx.execute(
            "INSERT INTO sync_bindings (
                binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
                sync_mode, delete_policy, paused, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                binding.binding_id.to_string(),
                binding.channel_id.get(),
                local_root,
                remote_prefix,
                remote_prefix_norm,
                sync_mode_to_str(binding.sync_mode),
                delete_policy_to_str(binding.delete_policy),
                binding.paused,
                binding.created_at,
            ],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(())
    }

    fn promote_root_and_create_binding(
        &self,
        existing_id: BindingId,
        existing_new_prefix: &RelPath,
        new_binding: &SyncBinding,
    ) -> Result<(), TgTrunkError> {
        let new_local_root = new_binding
            .local_root
            .as_deref()
            .map(path_to_utf8)
            .transpose()?;
        let new_prefix = new_binding.remote_prefix.as_ref().map(RelPath::as_str);
        let new_prefix_norm = new_prefix.unwrap_or("");
        let mut conn = lock_connection(&self.conn)?;
        // IMMEDIATE serializes promotion + insert so no concurrent writer grabs the old root slot.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;

        let existing_row: Option<(i64, Option<String>, String)> = tx
            .query_row(
                "SELECT channel_id, local_root, remote_prefix_norm
                 FROM sync_bindings WHERE binding_id = ?1",
                params![existing_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(storage_err)?;
        let Some((ex_cid, ex_root_raw, ex_prefix_norm)) = existing_row else {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{existing_id}' not found"
            )));
        };
        if ex_cid != new_binding.channel_id.get() || !ex_prefix_norm.is_empty() {
            return Err(TgTrunkError::InvalidState(format!(
                "binding '{existing_id}' is not a root binding on channel {}",
                new_binding.channel_id
            )));
        }
        ensure_no_overlap(
            &tx,
            new_binding.channel_id,
            ex_root_raw.as_deref().map(Path::new),
            existing_new_prefix.as_str(),
            Some(existing_id),
        )?;
        tx.execute(
            "UPDATE sync_bindings
             SET remote_prefix = ?2, remote_prefix_norm = ?2
             WHERE binding_id = ?1",
            params![existing_id.to_string(), existing_new_prefix.as_str()],
        )
        .map_err(storage_err)?;
        ensure_no_overlap(
            &tx,
            new_binding.channel_id,
            new_binding.local_root.as_deref(),
            new_prefix_norm,
            None,
        )?;
        tx.execute(
            "INSERT INTO sync_bindings (
                binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
                sync_mode, delete_policy, paused, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new_binding.binding_id.to_string(),
                new_binding.channel_id.get(),
                new_local_root,
                new_prefix,
                new_prefix_norm,
                sync_mode_to_str(new_binding.sync_mode),
                delete_policy_to_str(new_binding.delete_policy),
                new_binding.paused,
                new_binding.created_at,
            ],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(())
    }

    fn update_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
        let local_root = binding
            .local_root
            .as_deref()
            .map(path_to_utf8)
            .transpose()?;
        let remote_prefix = binding.remote_prefix.as_ref().map(RelPath::as_str);
        let remote_prefix_norm = remote_prefix.unwrap_or("");
        let mut conn = lock_connection(&self.conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;

        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_bindings WHERE binding_id = ?1)",
                params![binding.binding_id.to_string()],
                |r| r.get(0),
            )
            .map_err(storage_err)?;
        if !exists {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{}' not found",
                binding.binding_id
            )));
        }
        ensure_no_overlap(
            &tx,
            binding.channel_id,
            binding.local_root.as_deref(),
            remote_prefix_norm,
            Some(binding.binding_id),
        )?;
        let updated = tx
            .execute(
                "UPDATE sync_bindings
                 SET channel_id = ?2,
                     local_root = ?3,
                     remote_prefix = ?4,
                     remote_prefix_norm = ?5,
                     sync_mode = ?6,
                     delete_policy = ?7,
                     paused = ?8,
                     created_at = ?9
                 WHERE binding_id = ?1",
                params![
                    binding.binding_id.to_string(),
                    binding.channel_id.get(),
                    local_root,
                    remote_prefix,
                    remote_prefix_norm,
                    sync_mode_to_str(binding.sync_mode),
                    delete_policy_to_str(binding.delete_policy),
                    binding.paused,
                    binding.created_at,
                ],
            )
            .map_err(storage_err)?;
        if updated == 0 {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{}' not found",
                binding.binding_id
            )));
        }
        tx.commit().map_err(storage_err)?;
        Ok(())
    }

    fn get_binding(&self, binding_id: BindingId) -> Result<Option<SyncBinding>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.query_row(
            "SELECT binding_id, channel_id, local_root, remote_prefix,
                    sync_mode, delete_policy, paused, created_at
             FROM sync_bindings WHERE binding_id = ?1",
            params![binding_id.to_string()],
            row_to_binding,
        )
        .optional()
        .map_err(storage_err)
    }

    fn list_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT binding_id, channel_id, local_root, remote_prefix,
                        sync_mode, delete_policy, paused, created_at
                 FROM sync_bindings WHERE local_root IS NOT NULL ORDER BY created_at ASC, binding_id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt.query_map([], row_to_binding).map_err(storage_err)?;
        let mut bindings = Vec::new();
        for row in rows {
            bindings.push(row.map_err(storage_err)?);
        }
        Ok(bindings)
    }

    fn list_mount_only_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        crate::mount_store::list_mount_only_bindings_conn(&conn)
    }

    fn delete_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "DELETE FROM sync_bindings WHERE binding_id = ?1",
            params![binding_id.to_string()],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore> {
        Arc::new(SqliteBindingStore {
            conn: Arc::clone(&self.conn),
            binding_id,
        })
    }

    fn load_ui_preferences(&self) -> Result<UiPreferences, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        Ok(conn
            .query_row(
                "SELECT theme, accent, density, corners, default_delete_policy,
                        last_seen_version, pending_release_notes, previous_version,
                        start_at_login, keep_old_versions, desktop_notify_mode,
                        default_sync_mode, developer_mode, parallel_transfers
                 FROM ui_preferences WHERE singleton_id = 1",
                [],
                row_to_ui_preferences,
            )
            .optional()
            .map_err(storage_err)?
            .unwrap_or_default())
    }

    fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "INSERT INTO ui_preferences (
                singleton_id, theme, accent, density, corners, default_delete_policy,
                last_seen_version, pending_release_notes, previous_version,
                start_at_login, keep_old_versions, desktop_notify_mode,
                default_sync_mode, developer_mode, parallel_transfers
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(singleton_id) DO UPDATE SET
                theme = excluded.theme,
                accent = excluded.accent,
                density = excluded.density,
                corners = excluded.corners,
                default_delete_policy = excluded.default_delete_policy,
                last_seen_version = excluded.last_seen_version,
                pending_release_notes = excluded.pending_release_notes,
                previous_version = excluded.previous_version,
                start_at_login = excluded.start_at_login,
                keep_old_versions = excluded.keep_old_versions,
                desktop_notify_mode = excluded.desktop_notify_mode,
                default_sync_mode = excluded.default_sync_mode,
                developer_mode = excluded.developer_mode,
                parallel_transfers = excluded.parallel_transfers",
            params![
                prefs.theme.as_str(),
                prefs.accent.as_str(),
                prefs.density.as_str(),
                prefs.corners.as_str(),
                delete_policy_to_str(prefs.default_delete_policy),
                prefs.last_seen_version,
                prefs.pending_release_notes,
                prefs.previous_version,
                i64::from(prefs.start_at_login),
                i64::from(prefs.keep_old_versions),
                prefs.desktop_notify_mode.as_str(),
                sync_mode_to_str(prefs.default_sync_mode),
                i64::from(prefs.developer_mode),
                i64::try_from(prefs.parallel_transfers).unwrap_or(2),
            ],
        )
        .map_err(storage_err)?;
        Ok(())
    }
}

/// `LocalStore` view strictly scoped to one `binding_id` on the shared `local.db` connection.
pub struct SqliteBindingStore {
    conn: Arc<Mutex<Connection>>,
    binding_id: BindingId,
}

impl SqliteBindingStore {
    fn channel_id_for_binding(&self, conn: &Connection) -> Result<Option<ChannelId>, TgTrunkError> {
        conn.query_row(
            "SELECT channel_id FROM sync_bindings WHERE binding_id = ?1",
            params![self.binding_id.to_string()],
            |row| Ok(ChannelId::new(row.get::<_, i64>(0)?)),
        )
        .optional()
        .map_err(storage_err)
    }
}

impl LocalStore for SqliteBindingStore {
    fn upsert_synced_file(&self, entry: &FileEntry) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        upsert_synced_file_for_binding(&conn, &self.binding_id, entry)
    }

    fn get_synced_file_by_path(
        &self,
        rel_path: &RelPath,
    ) -> Result<Option<FileEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        get_synced_file_by_path_for_binding(&conn, &self.binding_id, rel_path)
    }

    fn get_synced_file_by_node(&self, node_id: &NodeId) -> Result<Option<FileEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        get_synced_file_by_node_for_binding(&conn, &self.binding_id, node_id)
    }

    fn delete_synced_file(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        delete_synced_file_for_binding(&conn, &self.binding_id, node_id)
    }

    fn list_synced_files(&self) -> Result<Vec<FileEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        list_synced_files_for_binding(&conn, &self.binding_id)
    }

    fn enqueue_job(
        &self,
        kind: QueueJobKind,
        node_id: Option<NodeId>,
        rel_path: &RelPath,
        target_msg_id: Option<MessageId>,
    ) -> Result<QueueJobId, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        enqueue_job_for_binding(
            &conn,
            &self.binding_id,
            kind,
            node_id,
            rel_path,
            target_msg_id,
        )
    }

    fn list_pending_jobs(&self) -> Result<Vec<QueueJob>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        list_pending_jobs_for_binding(&conn, &self.binding_id)
    }

    fn record_job_failure(&self, job_id: QueueJobId, error: &str) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        record_job_failure_for_binding(&conn, &self.binding_id, job_id, error)
    }

    fn complete_job(&self, job_id: QueueJobId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        complete_job_for_binding(&conn, &self.binding_id, job_id)
    }

    fn load_app_state(&self) -> Result<Option<AppState>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(device_id) = load_device_id_conn(&conn)? else {
            return Ok(None);
        };
        conn.query_row(
            "SELECT sb.channel_id, sb.local_root, c.checkpoint_msg_id, c.last_loro_vv,
                    c.last_snapshot_edit_date, sb.paused
             FROM sync_bindings sb
             JOIN channels c ON c.channel_id = sb.channel_id
             WHERE sb.binding_id = ?1",
            params![self.binding_id.to_string()],
            |row| {
                let channel_id: i64 = row.get(0)?;
                let local_root: Option<String> = row.get(1)?;
                let checkpoint_msg_id: Option<i64> = row.get(2)?;
                let last_loro_vv: Option<Vec<u8>> = row.get(3)?;
                let last_snapshot_edit_date: i64 = row.get(4)?;
                let paused: bool = row.get(5)?;
                Ok(AppState {
                    device_id,
                    channel_id: Some(ChannelId::new(channel_id)),
                    sync_root: local_root.filter(|s| !s.is_empty()).map(PathBuf::from),
                    checkpoint_msg_id: checkpoint_msg_id.map(MessageId::new),
                    last_loro_vv,
                    last_snapshot_edit_date,
                    paused,
                })
            },
        )
        .optional()
        .map_err(storage_err)
    }

    fn save_app_state(&self, state: &AppState) -> Result<(), TgTrunkError> {
        let mut conn = lock_connection(&self.conn)?;
        // Acquire the write lock before reading channel_id to avoid WAL upgrade SQLITE_BUSY.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        let Some(channel_id) = self.channel_id_for_binding(&tx)? else {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{}' not found",
                self.binding_id
            )));
        };
        // Only initialize app_state if absent so one binding never overwrites another's columns.
        tx.execute(
            "INSERT OR IGNORE INTO app_state (
                singleton_id, device_id, last_snapshot_edit_date, paused
             ) VALUES (1, ?1, 0, 0)",
            params![state.device_id.to_string()],
        )
        .map_err(storage_err)?;
        tx.execute(
            "UPDATE channels
             SET checkpoint_msg_id = ?2,
                 last_loro_vv = ?3,
                 last_snapshot_edit_date = ?4
             WHERE channel_id = ?1",
            params![
                channel_id.get(),
                state.checkpoint_msg_id.map(MessageId::get),
                state.last_loro_vv,
                state.last_snapshot_edit_date,
            ],
        )
        .map_err(storage_err)?;
        tx.execute(
            "UPDATE sync_bindings SET paused = ?2 WHERE binding_id = ?1",
            params![self.binding_id.to_string(), state.paused],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(())
    }

    fn save_pending_meta(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = self.channel_id_for_binding(&conn)? else {
            return Err(TgTrunkError::NotFound(format!(
                "binding '{}' not found",
                self.binding_id
            )));
        };
        save_channel_pending_meta_conn(&conn, channel_id, bytes)
    }

    fn load_pending_meta(&self) -> Result<Option<Vec<u8>>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = self.channel_id_for_binding(&conn)? else {
            return Ok(None);
        };
        load_channel_pending_meta_conn(&conn, channel_id)
    }

    fn clear_pending_meta(&self) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = self.channel_id_for_binding(&conn)? else {
            return Ok(());
        };
        clear_channel_pending_meta_conn(&conn, channel_id)
    }

    fn clear_pending_meta_if_matches(&self, expected: &[u8]) -> Result<bool, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = self.channel_id_for_binding(&conn)? else {
            return Ok(false);
        };
        clear_channel_pending_meta_if_matches_conn(&conn, channel_id, expected)
    }

    fn mark_os_skipped(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
        reason: &str,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        mark_os_skipped_for_binding(&conn, &self.binding_id, node_id, rel_path, reason)
    }

    fn clear_os_skipped(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        clear_os_skipped_for_binding(&conn, &self.binding_id, node_id)
    }

    fn list_os_skipped(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        list_os_skipped_for_binding(&conn, &self.binding_id)
    }

    fn mark_local_dismissed(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        mark_local_dismissed_for_binding(&conn, &self.binding_id, node_id, rel_path)
    }

    fn clear_local_dismissed(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        clear_local_dismissed_for_binding(&conn, &self.binding_id, node_id)
    }

    fn list_local_dismissed(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        list_local_dismissed_for_binding(&conn, &self.binding_id)
    }
}

fn load_device_id_conn(conn: &Connection) -> Result<Option<DeviceId>, TgTrunkError> {
    conn.query_row(
        "SELECT device_id FROM app_state WHERE singleton_id = 1",
        [],
        |row| {
            let raw: String = row.get(0)?;
            parse_from_sql::<DeviceId>(&raw, 0)
        },
    )
    .optional()
    .map_err(storage_err)
}

pub(crate) fn ensure_no_overlap(
    conn: &Connection,
    channel_id: ChannelId,
    candidate_root: Option<&Path>,
    candidate_prefix_norm: &str,
    exclude_binding_id: Option<BindingId>,
) -> Result<(), TgTrunkError> {
    let mut stmt = conn
        .prepare(
            "SELECT binding_id, local_root, remote_prefix_norm
             FROM sync_bindings
             WHERE channel_id = ?1",
        )
        .map_err(storage_err)?;
    let rows = stmt
        .query_map(params![channel_id.get()], |row| {
            let raw_id: String = row.get(0)?;
            let raw_root: Option<String> = row.get(1)?;
            let raw_prefix: String = row.get(2)?;
            Ok((
                parse_from_sql::<BindingId>(&raw_id, 0)?,
                raw_root,
                raw_prefix,
            ))
        })
        .map_err(storage_err)?;

    for row in rows {
        let (existing_id, existing_root, existing_prefix) = row.map_err(storage_err)?;
        if exclude_binding_id == Some(existing_id) {
            continue;
        }
        if remote_prefixes_overlap(candidate_prefix_norm, &existing_prefix) {
            return Err(TgTrunkError::InvalidState(format!(
                "channel subtree '/{candidate_prefix_norm}' overlaps existing binding subtree '/{existing_prefix}'"
            )));
        }
        if let (Some(candidate), Some(existing)) = (candidate_root, existing_root.as_deref())
            && paths_overlap(candidate, Path::new(existing))
        {
            return Err(TgTrunkError::InvalidState(format!(
                "folder '{}' overlaps with existing folder '{existing}' on the same channel",
                candidate.display()
            )));
        }
    }
    Ok(())
}

/// Returns `true` when two normalized POSIX prefixes are equal or ancestor/descendant.
fn remote_prefixes_overlap(a: &str, b: &str) -> bool {
    let a = a.trim_matches('/');
    let b = b.trim_matches('/');
    if a.is_empty() || b.is_empty() || a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.len() > short.len()
        && long.as_bytes()[short.len()] == b'/'
        && long[..short.len()].eq_ignore_ascii_case(short)
}

fn row_to_channel(row: &Row<'_>) -> rusqlite::Result<ChannelRecord> {
    let raw_channel_id: i64 = row.get(0)?;
    let title: String = row.get(1)?;
    let raw_checkpoint_msg_id: Option<i64> = row.get(2)?;
    let last_loro_vv: Option<Vec<u8>> = row.get(3)?;
    let last_snapshot_edit_date: i64 = row.get(4)?;
    let last_seen_at: Option<i64> = row.get(5)?;
    Ok(ChannelRecord {
        channel_id: ChannelId::new(raw_channel_id),
        title,
        checkpoint_msg_id: raw_checkpoint_msg_id.map(MessageId::new),
        last_loro_vv,
        last_snapshot_edit_date,
        last_seen_at,
    })
}

pub(crate) fn row_to_binding(row: &Row<'_>) -> rusqlite::Result<SyncBinding> {
    let raw_binding_id: String = row.get(0)?;
    let raw_channel_id: i64 = row.get(1)?;
    let raw_local_root: Option<String> = row.get(2)?;
    let raw_remote_prefix: Option<String> = row.get(3)?;
    let raw_sync_mode: String = row.get(4)?;
    let raw_delete_policy: String = row.get(5)?;
    let paused: bool = row.get(6)?;
    let created_at: i64 = row.get(7)?;

    let remote_prefix = raw_remote_prefix
        .as_deref()
        .map(|raw| parse_from_sql::<RelPath>(raw, 3))
        .transpose()?;
    let sync_mode = str_to_sync_mode(&raw_sync_mode).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            Type::Text,
            format!("unknown sync mode '{raw_sync_mode}'").into(),
        )
    })?;
    let delete_policy = str_to_delete_policy(&raw_delete_policy).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            Type::Text,
            format!("unknown delete policy '{raw_delete_policy}'").into(),
        )
    })?;

    Ok(SyncBinding {
        binding_id: parse_from_sql(&raw_binding_id, 0)?,
        channel_id: ChannelId::new(raw_channel_id),
        local_root: raw_local_root.map(PathBuf::from),
        remote_prefix,
        sync_mode,
        delete_policy,
        paused,
        created_at,
    })
}

fn row_to_ui_preferences(row: &Row<'_>) -> rusqlite::Result<UiPreferences> {
    let raw_theme: String = row.get(0)?;
    let raw_accent: String = row.get(1)?;
    let raw_density: String = row.get(2)?;
    let raw_corners: String = row.get(3)?;
    let raw_delete_policy: String = row.get(4)?;
    let last_seen_version: Option<String> = row.get(5)?;
    let pending_release_notes: Option<String> = row.get(6)?;
    let previous_version: Option<String> = row.get(7)?;
    let start_at_login: i64 = row.get(8)?;
    let keep_old_versions: i64 = row.get(9)?;
    let raw_notify_mode: String = row.get(10)?;
    let raw_default_sync_mode: String = row.get(11)?;
    let developer_mode: i64 = row.get(12)?;
    let parallel_transfers: i64 = row.get(13)?;

    let delete_policy = str_to_delete_policy(&raw_delete_policy).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            Type::Text,
            format!("unknown delete policy '{raw_delete_policy}'").into(),
        )
    })?;
    let default_sync_mode = str_to_sync_mode(&raw_default_sync_mode).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            11,
            Type::Text,
            format!("unknown sync mode '{raw_default_sync_mode}'").into(),
        )
    })?;

    Ok(UiPreferences {
        theme: parse_from_sql::<ThemeBase>(&raw_theme, 0)?,
        accent: parse_from_sql::<ThemeAccent>(&raw_accent, 1)?,
        density: parse_from_sql::<UiDensity>(&raw_density, 2)?,
        corners: parse_from_sql::<UiCorners>(&raw_corners, 3)?,
        default_delete_policy: delete_policy,
        last_seen_version,
        pending_release_notes,
        previous_version,
        start_at_login: start_at_login != 0,
        keep_old_versions: keep_old_versions != 0,
        desktop_notify_mode: parse_from_sql::<DesktopNotifyMode>(&raw_notify_mode, 10)?,
        default_sync_mode,
        developer_mode: developer_mode != 0,
        parallel_transfers: usize::try_from(parallel_transfers).unwrap_or(2).max(1),
    })
}

pub(crate) const fn sync_mode_to_str(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "mirror",
        SyncMode::OnDemand => "on_demand",
    }
}

pub(crate) fn str_to_sync_mode(raw: &str) -> Option<SyncMode> {
    match raw {
        "mirror" => Some(SyncMode::Mirror),
        "on_demand" => Some(SyncMode::OnDemand),
        _ => None,
    }
}

pub(crate) const fn delete_policy_to_str(policy: DeletePolicy) -> &'static str {
    match policy {
        DeletePolicy::Mirror => "mirror",
        DeletePolicy::KeepRemote => "keep_remote",
    }
}

pub(crate) fn str_to_delete_policy(raw: &str) -> Option<DeletePolicy> {
    match raw {
        "mirror" => Some(DeletePolicy::Mirror),
        "keep_remote" => Some(DeletePolicy::KeepRemote),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sha256() -> tgtrunk_model::Sha256Hex {
        tgtrunk_model::Sha256Hex::parse(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        )
        .expect("valid sha256")
    }

    fn sample_channel(id: i64, title: &str) -> ChannelRecord {
        ChannelRecord {
            channel_id: ChannelId::new(id),
            title: title.to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1_700_000_000),
        }
    }

    fn sample_binding(
        channel_id: i64,
        local_root: &str,
        remote_prefix: Option<&str>,
    ) -> SyncBinding {
        SyncBinding {
            binding_id: BindingId::new(),
            channel_id: ChannelId::new(channel_id),
            local_root: Some(PathBuf::from(local_root)),
            remote_prefix: remote_prefix.map(|p| RelPath::parse(p).expect("valid prefix")),
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 1_700_000_000,
        }
    }

    #[test]
    fn binding_store_isolates_two_bindings_on_same_folder_and_channel() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        ws.save_device_id(DeviceId::new()).expect("save device id");
        ws.upsert_channel(&sample_channel(-1001, "Personal"))
            .expect("upsert ch 1");
        ws.upsert_channel(&sample_channel(-1002, "Family"))
            .expect("upsert ch 2");

        let b1 = sample_binding(-1001, r"D:\Photos", None);
        let b2 = sample_binding(-1002, r"D:\Photos", None);
        ws.create_binding(&b1).expect("create b1");
        ws.create_binding(&b2).expect("create b2");

        let s1 = ws.binding_store(b1.binding_id);
        let s2 = ws.binding_store(b2.binding_id);

        let shared_node = NodeId::new();
        let rel = RelPath::parse("trips/beach.jpg").expect("valid rel");
        let entry1 = FileEntry {
            node_id: shared_node,
            rel_path: rel.clone(),
            name: "beach.jpg".to_owned(),
            size: 100,
            mtime: 10,
            sha256: sample_sha256(),
            msg_id: Some(MessageId::new(1)),
            remote_file_id: Some("rf_1".to_owned()),
            device_id: DeviceId::new(),
        };
        let mut entry2 = entry1.clone();
        entry2.msg_id = Some(MessageId::new(2));
        entry2.remote_file_id = Some("rf_2".to_owned());

        s1.upsert_synced_file(&entry1).expect("upsert in b1");
        s2.upsert_synced_file(&entry2).expect("upsert in b2");

        assert_eq!(
            s1.get_synced_file_by_node(&shared_node)
                .expect("get b1")
                .expect("b1 exists")
                .msg_id,
            Some(MessageId::new(1))
        );
        assert_eq!(
            s2.get_synced_file_by_path(&rel)
                .expect("get b2")
                .expect("b2 exists")
                .msg_id,
            Some(MessageId::new(2))
        );

        s1.delete_synced_file(&shared_node).expect("delete in b1");
        assert_eq!(
            s1.list_synced_files().expect("list b1"),
            [] as [tgtrunk_model::FileEntry; 0]
        );
        assert_eq!(s2.list_synced_files().expect("list b2").len(), 1);

        let j1 = s1
            .enqueue_job(QueueJobKind::Upload, Some(shared_node), &rel, None)
            .expect("enqueue b1");
        let j2 = s2
            .enqueue_job(QueueJobKind::DeleteRemote, Some(shared_node), &rel, None)
            .expect("enqueue b2");
        assert_eq!(s1.list_pending_jobs().expect("jobs b1").len(), 1);
        assert_eq!(s2.list_pending_jobs().expect("jobs b2").len(), 1);
        s1.complete_job(j2).expect("cross-binding complete ignored");
        assert_eq!(s2.list_pending_jobs().expect("jobs b2 intact").len(), 1);
        s1.record_job_failure(j2, "wrong binding")
            .expect("cross-binding failure ignored");
        assert_eq!(
            s2.list_pending_jobs().expect("jobs b2 untouched")[0].attempts,
            0
        );
        s1.complete_job(j1).expect("complete b1");
        assert_eq!(
            s1.list_pending_jobs().expect("jobs b1 empty"),
            [] as [tgtrunk_model::QueueJob; 0]
        );

        s1.mark_os_skipped(&shared_node, &rel, "invalid")
            .expect("skip b1");
        assert!(
            s1.list_os_skipped()
                .expect("skips b1")
                .contains(&shared_node)
        );
        assert!(s2.list_os_skipped().expect("skips b2 empty").is_empty());

        s2.mark_local_dismissed(&shared_node, &rel)
            .expect("dismiss b2");
        assert!(
            s1.list_local_dismissed()
                .expect("dismissed b1 empty")
                .is_empty()
        );
        assert!(
            s2.list_local_dismissed()
                .expect("dismissed b2")
                .contains(&shared_node)
        );
    }

    #[test]
    fn create_binding_rejects_overlapping_local_root_for_same_channel() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        ws.upsert_channel(&sample_channel(-1001, "Photos"))
            .expect("upsert ch 1");
        ws.upsert_channel(&sample_channel(-1002, "Backup"))
            .expect("upsert ch 2");

        let base = sample_binding(-1001, r"D:\Photos", Some("Photos"));
        ws.create_binding(&base).expect("create base binding");

        // Same channel: equal, trailing slash, child, parent, mixed separators.
        for overlapping in [
            r"D:\Photos",
            r"D:\Photos\",
            "D:/Photos/",
            r"D:\Photos\Trips",
            r"D:\",
        ] {
            let candidate = sample_binding(-1001, overlapping, Some("Other"));
            assert!(
                ws.create_binding(&candidate).is_err(),
                "expected overlap rejection for {overlapping:?}"
            );
        }

        // Windows-only: case-insensitive and verbatim prefix variants.
        #[cfg(target_os = "windows")]
        for win_overlapping in [r"d:\photos\trips", r"\\?\D:\Photos", r"\\?\d:\PHOTOS\2026"] {
            let candidate = sample_binding(-1001, win_overlapping, Some("WinOther"));
            assert!(
                ws.create_binding(&candidate).is_err(),
                "expected Windows overlap rejection for {win_overlapping:?}"
            );
            assert!(paths_overlap(
                Path::new(r"D:\Photos"),
                Path::new(win_overlapping)
            ));
        }

        // Sibling with shared string prefix and distinct channel subtree must stay allowed.
        let sibling = sample_binding(-1001, r"D:\Photos2", Some("Archive"));
        ws.create_binding(&sibling)
            .expect("sibling folder must not overlap");
        assert!(!paths_overlap(
            Path::new(r"D:\Photos"),
            Path::new(r"D:\Photos2")
        ));

        // Nested remote prefix on the same channel must be rejected.
        let nested_prefix = sample_binding(-1001, r"D:\Photos3", Some("Photos/Trips"));
        assert!(
            ws.create_binding(&nested_prefix).is_err(),
            "subtree 'Photos' overlaps nested subtree 'Photos/Trips'"
        );

        // Different channel targeting the same local folder is allowed.
        let other_channel = sample_binding(-1002, r"D:\Photos", None);
        ws.create_binding(&other_channel)
            .expect("same folder on different channel must succeed");
    }

    #[test]
    fn update_binding_rejects_overlap_and_allows_self_edit() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        ws.upsert_channel(&sample_channel(-1001, "Photos"))
            .expect("upsert ch");

        let mut b1 = sample_binding(-1001, r"D:\Photos", Some("Photos"));
        let b2 = sample_binding(-1001, r"D:\Videos", Some("Videos"));
        ws.create_binding(&b1).expect("create b1");
        ws.create_binding(&b2).expect("create b2");

        b1.delete_policy = DeletePolicy::Mirror;
        b1.sync_mode = SyncMode::OnDemand;
        b1.paused = true;
        b1.remote_prefix = Some(RelPath::parse("2026").expect("valid prefix"));
        ws.update_binding(&b1).expect("self-edit must succeed");
        assert_eq!(ws.get_binding(b1.binding_id).expect("get b1"), Some(b1));

        let mut bad = b2.clone();
        bad.local_root = Some(PathBuf::from(r"D:\Photos\Clips"));
        assert!(
            ws.update_binding(&bad).is_err(),
            "updating into overlapping root must fail"
        );
        assert_eq!(
            ws.get_binding(b2.binding_id)
                .expect("get b2")
                .expect("b2 exists")
                .local_root,
            Some(PathBuf::from(r"D:\Videos"))
        );

        let missing = sample_binding(-1001, r"D:\Missing", None);
        assert!(matches!(
            ws.update_binding(&missing),
            Err(TgTrunkError::NotFound(_))
        ));
    }

    #[test]
    fn delete_binding_drops_orphaned_channel_only_when_unreferenced() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        let ch = sample_channel(-1001, "Courses");
        ws.upsert_channel(&ch).expect("upsert channel");

        let b1 = sample_binding(-1001, r"D:\Courses\Math", Some("Math"));
        let b2 = sample_binding(-1001, r"D:\Courses\Algo", Some("Algo"));
        ws.create_binding(&b1).expect("create b1");
        ws.create_binding(&b2).expect("create b2");

        let rel = RelPath::parse("lesson1.pdf").expect("valid rel");
        ws.binding_store(b1.binding_id)
            .enqueue_job(QueueJobKind::Upload, None, &rel, None)
            .expect("enqueue b1");
        ws.binding_store(b2.binding_id)
            .enqueue_job(QueueJobKind::Upload, None, &rel, None)
            .expect("enqueue b2");

        ws.delete_binding(b1.binding_id).expect("delete b1");
        assert!(
            !ws.delete_channel_if_unreferenced(ch.channel_id)
                .expect("check unreferenced")
        );
        assert!(ws.get_channel(ch.channel_id).expect("get ch").is_some());
        assert_eq!(
            ws.binding_store(b2.binding_id)
                .list_pending_jobs()
                .expect("jobs b2")
                .len(),
            1
        );

        ws.delete_binding(b2.binding_id).expect("delete b2");
        assert!(
            ws.delete_channel_if_unreferenced(ch.channel_id)
                .expect("delete orphaned channel")
        );
        assert_eq!(ws.get_channel(ch.channel_id).expect("get deleted ch"), None);
    }

    #[test]
    fn channel_crud_title_update_and_pending_meta_isolation() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        assert_eq!(ws.load_device_id().expect("initial device id"), None);

        let dev = DeviceId::new();
        ws.save_device_id(dev).expect("save device id");
        assert_eq!(ws.load_device_id().expect("load device id"), Some(dev));

        let mut ch = sample_channel(-1001, "Initial");
        ch.checkpoint_msg_id = Some(MessageId::new(12));
        ch.last_loro_vv = Some(vec![1, 2]);
        ch.last_snapshot_edit_date = 100;
        ws.upsert_channel(&ch).expect("upsert channel");

        ws.save_channel_pending_meta(ch.channel_id, b"delta-1")
            .expect("save pending meta");
        assert_eq!(
            ws.load_channel_pending_meta(ch.channel_id)
                .expect("load pending meta"),
            Some(b"delta-1".to_vec())
        );

        // Upserting checkpoint metadata must preserve pending_meta bytes.
        ch.checkpoint_msg_id = Some(MessageId::new(15));
        ws.upsert_channel(&ch).expect("re-upsert channel");
        assert_eq!(
            ws.load_channel_pending_meta(ch.channel_id)
                .expect("pending meta preserved"),
            Some(b"delta-1".to_vec())
        );

        ws.update_channel_title(ch.channel_id, "Renamed", 2_000_000_000)
            .expect("update title");
        let loaded = ws
            .get_channel(ch.channel_id)
            .expect("get channel")
            .expect("channel exists");
        assert_eq!(loaded.title, "Renamed");
        assert_eq!(loaded.last_seen_at, Some(2_000_000_000));
        assert_eq!(loaded.checkpoint_msg_id, Some(MessageId::new(15)));

        ws.clear_channel_pending_meta(ch.channel_id)
            .expect("clear pending meta");
        assert_eq!(
            ws.load_channel_pending_meta(ch.channel_id)
                .expect("pending meta cleared"),
            None
        );

        let all = ws.list_channels().expect("list channels");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "Renamed");
    }

    #[test]
    fn ui_preferences_round_trip_all_fields() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        let defaults = ws.load_ui_preferences().expect("load defaults");
        assert_eq!(defaults, UiPreferences::default());

        let custom = UiPreferences {
            theme: ThemeBase::Paper,
            accent: ThemeAccent::Sage,
            density: UiDensity::Airy,
            corners: UiCorners::Round,
            default_delete_policy: DeletePolicy::Mirror,
            last_seen_version: Some("0.2.0".to_owned()),
            pending_release_notes: Some("Multi-binding sync".to_owned()),
            previous_version: Some("0.1.0".to_owned()),
            start_at_login: false,
            keep_old_versions: false,
            desktop_notify_mode: DesktopNotifyMode::Sound,
            default_sync_mode: SyncMode::OnDemand,
            developer_mode: true,
            parallel_transfers: 4,
        };
        ws.save_ui_preferences(&custom).expect("save custom prefs");
        assert_eq!(ws.load_ui_preferences().expect("load custom prefs"), custom);
    }

    #[test]
    fn binding_store_shares_connection_and_scopes_checkpoint_state() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        let dev = DeviceId::new();
        ws.save_device_id(dev).expect("save device id");
        ws.upsert_channel(&sample_channel(-1001, "Alpha"))
            .expect("upsert ch 1");
        ws.upsert_channel(&sample_channel(-1002, "Beta"))
            .expect("upsert ch 2");

        let b1 = sample_binding(-1001, r"D:\Alpha", None);
        let b2 = sample_binding(-1002, r"D:\Beta", None);
        ws.create_binding(&b1).expect("create b1");
        ws.create_binding(&b2).expect("create b2");

        let s1 = ws.binding_store(b1.binding_id);
        let s2 = ws.binding_store(b2.binding_id);

        let mut st1 = s1.load_app_state().expect("load s1").expect("s1 exists");
        assert_eq!(st1.device_id, dev);
        assert_eq!(st1.channel_id, Some(ChannelId::new(-1001)));
        assert_eq!(st1.sync_root, Some(PathBuf::from(r"D:\Alpha")));
        assert!(!st1.paused);

        st1.checkpoint_msg_id = Some(MessageId::new(88));
        st1.last_loro_vv = Some(vec![7, 8]);
        st1.last_snapshot_edit_date = 999;
        st1.paused = true;
        s1.save_app_state(&st1).expect("save s1");

        let st2 = s2.load_app_state().expect("load s2").expect("s2 exists");
        assert_eq!(st2.checkpoint_msg_id, None);
        assert!(!st2.paused);

        let ch1 = ws
            .get_channel(ChannelId::new(-1001))
            .expect("get ch1")
            .expect("ch1 exists");
        assert_eq!(ch1.checkpoint_msg_id, Some(MessageId::new(88)));
        assert_eq!(ch1.last_loro_vv, Some(vec![7, 8]));
        assert_eq!(ch1.last_snapshot_edit_date, 999);
        assert!(
            ws.get_binding(b1.binding_id)
                .expect("get b1")
                .expect("b1 exists")
                .paused
        );
    }

    #[test]
    fn paths_overlap_resolves_parent_dir_segments() {
        // Drive-rooted false positive and false negative.
        assert!(!paths_overlap(
            Path::new(r"D:\Photos\..\Videos"),
            Path::new(r"D:\Photos")
        ));
        assert!(paths_overlap(
            Path::new(r"D:\Videos\..\Photos"),
            Path::new(r"D:\Photos")
        ));
        assert!(paths_overlap(
            Path::new(r"D:\..\..\Photos"),
            Path::new(r"D:\Photos")
        ));
        assert!(paths_overlap(
            Path::new(r"D:\Videos\..\Photos\2026"),
            Path::new(r"D:\Photos")
        ));

        // POSIX-rooted and UNC-rooted resolution and clamping at root.
        assert!(!paths_overlap(
            Path::new("/photos/../videos"),
            Path::new("/photos")
        ));
        assert!(paths_overlap(
            Path::new("/videos/../photos"),
            Path::new("/photos")
        ));
        assert!(paths_overlap(
            Path::new("/../../photos"),
            Path::new("/photos")
        ));
        assert!(!paths_overlap(
            Path::new(r"\\server\share\dir\..\other"),
            Path::new(r"\\server\share\dir")
        ));
        assert!(paths_overlap(
            Path::new(r"\\server\share\dir\..\other"),
            Path::new(r"\\server\share\other")
        ));
        assert!(!paths_overlap(
            Path::new(r"\\server\share\..\..\other"),
            Path::new(r"\\other\foo")
        ));
        assert!(!paths_overlap(
            Path::new(r"\\server\share\..\other"),
            Path::new(r"\\server\other")
        ));
        assert!(paths_overlap(
            Path::new(r"\\server\share\..\other"),
            Path::new(r"\\server\share\other")
        ));

        // Relative paths retain leading ".." segments and collapse inner pairs.
        assert!(paths_overlap(Path::new("a/../b"), Path::new("b")));
        assert!(!paths_overlap(Path::new("../a"), Path::new("../b")));
        assert!(!paths_overlap(Path::new("../../a"), Path::new("../a")));
        assert!(paths_overlap(Path::new("../a/../b"), Path::new("../b")));
        assert!(!paths_overlap(Path::new("a/.."), Path::new("a")));

        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        ws.upsert_channel(&sample_channel(-1001, "Photos"))
            .expect("upsert ch");
        ws.create_binding(&sample_binding(-1001, r"D:\Photos", Some("Photos")))
            .expect("create base binding");
        assert!(
            ws.create_binding(&sample_binding(
                -1001,
                r"D:\Videos\..\Photos",
                Some("Other")
            ))
            .is_err()
        );
        ws.create_binding(&sample_binding(
            -1001,
            r"D:\Photos\..\Videos",
            Some("Videos"),
        ))
        .expect("non-overlapping parent-dir path must succeed");

        #[cfg(target_os = "windows")]
        {
            assert!(paths_overlap(
                Path::new(r"\\?\D:\Videos\..\photos"),
                Path::new(r"d:\PHOTOS")
            ));
            assert!(!paths_overlap(
                Path::new(r"\\?\D:\Photos\..\Videos"),
                Path::new(r"d:\photos")
            ));
        }
    }

    #[test]
    fn create_binding_immediate_tx_rejects_concurrent_overlap() {
        use std::sync::Barrier;
        use std::thread;

        struct TempDb(PathBuf);
        impl Drop for TempDb {
            fn drop(&mut self) {
                for suffix in ["", "-wal", "-shm"] {
                    let mut file = self.0.as_os_str().to_os_string();
                    file.push(suffix);
                    let _ = std::fs::remove_file(PathBuf::from(file));
                }
            }
        }

        let db = TempDb(
            std::env::temp_dir().join(format!("tgtrunk-store-race-{}.db", uuid::Uuid::new_v4())),
        );
        let ws = SqliteWorkspaceStore::open(&db.0).expect("open workspace store");
        ws.upsert_channel(&sample_channel(-1001, "Photos"))
            .expect("upsert ch");

        let barrier = Arc::new(Barrier::new(2));
        let path_a = db.0.clone();
        let path_b = db.0.clone();
        let b_a = Arc::clone(&barrier);
        let b_b = Arc::clone(&barrier);

        let t1 = thread::spawn(move || {
            let store = SqliteWorkspaceStore::open(&path_a).expect("open ws a");
            b_a.wait();
            store.create_binding(&sample_binding(-1001, r"D:\Photos", Some("Photos")))
        });
        let t2 = thread::spawn(move || {
            let store = SqliteWorkspaceStore::open(&path_b).expect("open ws b");
            b_b.wait();
            store.create_binding(&sample_binding(-1001, r"D:\Photos\Trips", Some("Trips")))
        });

        let results = [t1.join().expect("join t1"), t2.join().expect("join t2")];
        let ok_count = results.iter().filter(|res| res.is_ok()).count();
        let overlap_err_count = results
            .iter()
            .filter(|res| matches!(res, Err(TgTrunkError::InvalidState(_))))
            .count();
        assert_eq!(ok_count, 1, "expected 1 success, got {results:?}");
        assert_eq!(
            overlap_err_count, 1,
            "expected 1 overlap rejection, got {results:?}"
        );
        assert_eq!(ws.list_bindings().expect("list bindings").len(), 1);
        ws.create_binding(&sample_binding(-1001, r"D:\Videos", Some("Videos")))
            .expect("subsequent non-overlapping insert must succeed");
    }

    #[test]
    fn clear_pending_meta_if_matches_preserves_concurrent_overwrite() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open workspace store");
        ws.upsert_channel(&sample_channel(-1002, "Docs"))
            .expect("upsert ch");
        let binding = sample_binding(-1002, r"D:\Docs", Some("Docs"));
        ws.create_binding(&binding).expect("create binding");
        let bs = ws.binding_store(binding.binding_id);

        bs.save_pending_meta(b"v1").expect("save v1");
        bs.save_pending_meta(b"v2").expect("overwrite v2");

        assert!(
            !bs.clear_pending_meta_if_matches(b"v1")
                .expect("stale clear returns false"),
            "stale clear must not erase newer pending_meta"
        );
        assert_eq!(
            bs.load_pending_meta().expect("load").as_deref(),
            Some(b"v2".as_slice())
        );
        assert!(
            bs.clear_pending_meta_if_matches(b"v2")
                .expect("matching clear returns true")
        );
        assert_eq!(bs.load_pending_meta().expect("load cleared"), None);
    }
}
