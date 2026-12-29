-- Revert snapshot_index table back to migration 0006.

DROP INDEX IF EXISTS idx_snapshot_index_channel_created;
DROP TABLE IF EXISTS snapshot_index;
