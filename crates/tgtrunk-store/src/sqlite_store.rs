//! `SqliteLocalStore` implementing `tgtrunk_model::LocalStore` over `rusqlite`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use tgtrunk_model::{
    AppState, ChannelId, FileEntry, LocalStore, MessageId, NodeId, QueueJob, QueueJobId,
    QueueJobKind, RelPath, TgTrunkError,
};

use crate::migrations::migrations;

/// Thread-safe `rusqlite` adapter for `local.db`.
pub struct SqliteLocalStore {
    conn: Mutex<Connection>,
}

impl SqliteLocalStore {
    /// Opens or creates a persistent `local.db` on disk with WAL mode and foreign keys enabled.
    pub fn open(path: &Path) -> Result<Self, TgTrunkError> {
        let mut conn = Connection::open(path).map_err(storage_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
        )
        .map_err(storage_err)?;
        migrations().to_latest(&mut conn).map_err(migration_err)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens an isolated in-memory `local.db` for unit and integration tests.
    pub fn open_in_memory() -> Result<Self, TgTrunkError> {
        let mut conn = Connection::open_in_memory().map_err(storage_err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(storage_err)?;
        migrations().to_latest(&mut conn).map_err(migration_err)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, TgTrunkError> {
        self.conn
            .lock()
            .map_err(|err| TgTrunkError::Storage(format!("local.db mutex poisoned: {err}")))
    }

    fn insert_node_set_entry(
        &self,
        sql: &str,
        node_id: &NodeId,
        rel_path: &RelPath,
    ) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(sql, params![node_id.to_string(), rel_path.as_str()])
            .map_err(storage_err)?;
        Ok(())
    }

    fn delete_by_node_id(&self, sql: &str, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(sql, params![node_id.to_string()])
            .map_err(storage_err)?;
        Ok(())
    }

    fn select_node_id_set(&self, sql: &str) -> Result<HashSet<NodeId>, TgTrunkError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(sql).map_err(storage_err)?;
        let rows = stmt
            .query_map([], |row| {
                let raw: String = row.get(0)?;
                parse_from_sql::<NodeId>(&raw, 0)
            })
            .map_err(storage_err)?;

        let mut set = HashSet::new();
        for row in rows {
            set.insert(row.map_err(storage_err)?);
        }
        Ok(set)
    }
}

impl LocalStore for SqliteLocalStore {
    fn upsert_synced_file(&self, entry: &FileEntry) -> Result<(), TgTrunkError> {
        let size_i64 = i64::try_from(entry.size).map_err(|_| {
            TgTrunkError::Storage(format!("file size exceeds SQLite INTEGER: {}", entry.size))
        })?;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO synced_files (
                node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(node_id) DO UPDATE SET
                rel_path = excluded.rel_path,
                name = excluded.name,
                size = excluded.size,
                mtime = excluded.mtime,
                sha256 = excluded.sha256,
                msg_id = excluded.msg_id,
                remote_file_id = excluded.remote_file_id,
                device_id = excluded.device_id",
            params![
                entry.node_id.to_string(),
                entry.rel_path.as_str(),
                entry.name,
                size_i64,
                entry.mtime,
                entry.sha256.as_str(),
                entry.msg_id.map(MessageId::get),
                entry.remote_file_id,
                entry.device_id.to_string(),
            ],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn get_synced_file_by_path(
        &self,
        rel_path: &RelPath,
    ) -> Result<Option<FileEntry>, TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
             FROM synced_files WHERE rel_path = ?1",
            params![rel_path.as_str()],
            row_to_file_entry,
        )
        .optional()
        .map_err(storage_err)
    }

