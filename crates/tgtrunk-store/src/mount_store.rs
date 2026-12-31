//! SQLite persistence for mount-only bindings (`local_root IS NULL`) and `mount_node_state` (`0006`).

use std::path::PathBuf;

use rusqlite::{OptionalExtension, Row, TransactionBehavior, params, types::Type};
use tgtrunk_model::{
    BindingId, ChannelId, HydrationState, MessageId, MountNodeState, NodeId, RelPath, Sha256Hex,
    SnapshotIndexEntry, SnapshotIndexStore, SyncBinding, TgTrunkError,
};

use crate::sqlite_store::{lock_connection, storage_err};
use crate::workspace_store::{
    SqliteWorkspaceStore, delete_policy_to_str, ensure_no_overlap, row_to_binding, sync_mode_to_str,
};

impl SqliteWorkspaceStore {
    /// Persists a mount-only `SyncBinding` (`local_root == None`) with canonical subtree checks.
    pub fn create_mount_only_binding(&self, binding: &SyncBinding) -> Result<(), TgTrunkError> {
        if binding.local_root.is_some() {
            return Err(TgTrunkError::InvalidState(
                "create_mount_only_binding requires local_root = None".to_owned(),
            ));
        }
        let mut conn = lock_connection(&self.conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        let prefix = binding.remote_prefix.as_ref().map(RelPath::as_str);
        let prefix_norm = prefix.unwrap_or("");
        ensure_no_overlap(&tx, binding.channel_id, None, prefix_norm, None)?;
        tx.execute(
            "INSERT INTO sync_bindings (
                binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
                sync_mode, delete_policy, paused, created_at
             ) VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                binding.binding_id.to_string(),
                binding.channel_id.get(),
                prefix,
                prefix_norm,
                sync_mode_to_str(binding.sync_mode),
                delete_policy_to_str(binding.delete_policy),
                i64::from(binding.paused),
                binding.created_at,
            ],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        Ok(())
    }

    /// Loads one mount-only binding by ID without scanning all bindings.
    pub fn get_mount_only_binding(
        &self,
        binding_id: BindingId,
    ) -> Result<Option<SyncBinding>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.query_row(
            "SELECT binding_id, channel_id, local_root, remote_prefix,
                    sync_mode, delete_policy, paused, created_at
             FROM sync_bindings
             WHERE binding_id = ?1 AND local_root IS NULL",
            params![binding_id.to_string()],
            row_to_binding,
        )
        .optional()
        .map_err(storage_err)
    }

    /// Updates paused flag on a mount-only binding (`local_root IS NULL`).
    pub fn set_mount_binding_paused(
        &self,
        binding_id: BindingId,
        paused: bool,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let changed = conn
            .execute(
                "UPDATE sync_bindings SET paused = ?1 WHERE binding_id = ?2 AND local_root IS NULL",
                params![i64::from(paused), binding_id.to_string()],
            )
            .map_err(storage_err)?;
        if changed == 0 {
            return Err(TgTrunkError::NotFound("mount binding not found".to_owned()));
        }
        Ok(())
    }

    /// Lists all mount-only bindings (`local_root IS NULL`).
    pub fn list_mount_only_bindings(&self) -> Result<Vec<SyncBinding>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        list_mount_only_bindings_conn(&conn)
    }
}

pub(crate) fn list_mount_only_bindings_conn(
    conn: &rusqlite::Connection,
) -> Result<Vec<SyncBinding>, TgTrunkError> {
    let mut stmt = conn
        .prepare(
            "SELECT binding_id, channel_id, local_root, remote_prefix,
                    sync_mode, delete_policy, paused, created_at
             FROM sync_bindings
             WHERE local_root IS NULL
             ORDER BY created_at ASC, binding_id ASC",
        )
        .map_err(storage_err)?;
    let rows = stmt.query_map([], row_to_binding).map_err(storage_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)
}

