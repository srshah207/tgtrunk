-- Rebuild ui_preferences without start_at_login so downgrades work on every SQLite version.
CREATE TABLE ui_preferences_old (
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

INSERT INTO ui_preferences_old (
    singleton_id, theme, accent, density, corners, default_delete_policy,
    last_seen_version, pending_release_notes, previous_version
)
SELECT
    singleton_id, theme, accent, density, corners, default_delete_policy,
    last_seen_version, pending_release_notes, previous_version
FROM ui_preferences;

DROP TABLE ui_preferences;
ALTER TABLE ui_preferences_old RENAME TO ui_preferences;