    fn get_synced_file_by_node(&self, node_id: &NodeId) -> Result<Option<FileEntry>, TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
             FROM synced_files WHERE node_id = ?1",
            params![node_id.to_string()],
            row_to_file_entry,
        )
        .optional()
        .map_err(storage_err)
    }

    fn delete_synced_file(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.delete_by_node_id("DELETE FROM synced_files WHERE node_id = ?1", node_id)
    }

    fn list_synced_files(&self) -> Result<Vec<FileEntry>, TgTrunkError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
                 FROM synced_files ORDER BY rel_path ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt.query_map([], row_to_file_entry).map_err(storage_err)?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row.map_err(storage_err)?);
        }
        Ok(entries)
    }

    fn enqueue_job(
        &self,
        kind: QueueJobKind,
        node_id: Option<NodeId>,
        rel_path: &RelPath,
        target_msg_id: Option<MessageId>,
    ) -> Result<QueueJobId, TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO transfer_queue (kind, node_id, rel_path, target_msg_id)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                job_kind_to_str(kind),
                node_id.map(|id| id.to_string()),
                rel_path.as_str(),
                target_msg_id.map(MessageId::get),
            ],
        )
        .map_err(storage_err)?;
        Ok(QueueJobId::new(conn.last_insert_rowid()))
    }

    fn list_pending_jobs(&self) -> Result<Vec<QueueJob>, TgTrunkError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, node_id, rel_path, target_msg_id, attempts, last_error
                 FROM transfer_queue ORDER BY id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt.query_map([], row_to_queue_job).map_err(storage_err)?;

        let mut jobs = Vec::new();
        for row in rows {
            jobs.push(row.map_err(storage_err)?);
        }
        Ok(jobs)
    }

    fn record_job_failure(&self, job_id: QueueJobId, error: &str) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE transfer_queue SET attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
            params![job_id.get(), error],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn complete_job(&self, job_id: QueueJobId) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM transfer_queue WHERE id = ?1",
            params![job_id.get()],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn load_app_state(&self) -> Result<Option<AppState>, TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT device_id, channel_id, sync_root, checkpoint_msg_id, last_loro_vv,
                    last_snapshot_edit_date, paused
             FROM app_state WHERE singleton_id = 1",
            [],
            row_to_app_state,
        )
        .optional()
        .map_err(storage_err)
    }

    fn save_app_state(&self, state: &AppState) -> Result<(), TgTrunkError> {
        let sync_root = state
            .sync_root
            .as_ref()
            .map(|path| {
                path.to_str().ok_or_else(|| {
                    TgTrunkError::Storage("sync_root path is not valid UTF-8".to_owned())
                })
            })
            .transpose()?;

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO app_state (
                singleton_id, device_id, channel_id, sync_root, checkpoint_msg_id,
                last_loro_vv, last_snapshot_edit_date, paused
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(singleton_id) DO UPDATE SET
                device_id = excluded.device_id,
                channel_id = excluded.channel_id,
                sync_root = excluded.sync_root,
                checkpoint_msg_id = excluded.checkpoint_msg_id,
                last_loro_vv = excluded.last_loro_vv,
                last_snapshot_edit_date = excluded.last_snapshot_edit_date,
                paused = excluded.paused",
            params![
                state.device_id.to_string(),
                state.channel_id.map(ChannelId::get),
                sync_root,
                state.checkpoint_msg_id.map(MessageId::get),
                state.last_loro_vv,
                state.last_snapshot_edit_date,
                state.paused,
            ],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn save_pending_meta(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO pending_meta (singleton_id, delta_bytes)
             VALUES (1, ?1)
             ON CONFLICT(singleton_id) DO UPDATE SET delta_bytes = excluded.delta_bytes",
            params![bytes],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn load_pending_meta(&self) -> Result<Option<Vec<u8>>, TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT delta_bytes FROM pending_meta WHERE singleton_id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)
    }

    fn clear_pending_meta(&self) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM pending_meta WHERE singleton_id = 1", [])
            .map_err(storage_err)?;
        Ok(())
    }

    fn mark_os_skipped(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
        reason: &str,
    ) -> Result<(), TgTrunkError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO os_skipped_nodes (node_id, rel_path, reason)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(node_id) DO UPDATE SET
                rel_path = excluded.rel_path,
                reason = excluded.reason",
            params![node_id.to_string(), rel_path.as_str(), reason],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn clear_os_skipped(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.delete_by_node_id("DELETE FROM os_skipped_nodes WHERE node_id = ?1", node_id)
    }

    fn list_os_skipped(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        self.select_node_id_set("SELECT node_id FROM os_skipped_nodes")
    }

    fn mark_local_dismissed(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
    ) -> Result<(), TgTrunkError> {
        self.insert_node_set_entry(
            "INSERT INTO local_dismissed_nodes (node_id, rel_path)
             VALUES (?1, ?2)
             ON CONFLICT(node_id) DO UPDATE SET rel_path = excluded.rel_path",
            node_id,
            rel_path,
        )
    }

    fn clear_local_dismissed(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.delete_by_node_id(
            "DELETE FROM local_dismissed_nodes WHERE node_id = ?1",
            node_id,
        )
    }

    fn list_local_dismissed(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        self.select_node_id_set("SELECT node_id FROM local_dismissed_nodes")
    }
}

