-- Revert migration 0006 back to 0005 schema.
-- Callers must set `PRAGMA foreign_keys = OFF` outside the migration transaction before downgrading.

DROP INDEX IF EXISTS idx_synced_files_fold;
ALTER TABLE synced_files DROP COLUMN rel_path_fold;

DROP INDEX IF EXISTS idx_transfer_queue_retry;
CREATE TABLE transfer_queue_old (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    node_id TEXT,
    rel_path TEXT NOT NULL,
    target_msg_id INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
INSERT INTO transfer_queue_old (
    id, binding_id, kind, node_id, rel_path, target_msg_id, attempts, last_error
)
SELECT id, binding_id, kind, node_id, rel_path, target_msg_id, attempts, last_error
FROM transfer_queue;
DROP TABLE transfer_queue;
ALTER TABLE transfer_queue_old RENAME TO transfer_queue;

CREATE TABLE mount_node_state_old (
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    hydration_state TEXT NOT NULL DEFAULT 'cloud',
    pinned_offline INTEGER NOT NULL DEFAULT 0,
    dirty_local INTEGER NOT NULL DEFAULT 0,
    staged_path TEXT,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (binding_id, node_id)
);
INSERT INTO mount_node_state_old (
    binding_id, node_id, hydration_state, pinned_offline, dirty_local, staged_path, size_bytes, last_error, updated_at
)
SELECT
    binding_id,
    node_id,
    hydration_state,
    pinned_offline,
    CASE WHEN hydration_state = 'dirty_local' THEN 1 ELSE 0 END,
    staged_path,
    size_bytes,
    last_error,
    updated_at
FROM mount_node_state;
DROP TABLE mount_node_state;
ALTER TABLE mount_node_state_old RENAME TO mount_node_state;

DROP INDEX IF EXISTS idx_sync_bindings_canonical_subtree;
CREATE UNIQUE INDEX idx_sync_bindings_mount_unique
    ON sync_bindings(channel_id, remote_prefix_norm)
    WHERE local_root IS NULL;
