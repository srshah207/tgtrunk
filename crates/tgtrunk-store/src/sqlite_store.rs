//! `SqliteLocalStore` and shared binding-scoped SQL helpers over `rusqlite`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use tgtrunk_model::{
    AppState, BindingId, ChannelId, FileEntry, LocalStore, MessageId, NodeId, QueueJob, QueueJobId,
    QueueJobKind, RelPath, TgTrunkError,
};

use crate::migrations::migrations;

pub(crate) const DEFAULT_BINDING_ID: &str = "00000000-0000-4000-8000-000000000001";
const DEFAULT_CHANNEL_ID: i64 = 0;

/// Thread-safe `rusqlite` adapter targeting the primary binding in `local.db`.
pub struct SqliteLocalStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteLocalStore {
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

impl LocalStore for SqliteLocalStore {
    fn upsert_synced_file(&self, entry: &FileEntry) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let binding_id = ensure_primary_binding_id(&conn)?;
        upsert_synced_file_for_binding(&conn, &binding_id, entry)
    }

    fn get_synced_file_by_path(
        &self,
        rel_path: &RelPath,
    ) -> Result<Option<FileEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(None);
        };
        get_synced_file_by_path_for_binding(&conn, &binding_id, rel_path)
    }

    fn get_synced_file_by_node(&self, node_id: &NodeId) -> Result<Option<FileEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(None);
        };
        get_synced_file_by_node_for_binding(&conn, &binding_id, node_id)
    }

    fn delete_synced_file(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(());
        };
        delete_synced_file_for_binding(&conn, &binding_id, node_id)
    }

    fn list_synced_files(&self) -> Result<Vec<FileEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(Vec::new());
        };
        list_synced_files_for_binding(&conn, &binding_id)
    }

    fn enqueue_job(
        &self,
        kind: QueueJobKind,
        node_id: Option<NodeId>,
        rel_path: &RelPath,
        target_msg_id: Option<MessageId>,
    ) -> Result<QueueJobId, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let binding_id = ensure_primary_binding_id(&conn)?;
        enqueue_job_for_binding(&conn, &binding_id, kind, node_id, rel_path, target_msg_id)
    }

    fn list_pending_jobs(&self) -> Result<Vec<QueueJob>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(Vec::new());
        };
        list_pending_jobs_for_binding(&conn, &binding_id)
    }

    fn record_job_failure(&self, job_id: QueueJobId, error: &str) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(());
        };
        record_job_failure_for_binding(&conn, &binding_id, job_id, error)
    }

    fn complete_job(&self, job_id: QueueJobId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(());
        };
        complete_job_for_binding(&conn, &binding_id, job_id)
    }

    fn load_app_state(&self) -> Result<Option<AppState>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(mut state) = conn
            .query_row(
                "SELECT device_id, channel_id, sync_root, checkpoint_msg_id, last_loro_vv,
                        last_snapshot_edit_date, paused
                 FROM app_state WHERE singleton_id = 1",
                [],
                row_to_app_state,
            )
            .optional()
            .map_err(storage_err)?
        else {
            return Ok(None);
        };

        // Overlay live primary binding and channel state so WorkspaceStore mutations show through.
        if let Some(primary_id) = resolve_primary_binding_id(&conn)? {
            let live = conn
                .query_row(
                    "SELECT sb.channel_id, sb.local_root, c.checkpoint_msg_id, c.last_loro_vv,
                            c.last_snapshot_edit_date, sb.paused
                     FROM sync_bindings sb
                     JOIN channels c ON c.channel_id = sb.channel_id
                     WHERE sb.binding_id = ?1",
                    params![primary_id.to_string()],
                    |row| {
                        let local_root: Option<String> = row.get(1)?;
                        Ok(AppState {
                            device_id: state.device_id,
                            channel_id: Some(ChannelId::new(row.get::<_, i64>(0)?)),
                            sync_root: local_root.filter(|s| !s.is_empty()).map(PathBuf::from),
                            checkpoint_msg_id: row.get::<_, Option<i64>>(2)?.map(MessageId::new),
                            last_loro_vv: row.get(3)?,
                            last_snapshot_edit_date: row.get(4)?,
                            paused: row.get(5)?,
                        })
                    },
                )
                .optional()
                .map_err(storage_err)?;
            if let Some(mut overlay) = live {
                if overlay.sync_root.is_none() {
                    overlay.sync_root = state.sync_root;
                }
                // Hide sentinel channel 0 created for pre-pairing queues/skips.
                if overlay.channel_id == Some(ChannelId::new(DEFAULT_CHANNEL_ID))
                    && state.channel_id.is_none()
                {
                    overlay.channel_id = None;
                    overlay.checkpoint_msg_id = state.checkpoint_msg_id;
                    overlay.last_loro_vv = state.last_loro_vv;
                    overlay.last_snapshot_edit_date = state.last_snapshot_edit_date;
                }
                state = overlay;
            }
        }
        Ok(Some(state))
    }

    fn save_app_state(&self, state: &AppState) -> Result<(), TgTrunkError> {
        let sync_root = state.sync_root.as_deref().map(path_to_utf8).transpose()?;

        let mut conn = lock_connection(&self.conn)?;
        let tx = conn.transaction().map_err(storage_err)?;
        tx.execute(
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

        if let Some(channel_id) = state.channel_id {
            // Preserve existing channel title and pending_meta when syncing legacy AppState.
            tx.execute(
                "INSERT INTO channels (
                    channel_id, title, checkpoint_msg_id, last_loro_vv,
                    last_snapshot_edit_date, last_seen_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 0)
                 ON CONFLICT(channel_id) DO UPDATE SET
                    checkpoint_msg_id = excluded.checkpoint_msg_id,
                    last_loro_vv = excluded.last_loro_vv,
                    last_snapshot_edit_date = excluded.last_snapshot_edit_date",
                params![
                    channel_id.get(),
                    format!("Channel {}", channel_id.get()),
                    state.checkpoint_msg_id.map(MessageId::get),
                    state.last_loro_vv,
                    state.last_snapshot_edit_date,
                ],
            )
            .map_err(storage_err)?;

            // Carry pending_meta written before app_state named the real channel.
            if channel_id.get() != DEFAULT_CHANNEL_ID {
                tx.execute(
                    "UPDATE channels
                     SET pending_meta = (
                         SELECT pending_meta FROM channels WHERE channel_id = ?1
                     )
                     WHERE channel_id = ?2
                       AND pending_meta IS NULL
                       AND EXISTS (
                           SELECT 1 FROM channels
                           WHERE channel_id = ?1 AND pending_meta IS NOT NULL
                       )",
                    params![DEFAULT_CHANNEL_ID, channel_id.get()],
                )
                .map_err(storage_err)?;
            }

            if let Some(primary_id) = resolve_primary_binding_id(&tx)? {
                tx.execute(
                    "UPDATE sync_bindings
                     SET channel_id = ?2, local_root = ?3, paused = ?4
                     WHERE binding_id = ?1",
                    params![
                        primary_id.to_string(),
                        channel_id.get(),
                        sync_root.unwrap_or(""),
                        state.paused,
                    ],
                )
                .map_err(storage_err)?;
            } else if let Some(root) = sync_root {
                tx.execute(
                    "INSERT INTO sync_bindings (
                        binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
                        sync_mode, delete_policy, paused, created_at
                     ) VALUES (?1, ?2, ?3, NULL, '', 'mirror', 'mirror', ?4, 0)",
                    params![DEFAULT_BINDING_ID, channel_id.get(), root, state.paused],
                )
                .map_err(storage_err)?;
            }

            if channel_id.get() != DEFAULT_CHANNEL_ID {
                tx.execute(
                    "DELETE FROM channels
                     WHERE channel_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM sync_bindings WHERE channel_id = ?1)",
                    params![DEFAULT_CHANNEL_ID],
                )
                .map_err(storage_err)?;
            }
        } else if let Some(primary_id) = resolve_primary_binding_id(&tx)? {
            tx.execute(
                "UPDATE sync_bindings SET local_root = ?2, paused = ?3 WHERE binding_id = ?1",
                params![
                    primary_id.to_string(),
                    sync_root.unwrap_or(""),
                    state.paused
                ],
            )
            .map_err(storage_err)?;
        }
        tx.commit().map_err(storage_err)?;
        Ok(())
    }

    fn save_pending_meta(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let channel_id = ensure_primary_channel_id(&conn)?;
        save_channel_pending_meta_conn(&conn, channel_id, bytes)
    }

    fn load_pending_meta(&self) -> Result<Option<Vec<u8>>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = resolve_primary_channel_id(&conn)? else {
            return Ok(None);
        };
        load_channel_pending_meta_conn(&conn, channel_id)
    }

    fn clear_pending_meta(&self) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = resolve_primary_channel_id(&conn)? else {
            return Ok(());
        };
        clear_channel_pending_meta_conn(&conn, channel_id)
    }

    fn clear_pending_meta_if_matches(&self, expected: &[u8]) -> Result<bool, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(channel_id) = resolve_primary_channel_id(&conn)? else {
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
        let binding_id = ensure_primary_binding_id(&conn)?;
        mark_os_skipped_for_binding(&conn, &binding_id, node_id, rel_path, reason)
    }

    fn clear_os_skipped(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(());
        };
        clear_os_skipped_for_binding(&conn, &binding_id, node_id)
    }

    fn list_os_skipped(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(HashSet::new());
        };
        list_os_skipped_for_binding(&conn, &binding_id)
    }

    fn mark_local_dismissed(
        &self,
        node_id: &NodeId,
        rel_path: &RelPath,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let binding_id = ensure_primary_binding_id(&conn)?;
        mark_local_dismissed_for_binding(&conn, &binding_id, node_id, rel_path)
    }

    fn clear_local_dismissed(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(());
        };
        clear_local_dismissed_for_binding(&conn, &binding_id, node_id)
    }

    fn list_local_dismissed(&self) -> Result<HashSet<NodeId>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let Some(binding_id) = resolve_primary_binding_id(&conn)? else {
            return Ok(HashSet::new());
        };
        list_local_dismissed_for_binding(&conn, &binding_id)
    }
}

