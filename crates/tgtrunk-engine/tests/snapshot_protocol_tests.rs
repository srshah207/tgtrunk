//! Tests for immutable epoch snapshots, recovery retention, GC grace rules, and legacy upgrade.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code)]
mod support;

use std::fs;
use std::sync::Arc;

use support::{FakeClock, FakeTransport};
use tempfile::TempDir;
use tgtrunk_engine::snapshot_protocol::{
    GcCandidate, GcSnapshot, SNAPSHOT_GC_GRACE_SECS, select_gc_deletions, select_recovery_snapshots,
};
use tgtrunk_engine::{EngineConfig, TgTrunkEngine};
use tgtrunk_fs::{EchoGuard, LocalFs};
use tgtrunk_meta::LoroMetadataStore;
use tgtrunk_model::{
    AppState, ChannelId, Clock, DeviceId, FileEntry, LocalStore, MessageId, MetadataStore, NodeId,
    RelPath, Sha256Hex, SnapshotCaptionV1, Transport, format_immutable_snapshot_name,
    is_immutable_snapshot_filename,
};
use tgtrunk_store::SqliteLocalStore;

type TestEngine =
    TgTrunkEngine<FakeTransport, LoroMetadataStore, SqliteLocalStore, LocalFs, FakeClock>;

struct DeviceFixture {
    dir: TempDir,
    device_id: DeviceId,
    engine: TestEngine,
}