fn storage_err(err: rusqlite::Error) -> TgTrunkError {
    TgTrunkError::Storage(err.to_string())
}

fn migration_err(err: rusqlite_migration::Error) -> TgTrunkError {
    TgTrunkError::Storage(err.to_string())
}

fn parse_from_sql<T>(raw: &str, col: usize) -> rusqlite::Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    raw.parse::<T>()
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(err)))
}

fn row_to_file_entry(row: &Row<'_>) -> rusqlite::Result<FileEntry> {
    let raw_node_id: String = row.get(0)?;
    let raw_rel_path: String = row.get(1)?;
    let name: String = row.get(2)?;
    let raw_size: i64 = row.get(3)?;
    let mtime: i64 = row.get(4)?;
    let raw_sha256: String = row.get(5)?;
    let raw_msg_id: Option<i64> = row.get(6)?;
    let remote_file_id: Option<String> = row.get(7)?;
    let raw_device_id: String = row.get(8)?;

    let size = u64::try_from(raw_size).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, Type::Integer, Box::new(err))
    })?;

    Ok(FileEntry {
        node_id: parse_from_sql(&raw_node_id, 0)?,
        rel_path: parse_from_sql(&raw_rel_path, 1)?,
        name,
        size,
        mtime,
        sha256: parse_from_sql(&raw_sha256, 5)?,
        msg_id: raw_msg_id.map(MessageId::new),
        remote_file_id,
        device_id: parse_from_sql(&raw_device_id, 8)?,
    })
}

fn row_to_queue_job(row: &Row<'_>) -> rusqlite::Result<QueueJob> {
    let id: i64 = row.get(0)?;
    let raw_kind: String = row.get(1)?;
    let raw_node_id: Option<String> = row.get(2)?;
    let raw_rel_path: String = row.get(3)?;
    let raw_target_msg_id: Option<i64> = row.get(4)?;
    let attempts: u32 = row.get(5)?;
    let last_error: Option<String> = row.get(6)?;

    let kind = str_to_job_kind(&raw_kind).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            Type::Text,
            format!("unknown queue job kind '{raw_kind}'").into(),
        )
    })?;
    let node_id = raw_node_id
        .as_deref()
        .map(|raw| parse_from_sql::<NodeId>(raw, 2))
        .transpose()?;

    Ok(QueueJob {
        id: QueueJobId::new(id),
        kind,
        node_id,
        rel_path: parse_from_sql(&raw_rel_path, 3)?,
        target_msg_id: raw_target_msg_id.map(MessageId::new),
        attempts,
        last_error,
    })
}

fn row_to_app_state(row: &Row<'_>) -> rusqlite::Result<AppState> {
    let raw_device_id: String = row.get(0)?;
    let raw_channel_id: Option<i64> = row.get(1)?;
    let raw_sync_root: Option<String> = row.get(2)?;
    let raw_checkpoint_msg_id: Option<i64> = row.get(3)?;
    let last_loro_vv: Option<Vec<u8>> = row.get(4)?;
    let last_snapshot_edit_date: i64 = row.get(5)?;
    let paused: bool = row.get(6)?;

    Ok(AppState {
        device_id: parse_from_sql(&raw_device_id, 0)?,
        channel_id: raw_channel_id.map(ChannelId::new),
        sync_root: raw_sync_root.map(PathBuf::from),
        checkpoint_msg_id: raw_checkpoint_msg_id.map(MessageId::new),
        last_loro_vv,
        last_snapshot_edit_date,
        paused,
    })
}