pub(crate) fn run_migrations_with_fk_guard(conn: &mut Connection) -> Result<(), TgTrunkError> {
    let prev_version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(storage_err)?;
    // SQLite ignores `PRAGMA foreign_keys = OFF` inside transactions, so toggle outside.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .map_err(storage_err)?;
    let res = migrations().to_latest(conn).map_err(migration_err);
    let check_res = conn
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(storage_err);
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
    res?;
    let violations = check_res?;
    if violations > 0 {
        return Err(TgTrunkError::Storage(format!(
            "migration left {violations} foreign-key violation(s)"
        )));
    }
    if prev_version < 6 {
        backfill_rel_path_fold(conn)?;
    }
    Ok(())
}

/// Folds `rel_path` using Unicode NFC + lowercase so macOS NFD and Windows/Linux paths match.
pub(crate) fn fold_rel_path(rel_path: &RelPath) -> String {
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    nfc.normalize(rel_path.as_str()).to_lowercase()
}

fn backfill_rel_path_fold(conn: &Connection) -> Result<(), TgTrunkError> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT binding_id, node_id, rel_path FROM synced_files")
            .map_err(storage_err)?;
        let iter = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(storage_err)?;
        iter.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
    };
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    for (binding_id, node_id, raw_path) in rows {
        let folded = nfc.normalize(&raw_path).to_lowercase();
        conn.execute(
            "UPDATE synced_files SET rel_path_fold = ?3 WHERE binding_id = ?1 AND node_id = ?2",
            params![binding_id, node_id, folded],
        )
        .map_err(storage_err)?;
    }
    Ok(())
}

