-- Passive local index of snapshot VersionVectors enabling zero-download grace-period GC.

CREATE TABLE snapshot_index (
    channel_id INTEGER NOT NULL REFERENCES channels(channel_id) ON DELETE CASCADE,
    msg_id INTEGER NOT NULL,
    base_max_msg_id INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    vv_blob BLOB NOT NULL,
    is_legacy INTEGER NOT NULL DEFAULT 0 CHECK (is_legacy IN (0, 1)),
    PRIMARY KEY (channel_id, msg_id)
);

CREATE INDEX idx_snapshot_index_channel_created
    ON snapshot_index(channel_id, created_at);