impl DeviceFixture {
    fn new(
        peer_id: u64,
        transport: FakeTransport,
        clock: FakeClock,
        channel_id: ChannelId,
        config: EngineConfig,
    ) -> Self {
        let dir = TempDir::new().expect("create device sync root");
        let meta = LoroMetadataStore::new(peer_id).expect("create loro meta store");
        let store = SqliteLocalStore::open_in_memory().expect("open in-memory local.db");
        let device_id = DeviceId::new();
        store
            .save_app_state(&AppState {
                device_id,
                channel_id: Some(channel_id),
                sync_root: Some(dir.path().to_path_buf()),
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: false,
            })
            .expect("seed app_state");
        let fs_adapter = LocalFs::new(dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
        let engine = TgTrunkEngine::new(transport, meta, store, fs_adapter, clock, config);
        Self {
            dir,
            device_id,
            engine,
        }
    }

    fn write_file(&self, rel: &str, bytes: &[u8]) {
        fs::write(self.dir.path().join(rel), bytes).expect("write test file");
    }

    fn read_file(&self, rel: &str) -> Vec<u8> {
        fs::read(self.dir.path().join(rel)).expect("read test file")
    }
}

fn seed_doc_with_file(peer: u64, path: &str) -> Vec<u8> {
    let store = LoroMetadataStore::new(peer).expect("store");
    let entry = FileEntry {
        node_id: NodeId::new(),
        rel_path: RelPath::parse(path).expect("rel"),
        name: path.to_owned(),
        size: 1,
        mtime: 1,
        sha256: Sha256Hex::parse(&"a".repeat(64)).expect("sha"),
        msg_id: Some(MessageId::new(peer as i64)),
        remote_file_id: None,
        device_id: DeviceId::new(),
    };
    store.upsert_file(&entry).expect("upsert");
    store.export_snapshot().expect("snapshot")
}

#[test]
fn recovery_keeps_latest_three_immutable_snapshots_and_earliest_base() {
    let snaps = vec![
        GcSnapshot {
            msg_id: MessageId::new(10),
            base_max_msg_id: MessageId::new(5),
            created_unix: 100,
            vv: Vec::new(),
        },
        GcSnapshot {
            msg_id: MessageId::new(20),
            base_max_msg_id: MessageId::new(12),
            created_unix: 200,
            vv: Vec::new(),
        },
        GcSnapshot {
            msg_id: MessageId::new(30),
            base_max_msg_id: MessageId::new(22),
            created_unix: 300,
            vv: Vec::new(),
        },
        GcSnapshot {
            msg_id: MessageId::new(40),
            base_max_msg_id: MessageId::new(31),
            created_unix: 400,
            vv: Vec::new(),
        },
    ];
    let (retained, replay_after) = select_recovery_snapshots(&snaps);
    assert_eq!(retained.len(), 3);
    let ids: Vec<i64> = retained.iter().map(|s| s.msg_id.get()).collect();
    assert_eq!(ids, vec![40, 30, 20]);
    assert_eq!(replay_after, MessageId::new(12));
}

#[test]
fn grace_period_gc_requires_two_dominating_snapshots_and_age_threshold() {
    let base_meta = LoroMetadataStore::new(1).expect("base");
    let s1_bytes = seed_doc_with_file(1, "a.txt");
    base_meta.import_bytes(&s1_bytes).expect("import s1");
    let s1_vv = base_meta.version_vector();

    let s2_meta = LoroMetadataStore::new(2).expect("s2");
    s2_meta.import_bytes(&s1_bytes).expect("import s1");
    s2_meta
        .import_bytes(&seed_doc_with_file(2, "b.txt"))
        .expect("import b");
    let s2_vv = s2_meta.version_vector();

    let s3_meta = LoroMetadataStore::new(3).expect("s3");
    s3_meta
        .import_bytes(&s2_meta.export_snapshot().expect("s2 snap"))
        .expect("imp");
    s3_meta
        .import_bytes(&seed_doc_with_file(3, "c.txt"))
        .expect("import c");
    let s3_vv = s3_meta.version_vector();

    let concurrent_meta = LoroMetadataStore::new(4).expect("concurrent");
    concurrent_meta
        .import_bytes(&seed_doc_with_file(4, "d.txt"))
        .expect("import d");
    let concurrent_vv = concurrent_meta.version_vector();

    let snapshots = vec![
        GcSnapshot {
            msg_id: MessageId::new(10),
            base_max_msg_id: MessageId::new(0),
            created_unix: 1_000,
            vv: s1_vv.clone(),
        },
        GcSnapshot {
            msg_id: MessageId::new(20),
            base_max_msg_id: MessageId::new(10),
            created_unix: 2_000,
            vv: s2_vv,
        },
        GcSnapshot {
            msg_id: MessageId::new(30),
            base_max_msg_id: MessageId::new(20),
            created_unix: 3_000,
            vv: s3_vv,
        },
    ];
    let candidates = vec![
        GcCandidate {
            msg_id: MessageId::new(10),
            created_unix: 1_000,
            vv: s1_vv,
        },
        GcCandidate {
            msg_id: MessageId::new(11),
            created_unix: 1_000,
            vv: concurrent_vv,
        },
    ];
    let dominates = |newer: &[u8], older: &[u8]| {
        base_meta
            .vv_strictly_dominates(newer, older)
            .unwrap_or(false)
    };

    // Too young: even with 2 dominating snapshots, grace period blocks deletion.
    assert_eq!(
        select_gc_deletions(
            &snapshots,
            &candidates,
            1_000 + SNAPSHOT_GC_GRACE_SECS - 1,
            dominates
        ),
        [] as [tgtrunk_model::MessageId; 0]
    );

    // Old enough: deletes strictly dominated msg 10, preserves concurrent msg 11.
    let del = select_gc_deletions(
        &snapshots,
        &candidates,
        1_000 + SNAPSHOT_GC_GRACE_SECS,
        dominates,
    );
    assert_eq!(del, vec![MessageId::new(10)]);

    // Only 1 dominating snapshot: blocks deletion.
    assert_eq!(
        select_gc_deletions(
            &snapshots[..2],
            &candidates,
            1_000 + SNAPSHOT_GC_GRACE_SECS + 100,
            dominates
        ),
        [] as [tgtrunk_model::MessageId; 0]
    );
}

#[tokio::test]
async fn concurrent_two_device_compaction_merges_without_lost_ops() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-concurrent-snapshots")
        .await
        .expect("channel");

    let cfg = EngineConfig {
        bulk_flush_count: 1,
        ..EngineConfig::default()
    };
    let dev_a = DeviceFixture::new(1, transport.clone(), clock.clone(), channel.id, cfg.clone());
    let dev_b = DeviceFixture::new(2, transport.clone(), clock.clone(), channel.id, cfg);
    dev_a.write_file("from_a.txt", b"alpha");
    dev_b.write_file("from_b.txt", b"beta");