pub(crate) fn open_disk_connection(path: &Path) -> Result<Connection, TgTrunkError> {
    let mut conn = Connection::open(path).map_err(storage_err)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(storage_err)?;
    run_migrations_with_fk_guard(&mut conn)?;
    Ok(conn)
}

pub(crate) fn open_memory_connection() -> Result<Connection, TgTrunkError> {
    let mut conn = Connection::open_in_memory().map_err(storage_err)?;
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(storage_err)?;
    run_migrations_with_fk_guard(&mut conn)?;
    Ok(conn)
}

pub(crate) fn lock_connection(
    conn: &Mutex<Connection>,
) -> Result<MutexGuard<'_, Connection>, TgTrunkError> {
    conn.lock()
        .map_err(|err| TgTrunkError::Storage(format!("local.db mutex poisoned: {err}")))
}

pub(crate) fn path_to_utf8(path: &Path) -> Result<&str, TgTrunkError> {
    path.to_str()
        .ok_or_else(|| TgTrunkError::Storage("path is not valid UTF-8".to_owned()))
}

fn resolve_primary_binding_id(conn: &Connection) -> Result<Option<BindingId>, TgTrunkError> {
    conn.query_row(
        "SELECT binding_id FROM sync_bindings
         WHERE local_root IS NOT NULL
         ORDER BY created_at ASC, binding_id ASC
         LIMIT 1",
        [],
        |row| {
            let raw: String = row.get(0)?;
            parse_from_sql::<BindingId>(&raw, 0)
        },
    )
    .optional()
    .map_err(storage_err)
}