const fn job_kind_to_str(kind: QueueJobKind) -> &'static str {
    match kind {
        QueueJobKind::Upload => "upload",
        QueueJobKind::Download => "download",
        QueueJobKind::DeleteRemote => "delete_remote",
        QueueJobKind::DeleteLocal => "delete_local",
        QueueJobKind::DeleteSupersededMsg => "delete_superseded_msg",
    }
}

fn str_to_job_kind(raw: &str) -> Option<QueueJobKind> {
    match raw {
        "upload" => Some(QueueJobKind::Upload),
        "download" => Some(QueueJobKind::Download),
        "delete_remote" => Some(QueueJobKind::DeleteRemote),
        "delete_local" => Some(QueueJobKind::DeleteLocal),
        "delete_superseded_msg" => Some(QueueJobKind::DeleteSupersededMsg),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tgtrunk_model::{DeviceId, Sha256Hex};

    fn sample_sha256() -> Sha256Hex {
        Sha256Hex::parse("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
            .expect("valid sha256")
    }

    fn sample_entry(rel: &str, size: u64, msg_id: Option<MessageId>) -> FileEntry {
        let rel_path = RelPath::parse(rel).expect("valid rel path");
        let name = rel_path.file_name().expect("file name").to_owned();
        FileEntry {
            node_id: NodeId::new(),
            rel_path,
            name,
            size,
            mtime: 1_700_000_000,
            sha256: sample_sha256(),
            msg_id,
            remote_file_id: msg_id.map(|id| format!("file_{}", id.get())),
            device_id: DeviceId::new(),
        }
    }

    #[test]
    fn synced_files_crud_and_zero_byte_nullable_msg_id() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");

        let zero_byte = sample_entry("empty/.gitkeep", 0, None);
        let regular = sample_entry("docs/readme.md", 128, Some(MessageId::new(42)));

        store
            .upsert_synced_file(&zero_byte)
            .expect("upsert zero-byte file");
        store
            .upsert_synced_file(&regular)
            .expect("upsert regular file");

        let by_path = store
            .get_synced_file_by_path(&zero_byte.rel_path)
            .expect("get by path")
            .expect("zero-byte entry exists");
        assert_eq!(by_path, zero_byte);
        assert_eq!(by_path.msg_id, None);

        let by_node = store
            .get_synced_file_by_node(&regular.node_id)
            .expect("get by node")
            .expect("regular entry exists");
        assert_eq!(by_node, regular);

        let mut updated = regular.clone();
        updated.rel_path = RelPath::parse("docs/README.md").expect("valid path");
        updated.name = "README.md".to_owned();
        updated.msg_id = Some(MessageId::new(99));
        store
            .upsert_synced_file(&updated)
            .expect("upsert updated entry");

        let listed = store.list_synced_files().expect("list synced files");
        assert_eq!(listed.len(), 2);

        store
            .delete_synced_file(&zero_byte.node_id)
            .expect("delete zero-byte");
        assert_eq!(
            store
                .get_synced_file_by_node(&zero_byte.node_id)
                .expect("get deleted"),
            None
        );
        assert_eq!(
            store.list_synced_files().expect("list after delete").len(),
            1
        );
    }

    #[test]
    fn transfer_queue_persists_retries_and_completes() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        let node_id = NodeId::new();
        let rel_path = RelPath::parse("photos/trip.jpg").expect("valid path");

        let job_id = store
            .enqueue_job(QueueJobKind::Upload, Some(node_id), &rel_path, None)
            .expect("enqueue upload job");

        let pending = store.list_pending_jobs().expect("list pending");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, job_id);
        assert_eq!(pending[0].kind, QueueJobKind::Upload);
        assert_eq!(pending[0].node_id, Some(node_id));
        assert_eq!(pending[0].rel_path, rel_path);
        assert_eq!(pending[0].target_msg_id, None);
        assert_eq!(pending[0].attempts, 0);
        assert_eq!(pending[0].last_error, None);

        store
            .record_job_failure(job_id, "network timeout")
            .expect("record failure");
        let after_fail = store.list_pending_jobs().expect("list after failure");
        assert_eq!(after_fail[0].attempts, 1);
        assert_eq!(after_fail[0].last_error.as_deref(), Some("network timeout"));

        store.complete_job(job_id).expect("complete job");
        assert!(
            store
                .list_pending_jobs()
                .expect("list after complete")
                .is_empty()
        );
    }

    #[test]
    fn app_state_round_trips_checkpoint_and_vv() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        assert_eq!(store.load_app_state().expect("load empty state"), None);

        let state = AppState {
            device_id: DeviceId::new(),
            channel_id: Some(ChannelId::new(-1001234567890)),
            sync_root: Some(PathBuf::from("D:/SyncFolder")),
            checkpoint_msg_id: Some(MessageId::new(500)),
            last_loro_vv: Some(vec![1, 2, 3, 4]),
            last_snapshot_edit_date: 1_700_000_123,
            paused: true,
        };
        store.save_app_state(&state).expect("save app state");

        let loaded = store
            .load_app_state()
            .expect("load saved state")
            .expect("state exists");
        assert_eq!(loaded, state);

        let updated = AppState {
            checkpoint_msg_id: Some(MessageId::new(512)),
            paused: false,
            ..state
        };
        store.save_app_state(&updated).expect("update app state");
        let reloaded = store
            .load_app_state()
            .expect("load updated state")
            .expect("updated state exists");
        assert_eq!(reloaded, updated);
    }

    #[test]
    fn os_skipped_nodes_tracked_separately() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        let node_id = NodeId::new();
        let rel_path = RelPath::parse("CON.txt").expect("valid posix rel path");

        store
            .mark_os_skipped(&node_id, &rel_path, "Windows reserved device name")
            .expect("mark os skipped");
        let skipped = store.list_os_skipped().expect("list os skipped");
        assert!(skipped.contains(&node_id));
        assert_eq!(skipped.len(), 1);

        store.clear_os_skipped(&node_id).expect("clear os skipped");
        assert!(
            store
                .list_os_skipped()
                .expect("list after clear")
                .is_empty()
        );
    }

    #[test]
    fn local_dismissed_nodes_tracked_and_cleared() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        let node_id = NodeId::new();
        let rel_path = RelPath::parse("archive/old.zip").expect("valid path");

        store
            .mark_local_dismissed(&node_id, &rel_path)
            .expect("mark local dismissed");
        let dismissed = store.list_local_dismissed().expect("list local dismissed");
        assert!(dismissed.contains(&node_id));
        assert_eq!(dismissed.len(), 1);

        store
            .clear_local_dismissed(&node_id)
            .expect("clear local dismissed");
        assert!(
            store
                .list_local_dismissed()
                .expect("list after clear")
                .is_empty()
        );
    }

    #[test]
    fn pending_meta_saves_loads_and_clears() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        assert_eq!(store.load_pending_meta().expect("initial load"), None);

        store
            .save_pending_meta(b"first-snapshot")
            .expect("save pending meta");
        assert_eq!(
            store.load_pending_meta().expect("load first"),
            Some(b"first-snapshot".to_vec())
        );

        store
            .save_pending_meta(b"updated-snapshot")
            .expect("overwrite pending meta");
        assert_eq!(
            store.load_pending_meta().expect("load updated"),
            Some(b"updated-snapshot".to_vec())
        );

        store.clear_pending_meta().expect("clear pending meta");
        assert_eq!(store.load_pending_meta().expect("load after clear"), None);
    }
}
