-- Persist the 1B/6A "Start at login" toggle (enabled by default for new and upgraded installs).
ALTER TABLE ui_preferences
    ADD COLUMN start_at_login INTEGER NOT NULL DEFAULT 1;