fn resolve_primary_channel_id(conn: &Connection) -> Result<Option<ChannelId>, TgTrunkError> {
    conn.query_row(
        "SELECT COALESCE(
            (SELECT channel_id FROM sync_bindings ORDER BY created_at ASC, binding_id ASC LIMIT 1),
            (SELECT channel_id FROM app_state WHERE singleton_id = 1),
            (SELECT channel_id FROM channels ORDER BY channel_id ASC LIMIT 1)
         )",
        [],
        |row| Ok(row.get::<_, Option<i64>>(0)?.map(ChannelId::new)),
    )
    .map_err(storage_err)
}

fn ensure_primary_channel_id(conn: &Connection) -> Result<ChannelId, TgTrunkError> {
    if let Some(channel_id) = resolve_primary_channel_id(conn)? {
        return Ok(channel_id);
    }
    conn.execute(
        "INSERT OR IGNORE INTO channels (channel_id, title, last_snapshot_edit_date, last_seen_at)
         VALUES (?1, ?2, 0, 0)",
        params![DEFAULT_CHANNEL_ID, format!("Channel {DEFAULT_CHANNEL_ID}")],
    )
    .map_err(storage_err)?;
    Ok(ChannelId::new(DEFAULT_CHANNEL_ID))
}

fn ensure_primary_binding_id(conn: &Connection) -> Result<BindingId, TgTrunkError> {
    if let Some(binding_id) = resolve_primary_binding_id(conn)? {
        return Ok(binding_id);
    }
    let channel_id = ensure_primary_channel_id(conn)?;
    let local_root: String = conn
        .query_row(
            "SELECT COALESCE(sync_root, '') FROM app_state WHERE singleton_id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?
        .unwrap_or_default();
    let paused: bool = conn
        .query_row(
            "SELECT paused FROM app_state WHERE singleton_id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?
        .unwrap_or(false);

    conn.execute(
        "INSERT OR IGNORE INTO sync_bindings (
            binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
            sync_mode, delete_policy, paused, created_at
         ) VALUES (?1, ?2, ?3, NULL, '', 'mirror', 'mirror', ?4, 0)",
        params![DEFAULT_BINDING_ID, channel_id.get(), local_root, paused],
    )
    .map_err(storage_err)?;
    BindingId::from_str(DEFAULT_BINDING_ID)
        .map_err(|err| TgTrunkError::Storage(format!("invalid default binding id: {err}")))
}

pub(crate) fn upsert_synced_file_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    entry: &FileEntry,
) -> Result<(), TgTrunkError> {
    let size_i64 = i64::try_from(entry.size).map_err(|_| {
        TgTrunkError::Storage(format!("file size exceeds SQLite INTEGER: {}", entry.size))
    })?;
    let rel_path_fold = fold_rel_path(&entry.rel_path);
    conn.execute(
        "INSERT INTO synced_files (
            binding_id, node_id, rel_path, rel_path_fold, name, size, mtime, sha256, msg_id, remote_file_id, device_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(binding_id, node_id) DO UPDATE SET
            rel_path = excluded.rel_path,
            rel_path_fold = excluded.rel_path_fold,
            name = excluded.name,
            size = excluded.size,
            mtime = excluded.mtime,
            sha256 = excluded.sha256,
            msg_id = excluded.msg_id,
            remote_file_id = excluded.remote_file_id,
            device_id = excluded.device_id",
        params![
            binding_id.to_string(),
            entry.node_id.to_string(),
            entry.rel_path.as_str(),
            rel_path_fold,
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

pub(crate) fn get_synced_file_by_path_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    rel_path: &RelPath,
) -> Result<Option<FileEntry>, TgTrunkError> {
    conn.query_row(
        "SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
         FROM synced_files WHERE binding_id = ?1 AND rel_path = ?2",
        params![binding_id.to_string(), rel_path.as_str()],
        row_to_file_entry,
    )
    .optional()
    .map_err(storage_err)
}

pub(crate) fn get_synced_file_by_node_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    node_id: &NodeId,
) -> Result<Option<FileEntry>, TgTrunkError> {
    conn.query_row(
        "SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
         FROM synced_files WHERE binding_id = ?1 AND node_id = ?2",
        params![binding_id.to_string(), node_id.to_string()],
        row_to_file_entry,
    )
    .optional()
    .map_err(storage_err)
}

pub(crate) fn delete_synced_file_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    node_id: &NodeId,
) -> Result<(), TgTrunkError> {
    delete_by_binding_and_node(
        conn,
        "DELETE FROM synced_files WHERE binding_id = ?1 AND node_id = ?2",
        binding_id,
        node_id,
    )
}

