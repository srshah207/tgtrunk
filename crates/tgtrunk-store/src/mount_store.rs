//! SQLite persistence for mount-only bindings (`local_root IS NULL`) and `mount_node_state` (`0005`).

use std::path::PathBuf;

use rusqlite::{OptionalExtension, Row, params, types::Type};
use tgtrunk_model::{
    BindingId, ChannelId, HydrationState, MountBindingRecord, MountNodeState, NodeId, RelPath,
    TgTrunkError,
};

use crate::sqlite_store::{lock_connection, storage_err};
use crate::workspace_store::{
    SqliteWorkspaceStore, delete_policy_to_str, str_to_delete_policy, str_to_sync_mode,
    sync_mode_to_str,
};

impl SqliteWorkspaceStore {
    /// Persists a mount-only binding with `local_root = NULL` (no duplicate PC folder copy).
    pub fn create_mount_only_binding(
        &self,
        binding: &MountBindingRecord,
    ) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let prefix = binding.remote_prefix.as_ref().map(RelPath::as_str);
        let prefix_norm = prefix.unwrap_or("");
        conn.execute(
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
        Ok(())
    }

    /// Loads one mount-only binding by ID without scanning all bindings.
    pub fn get_mount_only_binding(
        &self,
        binding_id: BindingId,
    ) -> Result<Option<MountBindingRecord>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        conn.query_row(
            "SELECT binding_id, channel_id, remote_prefix, sync_mode, delete_policy, paused, created_at
             FROM sync_bindings
             WHERE binding_id = ?1 AND local_root IS NULL",
            params![binding_id.to_string()],
            row_to_mount_binding,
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
    pub fn list_mount_only_bindings(&self) -> Result<Vec<MountBindingRecord>, TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let mut stmt = conn
            .prepare(
                "SELECT binding_id, channel_id, remote_prefix, sync_mode, delete_policy, paused, created_at
                 FROM sync_bindings
                 WHERE local_root IS NULL
                 ORDER BY created_at ASC, binding_id ASC",
            )
            .map_err(storage_err)?;
        let rows = stmt
            .query_map([], row_to_mount_binding)
            .map_err(storage_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage_err)
    }

    /// Upserts one node's hydration, pin, and dirty state so it survives daemon restarts.
    pub fn upsert_mount_node_state(&self, state: &MountNodeState) -> Result<(), TgTrunkError> {
        let conn = lock_connection(&self.conn)?;
        let staged = state
            .staged_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        conn.execute(
            "INSERT INTO mount_node_state (
                binding_id, node_id, hydration_state, pinned_offline, dirty_local,
                staged_path, size_bytes, last_error, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(binding_id, node_id) DO UPDATE SET
                hydration_state = excluded.hydration_state,
                pinned_offline = excluded.pinned_offline,
                dirty_local = excluded.dirty_local,
                staged_path = excluded.staged_path,
                size_bytes = excluded.size_bytes,
                last_error = excluded.last_error,
                updated_at = excluded.updated_at",
            params![
                state.binding_id.to_string(),
                state.node_id.to_string(),
                state.hydration_state.as_str(),
                i64::from(state.pinned_offline),
                i64::from(state.dirty_local),
                staged,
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
            "SELECT binding_id, node_id, hydration_state, pinned_offline, dirty_local,
                    staged_path, size_bytes, last_error, updated_at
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
                "SELECT binding_id, node_id, hydration_state, pinned_offline, dirty_local,
                        staged_path, size_bytes, last_error, updated_at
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
}

fn row_to_mount_binding(row: &Row<'_>) -> rusqlite::Result<MountBindingRecord> {
    let raw_id: String = row.get(0)?;
    let channel_id: i64 = row.get(1)?;
    let raw_prefix: Option<String> = row.get(2)?;
    let raw_mode: String = row.get(3)?;
    let raw_policy: String = row.get(4)?;
    let paused: i64 = row.get(5)?;
    let created_at: i64 = row.get(6)?;

    let binding_id = raw_id
        .parse::<BindingId>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, e.into()))?;
    let remote_prefix = raw_prefix
        .map(|s| RelPath::parse(&s))
        .transpose()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(2, Type::Text, e.into()))?;
    let sync_mode = str_to_sync_mode(&raw_mode).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(3, Type::Text, "unknown sync mode".into())
    })?;
    let delete_policy = str_to_delete_policy(&raw_policy).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(4, Type::Text, "unknown delete policy".into())
    })?;

    Ok(MountBindingRecord {
        binding_id,
        channel_id: ChannelId::new(channel_id),
        remote_prefix,
        sync_mode,
        delete_policy,
        paused: paused != 0,
        created_at,
    })
}

fn row_to_mount_node_state(row: &Row<'_>) -> rusqlite::Result<MountNodeState> {
    let raw_bid: String = row.get(0)?;
    let raw_nid: String = row.get(1)?;
    let raw_state: String = row.get(2)?;
    let pinned: i64 = row.get(3)?;
    let dirty: i64 = row.get(4)?;
    let staged: Option<String> = row.get(5)?;
    let size: i64 = row.get(6)?;
    let last_error: Option<String> = row.get(7)?;
    let updated_at: i64 = row.get(8)?;

    let binding_id = raw_bid
        .parse::<BindingId>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, e.into()))?;
    let node_id = raw_nid
        .parse::<NodeId>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, Type::Text, e.into()))?;
    let hydration_state = raw_state
        .parse::<HydrationState>()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(2, Type::Text, e.into()))?;

    let size_bytes = u64::try_from(size).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            Type::Integer,
            "mount node size_bytes must be non-negative".into(),
        )
    })?;
    Ok(MountNodeState {
        binding_id,
        node_id,
        hydration_state,
        pinned_offline: pinned != 0,
        dirty_local: dirty != 0,
        staged_path: staged.map(PathBuf::from),
        size_bytes,
        last_error,
        updated_at,
    })
}

#[cfg(test)]
mod tests {
    use tgtrunk_model::{ChannelRecord, DeletePolicy, SyncMode, WorkspaceStore};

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
        let rec = MountBindingRecord {
            binding_id: bid,
            channel_id: ChannelId::new(-100_777),
            remote_prefix: Some(RelPath::parse("Math").expect("rel")),
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 42,
        };
        ws.create_mount_only_binding(&rec)
            .expect("create mount binding");
        assert!(ws.list_bindings().expect("mirror bindings").is_empty());
        assert_eq!(
            ws.list_mount_only_bindings().expect("mount bindings"),
            vec![rec]
        );

        let node_id = NodeId::new();
        let state = MountNodeState {
            binding_id: bid,
            node_id,
            hydration_state: HydrationState::PinnedOffline,
            pinned_offline: true,
            dirty_local: false,
            staged_path: Some(PathBuf::from("cache/file.pdf")),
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
}