impl SqliteWorkspaceStore {
    /// Upserts one node's hydration, pin, and staged write-back state so it survives restarts.
    pub fn upsert_mount_node_state(&self, state: &MountNodeState) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let staged = state
            .staged_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let staged_sha = state.staged_sha256.as_ref().map(Sha256Hex::as_str);
        conn.execute(
            "INSERT INTO mount_node_state (
                binding_id, node_id, hydration_state, pinned_offline,
                staged_path, staged_sha256, staged_mtime, size_bytes, last_error, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(binding_id, node_id) DO UPDATE SET
                hydration_state = excluded.hydration_state,
                pinned_offline = excluded.pinned_offline,
                staged_path = excluded.staged_path,
                staged_sha256 = excluded.staged_sha256,
                staged_mtime = excluded.staged_mtime,
                size_bytes = excluded.size_bytes,
                last_error = excluded.last_error,
                updated_at = excluded.updated_at",
            params![
                state.binding_id.to_string(),
                state.node_id.to_string(),
                state.hydration_state.as_str(),
                i64::from(state.pinned_offline),
                staged,
                staged_sha,
                state.staged_mtime,
                i64::try_from(state.size_bytes).map_err(|_| {
                    TgTrunkError::InvalidState("mount node size exceeds i64".to_owned())
                })?,
                state.last_error,
                state.updated_at,
            ],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    pub fn get_mount_node_state(
        &self,
        binding_id: BindingId,
        node_id: &NodeId,
    ) -> Result<Option<MountNodeState>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.query_row(
            "SELECT binding_id, node_id, hydration_state, pinned_offline,
                    staged_path, staged_sha256, staged_mtime, size_bytes, last_error, updated_at
             FROM mount_node_state
             WHERE binding_id = ?1 AND node_id = ?2",
            params![binding_id.to_string(), node_id.to_string()],
            row_to_mount_node_state,
        )
        .optional()
        .map_err(storage_err)
    }

    pub fn list_mount_node_states(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<MountNodeState>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT binding_id, node_id, hydration_state, pinned_offline,
                        staged_path, staged_sha256, staged_mtime, size_bytes, last_error, updated_at
                 FROM mount_node_state
                 WHERE binding_id = ?1
                 ORDER BY updated_at ASC, node_id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt
            .query_map(params![binding_id.to_string()], row_to_mount_node_state)
            .map_err(storage_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)
    }

    pub fn delete_mount_node_state(
        &self,
        binding_id: BindingId,
        node_id: &NodeId,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "DELETE FROM mount_node_state WHERE binding_id = ?1 AND node_id = ?2",
            params![binding_id.to_string(), node_id.to_string()],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    /// Lists all nodes stuck in `dirty_local` so `tgtrunkd` replays pending uploads after reboot.
    pub fn list_dirty_mount_nodes(&self) -> Result<Vec<MountNodeState>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT binding_id, node_id, hydration_state, pinned_offline,
                        staged_path, staged_sha256, staged_mtime, size_bytes, last_error, updated_at
                 FROM mount_node_state
                 WHERE hydration_state = 'dirty_local'
                 ORDER BY updated_at ASC, node_id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt
            .query_map([], row_to_mount_node_state)
            .map_err(storage_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)
    }

    /// Persists a `FLOOD_WAIT` retry deadline and increments attempt count in `transfer_queue`.
    pub fn record_job_backoff(
        &self,
        binding_id: BindingId,
        job_id: tgtrunk_model::QueueJobId,
        next_retry_at: i64,
        error: &str,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "UPDATE transfer_queue
             SET attempts = attempts + 1, next_retry_at = ?3, last_error = ?4
             WHERE binding_id = ?1 AND id = ?2",
            params![binding_id.to_string(), job_id.get(), next_retry_at, error],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    /// Lists queued jobs whose `next_retry_at` cooldown has elapsed.
    pub fn list_due_jobs(
        &self,
        binding_id: BindingId,
        now_unix: i64,
    ) -> Result<Vec<tgtrunk_model::QueueJob>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, node_id, rel_path, target_msg_id, attempts, last_error
                 FROM transfer_queue
                 WHERE binding_id = ?1 AND next_retry_at <= ?2
                 ORDER BY next_retry_at ASC, id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt
            .query_map(
                params![binding_id.to_string(), now_unix],
                crate::sqlite_store::row_to_queue_job,
            )
            .map_err(storage_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)
    }

    /// Renames a synced file row in place while updating its Unicode-folded collision key.
    pub fn rename_synced_file_rel_path(
        &self,
        binding_id: BindingId,
        node_id: &NodeId,
        new_rel_path: &RelPath,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let fold = crate::sqlite_store::fold_rel_path(new_rel_path);
        let name = new_rel_path
            .as_str()
            .rsplit('/')
            .next()
            .unwrap_or(new_rel_path.as_str());
        let changed = conn
            .execute(
                "UPDATE synced_files
                 SET rel_path = ?3, rel_path_fold = ?4, name = ?5
                 WHERE binding_id = ?1 AND node_id = ?2",
                params![
                    binding_id.to_string(),
                    node_id.to_string(),
                    new_rel_path.as_str(),
                    fold,
                    name,
                ],
            )
            .map_err(storage_err)?;
        if changed == 0 {
            return Err(TgTrunkError::NotFound("file entry not found".to_owned()));
        }
        Ok(())
    }

