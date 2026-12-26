-- Machine-local state for TgTrunk (`local.db`).
-- Tracks synced files, durable transfer queue, pairing checkpoint, and per-OS/local skips.

CREATE TABLE synced_files (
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

CREATE TABLE transfer_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    node_id TEXT,
    rel_path TEXT NOT NULL,
    target_msg_id INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);

CREATE TABLE app_state (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    device_id TEXT NOT NULL,
    channel_id INTEGER,
    sync_root TEXT,
    checkpoint_msg_id INTEGER,
    last_loro_vv BLOB,
    last_snapshot_edit_date INTEGER NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE os_skipped_nodes (
    node_id TEXT PRIMARY KEY NOT NULL,
    rel_path TEXT NOT NULL,
    reason TEXT NOT NULL
);

CREATE TABLE local_dismissed_nodes (
    node_id TEXT PRIMARY KEY NOT NULL,
    rel_path TEXT NOT NULL
);
