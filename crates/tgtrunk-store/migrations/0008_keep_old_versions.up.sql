-- Keep replaced versions in Telegram by default (global SSOT preference).
ALTER TABLE ui_preferences
    ADD COLUMN keep_old_versions INTEGER NOT NULL DEFAULT 1;
