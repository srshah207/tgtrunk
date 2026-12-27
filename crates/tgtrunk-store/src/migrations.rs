//! Versioned SQLite schema migrations for `local.db`.

use rusqlite_migration::{M, Migrations};

/// Returns the ordered schema migrations for `local.db`.
pub fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("../migrations/0001_init.up.sql"))
            .down(include_str!("../migrations/0001_init.down.sql")),
        M::up(include_str!("../migrations/0002_pending_meta.up.sql"))
            .down(include_str!("../migrations/0002_pending_meta.down.sql")),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn migrations_validate_and_up_down_up_round_trip() {
        let m = migrations();
        m.validate().expect("migrations must be valid");

        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        m.to_latest(&mut conn).expect("migrate to latest");

        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("query user_version");
        assert_eq!(version, 2);

        let table_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('synced_files', 'transfer_queue', 'app_state', 'os_skipped_nodes', 'local_dismissed_nodes', 'pending_meta')",
                [],
                |row| row.get(0),
            )
            .expect("query tables");
        assert_eq!(table_count, 6);

        m.to_version(&mut conn, 0).expect("migrate down to 0");
        let version_after_down: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("query user_version after down");
        assert_eq!(version_after_down, 0);

        let remaining_tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .expect("query remaining tables");
        assert_eq!(remaining_tables, 0);

        m.to_latest(&mut conn)
            .expect("re-migrate to latest idempotently");
        let version_after_reup: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("query user_version after re-up");
        assert_eq!(version_after_reup, 2);
    }
}