    // Seed both concurrent uploads + independent immutable snapshots where B overwrites the pin last.
    dev_a.engine.sync_once().await.expect("dev a sync");
    let dev_b_meta = LoroMetadataStore::new(2).expect("b meta");
    let b_sha = tgtrunk_engine::snapshot_protocol::hash_version_vector(b"beta");
    let b_msg = transport
        .upload_bytes(
            channel.id,
            b"beta",
            "from_b.txt",
            &tgtrunk_model::CaptionV1 {
                node_id: NodeId::new(),
                name: "from_b.txt".to_owned(),
                size: 4,
                sha256: b_sha.clone(),
                mtime: clock.now_unix(),
                device_id: dev_b.device_id,
                path: Some(RelPath::parse("from_b.txt").expect("rel")),
            }
            .encode(),
        )
        .await
        .expect("upload b");
    dev_b_meta
        .upsert_file(&FileEntry {
            node_id: NodeId::new(),
            rel_path: RelPath::parse("from_b.txt").expect("rel"),
            name: "from_b.txt".to_owned(),
            size: 4,
            mtime: clock.now_unix(),
            sha256: b_sha,
            msg_id: Some(b_msg.msg_id),
            remote_file_id: b_msg.remote_file_id.clone(),
            device_id: dev_b.device_id,
        })
        .expect("upsert b");
    clock.advance(2);
    let b_vv = dev_b_meta.version_vector();
    let b_cap = tgtrunk_model::ImmutableSnapshotCaption {
        v: 1,
        kind: tgtrunk_model::IMMUTABLE_SNAPSHOT_KIND.to_owned(),
        base_max_msg_id: MessageId::new(0),
        vv_sha256: tgtrunk_engine::snapshot_protocol::hash_version_vector(&b_vv),
        device_id: dev_b.device_id,
        created_unix: clock.now_unix(),
    }
    .encode()
    .expect("cap b");
    let b_snap = transport
        .upload_bytes(
            channel.id,
            &dev_b_meta.export_snapshot().expect("snap b"),
            &format_immutable_snapshot_name(clock.now_unix(), dev_b.device_id),
            &b_cap,
        )
        .await
        .expect("upload snap b");
    transport
        .pin_message(channel.id, b_snap.msg_id)
        .await
        .expect("B overwrites pin");

    let snap_msgs: Vec<_> = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .filter(|m| {
            m.file_name
                .as_deref()
                .is_some_and(is_immutable_snapshot_filename)
        })
        .collect();
    assert_eq!(snap_msgs.len(), 2);

    // Fresh Device C must merge both immutable snapshots and recover zero lost ops.
    let dev_c = DeviceFixture::new(3, transport, clock, channel.id, EngineConfig::default());
    let summary_c = dev_c.engine.sync_once().await.expect("dev c sync");
    assert_eq!(
        summary_c.downloaded, 2,
        "summary={summary_c:?}, snaps={snap_msgs:?}"
    );
    assert_eq!(dev_c.read_file("from_a.txt"), b"alpha");
    assert_eq!(dev_c.read_file("from_b.txt"), b"beta");
}