pub(crate) fn list_synced_files_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
) -> Result<Vec<FileEntry>, TgTrunkError> {
    let mut stmt = conn
        .prepare(
            "SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
             FROM synced_files WHERE binding_id = ?1 ORDER BY rel_path ASC",
        )
        .map_err(storage_err)?;
    let rows = stmt
        .query_map(params![binding_id.to_string()], row_to_file_entry)
        .map_err(storage_err)?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row.map_err(storage_err)?);
    }
    Ok(entries)
}

pub(crate) fn enqueue_job_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    kind: QueueJobKind,
    node_id: Option<NodeId>,
    rel_path: &RelPath,
    target_msg_id: Option<MessageId>,
) -> Result<QueueJobId, TgTrunkError> {
    let id: i64 = conn
        .query_row(
            "INSERT INTO transfer_queue (binding_id, kind, node_id, rel_path, target_msg_id)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(binding_id, rel_path, kind) DO UPDATE SET
                node_id = excluded.node_id,
                target_msg_id = excluded.target_msg_id
             RETURNING id",
            params![
                binding_id.to_string(),
                job_kind_to_str(kind),
                node_id.map(|id| id.to_string()),
                rel_path.as_str(),
                target_msg_id.map(MessageId::get),
            ],
            |r| r.get(0),
        )
        .map_err(storage_err)?;
    Ok(QueueJobId::new(id))
}

pub(crate) fn list_pending_jobs_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
) -> Result<Vec<QueueJob>, TgTrunkError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, kind, node_id, rel_path, target_msg_id, attempts, last_error
             FROM transfer_queue WHERE binding_id = ?1 ORDER BY id ASC",
        )
        .map_err(storage_err)?;
    let rows = stmt
        .query_map(params![binding_id.to_string()], row_to_queue_job)
        .map_err(storage_err)?;
    let mut jobs = Vec::new();
    for row in rows {
        jobs.push(row.map_err(storage_err)?);
    }
    Ok(jobs)
}

pub(crate) fn record_job_failure_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    job_id: QueueJobId,
    error: &str,
) -> Result<(), TgTrunkError> {
    conn.execute(
        "UPDATE transfer_queue
         SET attempts = attempts + 1, last_error = ?3
         WHERE binding_id = ?1 AND id = ?2",
        params![binding_id.to_string(), job_id.get(), error],
    )
    .map_err(storage_err)?;
    Ok(())
}

pub(crate) fn complete_job_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    job_id: QueueJobId,
) -> Result<(), TgTrunkError> {
    conn.execute(
        "DELETE FROM transfer_queue WHERE binding_id = ?1 AND id = ?2",
        params![binding_id.to_string(), job_id.get()],
    )
    .map_err(storage_err)?;
    Ok(())
}

pub(crate) fn save_channel_pending_meta_conn(
    conn: &Connection,
    channel_id: ChannelId,
    bytes: &[u8],
) -> Result<(), TgTrunkError> {
    let updated = conn
        .execute(
            "UPDATE channels SET pending_meta = ?2 WHERE channel_id = ?1",
            params![channel_id.get(), bytes],
        )
        .map_err(storage_err)?;
    if updated == 0 {
        return Err(TgTrunkError::NotFound(format!(
            "channel '{channel_id}' not found"
        )));
    }
    Ok(())
}

