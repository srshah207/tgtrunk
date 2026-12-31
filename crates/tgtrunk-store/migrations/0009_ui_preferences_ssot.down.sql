-- Rebuild ui_preferences without Step 2.3 SSOT columns so downgrades work on every SQLite version.
CREATE TABLE ui_preferences_old (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    theme TEXT NOT NULL DEFAULT 'graphite',
    accent TEXT NOT NULL DEFAULT 'blue',
    density TEXT NOT NULL DEFAULT 'compact',
    corners TEXT NOT NULL DEFAULT 'sharp',
    default_delete_policy TEXT NOT NULL DEFAULT 'keep_remote',
    last_seen_version TEXT,
    pending_release_notes TEXT,
    previous_version TEXT,
    start_at_login INTEGER NOT NULL DEFAULT 1,
    keep_old_versions INTEGER NOT NULL DEFAULT 1
);

INSERT INTO ui_preferences_old (
    singleton_id, theme, accent, density, corners, default_delete_policy,
    last_seen_version, pending_release_notes, previous_version, start_at_login,
    keep_old_versions
)
SELECT
    singleton_id, theme, accent, density, corners, default_delete_policy,
    last_seen_version, pending_release_notes, previous_version, start_at_login,
    keep_old_versions
FROM ui_preferences;

DROP TABLE ui_preferences;
ALTER TABLE ui_preferences_old RENAME TO ui_preferences;
