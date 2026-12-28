-- Revert mount_node_state and restore NOT NULL local_root on sync_bindings.
-- Callers must set `PRAGMA foreign_keys = OFF` outside the migration transaction.

DROP TABLE mount_node_state;
DROP INDEX IF EXISTS idx_sync_bindings_mount_unique;

CREATE TABLE sync_bindings_old (
    binding_id TEXT PRIMARY KEY NOT NULL,
    channel_id INTEGER NOT NULL REFERENCES channels(channel_id) ON DELETE RESTRICT,
    local_root TEXT NOT NULL,
    remote_prefix TEXT,
    remote_prefix_norm TEXT NOT NULL DEFAULT '',
    sync_mode TEXT NOT NULL DEFAULT 'mirror',
    delete_policy TEXT NOT NULL DEFAULT 'keep_remote',
    paused INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(channel_id, local_root, remote_prefix_norm)
);

INSERT INTO sync_bindings_old (
    binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
    sync_mode, delete_policy, paused, created_at
)
SELECT
    binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
    sync_mode, delete_policy, paused, created_at
FROM sync_bindings
WHERE local_root IS NOT NULL;

DROP TABLE sync_bindings;
ALTER TABLE sync_bindings_old RENAME TO sync_bindings;
