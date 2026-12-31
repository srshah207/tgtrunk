-- Consolidate real UI settings into ui_preferences as the single source of truth.
ALTER TABLE ui_preferences
    ADD COLUMN desktop_notify_mode TEXT NOT NULL DEFAULT 'silent';
ALTER TABLE ui_preferences
    ADD COLUMN default_sync_mode TEXT NOT NULL DEFAULT 'mirror';
ALTER TABLE ui_preferences
    ADD COLUMN developer_mode INTEGER NOT NULL DEFAULT 0;
ALTER TABLE ui_preferences
    ADD COLUMN parallel_transfers INTEGER NOT NULL DEFAULT 2;