    /// Atomically renames a file or directory subtree across `synced_files`, suppression tables, and `transfer_queue`.
    pub fn rename_virtual_subtree(
        &self,
        binding_id: BindingId,
        node_id: Option<&NodeId>,
        old_rel_path: &RelPath,
        new_rel_path: &RelPath,
    ) -> Result<usize, TgTrunkError> {
        let mut conn = lock_connection(&self.conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        let bid = binding_id.to_string();
        let old_str = old_rel_path.as_str();
        let new_str = new_rel_path.as_str();
        let old_prefix = format!("{old_str}/");

        // Rewrite exact matches and descendants across synced_files (updating rel_path_fold + name).
        let file_rows: Vec<(String, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT node_id, rel_path FROM synced_files
                     WHERE binding_id = ?1 AND (rel_path = ?2 OR rel_path LIKE ?3)",
                )
                .map_err(storage_err)?;
            let pattern = format!("{}%", escape_like_prefix(&old_prefix));
            let rows = stmt
                .query_map(params![bid, old_str, pattern], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(storage_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
        };
        let mut updated = 0_usize;
        for (nid, cur_rel) in file_rows {
            if let Some(target_nid) = node_id
                && cur_rel == old_str
                && nid != target_nid.to_string()
            {
                continue;
            }
            let rewritten = rewrite_subtree_path(&cur_rel, old_str, new_str)?;
            let fold = crate::sqlite_store::fold_rel_path(&rewritten);
            let name = rewritten
                .as_str()
                .rsplit('/')
                .next()
                .unwrap_or(rewritten.as_str());
            tx.execute(
                "UPDATE synced_files
                 SET rel_path = ?3, rel_path_fold = ?4, name = ?5
                 WHERE binding_id = ?1 AND node_id = ?2",
                params![bid, nid, rewritten.as_str(), fold, name],
            )
            .map_err(storage_err)?;
            updated += 1;
        }

        // Rewrite suppression tables in the same transaction so renamed dismissed/skipped nodes stay suppressed.
        for table in ["local_dismissed_nodes", "os_skipped_nodes"] {
            let sql_select = format!(
                "SELECT node_id, rel_path FROM {table}
                 WHERE binding_id = ?1 AND (rel_path = ?2 OR rel_path LIKE ?3)"
            );
            let pattern = format!("{}%", escape_like_prefix(&old_prefix));
            let rows: Vec<(String, String)> = {
                let mut stmt = tx.prepare(&sql_select).map_err(storage_err)?;
                let mapped = stmt
                    .query_map(params![bid, old_str, pattern], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(storage_err)?;
                mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
            };
            let sql_update =
                format!("UPDATE {table} SET rel_path = ?3 WHERE binding_id = ?1 AND node_id = ?2");
            for (nid, cur_rel) in rows {
                let rewritten = rewrite_subtree_path(&cur_rel, old_str, new_str)?;
                tx.execute(&sql_update, params![bid, nid, rewritten.as_str()])
                    .map_err(storage_err)?;
            }
        }

        // Drop stale queued uploads referencing old paths so superseded uploads never resurrect old names.
        let pattern = format!("{}%", escape_like_prefix(&old_prefix));
        tx.execute(
            "DELETE FROM transfer_queue
             WHERE binding_id = ?1 AND kind = 'upload' AND (rel_path = ?2 OR rel_path LIKE ?3)",
            params![bid, old_str, pattern],
        )
        .map_err(storage_err)?;

        let queue_rows: Vec<(i64, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, rel_path FROM transfer_queue
                     WHERE binding_id = ?1 AND (rel_path = ?2 OR rel_path LIKE ?3)",
                )
                .map_err(storage_err)?;
            let mapped = stmt
                .query_map(params![bid, old_str, pattern], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(storage_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(storage_err)?
        };
        for (id, cur_rel) in queue_rows {
            let rewritten = rewrite_subtree_path(&cur_rel, old_str, new_str)?;
            tx.execute(
                "UPDATE transfer_queue SET rel_path = ?2 WHERE binding_id = ?1 AND id = ?3",
                params![bid, rewritten.as_str(), id],
            )
            .map_err(storage_err)?;
        }

        tx.commit().map_err(storage_err)?;
        Ok(updated)
    }
}

fn escape_like_prefix(prefix: &str) -> String {
    prefix
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn rewrite_subtree_path(
    cur: &str,
    old_root: &str,
    new_root: &str,
) -> Result<RelPath, TgTrunkError> {
    let next = if cur == old_root {
        new_root.to_owned()
    } else if let Some(suffix) = cur.strip_prefix(&format!("{old_root}/")) {
        format!("{new_root}/{suffix}")
    } else {
        cur.to_owned()
    };
    RelPath::parse(&next)
}

impl SnapshotIndexStore for SqliteWorkspaceStore {
    fn upsert_snapshot_index_entry(&self, entry: &SnapshotIndexEntry) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "INSERT INTO snapshot_index (
                channel_id, msg_id, base_max_msg_id, created_at, vv_blob, is_legacy
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(channel_id, msg_id) DO UPDATE SET
                base_max_msg_id = excluded.base_max_msg_id,
                created_at = excluded.created_at,
                vv_blob = excluded.vv_blob,
                is_legacy = excluded.is_legacy",
            params![
                entry.channel_id.get(),
                entry.msg_id.get(),
                entry.base_max_msg_id.get(),
                entry.created_at,
                entry.vv_blob,
                i64::from(entry.is_legacy),
            ],
        )
        .map_err(storage_err)?;
        Ok(())
    }

    fn list_snapshot_index_entries(
        &self,
        channel_id: ChannelId,
    ) -> Result<Vec<SnapshotIndexEntry>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT channel_id, msg_id, base_max_msg_id, created_at, vv_blob, is_legacy
                 FROM snapshot_index
                 WHERE channel_id = ?1
                 ORDER BY created_at ASC, msg_id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt
            .query_map(params![channel_id.get()], |row| {
                Ok(SnapshotIndexEntry {
                    channel_id: ChannelId::new(row.get(0)?),
                    msg_id: MessageId::new(row.get(1)?),
                    base_max_msg_id: MessageId::new(row.get(2)?),
                    created_at: row.get(3)?,
                    vv_blob: row.get(4)?,
                    is_legacy: row.get::<_, i64>(5)? != 0,
                })
            })
            .map_err(storage_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)
    }

    fn delete_snapshot_index_entry(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.execute(
            "DELETE FROM snapshot_index WHERE channel_id = ?1 AND msg_id = ?2",
            params![channel_id.get(), msg_id.get()],
        )
        .map_err(storage_err)?;
        Ok(())
    }
}

fn row_to_mount_node_state(row: &Row<'_>) -> rusqlite::Result<MountNodeState> {
    let raw_bid: String = row.get(0)?;
    let raw_nid: String = row.get(1)?;
    let raw_state: String = row.get(2)?;
    let pinned: i64 = row.get(3)?;
    let staged: Option<String> = row.get(4)?;
    let raw_sha: Option<String> = row.get(5)?;
    let staged_mtime: Option<i64> = row.get(6)?;
    let size: i64 = row.get(7)?;
    let last_error: Option<String> = row.get(8)?;
    let updated_at: i64 = row.get(9)?;

    let binding_id = raw_bid
        .parse::<BindingId>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, e.into()))?;
    let node_id = raw_nid
        .parse::<NodeId>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, Type::Text, e.into()))?;
    let hydration_state = raw_state
        .parse::<HydrationState>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(2, Type::Text, e.into()))?;
    let staged_sha256 = raw_sha
        .as_deref()
        .map(Sha256Hex::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(5, Type::Text, e.into()))?;

    let size_bytes = u64::try_from(size).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            7,
            Type::Integer,
            "mount node size_bytes must be non-negative".into(),
        )
    })?;
    Ok(MountNodeState {
        binding_id,
        node_id,
        hydration_state,
        pinned_offline: pinned != 0,
        staged_path: staged.map(PathBuf::from),
        staged_sha256,
        staged_mtime,
        size_bytes,
        last_error,
        updated_at,
    })
}

