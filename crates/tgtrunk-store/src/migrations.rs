//! Versioned SQLite schema migrations for `local.db`.

use rusqlite_migration::{M, Migrations};

/// Returns the ordered schema migrations for `local.db`.
pub fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("../migrations/0001_init.up.sql"))
            .down(include_str!("../migrations/0001_init.down.sql")),
        M::up(include_str!("../migrations/0002_pending_meta.up.sql"))
            .down(include_str!("../migrations/0002_pending_meta.down.sql")),
        M::up(include_str!("../migrations/0003_bindings.up.sql"))
            .down(include_str!("../migrations/0003_bindings.down.sql")),
        M::up(include_str!("../migrations/0004_autostart_pref.up.sql"))
            .down(include_str!("../migrations/0004_autostart_pref.down.sql")),
        M::up(include_str!("../migrations/0005_mount_state.up.sql"))
            .down(include_str!("../migrations/0005_mount_state.down.sql")),
        M::up(include_str!(
            "../migrations/0006_mount_and_queue_hardening.up.sql"
        ))
        .down(include_str!(
            "../migrations/0006_mount_and_queue_hardening.down.sql"
        )),
        M::up(include_str!("../migrations/0007_snapshot_index.up.sql"))
            .down(include_str!("../migrations/0007_snapshot_index.down.sql")),
        M::up(include_str!("../migrations/0008_keep_old_versions.up.sql")).down(include_str!(
            "../migrations/0008_keep_old_versions.down.sql"
        )),
        M::up(include_str!(
            "../migrations/0009_ui_preferences_ssot.up.sql"
        ))
        .down(include_str!(
            "../migrations/0009_ui_preferences_ssot.down.sql"
        )),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, params};
    use tgtrunk_model::BindingId;

    const MIGRATED_BINDING_ID: &str = "00000000-0000-4000-8000-000000000001";

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
                 ORDER BY name ASC",
            )
            .expect("prepare table list");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("query table list")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect table names")
    }

    fn user_version(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("query user_version")
    }

    #[test]
    fn migrations_validate_and_up_down_up_round_trip() {
        let m = migrations();
        m.validate().expect("migrations must be valid");

        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_latest(&mut conn).expect("migrate to latest");

        assert_eq!(user_version(&conn), 9);
        assert_eq!(
            table_names(&conn),
            vec![
                "app_state",
                "channels",
                "local_dismissed_nodes",
                "mount_node_state",
                "os_skipped_nodes",
                "snapshot_index",
                "sync_bindings",
                "synced_files",
                "transfer_queue",
                "ui_preferences",
            ]
        );

        m.to_version(&mut conn, 0).expect("migrate down to 0");
        assert_eq!(user_version(&conn), 0);
        assert_eq!(table_names(&conn), Vec::<String>::new());

        m.to_latest(&mut conn)
            .expect("re-migrate to latest idempotently");
        assert_eq!(user_version(&conn), 9);
    }

    #[test]
    fn migrations_upgrade_populated_v2_to_v3_and_round_trip() {
        struct MigratedChannel {
            channel_id: i64,
            title: String,
            checkpoint_msg_id: Option<i64>,
            last_loro_vv: Option<Vec<u8>>,
            last_snapshot_edit_date: i64,
            pending_meta: Option<Vec<u8>>,
        }
        let m = migrations();
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 2).expect("migrate to v2");

        let device_id = "11111111-1111-4111-8111-111111111111";
        let node_id = "22222222-2222-4222-8222-222222222222";
        let skipped_id = "33333333-3333-4333-8333-333333333333";
        let dismissed_id = "44444444-4444-4444-8444-444444444444";
        let channel_id: i64 = -1_006_062_023_612;
        let sync_root = r"D:\Courses\GFG";
        let vv = vec![1_u8, 2, 3, 4];
        let pending = vec![9_u8, 8, 7];

        conn.execute(
            "INSERT INTO app_state (
                singleton_id, device_id, channel_id, sync_root, checkpoint_msg_id,
                last_loro_vv, last_snapshot_edit_date, paused
             ) VALUES (1, ?1, ?2, ?3, 55, ?4, 1700000123, 1)",
            params![device_id, channel_id, sync_root, vv],
        )
        .expect("seed app_state");
        conn.execute(
            "INSERT INTO pending_meta (singleton_id, delta_bytes) VALUES (1, ?1)",
            params![pending],
        )
        .expect("seed pending_meta");
        conn.execute(
            "INSERT INTO synced_files (
                node_id, rel_path, name, size, mtime, sha256, msg_id, remote_file_id, device_id
             ) VALUES (?1, 'notes/a.txt', 'a.txt', 12, 1700000000, ?2, 77, 'rf_77', ?3)",
            params![
                node_id,
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                device_id
            ],
        )
        .expect("seed synced_files");
        conn.execute(
            "INSERT INTO transfer_queue (
                id, kind, node_id, rel_path, target_msg_id, attempts, last_error
             ) VALUES (7, 'upload', ?1, 'notes/a.txt', NULL, 2, 'timeout')",
            params![node_id],
        )
        .expect("seed transfer_queue");
        conn.execute(
            "INSERT INTO os_skipped_nodes (node_id, rel_path, reason)
             VALUES (?1, 'CON.txt', 'Windows reserved device name')",
            params![skipped_id],
        )
        .expect("seed os_skipped_nodes");
        conn.execute(
            "INSERT INTO local_dismissed_nodes (node_id, rel_path)
             VALUES (?1, 'old.zip')",
            params![dismissed_id],
        )
        .expect("seed local_dismissed_nodes");

        m.to_version(&mut conn, 3).expect("upgrade v2 -> v3");
        assert_eq!(user_version(&conn), 3);

        // Verify channel row preserved checkpoint and pending_meta bytes.
        let ch = conn
            .query_row(
                "SELECT channel_id, title, checkpoint_msg_id, last_loro_vv,
                        last_snapshot_edit_date, pending_meta
                 FROM channels",
                [],
                |row| {
                    Ok(MigratedChannel {
                        channel_id: row.get(0)?,
                        title: row.get(1)?,
                        checkpoint_msg_id: row.get(2)?,
                        last_loro_vv: row.get(3)?,
                        last_snapshot_edit_date: row.get(4)?,
                        pending_meta: row.get(5)?,
                    })
                },
            )
            .expect("query migrated channel");
        assert_eq!(ch.channel_id, channel_id);
        assert_eq!(ch.title, format!("Channel {channel_id}"));
        assert_eq!(ch.checkpoint_msg_id, Some(55));
        assert_eq!(ch.last_loro_vv, Some(vv));
        assert_eq!(ch.last_snapshot_edit_date, 1_700_000_123);
        assert_eq!(ch.pending_meta, Some(pending.clone()));

        // Verify migrated binding parses as BindingId and keeps M1 mirror delete policy.
        let (b_id, b_ch, b_root, b_prefix, b_norm, b_mode, b_del, b_paused): (
            String,
            i64,
            String,
            Option<String>,
            String,
            String,
            String,
            i64,
        ) = conn
            .query_row(
                "SELECT binding_id, channel_id, local_root, remote_prefix,
                        remote_prefix_norm, sync_mode, delete_policy, paused
                 FROM sync_bindings",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )
            .expect("query migrated binding");
        assert_eq!(b_id, MIGRATED_BINDING_ID);
        assert!(b_id.parse::<BindingId>().is_ok());
        assert_eq!(b_ch, channel_id);
        assert_eq!(b_root, sync_root);
        assert_eq!(b_prefix, None);
        assert_eq!(b_norm, "");
        assert_eq!(b_mode, "mirror");
        assert_eq!(b_del, "mirror");
        assert_eq!(b_paused, 1);

        // Verify ui_preferences defaults.
        let (theme, accent, density, corners, def_del): (String, String, String, String, String) =
            conn.query_row(
                "SELECT theme, accent, density, corners, default_delete_policy
                 FROM ui_preferences WHERE singleton_id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .expect("query ui_preferences");
        assert_eq!(
            (
                theme.as_str(),
                accent.as_str(),
                density.as_str(),
                corners.as_str(),
                def_del.as_str()
            ),
            ("graphite", "blue", "compact", "sharp", "keep_remote")
        );

        // Verify scoped table rows copied with MIGRATED_BINDING_ID.
        for table in [
            "synced_files",
            "transfer_queue",
            "os_skipped_nodes",
            "local_dismissed_nodes",
        ] {
            let count: i64 = conn
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE binding_id = ?1"),
                    params![MIGRATED_BINDING_ID],
                    |row| row.get(0),
                )
                .expect("count scoped rows");
            assert_eq!(count, 1, "expected 1 migrated row in {table}");
        }

        // Verify down migration restores v2 tables cleanly.
        m.to_version(&mut conn, 2).expect("downgrade v3 -> v2");
        assert_eq!(user_version(&conn), 2);
        assert_eq!(
            table_names(&conn),
            vec![
                "app_state",
                "local_dismissed_nodes",
                "os_skipped_nodes",
                "pending_meta",
                "synced_files",
                "transfer_queue",
            ]
        );
        let restored_pending: Vec<u8> = conn
            .query_row(
                "SELECT delta_bytes FROM pending_meta WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("query restored pending_meta");
        assert_eq!(restored_pending, pending);

        let (restored_dev, restored_ch, restored_root, restored_paused): (
            String,
            Option<i64>,
            Option<String>,
            i64,
        ) = conn
            .query_row(
                "SELECT device_id, channel_id, sync_root, paused
                 FROM app_state WHERE singleton_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("query restored app_state");
        assert_eq!(restored_dev, device_id);
        assert_eq!(restored_ch, Some(channel_id));
        assert_eq!(restored_root.as_deref(), Some(sync_root));
        assert_eq!(restored_paused, 1);

        let restored_job_id: i64 = conn
            .query_row("SELECT id FROM transfer_queue", [], |row| row.get(0))
            .expect("query restored queue job");
        assert_eq!(restored_job_id, 7);

        // Re-migrate up to v3 idempotently.
        m.to_version(&mut conn, 3).expect("re-upgrade v2 -> v3");
        assert_eq!(user_version(&conn), 3);
        let re_pending: Option<Vec<u8>> = conn
            .query_row(
                "SELECT pending_meta FROM channels WHERE channel_id = ?1",
                params![channel_id],
                |row| row.get(0),
            )
            .expect("query re-migrated pending_meta");
        assert_eq!(re_pending, Some(pending));
    }

    #[test]
    fn migrations_handle_v2_channel_without_sync_root() {
        let m = migrations();
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 2).expect("migrate to v2");

        let channel_id: i64 = -1_006_062_023_612;
        let pending = vec![4_u8, 5, 6];
        conn.execute(
            "INSERT INTO app_state (
                singleton_id, device_id, channel_id, sync_root, checkpoint_msg_id,
                last_loro_vv, last_snapshot_edit_date, paused
             ) VALUES (1, '11111111-1111-4111-8111-111111111111', ?1, NULL, 10, NULL, 42, 0)",
            params![channel_id],
        )
        .expect("seed channel-only app_state");
        conn.execute(
            "INSERT INTO pending_meta (singleton_id, delta_bytes) VALUES (1, ?1)",
            params![pending],
        )
        .expect("seed pending_meta");

        m.to_latest(&mut conn).expect("upgrade v2 -> v3");
        let channel_count: i64 = conn
            .query_row("SELECT count(*) FROM channels", [], |row| row.get(0))
            .expect("count channels");
        let binding_count: i64 = conn
            .query_row("SELECT count(*) FROM sync_bindings", [], |row| row.get(0))
            .expect("count sync_bindings");
        assert_eq!(channel_count, 1);
        assert_eq!(binding_count, 0);

        let migrated_pending: Option<Vec<u8>> = conn
            .query_row(
                "SELECT pending_meta FROM channels WHERE channel_id = ?1",
                params![channel_id],
                |row| row.get(0),
            )
            .expect("query channel pending_meta");
        assert_eq!(migrated_pending, Some(pending.clone()));

        m.to_version(&mut conn, 2).expect("downgrade v3 -> v2");
        let (ch, root): (Option<i64>, Option<String>) = conn
            .query_row(
                "SELECT channel_id, sync_root FROM app_state WHERE singleton_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("query restored app_state");
        assert_eq!(ch, Some(channel_id));
        assert_eq!(root, None);
        let restored_pending: Vec<u8> = conn
            .query_row(
                "SELECT delta_bytes FROM pending_meta WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("query restored pending_meta");
        assert_eq!(restored_pending, pending);

        m.to_latest(&mut conn).expect("re-upgrade v2 -> v3");
        let binding_count_after: i64 = conn
            .query_row("SELECT count(*) FROM sync_bindings", [], |row| row.get(0))
            .expect("count bindings after re-up");
        assert_eq!(binding_count_after, 0);
    }

    #[test]
    fn migrations_upgrade_v3_to_v4_start_at_login_and_round_trip() {
        let m = migrations();
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 3).expect("migrate to v3");
        m.to_version(&mut conn, 4).expect("upgrade v3 -> v4");
        assert_eq!(user_version(&conn), 4);
        let default_enabled: i64 = conn
            .query_row(
                "SELECT start_at_login FROM ui_preferences WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("query default start_at_login");
        assert_eq!(default_enabled, 1);

        m.to_version(&mut conn, 3).expect("downgrade v4 -> v3");
        assert_eq!(user_version(&conn), 3);
        m.to_version(&mut conn, 4).expect("re-upgrade v3 -> v4");
        let after_round_trip: i64 = conn
            .query_row(
                "SELECT start_at_login FROM ui_preferences WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("query restored start_at_login");
        assert_eq!(after_round_trip, 1);
    }

    #[test]
    fn migrations_upgrade_v4_to_v5_mount_state_and_nullable_local_root() {
        let m = migrations();
        m.validate().expect("migrations must be valid");
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 4).expect("migrate to v4");

        conn.execute(
            "INSERT INTO channels (channel_id, title) VALUES (-100555, 'Courses')",
            [],
        )
        .expect("seed channel");
        conn.execute(
            "INSERT INTO sync_bindings (binding_id, channel_id, local_root, remote_prefix_norm)
             VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', -100555, 'D:\\Courses', '')",
            [],
        )
        .expect("seed mirror binding");
        // Seed all 4 FK child tables to prove table rebuild preserves rows instead of cascading.
        conn.execute(
            "INSERT INTO synced_files (binding_id, node_id, rel_path, name, size, mtime, sha256, device_id)
             VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'n1', 'a.txt', 'a.txt', 1, 1, 'aa', 'dev1')",
            [],
        )
        .expect("seed synced_files");
        conn.execute(
            "INSERT INTO transfer_queue (binding_id, kind, node_id, rel_path)
             VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'upload', 'n1', 'a.txt')",
            [],
        )
        .expect("seed transfer_queue");
        conn.execute(
            "INSERT INTO os_skipped_nodes (binding_id, node_id, rel_path, reason)
             VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'n2', 'CON', 'reserved')",
            [],
        )
        .expect("seed os_skipped_nodes");
        conn.execute(
            "INSERT INTO local_dismissed_nodes (binding_id, node_id, rel_path)
             VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'n3', 'gone.txt')",
            [],
        )
        .expect("seed local_dismissed_nodes");

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 5).expect("upgrade v4 -> v5");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 5);
        assert!(table_names(&conn).contains(&"mount_node_state".to_owned()));
        for table in [
            "synced_files",
            "transfer_queue",
            "os_skipped_nodes",
            "local_dismissed_nodes",
        ] {
            let count: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .expect("count child rows");
            assert_eq!(count, 1, "{table} rows must survive v4 -> v5 rebuild");
        }

        conn.execute(
            "INSERT INTO sync_bindings (binding_id, channel_id, local_root, remote_prefix_norm, sync_mode)
             VALUES ('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', -100555, NULL, '', 'on_demand')",
            [],
        )
        .expect("insert mount-only binding with NULL local_root");
        let dup = conn.execute(
            "INSERT INTO sync_bindings (binding_id, channel_id, local_root, remote_prefix_norm, sync_mode)
             VALUES ('cccccccc-cccc-4ccc-8ccc-cccccccccccc', -100555, NULL, '', 'on_demand')",
            [],
        );
        assert!(
            dup.is_err(),
            "partial unique index must reject duplicate mount-only rows"
        );

        conn.execute(
            "INSERT INTO mount_node_state (
                binding_id, node_id, hydration_state, pinned_offline, dirty_local,
                size_bytes, updated_at
             ) VALUES ('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', 'node-1', 'pinned_offline', 1, 0, 2048, 100)",
            [],
        )
        .expect("insert mount_node_state");

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 4).expect("downgrade v5 -> v4");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 4);
        assert!(!table_names(&conn).contains(&"mount_node_state".to_owned()));
        let kept: i64 = conn
            .query_row("SELECT count(*) FROM sync_bindings", [], |r| r.get(0))
            .expect("count preserved mirror bindings");
        assert_eq!(kept, 1);

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 5).expect("re-upgrade v4 -> v5");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 5);
    }

    #[test]
    fn migrations_upgrade_populated_v5_to_v6_and_round_trip() {
        let m = migrations();
        m.validate().expect("migrations must be valid");
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 5).expect("migrate to v5");

        conn.execute(
            "INSERT INTO channels (channel_id, title) VALUES (-100777, 'Vault')",
            [],
        )
        .expect("seed channel");
        // Distinct subtrees: mirror root '' and mount-only 'Photos'.
        conn.execute(
            "INSERT INTO sync_bindings (binding_id, channel_id, local_root, remote_prefix_norm)
             VALUES ('11111111-1111-4111-8111-111111111111', -100777, 'D:\\Vault', '')",
            [],
        )
        .expect("seed mirror binding");
        conn.execute(
            "INSERT INTO sync_bindings (binding_id, channel_id, local_root, remote_prefix, remote_prefix_norm, sync_mode)
             VALUES ('22222222-2222-4222-8222-222222222222', -100777, NULL, 'Photos', 'Photos', 'on_demand')",
            [],
        )
        .expect("seed mount binding");
        conn.execute(
            "INSERT INTO mount_node_state (binding_id, node_id, hydration_state, pinned_offline, dirty_local, size_bytes, updated_at)
             VALUES ('22222222-2222-4222-8222-222222222222', 'n-dirty', 'synced', 1, 1, 100, 10)",
            [],
        )
        .expect("seed dirty row");
        conn.execute(
            "INSERT INTO mount_node_state (binding_id, node_id, hydration_state, pinned_offline, dirty_local, size_bytes, updated_at)
             VALUES ('22222222-2222-4222-8222-222222222222', 'n-bogus', 'nonsense', 0, 0, 50, 11)",
            [],
        )
        .expect("seed bogus hydration row");
        conn.execute(
            "INSERT INTO transfer_queue (binding_id, kind, node_id, rel_path, attempts)
             VALUES ('11111111-1111-4111-8111-111111111111', 'upload', 'n1', 'a.txt', 1)",
            [],
        )
        .expect("seed queue 1");
        conn.execute(
            "INSERT INTO transfer_queue (binding_id, kind, node_id, rel_path, attempts)
             VALUES ('11111111-1111-4111-8111-111111111111', 'upload', 'n1', 'a.txt', 3)",
            [],
        )
        .expect("seed duplicate queue 2");
        conn.execute(
            "INSERT INTO synced_files (binding_id, node_id, rel_path, name, size, mtime, sha256, device_id)
             VALUES ('11111111-1111-4111-8111-111111111111', 'n1', 'Docs/Report.PDF', 'Report.PDF', 10, 1, 'aa', 'dev1')",
            [],
        )
        .expect("seed synced file");

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 6).expect("upgrade v5 -> v6");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 6);

        let dirty_state: (String, i64) = conn
            .query_row(
                "SELECT hydration_state, pinned_offline FROM mount_node_state WHERE node_id = 'n-dirty'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("query migrated dirty row");
        assert_eq!(dirty_state, ("dirty_local".to_owned(), 1));
        let bogus_state: String = conn
            .query_row(
                "SELECT hydration_state FROM mount_node_state WHERE node_id = 'n-bogus'",
                [],
                |r| r.get(0),
            )
            .expect("query migrated bogus row");
        assert_eq!(bogus_state, "error");

        // CHECK constraint rejects unknown hydration states.
        assert!(
            conn.execute(
                "INSERT INTO mount_node_state (binding_id, node_id, hydration_state)
                 VALUES ('22222222-2222-4222-8222-222222222222', 'n-bad', 'invalid')",
                [],
            )
            .is_err()
        );
        // Canonical subtree unique index blocks duplicate mount-only row on same subtree as mirror.
        assert!(
            conn.execute(
                "INSERT INTO sync_bindings (binding_id, channel_id, local_root, remote_prefix_norm, sync_mode)
                 VALUES ('33333333-3333-4333-8333-333333333333', -100777, NULL, '', 'on_demand')",
                [],
            )
            .is_err()
        );
        // transfer_queue dedups duplicate (binding_id, rel_path, kind) and exposes retry columns.
        let q_row: (i64, i64, i64, Option<String>) = conn
            .query_row(
                "SELECT count(*), attempts, next_retry_at, expected_sha256 FROM transfer_queue",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("query transfer_queue");
        assert_eq!(q_row, (1, 3, 0, None));
        let fold: String = conn
            .query_row(
                "SELECT rel_path_fold FROM synced_files WHERE node_id = 'n1'",
                [],
                |r| r.get(0),
            )
            .expect("query rel_path_fold");
        assert_eq!(fold, "docs/report.pdf");

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 5).expect("downgrade v6 -> v5");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 5);
        let restored_dirty: i64 = conn
            .query_row(
                "SELECT dirty_local FROM mount_node_state WHERE node_id = 'n-dirty'",
                [],
                |r| r.get(0),
            )
            .expect("query restored dirty_local");
        assert_eq!(restored_dirty, 1);

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 6).expect("re-upgrade v5 -> v6");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 6);
    }

    #[test]
    fn migrations_upgrade_populated_v6_to_v7_snapshot_index_and_round_trip() {
        let m = migrations();
        m.validate().expect("migrations must be valid");
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 6).expect("migrate to v6");
        conn.execute(
            "INSERT INTO channels (channel_id, title) VALUES (-100999, 'Archive')",
            [],
        )
        .expect("seed channel");

        crate::sqlite_store::run_migrations_with_fk_guard(&mut conn)
            .expect("upgrade v6 -> latest with FK guard");
        assert_eq!(user_version(&conn), 9);
        assert!(table_names(&conn).contains(&"snapshot_index".to_owned()));

        conn.execute(
            "INSERT INTO snapshot_index (channel_id, msg_id, base_max_msg_id, created_at, vv_blob, is_legacy)
             VALUES (-100999, 42, 10, 1700000000, X'0102', 0)",
            [],
        )
        .expect("insert snapshot_index row");
        assert!(
            conn.execute(
                "INSERT INTO snapshot_index (channel_id, msg_id, base_max_msg_id, created_at, vv_blob, is_legacy)
                 VALUES (-100999, 43, 10, 1700000001, X'01', 9)",
                [],
            )
            .is_err(),
            "CHECK(is_legacy IN (0, 1)) must reject invalid values"
        );

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 6).expect("downgrade v7 -> v6");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 6);
        assert!(!table_names(&conn).contains(&"snapshot_index".to_owned()));

        crate::sqlite_store::run_migrations_with_fk_guard(&mut conn)
            .expect("re-upgrade v6 -> latest");
        assert_eq!(user_version(&conn), 9);
    }

    #[test]
    fn migrations_upgrade_populated_v7_to_v8_defaults_keep_old_versions_true_and_round_trips() {
        let m = migrations();
        m.validate().expect("migrations must be valid");
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 7).expect("migrate to v7");
        conn.execute(
            "UPDATE ui_preferences
             SET theme = 'paper', accent = 'sage', density = 'airy', corners = 'round',
                 default_delete_policy = 'mirror', start_at_login = 0
             WHERE singleton_id = 1",
            [],
        )
        .expect("seed v7 ui_preferences");

        crate::sqlite_store::run_migrations_with_fk_guard(&mut conn)
            .expect("upgrade v7 -> latest with FK guard");
        assert_eq!(user_version(&conn), 9);
        let (keep, autostart, theme): (i64, i64, String) = conn
            .query_row(
                "SELECT keep_old_versions, start_at_login, theme FROM ui_preferences WHERE singleton_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("query migrated row");
        assert_eq!(
            keep, 1,
            "upgraded installs must default to keeping old versions"
        );
        assert_eq!(autostart, 0);
        assert_eq!(theme, "paper");

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 7).expect("downgrade v8 -> v7");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 7);

        crate::sqlite_store::run_migrations_with_fk_guard(&mut conn)
            .expect("re-upgrade v7 -> latest");
        assert_eq!(user_version(&conn), 9);
        let autostart_after: i64 = conn
            .query_row(
                "SELECT start_at_login FROM ui_preferences WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("query start_at_login after round-trip");
        assert_eq!(autostart_after, 0);
    }

    #[test]
    fn migrations_upgrade_populated_v8_to_v9_and_round_trips() {
        let m = migrations();
        m.validate().expect("migrations must be valid");
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        m.to_version(&mut conn, 8).expect("migrate to v8");
        conn.execute(
            "UPDATE ui_preferences SET keep_old_versions = 0 WHERE singleton_id = 1",
            [],
        )
        .expect("seed v8 row");

        crate::sqlite_store::run_migrations_with_fk_guard(&mut conn)
            .expect("upgrade v8 -> v9 with FK guard");
        assert_eq!(user_version(&conn), 9);
        let (notify, mode, dev, par, keep): (String, String, i64, i64, i64) = conn
            .query_row(
                "SELECT desktop_notify_mode, default_sync_mode, developer_mode,
                        parallel_transfers, keep_old_versions
                 FROM ui_preferences WHERE singleton_id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .expect("query migrated v9 row");
        assert_eq!(notify, "silent");
        assert_eq!(mode, "mirror");
        assert_eq!(dev, 0);
        assert_eq!(par, 2);
        assert_eq!(keep, 0);

        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        m.to_version(&mut conn, 8).expect("downgrade v9 -> v8");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");
        assert_eq!(user_version(&conn), 8);

        crate::sqlite_store::run_migrations_with_fk_guard(&mut conn).expect("re-upgrade v8 -> v9");
        assert_eq!(user_version(&conn), 9);
    }
}
