-- Evolve single-binding v2 schema into N:M channels, sync_bindings, and ui_preferences.
-- Keeps app_state intact for backward compatibility and drops pending_meta after copying bytes.

CREATE TABLE channels (
    channel_id INTEGER PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    checkpoint_msg_id INTEGER,
    last_loro_vv BLOB,
    last_snapshot_edit_date INTEGER NOT NULL DEFAULT 0,
    pending_meta BLOB,
    last_seen_at INTEGER
);

CREATE TABLE sync_bindings (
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

CREATE TABLE ui_preferences (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    theme TEXT NOT NULL DEFAULT 'graphite',
    accent TEXT NOT NULL DEFAULT 'blue',
    density TEXT NOT NULL DEFAULT 'compact',
    corners TEXT NOT NULL DEFAULT 'sharp',
    default_delete_policy TEXT NOT NULL DEFAULT 'keep_remote',
    last_seen_version TEXT,
    pending_release_notes TEXT,
    previous_version TEXT
);

-- Copy existing v2 channel checkpoint and pending_meta bytes even when sync_root is NULL.
INSERT INTO channels (
    channel_id,
    title,
    checkpoint_msg_id,
    last_loro_vv,
    last_snapshot_edit_date,
    pending_meta,
    last_seen_at
)
SELECT
    a.channel_id,
    'Channel ' || a.channel_id,
    a.checkpoint_msg_id,
    a.last_loro_vv,
    a.last_snapshot_edit_date,
    (SELECT delta_bytes FROM pending_meta WHERE singleton_id = 1),
    0
FROM app_state a
WHERE a.singleton_id = 1 AND a.channel_id IS NOT NULL;

-- Preserve M1 delete semantics ('mirror') on the migrated binding row.
INSERT INTO sync_bindings (
    binding_id,
    channel_id,
    local_root,
    remote_prefix,
    remote_prefix_norm,
    sync_mode,
    delete_policy,
    paused,
    created_at
)
SELECT
    '00000000-0000-4000-8000-000000000001',
    a.channel_id,
    a.sync_root,
    NULL,
    '',
    'mirror',
    'mirror',
    a.paused,
    0
FROM app_state a
WHERE a.singleton_id = 1 AND a.channel_id IS NOT NULL AND a.sync_root IS NOT NULL;

-- Rebuild synced_files scoped by binding_id.
CREATE TABLE synced_files_new (
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    msg_id INTEGER,
    remote_file_id TEXT,
    device_id TEXT NOT NULL,
    PRIMARY KEY (binding_id, node_id),
    UNIQUE (binding_id, rel_path)
);
INSERT INTO synced_files_new (
    binding_id, node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
)
SELECT
    '00000000-0000-4000-8000-000000000001',
    node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
FROM synced_files
WHERE EXISTS (
    SELECT 1 FROM sync_bindings WHERE binding_id = '00000000-0000-4000-8000-000000000001'
);
DROP TABLE synced_files;
ALTER TABLE synced_files_new RENAME TO synced_files;

-- Rebuild transfer_queue scoped by binding_id, preserving existing job ids.
CREATE TABLE transfer_queue_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    node_id TEXT,
    rel_path TEXT NOT NULL,
    target_msg_id INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
INSERT INTO transfer_queue_new (
    id, binding_id, kind, node_id, rel_path, target_msg_id, attempts, last_error
)
SELECT
    id,
    '00000000-0000-4000-8000-000000000001',
    kind, node_id, rel_path, target_msg_id, attempts, last_error
FROM transfer_queue
WHERE EXISTS (
    SELECT 1 FROM sync_bindings WHERE binding_id = '00000000-0000-4000-8000-000000000001'
);
DROP TABLE transfer_queue;
ALTER TABLE transfer_queue_new RENAME TO transfer_queue;

-- Rebuild os_skipped_nodes scoped by binding_id.
CREATE TABLE os_skipped_nodes_new (
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (binding_id, node_id)
);
INSERT INTO os_skipped_nodes_new (binding_id, node_id, rel_path, reason)
SELECT '00000000-0000-4000-8000-000000000001', node_id, rel_path, reason
FROM os_skipped_nodes
WHERE EXISTS (
    SELECT 1 FROM sync_bindings WHERE binding_id = '00000000-0000-4000-8000-000000000001'
);
DROP TABLE os_skipped_nodes;
ALTER TABLE os_skipped_nodes_new RENAME TO os_skipped_nodes;

-- Rebuild local_dismissed_nodes scoped by binding_id.
CREATE TABLE local_dismissed_nodes_new (
    binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    PRIMARY KEY (binding_id, node_id)
);
INSERT INTO local_dismissed_nodes_new (binding_id, node_id, rel_path)
SELECT '00000000-0000-4000-8000-000000000001', node_id, rel_path
FROM local_dismissed_nodes
WHERE EXISTS (
    SELECT 1 FROM sync_bindings WHERE binding_id = '00000000-0000-4000-8000-000000000001'
);
DROP TABLE local_dismissed_nodes;
ALTER TABLE local_dismissed_nodes_new RENAME TO local_dismissed_nodes;

INSERT INTO ui_preferences (
    singleton_id, theme, accent, density, corners, default_delete_policy
) VALUES (1, 'graphite', 'blue', 'compact', 'sharp', 'keep_remote');

DROP TABLE pending_meta;