#[tokio::test]
async fn legacy_pinned_snapshot_upgrades_to_immutable_snapshot_without_edit_media() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-legacy-upgrade")
        .await
        .expect("channel");

    let legacy_doc = LoroMetadataStore::new(99).expect("legacy doc");
    let snap_bytes = legacy_doc.export_snapshot().expect("snap");
    let legacy_caption = SnapshotCaptionV1 {
        checkpoint_msg_id: MessageId::new(0),
        device_id: DeviceId::new(),
        created_unix: clock.now_unix(),
    }
    .encode();
    let legacy_msg = transport
        .upload_bytes(channel.id, &snap_bytes, "snapshot.loro", &legacy_caption)
        .await
        .expect("upload legacy");
    transport
        .pin_message(channel.id, legacy_msg.msg_id)
        .await
        .expect("pin legacy");

    let cfg = EngineConfig {
        bulk_flush_count: 1,
        ..EngineConfig::default()
    };
    let dev = DeviceFixture::new(1, transport.clone(), clock.clone(), channel.id, cfg);
    dev.write_file("after_upgrade.txt", b"upgraded");
    dev.engine.sync_once().await.expect("sync upgrades");

    let new_snaps: Vec<_> = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .filter(|m| {
            m.file_name
                .as_deref()
                .is_some_and(is_immutable_snapshot_filename)
        })
        .collect();
    assert_eq!(transport.edit_media_count(), 0);
    assert_eq!(new_snaps.len(), 1);
    assert_ne!(new_snaps[0].msg_id, legacy_msg.msg_id);
    assert!(new_snaps[0].file_name.as_deref().is_some_and(|n| {
        n.starts_with(&format_immutable_snapshot_name(clock.now_unix(), dev.device_id)[..18])
    }));
}

#[test]
fn throttled_gc_deletions_caps_at_five_messages_per_tick() {
    use tgtrunk_engine::snapshot_protocol::{MAX_GC_DELETES_PER_TICK, select_gc_deletions_capped};

    let base_meta = LoroMetadataStore::new(1).expect("base");
    let s1 = seed_doc_with_file(1, "s1.txt");
    base_meta.import_bytes(&s1).expect("imp s1");
    let vv1 = base_meta.version_vector();

    let s2_meta = LoroMetadataStore::new(2).expect("s2");
    s2_meta.import_bytes(&s1).expect("imp s1");
    s2_meta
        .import_bytes(&seed_doc_with_file(2, "s2.txt"))
        .expect("imp s2");
    let vv2 = s2_meta.version_vector();

    let s3_meta = LoroMetadataStore::new(3).expect("s3");
    s3_meta
        .import_bytes(&s2_meta.export_snapshot().expect("snap"))
        .expect("imp");
    s3_meta
        .import_bytes(&seed_doc_with_file(3, "s3.txt"))
        .expect("imp s3");
    let vv3 = s3_meta.version_vector();

    let snapshots = vec![
        GcSnapshot {
            msg_id: MessageId::new(100),
            base_max_msg_id: MessageId::new(0),
            created_unix: 1000,
            vv: vv1.clone(),
        },
        GcSnapshot {
            msg_id: MessageId::new(200),
            base_max_msg_id: MessageId::new(100),
            created_unix: 2000,
            vv: vv2,
        },
        GcSnapshot {
            msg_id: MessageId::new(300),
            base_max_msg_id: MessageId::new(200),
            created_unix: 3000,
            vv: vv3,
        },
    ];
    let candidates: Vec<GcCandidate> = (1..=8)
        .map(|i| GcCandidate {
            msg_id: MessageId::new(i),
            created_unix: 1000,
            vv: vv1.clone(),
        })
        .collect();
    let batch = select_gc_deletions_capped(
        &snapshots,
        &candidates,
        1000 + SNAPSHOT_GC_GRACE_SECS + 10,
        |newer, older| {
            base_meta
                .vv_strictly_dominates(newer, older)
                .unwrap_or(false)
        },
    );
    assert_eq!(MAX_GC_DELETES_PER_TICK, 5);
    assert_eq!(batch.len(), 5);
}

#[test]
fn classify_snapshot_uses_server_msg_date_instead_of_skewed_client_caption() {
    use tgtrunk_engine::snapshot_protocol::classify_snapshot_message;
    use tgtrunk_model::{IMMUTABLE_SNAPSHOT_KIND, ImmutableSnapshotCaption, RemoteMessage};

    let dev = DeviceId::new();
    let caption = ImmutableSnapshotCaption {
        v: 1,
        kind: IMMUTABLE_SNAPSHOT_KIND.to_owned(),
        base_max_msg_id: MessageId::new(42),
        vv_sha256: Sha256Hex::parse(&"a".repeat(64)).expect("sha"),
        device_id: dev,
        // Skewed +30 days ahead on sender laptop clock.
        created_unix: 1_700_000_000 + 30 * 86_400,
    }
    .encode()
    .expect("encode");
    let msg = RemoteMessage {
        msg_id: MessageId::new(50),
        caption: Some(caption),
        file_name: Some(format_immutable_snapshot_name(1_700_000_000, dev)),
        file_size: 128,
        remote_file_id: Some("rf-50".to_owned()),
        date: 1_700_000_000,
        edit_date: 0,
        is_pinned: true,
    };
    let desc = classify_snapshot_message(&msg).expect("must classify");
    assert_eq!(desc.created_unix, 1_700_000_000);
}