pub(crate) fn load_channel_pending_meta_conn(
    conn: &Connection,
    channel_id: ChannelId,
) -> Result<Option<Vec<u8>>, TgTrunkError> {
    let value: Option<Option<Vec<u8>>> = conn
        .query_row(
            "SELECT pending_meta FROM channels WHERE channel_id = ?1",
            params![channel_id.get()],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?;
    Ok(value.flatten())
}

pub(crate) fn clear_channel_pending_meta_conn(
    conn: &Connection,
    channel_id: ChannelId,
) -> Result<(), TgTrunkError> {
    conn.execute(
        "UPDATE channels SET pending_meta = NULL WHERE channel_id = ?1",
        params![channel_id.get()],
    )
    .map_err(storage_err)?;
    Ok(())
}

pub(crate) fn clear_channel_pending_meta_if_matches_conn(
    conn: &Connection,
    channel_id: ChannelId,
    expected: &[u8],
) -> Result<bool, TgTrunkError> {
    // Compare-and-clear in one SQLite statement so concurrent pending_meta writes are never wiped.
    let updated = conn
        .execute(
            "UPDATE channels SET pending_meta = NULL WHERE channel_id = ?1 AND pending_meta = ?2",
            params![channel_id.get(), expected],
        )
        .map_err(storage_err)?;
    Ok(updated > 0)
}

pub(crate) fn mark_os_skipped_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    node_id: &NodeId,
    rel_path: &RelPath,
    reason: &str,
) -> Result<(), TgTrunkError> {
    conn.execute(
        "INSERT INTO os_skipped_nodes (binding_id, node_id, rel_path, reason)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(binding_id, node_id) DO UPDATE SET
            rel_path = excluded.rel_path,
            reason = excluded.reason",
        params![
            binding_id.to_string(),
            node_id.to_string(),
            rel_path.as_str(),
            reason
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

pub(crate) fn clear_os_skipped_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    node_id: &NodeId,
) -> Result<(), TgTrunkError> {
    delete_by_binding_and_node(
        conn,
        "DELETE FROM os_skipped_nodes WHERE binding_id = ?1 AND node_id = ?2",
        binding_id,
        node_id,
    )
}

pub(crate) fn list_os_skipped_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
) -> Result<HashSet<NodeId>, TgTrunkError> {
    select_node_id_set_for_binding(
        conn,
        "SELECT node_id FROM os_skipped_nodes WHERE binding_id = ?1",
        binding_id,
    )
}

pub(crate) fn mark_local_dismissed_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    node_id: &NodeId,
    rel_path: &RelPath,
) -> Result<(), TgTrunkError> {
    conn.execute(
        "INSERT INTO local_dismissed_nodes (binding_id, node_id, rel_path)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(binding_id, node_id) DO UPDATE SET rel_path = excluded.rel_path",
        params![
            binding_id.to_string(),
            node_id.to_string(),
            rel_path.as_str()
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

pub(crate) fn clear_local_dismissed_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
    node_id: &NodeId,
) -> Result<(), TgTrunkError> {
    delete_by_binding_and_node(
        conn,
        "DELETE FROM local_dismissed_nodes WHERE binding_id = ?1 AND node_id = ?2",
        binding_id,
        node_id,
    )
}

pub(crate) fn list_local_dismissed_for_binding(
    conn: &Connection,
    binding_id: &BindingId,
) -> Result<HashSet<NodeId>, TgTrunkError> {
    select_node_id_set_for_binding(
        conn,
        "SELECT node_id FROM local_dismissed_nodes WHERE binding_id = ?1",
        binding_id,
    )
}

fn delete_by_binding_and_node(
    conn: &Connection,
    sql: &str,
    binding_id: &BindingId,
    node_id: &NodeId,
) -> Result<(), TgTrunkError> {
    conn.execute(sql, params![binding_id.to_string(), node_id.to_string()])
        .map_err(storage_err)?;
    Ok(())
}

fn select_node_id_set_for_binding(
    conn: &Connection,
    sql: &str,
    binding_id: &BindingId,
) -> Result<HashSet<NodeId>, TgTrunkError> {
    let mut stmt = conn.prepare(sql).map_err(storage_err)?;
    let rows = stmt
        .query_map(params![binding_id.to_string()], |row| {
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

#[expect(
    clippy::needless_pass_by_value,
    reason = "used directly in Result::map_err callbacks"
)]
pub(crate) fn storage_err(err: rusqlite::Error) -> TgTrunkError {
    TgTrunkError::Storage(err.to_string())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "used directly in Result::map_err callbacks"
)]
fn migration_err(err: rusqlite_migration::Error) -> TgTrunkError {
    TgTrunkError::Storage(err.to_string())
}

pub(crate) fn parse_from_sql<T>(raw: &str, col: usize) -> rusqlite::Result<T>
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

pub(crate) fn row_to_queue_job(row: &Row<'_>) -> rusqlite::Result<QueueJob> {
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

        let mut updated = regular;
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
        assert_eq!(
            store.list_pending_jobs().expect("list after complete"),
            [] as [tgtrunk_model::QueueJob; 0]
        );
    }

    #[test]
    fn app_state_round_trips_checkpoint_and_vv() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        assert_eq!(store.load_app_state().expect("load empty state"), None);

        let state = AppState {
            device_id: DeviceId::new(),
            channel_id: Some(ChannelId::new(-1_001_234_567_890)),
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

    #[test]
    fn pending_meta_written_before_app_state_moves_to_real_channel() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        store
            .save_pending_meta(b"early-delta")
            .expect("save pending meta before pairing");
        store
            .save_app_state(&AppState {
                device_id: DeviceId::new(),
                channel_id: Some(ChannelId::new(-100_999)),
                sync_root: Some(PathBuf::from("D:/Real")),
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: false,
            })
            .expect("save app state");
        assert_eq!(
            store.load_pending_meta().expect("load carried meta"),
            Some(b"early-delta".to_vec())
        );
    }

    struct TempDb(PathBuf);

    impl TempDb {
        fn new() -> Self {
            Self(
                std::env::temp_dir()
                    .join(format!("tgtrunk-store-test-{}.db", uuid::Uuid::new_v4())),
            )
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let mut file = self.0.as_os_str().to_os_string();
                file.push(suffix);
                let _ = std::fs::remove_file(PathBuf::from(file));
            }
        }
    }

    #[test]
    fn load_app_state_reflects_workspace_channel_and_binding_mutations() {
        use crate::SqliteWorkspaceStore;
        use tgtrunk_model::{ChannelRecord, WorkspaceStore};

        let db = TempDb::new();
        let store = SqliteLocalStore::open(&db.0).expect("open local store");
        let ws = SqliteWorkspaceStore::open(&db.0).expect("open workspace store");

        let dev = DeviceId::new();
        store
            .save_app_state(&AppState {
                device_id: dev,
                channel_id: Some(ChannelId::new(-1001)),
                sync_root: Some(PathBuf::from("D:/Alpha")),
                checkpoint_msg_id: Some(MessageId::new(10)),
                last_loro_vv: Some(vec![1]),
                last_snapshot_edit_date: 100,
                paused: false,
            })
            .expect("save initial app state");

        ws.upsert_channel(&ChannelRecord {
            channel_id: ChannelId::new(-1001),
            title: "Alpha".to_owned(),
            checkpoint_msg_id: Some(MessageId::new(42)),
            last_loro_vv: Some(vec![9, 8]),
            last_snapshot_edit_date: 999,
            last_seen_at: Some(1_700_000_000),
        })
        .expect("update channel");

        let mut binding = ws.list_bindings().expect("list bindings").remove(0);
        binding.paused = true;
        binding.local_root = Some(PathBuf::from("D:/AlphaMoved"));
        ws.update_binding(&binding).expect("update binding");

        let loaded = store
            .load_app_state()
            .expect("load app state")
            .expect("app state exists");
        assert_eq!(loaded.device_id, dev);
        assert_eq!(loaded.channel_id, Some(ChannelId::new(-1001)));
        assert_eq!(loaded.sync_root, Some(PathBuf::from("D:/AlphaMoved")));
        assert_eq!(loaded.checkpoint_msg_id, Some(MessageId::new(42)));
        assert_eq!(loaded.last_loro_vv, Some(vec![9, 8]));
        assert_eq!(loaded.last_snapshot_edit_date, 999);
        assert!(loaded.paused);

        ws.upsert_channel(&ChannelRecord {
            channel_id: ChannelId::new(-1002),
            title: "Beta".to_owned(),
            checkpoint_msg_id: Some(MessageId::new(77)),
            last_loro_vv: Some(vec![3, 4]),
            last_snapshot_edit_date: 1234,
            last_seen_at: Some(1_700_000_001),
        })
        .expect("insert second channel");
        binding.channel_id = ChannelId::new(-1002);
        ws.update_binding(&binding).expect("rebind channel");

        let rebound = store
            .load_app_state()
            .expect("load rebound app state")
            .expect("app state exists");
        assert_eq!(rebound.channel_id, Some(ChannelId::new(-1002)));
        assert_eq!(rebound.checkpoint_msg_id, Some(MessageId::new(77)));
        assert_eq!(rebound.last_loro_vv, Some(vec![3, 4]));
        assert_eq!(rebound.last_snapshot_edit_date, 1234);
    }

    #[test]
    fn save_app_state_without_sync_root_migrates_default_binding_off_default_channel() {
        use crate::SqliteWorkspaceStore;
        use tgtrunk_model::WorkspaceStore;

        let db = TempDb::new();
        let store = SqliteLocalStore::open(&db.0).expect("open local store");
        let ws = SqliteWorkspaceStore::open(&db.0).expect("open workspace store");

        let rel = RelPath::parse("notes/todo.txt").expect("valid rel path");
        store
            .enqueue_job(QueueJobKind::Upload, None, &rel, None)
            .expect("enqueue job");
        store
            .save_pending_meta(b"queued-delta")
            .expect("save pending meta on default channel");

        let dev = DeviceId::new();
        store
            .save_app_state(&AppState {
                device_id: dev,
                channel_id: Some(ChannelId::new(-1001)),
                sync_root: None,
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: true,
            })
            .expect("save app state without sync root");

        assert_eq!(
            ws.get_channel(ChannelId::new(DEFAULT_CHANNEL_ID))
                .expect("get default channel"),
            None
        );
        let bindings = ws.list_bindings().expect("list bindings");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].channel_id, ChannelId::new(-1001));
        assert!(bindings[0].paused);
        assert_eq!(
            ws.load_channel_pending_meta(ChannelId::new(-1001))
                .expect("load channel pending meta"),
            Some(b"queued-delta".to_vec())
        );

        assert_eq!(
            store.load_pending_meta().expect("load pending meta"),
            Some(b"queued-delta".to_vec())
        );
        let loaded = store
            .load_app_state()
            .expect("load app state")
            .expect("app state exists");
        assert_eq!(loaded.channel_id, Some(ChannelId::new(-1001)));
        assert_eq!(loaded.sync_root, None);
        assert!(loaded.paused);

        store
            .save_pending_meta(b"next-delta")
            .expect("save next pending meta");
        assert_eq!(
            ws.load_channel_pending_meta(ChannelId::new(-1001))
                .expect("load updated channel pending meta"),
            Some(b"next-delta".to_vec())
        );
        assert_eq!(
            ws.get_channel(ChannelId::new(DEFAULT_CHANNEL_ID))
                .expect("default channel still absent"),
            None
        );
    }

    #[test]
    fn load_app_state_hides_default_channel_and_syncs_paused_when_unpaired() {
        use crate::SqliteWorkspaceStore;
        use tgtrunk_model::WorkspaceStore;

        let db = TempDb::new();
        let store = SqliteLocalStore::open(&db.0).expect("open local store");
        let ws = SqliteWorkspaceStore::open(&db.0).expect("open workspace store");

        let rel = RelPath::parse("notes/queued.txt").expect("valid rel path");
        store
            .enqueue_job(QueueJobKind::Upload, None, &rel, None)
            .expect("enqueue job");

        let dev = DeviceId::new();
        store
            .save_app_state(&AppState {
                device_id: dev,
                channel_id: None,
                sync_root: None,
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: true,
            })
            .expect("save unpaired app state");

        let loaded = store
            .load_app_state()
            .expect("load app state")
            .expect("app state exists");
        assert_eq!(loaded.device_id, dev);
        assert_eq!(loaded.channel_id, None);
        assert_eq!(loaded.sync_root, None);
        assert!(loaded.paused);
        assert!(ws.list_bindings().expect("list bindings")[0].paused);
    }

    #[test]
    fn save_app_state_with_none_sync_root_clears_previous_local_root() {
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory store");
        let dev = DeviceId::new();

        store
            .save_app_state(&AppState {
                device_id: dev,
                channel_id: Some(ChannelId::new(-1001)),
                sync_root: Some(PathBuf::from("D:/Alpha")),
                checkpoint_msg_id: Some(MessageId::new(10)),
                last_loro_vv: None,
                last_snapshot_edit_date: 100,
                paused: false,
            })
            .expect("save initial state");
        store
            .save_app_state(&AppState {
                device_id: dev,
                channel_id: Some(ChannelId::new(-1001)),
                sync_root: None,
                checkpoint_msg_id: Some(MessageId::new(10)),
                last_loro_vv: None,
                last_snapshot_edit_date: 100,
                paused: false,
            })
            .expect("clear sync root");

        let loaded = store
            .load_app_state()
            .expect("load app state")
            .expect("app state exists");
        assert_eq!(loaded.sync_root, None);
    }
}
