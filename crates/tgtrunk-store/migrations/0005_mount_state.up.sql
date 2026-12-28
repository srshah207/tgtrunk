-- Allow mount-only bindings (local_root IS NULL) and persist per-node virtual mount state.
-- Callers must set `PRAGMA foreign_keys = OFF` outside the migration transaction before upgrading.

CREATE TABLE sync_bindings_new (
    binding_id TEXT PRIMARY KEY NOT NULL,
    channel_id INTEGER NOT NULL REFERENCES channels(channel_id) ON DELETE RESTRICT,
    local_root TEXT,
    remote_prefix TEXT,
    remote_prefix_norm TEXT NOT NULL DEFAULT '',
    sync_mode TEXT NOT NULL DEFAULT 'mirror',
    delete_policy TEXT NOT NULL DEFAULT 'keep_remote',
    paused INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(channel_id, local_root, remote_prefix_norm)
);

INSERT INTO sync_bindings_new (
    binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
    sync_mode, delete_policy, paused, created_at
)
SELECT
    binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm,
    sync_mode, delete_policy, paused, created_at
FROM sync_bindings;

DROP TABLE sync_bindings;
ALTER TABLE sync_bindings_new RENAME TO sync_bindings;

-- SQLite treats NULL != NULL in UNIQUE constraints, so guard duplicate mount-only rows explicitly.
CREATE UNIQUE INDEX idx_sync_bindings_mount_unique
    ON sync_bindings(channel_id, remote_prefix_norm)
    WHERE local_root IS NULL;

CREATE TABLE mount_node_state (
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