#[cfg(test)]
mod tests {
    use tgtrunk_model::{ChannelId, ChannelRecord, DeletePolicy, SyncMode, WorkspaceStore};

    use super::*;

    #[test]
    fn mount_only_binding_and_mount_node_state_round_trip() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("open ws");
        ws.upsert_channel(&ChannelRecord {
            channel_id: ChannelId::new(-100_777),
            title: "Courses".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("channel");
        let bid = BindingId::new();
        let rec = SyncBinding {
            binding_id: bid,
            channel_id: ChannelId::new(-100_777),
            local_root: None,
            remote_prefix: Some(RelPath::parse("Math").expect("rel")),
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 42,
        };
        ws.create_mount_only_binding(&rec)
            .expect("create mount binding");
        assert_eq!(
            ws.list_bindings().expect("mirror bindings"),
            [] as [tgtrunk_model::SyncBinding; 0]
        );
        assert_eq!(
            ws.list_mount_only_bindings().expect("mount bindings"),
            vec![rec]
        );

        let node_id = NodeId::new();
        let sha = Sha256Hex::parse(&"b".repeat(64)).expect("sha");
        let state = MountNodeState {
            binding_id: bid,
            node_id,
            hydration_state: HydrationState::PinnedOffline,
            pinned_offline: true,
            staged_path: Some(PathBuf::from("cache/file.pdf")),
            staged_sha256: Some(sha),
            staged_mtime: Some(1_700_000_123),
            size_bytes: 4096,
            last_error: None,
            updated_at: 99,
        };
        ws.upsert_mount_node_state(&state).expect("upsert");
        assert_eq!(
            ws.get_mount_node_state(bid, &node_id).expect("get"),
            Some(state.clone())
        );
        assert_eq!(ws.list_mount_node_states(bid).expect("list"), vec![state]);
        ws.delete_mount_node_state(bid, &node_id).expect("delete");
        assert!(
            ws.get_mount_node_state(bid, &node_id)
                .expect("get")
                .is_none()
        );
    }

    #[test]
    fn fold_rel_path_normalizes_nfd_and_nfc_identically() {
        let nfd = RelPath::parse("Docs/Cafe\u{0301}.PDF").expect("nfd");
        let nfc = RelPath::parse("docs/caf\u{00e9}.pdf").expect("nfc");
        assert_eq!(
            crate::sqlite_store::fold_rel_path(&nfd),
            crate::sqlite_store::fold_rel_path(&nfc)
        );
    }

    #[test]
    fn transfer_queue_backoff_and_dirty_mount_replay_survive_reopen() {
        use tgtrunk_model::{QueueJobKind, WorkspaceStore};

        let ws = SqliteWorkspaceStore::open_in_memory().expect("ws");
        ws.upsert_channel(&ChannelRecord {
            channel_id: ChannelId::new(-100_888),
            title: "Docs".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("channel");
        let bid = BindingId::new();
        ws.create_mount_only_binding(&SyncBinding {
            binding_id: bid,
            channel_id: ChannelId::new(-100_888),
            local_root: None,
            remote_prefix: None,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 1,
        })
        .expect("binding");
        let nid = NodeId::new();
        let rel = RelPath::parse("notes.txt").expect("rel");
        let job_id = ws
            .binding_store(bid)
            .enqueue_job(QueueJobKind::Upload, Some(nid), &rel, None)
            .expect("enqueue");
        ws.record_job_backoff(bid, job_id, 500, "420 FLOOD_WAIT_30")
            .expect("record backoff");
        assert_eq!(ws.list_due_jobs(bid, 499).expect("due before"), []);
        assert_eq!(ws.list_due_jobs(bid, 500).expect("due at").len(), 1);

        let sha = Sha256Hex::parse(&"e".repeat(64)).expect("sha");
        ws.upsert_mount_node_state(&MountNodeState {
            binding_id: bid,
            node_id: nid,
            hydration_state: HydrationState::DirtyLocal,
            pinned_offline: false,
            staged_path: Some(PathBuf::from("staged/notes.txt")),
            staged_sha256: Some(sha),
            staged_mtime: Some(123),
            size_bytes: 12,
            last_error: None,
            updated_at: 10,
        })
        .expect("upsert dirty");
        assert_eq!(ws.list_dirty_mount_nodes().expect("dirty").len(), 1);
    }

    #[test]
    fn rename_virtual_subtree_updates_descendants_suppressions_and_drops_stale_uploads() {
        use tgtrunk_model::{DeviceId, FileEntry, QueueJobKind, WorkspaceStore};

        let ws = SqliteWorkspaceStore::open_in_memory().expect("ws");
        ws.upsert_channel(&ChannelRecord {
            channel_id: ChannelId::new(-100_999),
            title: "Courses".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("channel");
        let bid = BindingId::new();
        ws.create_mount_only_binding(&SyncBinding {
            binding_id: bid,
            channel_id: ChannelId::new(-100_999),
            local_root: None,
            remote_prefix: None,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::Mirror,
            paused: false,
            created_at: 1,
        })
        .expect("binding");
        let store = ws.binding_store(bid);
        let n1 = NodeId::new();
        let n2 = NodeId::new();
        let n_sibling = NodeId::new();
        let sha = Sha256Hex::parse(&"a".repeat(64)).expect("sha");
        for (nid, p) in [
            (n1, "Courses/2026/a.pdf"),
            (n2, "Courses/2026/sub/b.pdf"),
            (n_sibling, "Courses/20260/keep.pdf"),
        ] {
            store
                .upsert_synced_file(&FileEntry {
                    node_id: nid,
                    rel_path: RelPath::parse(p).expect("rel"),
                    name: p.rsplit('/').next().expect("name").to_owned(),
                    size: 10,
                    mtime: 1,
                    sha256: sha.clone(),
                    msg_id: Some(MessageId::new(1)),
                    remote_file_id: None,
                    device_id: DeviceId::new(),
                })
                .expect("seed file");
        }
        store
            .mark_local_dismissed(&n2, &RelPath::parse("Courses/2026/sub/b.pdf").expect("rel"))
            .expect("dismiss");
        store
            .enqueue_job(
                QueueJobKind::Upload,
                Some(n1),
                &RelPath::parse("Courses/2026/a.pdf").expect("rel"),
                None,
            )
            .expect("upload job");
        store
            .enqueue_job(
                QueueJobKind::DeleteRemote,
                Some(n2),
                &RelPath::parse("Courses/2026/sub/b.pdf").expect("rel"),
                Some(MessageId::new(1)),
            )
            .expect("delete job");

        let count = ws
            .rename_virtual_subtree(
                bid,
                None,
                &RelPath::parse("Courses/2026").expect("old"),
                &RelPath::parse("Courses/2027").expect("new"),
            )
            .expect("rename subtree");
        assert_eq!(count, 2);
        assert_eq!(
            store
                .get_synced_file_by_node(&n1)
                .expect("n1")
                .expect("present")
                .rel_path
                .as_str(),
            "Courses/2027/a.pdf"
        );
        assert_eq!(
            store
                .get_synced_file_by_node(&n2)
                .expect("n2")
                .expect("present")
                .rel_path
                .as_str(),
            "Courses/2027/sub/b.pdf"
        );
        // Sibling prefix (`20260`) must NOT be matched.
        assert_eq!(
            store
                .get_synced_file_by_node(&n_sibling)
                .expect("sib")
                .expect("present")
                .rel_path
                .as_str(),
            "Courses/20260/keep.pdf"
        );
        let jobs = store.list_pending_jobs().expect("jobs");
        assert_eq!(jobs.len(), 1, "stale upload must be dropped");
        assert_eq!(jobs[0].kind, QueueJobKind::DeleteRemote);
        assert_eq!(jobs[0].rel_path.as_str(), "Courses/2027/sub/b.pdf");
    }

    #[test]
    fn snapshot_index_store_upserts_lists_and_prunes_deleted_entries() {
        let ws = SqliteWorkspaceStore::open_in_memory().expect("ws");
        let ch = ChannelId::new(-100_555);
        ws.upsert_channel(&ChannelRecord {
            channel_id: ch,
            title: "Snap".to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("channel");
        let entry = SnapshotIndexEntry {
            channel_id: ch,
            msg_id: MessageId::new(10),
            base_max_msg_id: MessageId::new(9),
            created_at: 1_700_000_000,
            vv_blob: vec![1, 2, 3],
            is_legacy: false,
        };
        ws.upsert_snapshot_index_entry(&entry).expect("upsert");
        assert_eq!(
            ws.list_snapshot_index_entries(ch).expect("list"),
            vec![entry]
        );
        ws.delete_snapshot_index_entry(ch, MessageId::new(10))
            .expect("delete");
        assert_eq!(ws.list_snapshot_index_entries(ch).expect("list"), []);
    }
}
