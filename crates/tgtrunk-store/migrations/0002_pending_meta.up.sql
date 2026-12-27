CREATE TABLE pending_meta (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    delta_bytes BLOB NOT NULL
);
