-- Revert N:M v3 schema back to single-binding v2 schema using the primary binding.

CREATE TABLE pending_meta (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    delta_bytes BLOB NOT NULL
);

INSERT INTO pending_meta (singleton_id, delta_bytes)
SELECT 1, c.pending_meta
FROM channels c
WHERE c.channel_id = COALESCE(
    (SELECT sb.channel_id FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1),
    (SELECT ch.channel_id FROM channels ch ORDER BY ch.channel_id ASC LIMIT 1)
) AND c.pending_meta IS NOT NULL;

UPDATE app_state
SET
    channel_id = COALESCE(
        (SELECT sb.channel_id FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1),
        (SELECT ch.channel_id FROM channels ch ORDER BY ch.channel_id ASC LIMIT 1)
    ),
    sync_root = (
        SELECT sb.local_root FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1
    ),
    checkpoint_msg_id = (
        SELECT c.checkpoint_msg_id FROM channels c
        WHERE c.channel_id = COALESCE(
            (SELECT sb.channel_id FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1),
            (SELECT ch.channel_id FROM channels ch ORDER BY ch.channel_id ASC LIMIT 1)
        )
    ),
    last_loro_vv = (
        SELECT c.last_loro_vv FROM channels c
        WHERE c.channel_id = COALESCE(
            (SELECT sb.channel_id FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1),
            (SELECT ch.channel_id FROM channels ch ORDER BY ch.channel_id ASC LIMIT 1)
        )
    ),
    last_snapshot_edit_date = COALESCE(
        (
            SELECT c.last_snapshot_edit_date FROM channels c
            WHERE c.channel_id = COALESCE(
                (SELECT sb.channel_id FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1),
                (SELECT ch.channel_id FROM channels ch ORDER BY ch.channel_id ASC LIMIT 1)
            )
        ),
        0
    ),
    paused = COALESCE(
        (SELECT sb.paused FROM sync_bindings sb ORDER BY sb.created_at ASC, sb.binding_id ASC LIMIT 1),
        0
    )
WHERE singleton_id = 1;

CREATE TABLE synced_files_legacy (
    node_id TEXT PRIMARY KEY NOT NULL,
    rel_path TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    msg_id INTEGER,
    remote_file_id TEXT,
    device_id TEXT NOT NULL
);
INSERT INTO synced_files_legacy (
    node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
)
SELECT node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
FROM synced_files
WHERE binding_id = (
    SELECT binding_id FROM sync_bindings ORDER BY created_at ASC, binding_id ASC LIMIT 1
);
DROP TABLE synced_files;
ALTER TABLE synced_files_legacy RENAME TO synced_files;

CREATE TABLE transfer_queue_legacy (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    node_id TEXT,
    rel_path TEXT NOT NULL,
    target_msg_id INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
INSERT INTO transfer_queue_legacy (
    id, kind, node_id, rel_path, target_msg_id, attempts, last_error
)
SELECT id, kind, node_id, rel_path, target_msg_id, attempts, last_error
FROM transfer_queue
WHERE binding_id = (
    SELECT binding_id FROM sync_bindings ORDER BY created_at ASC, binding_id ASC LIMIT 1
);
DROP TABLE transfer_queue;
ALTER TABLE transfer_queue_legacy RENAME TO transfer_queue;

CREATE TABLE os_skipped_nodes_legacy (
    node_id TEXT PRIMARY KEY NOT NULL,
    rel_path TEXT NOT NULL,
    reason TEXT NOT NULL
);
INSERT INTO os_skipped_nodes_legacy (node_id, rel_path, reason)
SELECT node_id, rel_path, reason
FROM os_skipped_nodes
WHERE binding_id = (
    SELECT binding_id FROM sync_bindings ORDER BY created_at ASC, binding_id ASC LIMIT 1
);
DROP TABLE os_skipped_nodes;
ALTER TABLE os_skipped_nodes_legacy RENAME TO os_skipped_nodes;

CREATE TABLE local_dismissed_nodes_legacy (
    node_id TEXT PRIMARY KEY NOT NULL,
    rel_path TEXT NOT NULL
);
INSERT INTO local_dismissed_nodes_legacy (node_id, rel_path)
SELECT node_id, rel_path
FROM local_dismissed_nodes
WHERE binding_id = (
    SELECT binding_id FROM sync_bindings ORDER BY created_at ASC, binding_id ASC LIMIT 1
);
DROP TABLE local_dismissed_nodes;
ALTER TABLE local_dismissed_nodes_legacy RENAME TO local_dismissed_nodes;

DROP TABLE sync_bindings;
DROP TABLE channels;
DROP TABLE ui_preferences;
