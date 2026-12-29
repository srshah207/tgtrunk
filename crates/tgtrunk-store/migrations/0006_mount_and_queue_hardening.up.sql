-- Harden virtual-mount state, transfer_queue retry/coalescing, canonical subtrees, and path folding.
-- Callers must set `PRAGMA foreign_keys = OFF` outside the migration transaction before upgrading.

DROP INDEX IF EXISTS idx_sync_bindings_mount_unique;
CREATE UNIQUE INDEX idx_sync_bindings_canonical_subtree
    ON sync_bindings(channel_id, remote_prefix_norm);

CREATE TABLE mount_node_state_new (
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    hydration_state TEXT NOT NULL DEFAULT 'cloud'
        CHECK (hydration_state IN ('cloud', 'hydrating', 'synced', 'pinned_offline', 'dirty_local', 'error')),
    pinned_offline INTEGER NOT NULL DEFAULT 0 CHECK (pinned_offline IN (0, 1)),
    staged_path TEXT,
    staged_sha256 TEXT,
    staged_mtime INTEGER,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (binding_id, node_id)
);
INSERT INTO mount_node_state_new (
    binding_id, node_id, hydration_state, pinned_offline, staged_path, size_bytes, last_error, updated_at
)
SELECT
    binding_id,
    node_id,
    CASE
        WHEN dirty_local = 1 THEN 'dirty_local'
        WHEN hydration_state IN ('cloud', 'hydrating', 'synced', 'pinned_offline', 'dirty_local', 'error') THEN hydration_state
        ELSE 'error'
    END,
    CASE WHEN pinned_offline != 0 THEN 1 ELSE 0 END,
    staged_path,
    size_bytes,
    last_error,
    updated_at
FROM mount_node_state;
DROP TABLE mount_node_state;
ALTER TABLE mount_node_state_new RENAME TO mount_node_state;

CREATE TABLE transfer_queue_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    node_id TEXT,
    rel_path TEXT NOT NULL,
    target_msg_id INTEGER,
    expected_sha256 TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    UNIQUE (binding_id, rel_path, kind)
);
INSERT OR REPLACE INTO transfer_queue_new (
    id, binding_id, kind, node_id, rel_path, target_msg_id, attempts, last_error
)
SELECT id, binding_id, kind, node_id, rel_path, target_msg_id, attempts, last_error
FROM transfer_queue
ORDER BY id ASC;
DROP TABLE transfer_queue;
ALTER TABLE transfer_queue_new RENAME TO transfer_queue;
CREATE INDEX idx_transfer_queue_retry ON transfer_queue(next_retry_at, id);

ALTER TABLE synced_files ADD COLUMN rel_path_fold TEXT NOT NULL DEFAULT '';
UPDATE synced_files SET rel_path_fold = lower(rel_path) WHERE rel_path_fold = '';
CREATE INDEX idx_synced_files_fold ON synced_files(binding_id, rel_path_fold);