#[test]
fn engine_passively_indexes_imported_snapshots_and_prunes_peer_deleted_rows() {
    use std::sync::Mutex;
    use tgtrunk_model::{SnapshotIndexEntry, SnapshotIndexStore};

    #[derive(Default)]
    struct MemIndex(Mutex<Vec<SnapshotIndexEntry>>);
    impl SnapshotIndexStore for MemIndex {
        fn upsert_snapshot_index_entry(
            &self,
            entry: &SnapshotIndexEntry,
        ) -> Result<(), tgtrunk_model::TgTrunkError> {
            let mut g = self.0.lock().expect("lock");
            g.retain(|e| !(e.channel_id == entry.channel_id && e.msg_id == entry.msg_id));
            g.push(entry.clone());
            Ok(())
        }
        fn list_snapshot_index_entries(
            &self,
            channel_id: ChannelId,
        ) -> Result<Vec<SnapshotIndexEntry>, tgtrunk_model::TgTrunkError> {
            Ok(self
                .0
                .lock()
                .expect("lock")
                .iter()
                .filter(|e| e.channel_id == channel_id)
                .cloned()
                .collect())
        }
        fn delete_snapshot_index_entry(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), tgtrunk_model::TgTrunkError> {
            self.0
                .lock()
                .expect("lock")
                .retain(|e| !(e.channel_id == channel_id && e.msg_id == msg_id));
            Ok(())
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let clock = FakeClock::new(1_700_000_000);
        let transport = FakeTransport::new(clock.clone());
        let ch = transport
            .create_private_channel("SnapSync")
            .await
            .expect("ch")
            .id;
        let idx_a = Arc::new(MemIndex::default());
        let dev_a = DeviceFixture::new(
            1,
            transport.clone(),
            clock.clone(),
            ch,
            EngineConfig::default(),
        );
        let engine_a = dev_a.engine.clone().with_snapshot_index(
            std::sync::Arc::clone(&idx_a) as std::sync::Arc<dyn SnapshotIndexStore>,
            None,
        );
        dev_a.write_file("hello.txt", b"world");
        engine_a.sync_once().await.expect("sync a");
        let a_indexed = idx_a.list_snapshot_index_entries(ch).expect("list a");
        assert_eq!(a_indexed.len(), 1, "checkpoint write must populate index");

        // Seed a phantom peer-deleted snapshot row; replay on device B must prune it.
        let idx_b = Arc::new(MemIndex::default());
        idx_b
            .upsert_snapshot_index_entry(&SnapshotIndexEntry {
                channel_id: ch,
                msg_id: MessageId::new(999_999),
                base_max_msg_id: MessageId::new(0),
                created_at: 1_699_000_000,
                vv_blob: vec![1, 2, 3],
                is_legacy: false,
            })
            .expect("seed phantom");
        let dev_b = DeviceFixture::new(2, transport, clock, ch, EngineConfig::default());
        let engine_b = dev_b.engine.clone().with_snapshot_index(
            std::sync::Arc::clone(&idx_b) as std::sync::Arc<dyn SnapshotIndexStore>,
            None,
        );
        engine_b.sync_once().await.expect("sync b");
        let b_indexed = idx_b.list_snapshot_index_entries(ch).expect("list b");
        assert!(
            b_indexed
                .iter()
                .all(|e| e.msg_id != MessageId::new(999_999)),
            "peer-deleted snapshot must be pruned"
        );
        assert_eq!(b_indexed.len(), 1, "imported snapshot must be indexed");
    });
}
