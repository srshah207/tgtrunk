//! End-to-end multi-device tests for `tgtrunk-engine` over offline `FakeTransport`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use support::{FakeClock, FakeTransport};
use tempfile::TempDir;
use tgtrunk_engine::{EngineConfig, TgTrunkEngine};
use tgtrunk_fs::{EchoGuard, LocalFs};
use tgtrunk_meta::LoroMetadataStore;
use tgtrunk_model::{
    AppState, ChannelId, Clock, DeletePolicy, DeviceId, FileEntry, FileSystem, LocalStore,
    MessageId, NodeId, RelPath, RemoteMessage, RemoteUpdate, ScanResult, Sha256Hex,
    SnapshotCaptionV1, SyncEvent, SyncMode, TgTrunkError, Transport,
};
use tgtrunk_store::SqliteLocalStore;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type TestEngine =
    TgTrunkEngine<FakeTransport, LoroMetadataStore, SqliteLocalStore, LocalFs, FakeClock>;

struct DeviceFixture {
    dir: TempDir,
    engine: TestEngine,
    channel_id: ChannelId,
}

fn delete_old_versions_prefs() -> Arc<dyn tgtrunk_model::WorkspaceStore> {
    use tgtrunk_model::WorkspaceStore;
    let ws = tgtrunk_store::SqliteWorkspaceStore::open_in_memory().expect("open prefs store");
    let prefs = tgtrunk_model::UiPreferences {
        keep_old_versions: false,
        ..tgtrunk_model::UiPreferences::default()
    };
    ws.save_ui_preferences(&prefs).expect("save prefs");
    Arc::new(ws)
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
        store
            .save_app_state(&AppState {
                device_id: DeviceId::new(),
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
            engine,
            channel_id,
        }
    }

    fn write_file(&self, rel: &str, bytes: &[u8]) {
        let full = self.dir.path().join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(full, bytes).expect("write test file");
    }

    fn read_file(&self, rel: &str) -> Vec<u8> {
        fs::read(self.dir.path().join(rel)).expect("read test file")
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
}

fn collect_events(rx: &mut tokio::sync::broadcast::Receiver<SyncEvent>) -> Vec<SyncEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

#[derive(Clone)]
struct VirtualSizeFs {
    inner: LocalFs,
    target_rel: RelPath,
    virtual_size: u64,
}

impl FileSystem for VirtualSizeFs {
    fn scan(&self) -> Result<ScanResult, TgTrunkError> {
        let mut scan = self.inner.scan()?;
        for entry in &mut scan.entries {
            if entry.rel_path == self.target_rel {
                entry.size = self.virtual_size;
            }
        }
        Ok(scan)
    }

    fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError> {
        self.inner.sha256_file(rel_path)
    }

    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError> {
        self.inner
            .commit_staged_file(staged_path, dest_rel, expected_sha256)
    }

    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
        self.inner.watch(debounce)
    }

    fn create_dir_all(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.create_dir_all(rel_path)
    }

    fn write_empty_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.write_empty_file(rel_path)
    }

    fn rename_file(&self, from: &RelPath, to: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.rename_file(from, to)
    }

    fn remove_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.remove_file(rel_path)
    }

    fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.validate_rel_path(rel_path)
    }

    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        self.inner.absolute_path(rel_path)
    }
}

#[tokio::test]
async fn uploads_raw_file_and_downloads_byte_for_byte_on_second_engine() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-test")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(2, transport, clock, channel.id, EngineConfig::default());

    let raw_bytes: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
    dev_a.write_file("sub/photo.bin", &raw_bytes);

    let summary_a = dev_a.engine.sync_once().await.expect("device A sync");
    assert_eq!(summary_a.uploaded, 1);
    assert!(
        dev_a
            .engine
            .status()
            .expect("status A")
            .checkpoint_msg_id
            .is_some()
    );

    let summary_b = dev_b.engine.sync_once().await.expect("device B sync");
    assert_eq!(summary_b.downloaded, 1);
    assert_eq!(dev_b.read_file("sub/photo.bin"), raw_bytes);
}

#[tokio::test]
async fn content_edit_uploads_new_msg_then_deletes_old() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-edit")
        .await
        .expect("create channel");

    let mut dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    dev_a.engine = dev_a
        .engine
        .with_preferences_store(delete_old_versions_prefs());
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("notes.txt", b"version one");
    dev_a.engine.sync_once().await.expect("initial upload");
    let first_msg_id = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .find(|m| m.file_name.as_deref() == Some("notes.txt"))
        .expect("first uploaded notes.txt")
        .msg_id;

    clock.advance(5);
    dev_a.write_file("notes.txt", b"version two with more bytes");
    dev_a.engine.sync_once().await.expect("edit upload");

    let deleted = transport.deleted_msg_ids();
    assert!(
        deleted.contains(&(channel.id, first_msg_id)),
        "old msg_id must be deleted after new metadata commits"
    );
    let remaining_notes: Vec<_> = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .filter(|m| m.file_name.as_deref() == Some("notes.txt"))
        .collect();
    assert_eq!(remaining_notes.len(), 1);
    assert_ne!(remaining_notes[0].msg_id, first_msg_id);

    dev_b.engine.sync_once().await.expect("device B sync");
    assert_eq!(dev_b.read_file("notes.txt"), b"version two with more bytes");
}

#[tokio::test]
async fn zero_byte_file_syncs_without_calling_upload_document() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-zero")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file(".gitkeep", b"");
    dev_a.engine.sync_once().await.expect("device A sync");

    assert!(
        !transport
            .upload_document_calls()
            .iter()
            .any(|(_, name)| name == ".gitkeep"),
        "0-byte file must never call upload_document"
    );

    dev_b.engine.sync_once().await.expect("device B sync");
    assert!(dev_b.path(".gitkeep").exists());
    assert_eq!(fs::metadata(dev_b.path(".gitkeep")).expect("meta").len(), 0);
}

#[tokio::test]
async fn missing_pinned_snapshot_pauses_deletes_and_emits_event() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-missing-snap")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );
    dev_a.write_file("important.txt", b"do not lose me");
    dev_a.engine.sync_once().await.expect("initial sync");

    transport.delete_pinned_message(dev_a.channel_id);

    let mut events_rx = dev_a.engine.subscribe();
    let summary = dev_a
        .engine
        .sync_once()
        .await
        .expect("sync with missing snap");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.deleted_local, 0);
    assert_eq!(summary.deleted_remote, 0);
    assert!(dev_a.path("important.txt").exists());
    assert!(dev_a.engine.status().expect("status").index_unavailable);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SyncEvent::IndexUnavailable { .. })),
        "expected IndexUnavailable event, got {events:?}"
    );
}

#[tokio::test]
async fn corrupt_pinned_snapshot_pauses_deletes_and_emits_event() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-corrupt-snap")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );
    dev_a.write_file("keep.txt", b"safe bytes");
    dev_a.engine.sync_once().await.expect("initial sync");

    transport.corrupt_pinned_snapshot(dev_a.channel_id);

    let mut events_rx = dev_a.engine.subscribe();
    let summary = dev_a
        .engine
        .sync_once()
        .await
        .expect("sync with corrupt snap");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.deleted_local, 0);
    assert!(dev_a.path("keep.txt").exists());
    assert!(dev_a.engine.status().expect("status").index_unavailable);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SyncEvent::IndexUnavailable { .. })),
        "expected IndexUnavailable event, got {events:?}"
    );
}

#[tokio::test]
async fn download_removes_staged_file_and_suppresses_echo_upload() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-echo")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("archive.bin", b"binary payload");
    dev_a.engine.sync_once().await.expect("device A sync");

    let uploads_before = transport.upload_document_calls().len();
    let first_b = dev_b.engine.sync_once().await.expect("device B download");
    assert_eq!(first_b.downloaded, 1);
    assert!(
        transport.staging_is_empty(),
        "staging dir must be empty after download completes"
    );

    let second_b = dev_b
        .engine
        .sync_once()
        .await
        .expect("device B second sync");
    assert_eq!(second_b.uploaded, 0);
    assert_eq!(transport.upload_document_calls().len(), uploads_before);
}

#[tokio::test]
async fn mass_delete_guard_never_deletes_without_confirm() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-guard")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );
    for i in 1..=5 {
        dev_a.write_file(&format!("file-{i}.txt"), format!("content-{i}").as_bytes());
    }
    let initial = dev_a.engine.sync_once().await.expect("initial upload");
    assert_eq!(initial.uploaded, 5);

    for i in 1..=3 {
        fs::remove_file(dev_a.path(&format!("file-{i}.txt"))).expect("delete local file");
    }

    let mut events_rx = dev_a.engine.subscribe();
    let guarded = dev_a.engine.sync_once().await.expect("guarded sync");
    let events = collect_events(&mut events_rx);

    assert_eq!(guarded.deleted_remote, 0);
    assert_eq!(guarded.blocked_deletes, 3);
    assert_eq!(dev_a.engine.status().expect("status").blocked_deletes, 3);
    assert_eq!(
        transport.deleted_msg_ids(),
        [] as [(tgtrunk_model::ChannelId, tgtrunk_model::MessageId); 0]
    );
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::DeleteGuardPaused {
            count: 3,
            total_synced: 5
        }
    )));

    let confirmed = dev_a
        .engine
        .confirm_blocked_deletes()
        .await
        .expect("confirm deletes");
    assert_eq!(confirmed.deleted_remote, 3);
    assert_eq!(dev_a.engine.status().expect("status").blocked_deletes, 0);
    assert_eq!(transport.deleted_msg_ids().len(), 3);
}

#[tokio::test]
async fn skips_file_over_2gb_limit_without_uploading() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-2gb")
        .await
        .expect("create channel");

    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("huge.iso"), b"stub").expect("write stub");

    let meta = LoroMetadataStore::new(1).expect("meta");
    let store = SqliteLocalStore::open_in_memory().expect("store");
    store
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("app_state");
    let virtual_fs = VirtualSizeFs {
        inner: LocalFs::new(dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
        target_rel: RelPath::parse("huge.iso").expect("rel path"),
        virtual_size: tgtrunk_sync::MAX_FILE_BYTES_FREE + 1,
    };

    let engine = TgTrunkEngine::new(
        transport.clone(),
        meta,
        store,
        virtual_fs,
        clock,
        EngineConfig::default(),
    );
    let mut events_rx = engine.subscribe();
    let summary = engine.sync_once().await.expect("sync");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.uploaded, 0);
    assert_eq!(summary.skipped, 1);
    assert_eq!(
        transport.upload_document_calls(),
        [] as [(tgtrunk_model::ChannelId, std::string::String); 0]
    );
    assert!(
        events.iter().any(
            |e| matches!(e, SyncEvent::Skipped { rel_path, .. } if rel_path.as_str() == "huge.iso")
        ),
        "expected Skipped event for huge.iso, got {events:?}"
    );
}

#[tokio::test]
async fn keep_remote_marks_dismissed_and_never_re_downloads_or_deletes_remote() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-keep-remote")
        .await
        .expect("create channel");

    let keep_remote_cfg = EngineConfig {
        sync_mode: SyncMode::Mirror,
        delete_policy: DeletePolicy::KeepRemote,
        ..EngineConfig::default()
    };
    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        keep_remote_cfg,
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("photo.jpg", b"original photo");
    dev_a.engine.sync_once().await.expect("upload photo");

    fs::remove_file(dev_a.path("photo.jpg")).expect("delete local copy on A");
    let after_delete = dev_a.engine.sync_once().await.expect("sync after delete");
    assert_eq!(after_delete.deleted_remote, 0);
    assert_eq!(after_delete.downloaded, 0);
    assert!(!dev_a.path("photo.jpg").exists());
    assert_eq!(
        transport.deleted_msg_ids(),
        [] as [(tgtrunk_model::ChannelId, tgtrunk_model::MessageId); 0]
    );

    // Subsequent syncs still keep the dismissed node absent locally and alive remotely.
    let second_sync = dev_a.engine.sync_once().await.expect("second sync on A");
    assert_eq!(second_sync.downloaded, 0);
    assert!(!dev_a.path("photo.jpg").exists());

    dev_b.engine.sync_once().await.expect("device B sync");
    assert_eq!(dev_b.read_file("photo.jpg"), b"original photo");
}

#[tokio::test]
async fn truncate_to_zero_deletes_superseded_msg_id() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-truncate")
        .await
        .expect("create channel");

    let mut dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    dev_a.engine = dev_a
        .engine
        .with_preferences_store(delete_old_versions_prefs());
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("log.txt", b"non-empty content");
    dev_a.engine.sync_once().await.expect("initial sync");
    let old_msg_id = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .find(|m| m.file_name.as_deref() == Some("log.txt"))
        .expect("uploaded log.txt")
        .msg_id;
    let uploads_before = transport.upload_document_calls().len();

    dev_a.write_file("log.txt", b"");
    dev_a.engine.sync_once().await.expect("truncate sync");

    assert_eq!(
        transport.upload_document_calls().len(),
        uploads_before,
        "truncating to 0 bytes must not call upload_document"
    );
    assert!(
        transport
            .deleted_msg_ids()
            .contains(&(channel.id, old_msg_id)),
        "superseded msg_id must be deleted after 0-byte metadata commits"
    );

    dev_b.engine.sync_once().await.expect("device B sync");
    assert_eq!(fs::metadata(dev_b.path("log.txt")).expect("meta").len(), 0);
}

#[tokio::test]
async fn conflict_keep_both_renames_local_downloads_remote_and_uploads_conflict_copy() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-conflict")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("report.txt", b"remote winner");
    dev_a.engine.sync_once().await.expect("A initial upload");

    // Device B independently creates different bytes at the same path before syncing.
    dev_b.write_file("report.txt", b"local conflict copy");
    let mut events_rx = dev_b.engine.subscribe();
    let summary = dev_b.engine.sync_once().await.expect("B conflict sync");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.conflicts, 1);
    assert!(transport.staging_is_empty());
    assert_eq!(dev_b.read_file("report.txt"), b"remote winner");

    let conflict_rel = events
        .into_iter()
        .find_map(|event| match event {
            SyncEvent::Conflict {
                rel_path,
                conflict_path,
            } if rel_path.as_str() == "report.txt" => Some(conflict_path),
            _ => None,
        })
        .expect("expected Conflict event");
    assert_eq!(
        dev_b.read_file(conflict_rel.as_str()),
        b"local conflict copy"
    );

    dev_a
        .engine
        .sync_once()
        .await
        .expect("A pulls conflict copy");
    assert_eq!(
        dev_a.read_file(conflict_rel.as_str()),
        b"local conflict copy"
    );
}

#[tokio::test]
async fn conflict_keep_both_with_zero_byte_remote_keeps_both_versions() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-conflict-zero")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("notes.txt", b"");
    dev_a
        .engine
        .sync_once()
        .await
        .expect("A uploads 0-byte meta");

    dev_b.write_file("notes.txt", b"local conflict bytes");
    let mut events_rx = dev_b.engine.subscribe();
    let summary = dev_b.engine.sync_once().await.expect("B conflict sync");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.conflicts, 1);
    assert_eq!(
        fs::metadata(dev_b.path("notes.txt")).expect("meta").len(),
        0,
        "0-byte remote winner must be written as an empty file"
    );

    let conflict_rel = events
        .into_iter()
        .find_map(|event| match event {
            SyncEvent::Conflict {
                rel_path,
                conflict_path,
            } if rel_path.as_str() == "notes.txt" => Some(conflict_path),
            _ => None,
        })
        .expect("expected Conflict event");
    assert_eq!(
        dev_b.read_file(conflict_rel.as_str()),
        b"local conflict bytes"
    );

    dev_a
        .engine
        .sync_once()
        .await
        .expect("A pulls conflict copy");
    assert_eq!(
        dev_a.read_file(conflict_rel.as_str()),
        b"local conflict bytes"
    );
}

#[tokio::test]
async fn failed_delta_upload_retains_superseded_delete_and_retries_both() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-delta-retry")
        .await
        .expect("create channel");

    let mut dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    dev_a.engine = dev_a
        .engine
        .with_preferences_store(delete_old_versions_prefs());
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("notes.txt", b"v1");
    dev_a.engine.sync_once().await.expect("initial upload");
    let first_msg_id = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .find(|m| m.file_name.as_deref() == Some("notes.txt"))
        .expect("first uploaded notes.txt")
        .msg_id;

    clock.advance(5);
    dev_a.write_file("notes.txt", b"version two");
    transport.fail_next_upload_bytes(1);

    assert!(
        dev_a.engine.sync_once().await.is_err(),
        "delta upload failure must return Err"
    );
    assert!(
        !transport
            .deleted_msg_ids()
            .contains(&(channel.id, first_msg_id)),
        "old msg_id must not be deleted while delta upload failed"
    );
    assert_eq!(
        dev_a.engine.status().expect("status").pending_jobs,
        1,
        "DeleteSupersededMsg job must remain queued in transfer_queue"
    );

    // Retry with no new local edits: both stranded delta and superseded delete must complete.
    dev_a
        .engine
        .sync_once()
        .await
        .expect("retry sync should succeed");
    assert!(
        transport
            .deleted_msg_ids()
            .contains(&(channel.id, first_msg_id)),
        "old msg_id must be deleted after stranded delta commits"
    );
    assert_eq!(dev_a.engine.status().expect("status").pending_jobs, 0);

    dev_b
        .engine
        .sync_once()
        .await
        .expect("B syncs retried delta");
    assert_eq!(dev_b.read_file("notes.txt"), b"version two");
}

#[tokio::test]
async fn cold_restart_pure_pull_does_not_reupload_peer_delta() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-cold-restart")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b_dir = TempDir::new().expect("create device B sync root");
    let dev_b_store_path = TempDir::new().expect("create device B db dir");
    let db_path = dev_b_store_path.path().join("local.db");
    let dev_b_device_id = DeviceId::new();

    // Seed initial state across A and B (persisting B's app_state.last_loro_vv to disk).
    dev_a.write_file("first.txt", b"initial");
    dev_a.engine.sync_once().await.expect("A initial sync");

    {
        let meta = LoroMetadataStore::new(2).expect("meta B1");
        let store = SqliteLocalStore::open(&db_path).expect("open B1 local.db");
        store
            .save_app_state(&AppState {
                device_id: dev_b_device_id,
                channel_id: Some(channel.id),
                sync_root: Some(dev_b_dir.path().to_path_buf()),
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: false,
            })
            .expect("seed B1 app_state");
        let fs_adapter = LocalFs::new(dev_b_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
        let engine_b1 = TgTrunkEngine::new(
            transport.clone(),
            meta,
            store,
            fs_adapter,
            clock.clone(),
            EngineConfig::default(),
        );
        let first_pull = engine_b1.sync_once().await.expect("B1 initial pull");
        assert_eq!(first_pull.downloaded, 1);
    }

    // Peer A uploads a new file and delta while B is offline.
    clock.advance(5);
    dev_a.write_file("second.txt", b"from peer A");
    dev_a.engine.sync_once().await.expect("A second sync");

    let upload_bytes_before = transport.upload_bytes_count();
    let edit_media_before = transport.edit_media_count();

    // Cold-restart B with a brand-new empty LoroMetadataStore and persisted local.db.
    let meta = LoroMetadataStore::new(2).expect("meta B2");
    let store = SqliteLocalStore::open(&db_path).expect("reopen B2 local.db");
    let fs_adapter = LocalFs::new(dev_b_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let engine_b2 = TgTrunkEngine::new(
        transport.clone(),
        meta,
        store,
        fs_adapter,
        clock,
        EngineConfig::default(),
    );

    let restart_pull = engine_b2.sync_once().await.expect("B2 restart pull");
    assert_eq!(restart_pull.downloaded, 1);
    assert_eq!(
        fs::read(dev_b_dir.path().join("second.txt")).expect("read second.txt"),
        b"from peer A"
    );
    assert_eq!(
        transport.upload_bytes_count(),
        upload_bytes_before,
        "cold-restart pure pull must not re-upload peer delta"
    );
    assert_eq!(
        transport.edit_media_count(),
        edit_media_before,
        "cold-restart pure pull must not edit snapshot.loro"
    );
}

#[tokio::test]
async fn cold_restart_after_failed_delta_upload_retries_new_file() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-cold-new")
        .await
        .expect("create channel");

    let dev_a_dir = TempDir::new().expect("create device A dir");
    let dev_a_db_dir = TempDir::new().expect("create device A db dir");
    let db_path = dev_a_db_dir.path().join("local.db");
    let dev_a_id = DeviceId::new();
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    {
        let meta = LoroMetadataStore::new(1).expect("meta A1");
        let store = SqliteLocalStore::open(&db_path).expect("open A1 local.db");
        store
            .save_app_state(&AppState {
                device_id: dev_a_id,
                channel_id: Some(channel.id),
                sync_root: Some(dev_a_dir.path().to_path_buf()),
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: false,
            })
            .expect("seed A1 app_state");
        let fs_adapter = LocalFs::new(dev_a_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
        let engine_a1 = TgTrunkEngine::new(
            transport.clone(),
            meta,
            store,
            fs_adapter,
            clock.clone(),
            EngineConfig::default(),
        );

        fs::write(dev_a_dir.path().join("seed.txt"), b"seed").expect("write seed");
        engine_a1.sync_once().await.expect("A1 initial snapshot");

        fs::write(dev_a_dir.path().join("added.txt"), b"brand new file").expect("write added");
        transport.fail_next_upload_bytes(1);
        assert!(engine_a1.sync_once().await.is_err());
    }

    let uploads_before_restart = transport.upload_document_calls().len();
    let meta = LoroMetadataStore::new(1).expect("meta A2");
    let store = SqliteLocalStore::open(&db_path).expect("reopen A2 local.db");
    let fs_adapter = LocalFs::new(dev_a_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let engine_a2 = TgTrunkEngine::new(
        transport.clone(),
        meta,
        store,
        fs_adapter,
        clock,
        EngineConfig::default(),
    );

    engine_a2
        .sync_once()
        .await
        .expect("A2 retries stranded new-file delta");
    assert_eq!(
        transport.upload_document_calls().len(),
        uploads_before_restart,
        "cold restart must not re-upload already uploaded new file"
    );

    dev_b.engine.sync_once().await.expect("B pulls added.txt");
    assert_eq!(dev_b.read_file("added.txt"), b"brand new file");
}

#[tokio::test]
async fn cold_restart_after_failed_delta_upload_preserves_edit_and_retries_superseded_delete() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-cold-edit")
        .await
        .expect("create channel");

    let dev_a_dir = TempDir::new().expect("create device A dir");
    let dev_a_db_dir = TempDir::new().expect("create device A db dir");
    let db_path = dev_a_db_dir.path().join("local.db");
    let dev_a_id = DeviceId::new();
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    let first_msg_id;
    {
        let meta = LoroMetadataStore::new(1).expect("meta A1");
        let store = SqliteLocalStore::open(&db_path).expect("open A1 local.db");
        store
            .save_app_state(&AppState {
                device_id: dev_a_id,
                channel_id: Some(channel.id),
                sync_root: Some(dev_a_dir.path().to_path_buf()),
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: false,
            })
            .expect("seed A1 app_state");
        let fs_adapter = LocalFs::new(dev_a_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
        let engine_a1 = TgTrunkEngine::new(
            transport.clone(),
            meta,
            store,
            fs_adapter,
            clock.clone(),
            EngineConfig::default(),
        )
        .with_preferences_store(delete_old_versions_prefs());

        fs::write(dev_a_dir.path().join("doc.txt"), b"v1").expect("write v1");
        engine_a1.sync_once().await.expect("A1 initial sync");
        first_msg_id = transport
            .messages_in_channel(channel.id)
            .into_iter()
            .find(|m| m.file_name.as_deref() == Some("doc.txt"))
            .expect("first doc.txt")
            .msg_id;

        fs::write(dev_a_dir.path().join("doc.txt"), b"version two bytes").expect("write v2");
        transport.fail_next_upload_bytes(1);
        assert!(engine_a1.sync_once().await.is_err());
        assert!(
            !transport
                .deleted_msg_ids()
                .contains(&(channel.id, first_msg_id)),
            "old msg_id must stay alive before retried delta commits"
        );
    }

    let meta = LoroMetadataStore::new(1).expect("meta A2");
    let store = SqliteLocalStore::open(&db_path).expect("reopen A2 local.db");
    let fs_adapter = LocalFs::new(dev_a_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let engine_a2 = TgTrunkEngine::new(
        transport.clone(),
        meta,
        store,
        fs_adapter,
        clock,
        EngineConfig::default(),
    );

    engine_a2
        .sync_once()
        .await
        .expect("A2 retries edit delta and superseded delete");
    assert_eq!(
        fs::read(dev_a_dir.path().join("doc.txt")).expect("read doc.txt"),
        b"version two bytes"
    );
    assert!(
        transport
            .deleted_msg_ids()
            .contains(&(channel.id, first_msg_id))
    );
    assert_eq!(engine_a2.status().expect("status").pending_jobs, 0);

    dev_b.engine.sync_once().await.expect("B pulls v2");
    assert_eq!(dev_b.read_file("doc.txt"), b"version two bytes");
}

#[tokio::test]
async fn cold_restart_after_failed_delta_upload_retries_remote_delete() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-cold-delete")
        .await
        .expect("create channel");

    let dev_a_dir = TempDir::new().expect("create device A dir");
    let dev_a_db_dir = TempDir::new().expect("create device A db dir");
    let db_path = dev_a_db_dir.path().join("local.db");
    let dev_a_id = DeviceId::new();
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    let doomed_msg_id;
    {
        let meta = LoroMetadataStore::new(1).expect("meta A1");
        let store = SqliteLocalStore::open(&db_path).expect("open A1 local.db");
        store
            .save_app_state(&AppState {
                device_id: dev_a_id,
                channel_id: Some(channel.id),
                sync_root: Some(dev_a_dir.path().to_path_buf()),
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                paused: false,
            })
            .expect("seed A1 app_state");
        let fs_adapter = LocalFs::new(dev_a_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
        let engine_a1 = TgTrunkEngine::new(
            transport.clone(),
            meta,
            store,
            fs_adapter,
            clock.clone(),
            EngineConfig::default(),
        );

        fs::write(dev_a_dir.path().join("keep.txt"), b"keep").expect("write keep");
        fs::write(dev_a_dir.path().join("remove.txt"), b"remove").expect("write remove");
        engine_a1.sync_once().await.expect("A1 initial sync");
        dev_b.engine.sync_once().await.expect("B initial pull");
        doomed_msg_id = transport
            .messages_in_channel(channel.id)
            .into_iter()
            .find(|m| m.file_name.as_deref() == Some("remove.txt"))
            .expect("uploaded remove.txt")
            .msg_id;

        fs::remove_file(dev_a_dir.path().join("remove.txt")).expect("delete remove.txt");
        transport.fail_next_upload_bytes(1);
        assert!(engine_a1.sync_once().await.is_err());
        assert!(
            !transport
                .deleted_msg_ids()
                .contains(&(channel.id, doomed_msg_id)),
            "remote message must remain until delete delta commits"
        );
    }

    let meta = LoroMetadataStore::new(1).expect("meta A2");
    let store = SqliteLocalStore::open(&db_path).expect("reopen A2 local.db");
    let fs_adapter = LocalFs::new(dev_a_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let engine_a2 = TgTrunkEngine::new(
        transport.clone(),
        meta,
        store,
        fs_adapter,
        clock,
        EngineConfig::default(),
    );

    engine_a2
        .sync_once()
        .await
        .expect("A2 retries remote delete delta");
    assert!(!dev_a_dir.path().join("remove.txt").exists());
    assert!(
        transport
            .deleted_msg_ids()
            .contains(&(channel.id, doomed_msg_id))
    );
    assert_eq!(engine_a2.status().expect("status").pending_jobs, 0);

    dev_b.engine.sync_once().await.expect("B applies delete");
    assert!(!dev_b.path("remove.txt").exists());
}

#[tokio::test]
async fn ignores_user_file_named_delta_loro_without_delta_header() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-delta-name")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(2, transport, clock, channel.id, EngineConfig::default());

    dev_a.write_file("delta-notes.loro", b"ordinary user bytes, not CRDT");
    dev_a.engine.sync_once().await.expect("A uploads user file");

    let summary_b = dev_b
        .engine
        .sync_once()
        .await
        .expect("B ignores user file as delta and downloads normally");
    assert_eq!(summary_b.downloaded, 1);
    assert_eq!(
        dev_b.read_file("delta-notes.loro"),
        b"ordinary user bytes, not CRDT"
    );
}

#[tokio::test]
async fn confirm_blocked_deletes_skips_file_edited_by_peer_before_confirm() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-confirm-race")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(2, transport, clock, channel.id, EngineConfig::default());

    for i in 1..=5 {
        dev_a.write_file(&format!("file-{i}.txt"), format!("content-{i}").as_bytes());
    }
    dev_a.engine.sync_once().await.expect("A initial upload");
    dev_b.engine.sync_once().await.expect("B initial pull");

    for i in 1..=3 {
        fs::remove_file(dev_a.path(&format!("file-{i}.txt"))).expect("delete on A");
    }
    let paused = dev_a.engine.sync_once().await.expect("A guard pauses");
    assert_eq!(paused.blocked_deletes, 3);

    // Peer edits file-1 before A confirms deletes; edit must win.
    dev_b.write_file("file-1.txt", b"peer edit wins");
    dev_b.engine.sync_once().await.expect("B uploads edit");

    let confirmed = dev_a
        .engine
        .confirm_blocked_deletes()
        .await
        .expect("confirm remaining deletes");
    assert_eq!(confirmed.deleted_remote, 2);

    dev_a.engine.sync_once().await.expect("A pulls peer edit");
    assert_eq!(dev_a.read_file("file-1.txt"), b"peer edit wins");
    assert!(!dev_a.path("file-2.txt").exists());
    assert!(!dev_a.path("file-3.txt").exists());
}

#[tokio::test]
async fn conflict_keep_both_appends_unique_suffix_when_conflict_path_exists() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-conflict-suffix")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b_dir = TempDir::new().expect("create B dir");
    let dev_b_id = DeviceId::new();
    let meta_b = LoroMetadataStore::new(2).expect("meta B");
    let store_b = SqliteLocalStore::open_in_memory().expect("store B");
    store_b
        .save_app_state(&AppState {
            device_id: dev_b_id,
            channel_id: Some(channel.id),
            sync_root: Some(dev_b_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed B app_state");
    let fs_b = LocalFs::new(dev_b_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let engine_b = TgTrunkEngine::new(
        transport,
        meta_b,
        store_b,
        fs_b,
        clock.clone(),
        EngineConfig::default(),
    );

    dev_a.write_file("report.txt", b"remote winner");
    dev_a.engine.sync_once().await.expect("A initial sync");

    let rel = RelPath::parse("report.txt").expect("rel path");
    let first_conflict = tgtrunk_sync::conflict_path(&rel, &dev_b_id, clock.now_unix());
    fs::write(
        dev_b_dir.path().join(first_conflict.as_str()),
        b"pre-existing conflict file",
    )
    .expect("seed existing conflict file");
    fs::write(dev_b_dir.path().join("report.txt"), b"new local conflict")
        .expect("write local conflict");

    let mut events_rx = engine_b.subscribe();
    let summary = engine_b.sync_once().await.expect("B conflict sync");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.conflicts, 1);
    let chosen = events
        .into_iter()
        .find_map(|event| match event {
            SyncEvent::Conflict { conflict_path, .. } => Some(conflict_path),
            _ => None,
        })
        .expect("expected Conflict event");
    assert_ne!(chosen, first_conflict);
    assert!(chosen.as_str().ends_with(" (2).txt"));
    assert_eq!(
        fs::read(dev_b_dir.path().join(first_conflict.as_str())).expect("read existing"),
        b"pre-existing conflict file"
    );
    assert_eq!(
        fs::read(dev_b_dir.path().join(chosen.as_str())).expect("read suffixed"),
        b"new local conflict"
    );
}

#[tokio::test]
async fn conflict_transient_fetch_failure_clears_download_job_on_retry() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-conflict-retry")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("report.txt", b"remote winner");
    dev_a.engine.sync_once().await.expect("A initial sync");
    let remote_file_id = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .find(|m| m.file_name.as_deref() == Some("report.txt"))
        .and_then(|m| m.remote_file_id)
        .expect("report.txt remote_file_id");

    dev_b.write_file("report.txt", b"local conflict");
    transport.fail_next_download_for(&remote_file_id, 1);

    let first_summary = dev_b
        .engine
        .sync_once()
        .await
        .expect("B failing conflict sync");
    assert_eq!(first_summary.conflicts, 0);
    assert!(
        first_summary
            .warnings
            .iter()
            .any(|warning| warning.contains("conflict fetch failed for 'report.txt'")),
        "expected conflict fetch failure warning, got: {:?}",
        first_summary.warnings
    );
    assert_eq!(dev_b.read_file("report.txt"), b"local conflict");
    assert_eq!(
        dev_b
            .engine
            .status()
            .expect("status after failure")
            .pending_jobs,
        1
    );

    let mut events_rx = dev_b.engine.subscribe();
    let retry_summary = dev_b
        .engine
        .sync_once()
        .await
        .expect("B retry conflict sync");
    let events = collect_events(&mut events_rx);

    assert_eq!(retry_summary.conflicts, 1);
    assert!(
        !retry_summary
            .warnings
            .iter()
            .any(|warning| warning.contains("conflict fetch failed")),
        "unexpected conflict fetch failure warning on retry: {:?}",
        retry_summary.warnings
    );
    assert_eq!(dev_b.read_file("report.txt"), b"remote winner");
    let conflict_path = events
        .into_iter()
        .find_map(|event| match event {
            SyncEvent::Conflict { conflict_path, .. } => Some(conflict_path),
            _ => None,
        })
        .expect("expected Conflict event on retry");
    assert_eq!(dev_b.read_file(conflict_path.as_str()), b"local conflict");
    assert_eq!(
        dev_b
            .engine
            .status()
            .expect("status after retry")
            .pending_jobs,
        0
    );
    assert!(transport.staging_is_empty());
}

#[tokio::test]
async fn watch_filters_unrelated_channel_updates_and_shuts_down_on_cancel() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-watch")
        .await
        .expect("create channel");
    let unrelated = transport
        .create_private_channel("unrelated-chat")
        .await
        .expect("create unrelated channel");

    let cfg = EngineConfig {
        upload_debounce: Duration::from_millis(50),
        checkpoint_debounce: Duration::from_millis(50),
        bulk_flush_interval: Duration::from_secs(60),
        remote_poll_interval: Duration::from_secs(60),
        ..EngineConfig::default()
    };
    let dev = DeviceFixture::new(1, transport.clone(), clock, channel.id, cfg);

    let cancel = CancellationToken::new();
    let watch_cancel = cancel.clone();
    let engine = dev.engine.clone();
    let handle = tokio::spawn(async move { engine.watch(watch_cancel).await });

    tokio::time::sleep(Duration::from_millis(80)).await;
    let pinned_before = transport.get_pinned_calls();
    let list_before = transport.list_messages_calls();

    transport.inject_remote_update(RemoteUpdate::NewMessage {
        channel_id: unrelated.id,
        message: RemoteMessage {
            msg_id: MessageId::new(999),
            caption: Some("chat noise".to_owned()),
            file_name: None,
            file_size: 0,
            remote_file_id: None,
            date: 0,
            edit_date: 0,
            is_pinned: false,
        },
    });
    tokio::time::sleep(Duration::from_millis(120)).await;

    assert_eq!(
        transport.get_pinned_calls(),
        pinned_before,
        "unrelated channel update must not trigger sync"
    );
    assert_eq!(
        transport.list_messages_calls(),
        list_before,
        "unrelated channel update must not poll messages"
    );

    // Matching channel updates still wake watch() and trigger a sync pass.
    transport.inject_remote_update(RemoteUpdate::NewMessage {
        channel_id: channel.id,
        message: RemoteMessage {
            msg_id: MessageId::new(1000),
            caption: None,
            file_name: None,
            file_size: 0,
            remote_file_id: None,
            date: 0,
            edit_date: 0,
            is_pinned: false,
        },
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while transport.get_pinned_calls() == pinned_before && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        transport.get_pinned_calls() > pinned_before,
        "matching channel update must trigger sync"
    );

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("watch must shut down promptly on cancel")
        .expect("watch task join")
        .expect("watch returns Ok(())");
}

#[tokio::test]
async fn first_sync_checkpoint_failure_merges_with_peer_snapshot_on_retry() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-first-sync-race")
        .await
        .expect("create channel");

    let db_dir = TempDir::new().expect("create db dir");
    let db_path = db_dir.path().join("local.db");
    let dir_a = TempDir::new().expect("create device A sync root");
    let store_a = SqliteLocalStore::open(&db_path).expect("open store A");
    store_a
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(dir_a.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state A");
    let meta_a = LoroMetadataStore::new(1).expect("meta A");
    let fs_a = LocalFs::new(dir_a.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let engine_a = TgTrunkEngine::new(
        transport.clone(),
        meta_a,
        store_a,
        fs_a,
        clock.clone(),
        EngineConfig::default(),
    );

    fs::write(dir_a.path().join("a.txt"), b"from device A").expect("write a.txt");
    transport.fail_next_upload_bytes(1);
    assert!(
        engine_a.sync_once().await.is_err(),
        "first checkpoint snapshot upload failure must return Err"
    );

    // Confirm exact race precondition: unsent pending_meta persisted with no baseline VV yet.
    let inspect_store = SqliteLocalStore::open(&db_path).expect("reopen store A");
    assert!(
        inspect_store
            .load_app_state()
            .expect("load state")
            .expect("state exists")
            .last_loro_vv
            .is_none(),
        "last_loro_vv must remain None after failed first checkpoint"
    );
    assert!(
        inspect_store
            .load_pending_meta()
            .expect("load pending_meta")
            .is_some(),
        "pending_meta must be retained after failed first checkpoint"
    );

    // Peer uploads b.txt and pins snapshot.loro first.
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    dev_b.write_file("b.txt", b"from device B");
    dev_b
        .engine
        .sync_once()
        .await
        .expect("device B pins snapshot");

    // Device A retries sync_once(): pinned snapshot must merge both a.txt and b.txt.
    engine_a.sync_once().await.expect("device A retry sync");

    assert!(
        inspect_store
            .load_pending_meta()
            .expect("load pending_meta after retry")
            .is_none(),
        "pending_meta must be cleared after merged snapshot is published"
    );
    assert!(
        inspect_store
            .load_app_state()
            .expect("load state after retry")
            .expect("state exists")
            .last_loro_vv
            .is_some(),
        "last_loro_vv must be recorded after merged snapshot is published"
    );
    assert_eq!(
        fs::read(dir_a.path().join("a.txt")).expect("read A a.txt"),
        b"from device A"
    );
    assert_eq!(
        fs::read(dir_a.path().join("b.txt")).expect("read A b.txt"),
        b"from device B"
    );

    // Fresh Device C joining from the pinned snapshot must receive both files.
    let dev_c = DeviceFixture::new(3, transport, clock, channel.id, EngineConfig::default());
    let summary_c = dev_c.engine.sync_once().await.expect("device C fresh sync");
    assert_eq!(summary_c.downloaded, 2);
    assert_eq!(dev_c.read_file("a.txt"), b"from device A");
    assert_eq!(dev_c.read_file("b.txt"), b"from device B");
}

#[tokio::test]
async fn emits_progress_events_for_upload_and_download() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-progress")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    let dev_b = DeviceFixture::new(2, transport, clock, channel.id, EngineConfig::default());

    let payload = b"progress payload bytes".repeat(64);
    let expected_total = payload.len() as u64;
    dev_a.write_file("sub/data.bin", &payload);

    let mut rx_a = dev_a.engine.subscribe();
    let summary_a = dev_a.engine.sync_once().await.expect("device A upload");
    assert_eq!(summary_a.uploaded, 1);
    let events_a = collect_events(&mut rx_a);
    let upload_progress_idx = events_a
        .iter()
        .position(|e| {
            matches!(
                e,
                SyncEvent::Progress {
                    rel_path,
                    done,
                    total,
                } if rel_path.as_str() == "sub/data.bin"
                    && *done == expected_total
                    && *total == expected_total
            )
        })
        .expect("expected final upload Progress event");
    let uploaded_idx = events_a
        .iter()
        .position(|e| {
            matches!(e, SyncEvent::Uploaded { rel_path, .. } if rel_path.as_str() == "sub/data.bin")
        })
        .expect("expected Uploaded event");
    assert!(
        upload_progress_idx < uploaded_idx,
        "upload Progress must arrive before Uploaded event"
    );

    let mut rx_b = dev_b.engine.subscribe();
    let summary_b = dev_b.engine.sync_once().await.expect("device B download");
    assert_eq!(summary_b.downloaded, 1);
    let events_b = collect_events(&mut rx_b);
    let download_progress_idx = events_b
        .iter()
        .position(|e| {
            matches!(
                e,
                SyncEvent::Progress {
                    rel_path,
                    done,
                    total,
                } if rel_path.as_str() == "sub/data.bin"
                    && *done == expected_total
                    && *total == expected_total
            )
        })
        .expect("expected final download Progress event");
    let downloaded_idx = events_b
        .iter()
        .position(|e| {
            matches!(
                e,
                SyncEvent::Downloaded { rel_path, .. } if rel_path.as_str() == "sub/data.bin"
            )
        })
        .expect("expected Downloaded event");
    assert!(
        download_progress_idx < downloaded_idx,
        "download Progress must arrive before Downloaded event"
    );
}

#[tokio::test]
async fn idle_sync_skips_redownloading_unchanged_snapshot_and_refetches_on_edit() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-snap-cache")
        .await
        .expect("create channel");

    let dev_a_config = EngineConfig {
        bulk_flush_count: 1,
        ..EngineConfig::default()
    };
    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        dev_a_config,
    );
    let dev_b = DeviceFixture::new(
        2,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );

    dev_a.write_file("doc1.txt", b"first");
    dev_a.engine.sync_once().await.expect("device A first sync");
    let snap_v1_id = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .find(|m| m.is_pinned)
        .and_then(|m| m.remote_file_id)
        .expect("pinned snapshot v1 file id");

    let first_b = dev_b.engine.sync_once().await.expect("device B first sync");
    assert_eq!(first_b.downloaded, 1);
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == snap_v1_id)
            .count(),
        1
    );

    // Second idle poll must skip re-downloading the identical pinned snapshot.
    let idle_b = dev_b.engine.sync_once().await.expect("device B idle sync");
    assert_eq!(idle_b.downloaded, 0);
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == snap_v1_id)
            .count(),
        1,
        "unchanged pinned snapshot must not be re-downloaded on idle polls"
    );

    // After peer compacts a new snapshot, Device B must detect the change and re-download it.
    clock.advance(5);
    dev_a.write_file("doc2.txt", b"second");
    dev_a
        .engine
        .sync_once()
        .await
        .expect("device A second sync");
    let snap_v2_id = transport
        .messages_in_channel(channel.id)
        .into_iter()
        .find(|m| m.is_pinned)
        .and_then(|m| m.remote_file_id)
        .expect("pinned snapshot v2 file id");
    assert_ne!(snap_v1_id, snap_v2_id);

    let third_b = dev_b
        .engine
        .sync_once()
        .await
        .expect("device B refresh sync");
    assert_eq!(third_b.downloaded, 1);
    assert_eq!(dev_b.read_file("doc2.txt"), b"second");
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == snap_v2_id)
            .count(),
        1
    );
}

#[tokio::test]
async fn confirm_blocked_deletes_preserves_pending_list_on_transport_error() {
    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-confirm-preserve")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock,
        channel.id,
        EngineConfig::default(),
    );
    for idx in 0..4 {
        dev_a.write_file(&format!("f{idx}.txt"), format!("payload-{idx}").as_bytes());
    }
    dev_a.engine.sync_once().await.expect("initial upload");

    for idx in 0..3 {
        fs::remove_file(dev_a.path(&format!("f{idx}.txt"))).expect("remove local file");
    }
    let guarded = dev_a.engine.sync_once().await.expect("guarded sync");
    assert_eq!(guarded.blocked_deletes, 3);
    assert_eq!(dev_a.engine.status().expect("status").blocked_deletes, 3);

    transport.fail_next_get_pinned(1);
    assert!(
        dev_a.engine.confirm_blocked_deletes().await.is_err(),
        "transport error must propagate from confirm_blocked_deletes"
    );
    assert_eq!(
        dev_a
            .engine
            .status()
            .expect("status after error")
            .blocked_deletes,
        3,
        "transient transport error must not discard pending blocked deletes"
    );

    let confirmed = dev_a
        .engine
        .confirm_blocked_deletes()
        .await
        .expect("retry confirm_blocked_deletes");
    assert_eq!(confirmed.deleted_remote, 3);
    assert_eq!(
        dev_a
            .engine
            .status()
            .expect("status after confirm")
            .blocked_deletes,
        0
    );
}

#[derive(Clone)]
struct RejectPathFs {
    inner: LocalFs,
    rejected_rel: RelPath,
}

impl FileSystem for RejectPathFs {
    fn scan(&self) -> Result<ScanResult, TgTrunkError> {
        self.inner.scan()
    }

    fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError> {
        self.inner.sha256_file(rel_path)
    }

    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError> {
        self.inner
            .commit_staged_file(staged_path, dest_rel, expected_sha256)
    }

    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
        self.inner.watch(debounce)
    }

    fn create_dir_all(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.create_dir_all(rel_path)
    }

    fn write_empty_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.write_empty_file(rel_path)
    }

    fn rename_file(&self, from: &RelPath, to: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.rename_file(from, to)
    }

    fn remove_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.inner.remove_file(rel_path)
    }

    fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        if *rel_path == self.rejected_rel {
            return Err(TgTrunkError::InvalidPath {
                path: rel_path.to_string(),
                reason: "reserved OS filename".to_owned(),
            });
        }
        self.inner.validate_rel_path(rel_path)
    }

    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        self.inner.absolute_path(rel_path)
    }
}

fn seed_remote_snapshot(
    transport: &FakeTransport,
    channel_id: ChannelId,
    meta: &LoroMetadataStore,
    device_id: DeviceId,
    clock: &FakeClock,
) -> MessageId {
    use tgtrunk_model::MetadataStore;
    let snap_bytes = meta.export_snapshot().expect("export snapshot");
    let caption = SnapshotCaptionV1 {
        checkpoint_msg_id: MessageId::new(0),
        device_id,
        created_unix: clock.now_unix(),
    }
    .encode();
    let rt = tokio::runtime::Handle::current();
    let msg = tokio::task::block_in_place(|| {
        rt.block_on(async {
            let existing = transport
                .get_pinned_message(channel_id)
                .await
                .expect("get pinned");
            match existing {
                Some(pinned) => transport
                    .edit_message_media_bytes(
                        channel_id,
                        pinned.msg_id,
                        &snap_bytes,
                        "snapshot.loro",
                        &caption,
                    )
                    .await
                    .expect("edit snapshot"),
                None => {
                    let uploaded = transport
                        .upload_bytes(channel_id, &snap_bytes, "snapshot.loro", &caption)
                        .await
                        .expect("upload snapshot");
                    transport
                        .pin_message(channel_id, uploaded.msg_id)
                        .await
                        .expect("pin snapshot");
                    uploaded
                }
            }
        })
    });
    msg.msg_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_skips_os_invalid_path_without_transfer() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-os-skip")
        .await
        .expect("create channel");

    // Seed a remote file named "CON.txt" without touching the host OS filesystem.
    let seed_meta = LoroMetadataStore::new(1).expect("seed meta");
    let seed_device = DeviceId::new();
    let payload = b"reserved device name payload";
    let uploaded = transport
        .upload_bytes(channel.id, payload, "CON.txt", "seed")
        .await
        .expect("upload payload");
    let con_rel = RelPath::parse("CON.txt").expect("rel path");
    let con_node_id = NodeId::new();
    let sha256 =
        Sha256Hex::parse("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
            .expect("sha256");
    seed_meta
        .upsert_file(&FileEntry {
            node_id: con_node_id,
            rel_path: con_rel.clone(),
            name: "CON.txt".to_owned(),
            size: payload.len() as u64,
            mtime: clock.now_unix(),
            sha256,
            msg_id: Some(uploaded.msg_id),
            remote_file_id: uploaded.remote_file_id.clone(),
            device_id: seed_device,
        })
        .expect("upsert CON.txt");
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    let fs_b = RejectPathFs {
        inner: LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
        rejected_rel: con_rel.clone(),
    };
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        fs_b,
        clock,
        EngineConfig::default(),
    );

    let mut events_rx = engine_b.subscribe();
    let summary = engine_b.sync_once().await.expect("sync should skip");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.downloaded, 0);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SyncEvent::Skipped { rel_path, .. } if *rel_path == con_rel)),
        "expected Skipped event for CON.txt, got {events:?}"
    );
    let con_file_id = uploaded.remote_file_id.expect("remote_file_id");
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == con_file_id)
            .count(),
        0,
        "OS-invalid file must transfer zero bytes"
    );

    let inspect = SqliteLocalStore::open(&db_path).expect("reopen local.db");
    assert!(
        inspect
            .list_os_skipped()
            .expect("list_os_skipped")
            .contains(&con_node_id),
        "CON.txt node_id must be recorded in os_skipped_nodes"
    );

    let second = engine_b.sync_once().await.expect("second sync");
    assert_eq!(second.deleted_remote, 0);
    assert_eq!(second.downloaded, 0);
    assert_eq!(
        transport.deleted_msg_ids(),
        [] as [(tgtrunk_model::ChannelId, tgtrunk_model::MessageId); 0]
    );
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == con_file_id)
            .count(),
        0
    );
}

#[tokio::test]
async fn fetch_node_downloads_single_cloud_file_in_on_demand_mode() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-on-demand")
        .await
        .expect("create channel");

    let dev_a = DeviceFixture::new(
        1,
        transport.clone(),
        clock.clone(),
        channel.id,
        EngineConfig::default(),
    );
    dev_a.write_file("one.txt", b"first cloud file");
    dev_a.write_file("sub/two.txt", b"second cloud file");
    dev_a.engine.sync_once().await.expect("A uploads two files");

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    let cfg = EngineConfig {
        sync_mode: SyncMode::OnDemand,
        ..EngineConfig::default()
    };
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
        clock,
        cfg,
    );

    let initial = engine_b.sync_once().await.expect("B on-demand sync");
    assert_eq!(initial.downloaded, 0);
    assert!(!sync_dir.path().join("one.txt").exists());
    assert!(!sync_dir.path().join("sub/two.txt").exists());

    // Read pinned snapshot bytes to discover node_id of one.txt.
    let pinned = transport
        .get_pinned_message(channel.id)
        .await
        .expect("get pinned")
        .expect("pinned snapshot");
    let staged = transport
        .download_to_staging(
            pinned.remote_file_id.as_deref().expect("file id"),
            None,
            None,
        )
        .await
        .expect("stage snapshot");
    let snap_bytes = fs::read(&staged).expect("read snapshot");
    transport
        .remove_staged_file(&staged)
        .await
        .expect("cleanup staged");
    let inspect_meta = LoroMetadataStore::new(99).expect("inspect meta");
    inspect_meta
        .import_bytes(&snap_bytes)
        .expect("import snapshot");
    let id_1 = inspect_meta
        .to_tree_snapshot()
        .expect("tree snapshot")
        .files
        .into_iter()
        .find(|f| f.rel_path.as_str() == "one.txt")
        .expect("one.txt entry")
        .node_id;

    let mut events_rx = engine_b.subscribe();
    let fetched = engine_b
        .fetch_node(id_1)
        .await
        .expect("fetch_node should download one.txt");
    let events = collect_events(&mut events_rx);

    assert_eq!(fetched.as_str(), "one.txt");
    assert_eq!(
        fs::read(sync_dir.path().join("one.txt")).expect("read one.txt"),
        b"first cloud file"
    );
    assert!(!sync_dir.path().join("sub/two.txt").exists());
    assert!(events.iter().any(
        |e| matches!(e, SyncEvent::Downloaded { rel_path, .. } if rel_path.as_str() == "one.txt")
    ));

    let inspect_store = SqliteLocalStore::open(&db_path).expect("reopen local.db");
    let synced = inspect_store.list_synced_files().expect("list synced");
    assert_eq!(synced.len(), 1);
    assert_eq!(synced[0].rel_path.as_str(), "one.txt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_node_handles_zero_byte_missing_and_os_invalid_paths() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-fetch-edges")
        .await
        .expect("create channel");

    let seed_meta = LoroMetadataStore::new(1).expect("seed meta");
    let seed_device = DeviceId::new();
    let empty_hash =
        Sha256Hex::parse("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
            .expect("empty sha256");
    let zero_rel = RelPath::parse("empty.txt").expect("zero rel");
    let zero_id = NodeId::new();
    seed_meta
        .upsert_file(&FileEntry {
            node_id: zero_id,
            rel_path: zero_rel.clone(),
            name: "empty.txt".to_owned(),
            size: 0,
            mtime: clock.now_unix(),
            sha256: empty_hash.clone(),
            msg_id: None,
            remote_file_id: None,
            device_id: seed_device,
        })
        .expect("upsert empty.txt");

    let con_rel = RelPath::parse("CON.txt").expect("con rel");
    let con_id = NodeId::new();
    let con_msg = transport
        .upload_bytes(channel.id, b"bad name", "CON.txt", "seed")
        .await
        .expect("upload CON.txt");
    seed_meta
        .upsert_file(&FileEntry {
            node_id: con_id,
            rel_path: con_rel.clone(),
            name: "CON.txt".to_owned(),
            size: 8,
            mtime: clock.now_unix(),
            sha256: empty_hash,
            msg_id: Some(con_msg.msg_id),
            remote_file_id: con_msg.remote_file_id.clone(),
            device_id: seed_device,
        })
        .expect("upsert CON.txt");
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        RejectPathFs {
            inner: LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
            rejected_rel: con_rel.clone(),
        },
        clock,
        EngineConfig {
            sync_mode: SyncMode::OnDemand,
            ..EngineConfig::default()
        },
    );

    // Unknown node returns NotFound.
    assert!(matches!(
        engine_b.fetch_node(NodeId::new()).await,
        Err(TgTrunkError::NotFound(_))
    ));

    // 0-byte node writes empty file and records synced_files.
    let zero_path = engine_b
        .fetch_node(zero_id)
        .await
        .expect("fetch 0-byte file");
    assert_eq!(zero_path, zero_rel);
    assert_eq!(
        fs::metadata(sync_dir.path().join("empty.txt"))
            .expect("empty meta")
            .len(),
        0
    );

    // OS-invalid path returns InvalidPath, marks os_skipped, emits Skipped, and downloads 0 bytes.
    let mut events_rx = engine_b.subscribe();
    assert!(matches!(
        engine_b.fetch_node(con_id).await,
        Err(TgTrunkError::InvalidPath { .. })
    ));
    let events = collect_events(&mut events_rx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SyncEvent::Skipped { rel_path, .. } if *rel_path == con_rel))
    );
    let con_file_id = con_msg.remote_file_id.expect("con remote_file_id");
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == con_file_id)
            .count(),
        0
    );
    let inspect = SqliteLocalStore::open(&db_path).expect("reopen local.db");
    assert!(
        inspect
            .list_os_skipped()
            .expect("list_os_skipped")
            .contains(&con_id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_zero_byte_skips_os_invalid_path_and_confirm_clears_os_skipped_on_rename() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-zero-skip-rename")
        .await
        .expect("create channel");

    let seed_meta = LoroMetadataStore::new(1).expect("seed meta");
    let seed_device = DeviceId::new();
    let empty_hash =
        Sha256Hex::parse("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
            .expect("empty sha256");
    let con_rel = RelPath::parse("CON.txt").expect("con rel");
    let node_id = NodeId::new();
    seed_meta
        .upsert_file(&FileEntry {
            node_id,
            rel_path: con_rel.clone(),
            name: "CON.txt".to_owned(),
            size: 0,
            mtime: clock.now_unix(),
            sha256: empty_hash,
            msg_id: None,
            remote_file_id: None,
            device_id: seed_device,
        })
        .expect("upsert 0-byte CON.txt");
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        RejectPathFs {
            inner: LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
            rejected_rel: con_rel.clone(),
        },
        clock.clone(),
        EngineConfig::default(),
    );

    let skipped_pass = engine_b.sync_once().await.expect("skip 0-byte CON.txt");
    assert_eq!(skipped_pass.skipped, 1);
    assert_eq!(skipped_pass.downloaded, 0);
    let inspect = SqliteLocalStore::open(&db_path).expect("reopen db");
    assert!(
        inspect
            .list_os_skipped()
            .expect("list_os_skipped")
            .contains(&node_id)
    );

    // Seed two valid local files to trigger the mass-delete guard for confirm_blocked_deletes.
    fs::write(sync_dir.path().join("a.txt"), b"alpha").expect("write a.txt");
    fs::write(sync_dir.path().join("b.txt"), b"beta").expect("write b.txt");
    engine_b.sync_once().await.expect("upload a and b");
    fs::remove_file(sync_dir.path().join("a.txt")).expect("remove a.txt");
    fs::remove_file(sync_dir.path().join("b.txt")).expect("remove b.txt");
    let paused = engine_b.sync_once().await.expect("guard pause");
    assert_eq!(paused.blocked_deletes, 2);

    // Rename remote node_id from CON.txt -> safe.txt in a new snapshot.
    let renamed_meta = LoroMetadataStore::new(3).expect("renamed meta");
    let snap_msg = transport
        .get_pinned_message(channel.id)
        .await
        .expect("get pinned")
        .expect("pinned");
    let staged = transport
        .download_to_staging(snap_msg.remote_file_id.as_deref().expect("id"), None, None)
        .await
        .expect("stage snap");
    renamed_meta
        .import_bytes(&fs::read(&staged).expect("read snap"))
        .expect("import snap");
    transport
        .remove_staged_file(&staged)
        .await
        .expect("cleanup snap");
    renamed_meta
        .move_node(&node_id, None, "safe.txt")
        .expect("rename node");
    clock.advance(5);
    seed_remote_snapshot(&transport, channel.id, &renamed_meta, seed_device, &clock);

    // confirm_blocked_deletes re-validates os_skipped and clears the renamed node.
    engine_b
        .confirm_blocked_deletes()
        .await
        .expect("confirm deletes");
    assert!(
        !inspect
            .list_os_skipped()
            .expect("list_os_skipped after confirm")
            .contains(&node_id),
        "renamed valid remote node must be cleared from os_skipped_nodes"
    );

    let after = engine_b.sync_once().await.expect("sync renamed safe.txt");
    assert_eq!(after.downloaded, 1);
    assert!(sync_dir.path().join("safe.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_once_clears_os_skipped_and_downloads_after_remote_rename() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-sync-once-rename")
        .await
        .expect("create channel");

    // Hash payload via LocalFs so we avoid adding test-only hashing deps.
    let seed_dir = TempDir::new().expect("seed dir");
    let payload = b"renamed remote content";
    fs::write(seed_dir.path().join("payload.bin"), payload).expect("write payload");
    let seed_fs = LocalFs::new(seed_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let sha256 = seed_fs
        .sha256_file(&RelPath::parse("payload.bin").expect("payload rel"))
        .expect("hash payload");

    let seed_meta = LoroMetadataStore::new(1).expect("seed meta");
    let seed_device = DeviceId::new();
    let uploaded = transport
        .upload_bytes(channel.id, payload, "CON.txt", "seed")
        .await
        .expect("upload payload");
    let con_rel = RelPath::parse("CON.txt").expect("con rel");
    let node_id = NodeId::new();
    seed_meta
        .upsert_file(&FileEntry {
            node_id,
            rel_path: con_rel.clone(),
            name: "CON.txt".to_owned(),
            size: payload.len() as u64,
            mtime: clock.now_unix(),
            sha256,
            msg_id: Some(uploaded.msg_id),
            remote_file_id: uploaded.remote_file_id,
            device_id: seed_device,
        })
        .expect("upsert CON.txt");
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        RejectPathFs {
            inner: LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
            rejected_rel: con_rel,
        },
        clock.clone(),
        EngineConfig::default(),
    );

    let skipped = engine_b.sync_once().await.expect("initial skip pass");
    assert_eq!(skipped.skipped, 1);
    assert_eq!(skipped.downloaded, 0);
    let inspect = SqliteLocalStore::open(&db_path).expect("reopen local.db");
    assert!(
        inspect
            .list_os_skipped()
            .expect("list_os_skipped")
            .contains(&node_id)
    );

    // Rename remotely from CON.txt -> safe.txt; normal sync_once must clear and download it.
    seed_meta
        .move_node(&node_id, None, "safe.txt")
        .expect("rename node");
    clock.advance(5);
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let after = engine_b.sync_once().await.expect("sync after rename");
    assert_eq!(after.downloaded, 1);
    assert_eq!(
        fs::read(sync_dir.path().join("safe.txt")).expect("read safe.txt"),
        payload
    );
    assert!(
        !inspect
            .list_os_skipped()
            .expect("list_os_skipped after rename")
            .contains(&node_id),
        "normal sync_once must clear renamed valid node from os_skipped_nodes"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_node_refuses_to_overwrite_differing_local_file_and_allows_identical() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-fetch-overwrite")
        .await
        .expect("create channel");

    let seed_dir = TempDir::new().expect("seed dir");
    let cloud_bytes = b"cloud version bytes";
    fs::write(seed_dir.path().join("doc.txt"), cloud_bytes).expect("write cloud file");
    let seed_fs = LocalFs::new(seed_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let sha256 = seed_fs
        .sha256_file(&RelPath::parse("doc.txt").expect("doc rel"))
        .expect("hash cloud file");

    let seed_meta = LoroMetadataStore::new(1).expect("seed meta");
    let seed_device = DeviceId::new();
    let uploaded = transport
        .upload_bytes(channel.id, cloud_bytes, "doc.txt", "seed")
        .await
        .expect("upload doc.txt");
    let doc_rel = RelPath::parse("doc.txt").expect("doc rel");
    let doc_id = NodeId::new();
    seed_meta
        .upsert_file(&FileEntry {
            node_id: doc_id,
            rel_path: doc_rel.clone(),
            name: "doc.txt".to_owned(),
            size: cloud_bytes.len() as u64,
            mtime: clock.now_unix(),
            sha256,
            msg_id: Some(uploaded.msg_id),
            remote_file_id: uploaded.remote_file_id.clone(),
            device_id: seed_device,
        })
        .expect("upsert doc.txt");
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    store_b
        .mark_local_dismissed(&doc_id, &doc_rel)
        .expect("seed dismissed");
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
        clock,
        EngineConfig {
            sync_mode: SyncMode::OnDemand,
            ..EngineConfig::default()
        },
    );

    // Differing unsynced local file must never be overwritten.
    let local_bytes = b"local unsynced edits";
    fs::write(sync_dir.path().join("doc.txt"), local_bytes).expect("write local doc.txt");
    let err = engine_b
        .fetch_node(doc_id)
        .await
        .expect_err("must refuse overwriting differing local file");
    assert!(
        matches!(err, TgTrunkError::InvalidState(ref msg) if msg.contains("refusing to overwrite")),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        fs::read(sync_dir.path().join("doc.txt")).expect("read doc.txt"),
        local_bytes
    );
    let doc_file_id = uploaded.remote_file_id.expect("remote_file_id");
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == doc_file_id)
            .count(),
        0
    );

    // Identical local file is treated as an idempotent re-sync with zero download.
    fs::write(sync_dir.path().join("doc.txt"), cloud_bytes).expect("write matching doc.txt");
    let fetched = engine_b
        .fetch_node(doc_id)
        .await
        .expect("matching local file should succeed idempotently");
    assert_eq!(fetched, doc_rel);
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == doc_file_id)
            .count(),
        0
    );
    let inspect = SqliteLocalStore::open(&db_path).expect("reopen local.db");
    assert!(
        inspect
            .get_synced_file_by_node(&doc_id)
            .expect("get synced")
            .is_some()
    );
    assert!(
        !inspect
            .list_local_dismissed()
            .expect("list dismissed")
            .contains(&doc_id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_once_skips_os_invalid_remote_dir_and_child_without_transfer() {
    use tgtrunk_model::MetadataStore;

    let clock = FakeClock::new(1_766_780_000);
    let transport = FakeTransport::new(clock.clone());
    let channel = transport
        .create_private_channel("tgtrunk-os-skip-dir")
        .await
        .expect("create channel");

    let seed_dir = TempDir::new().expect("seed dir");
    let payload = b"child inside invalid dir";
    fs::write(seed_dir.path().join("child.txt"), payload).expect("write child payload");
    let seed_fs = LocalFs::new(seed_dir.path().to_path_buf(), Arc::new(EchoGuard::new()));
    let sha256 = seed_fs
        .sha256_file(&RelPath::parse("child.txt").expect("child rel"))
        .expect("hash child");

    let seed_meta = LoroMetadataStore::new(1).expect("seed meta");
    let seed_device = DeviceId::new();
    let dir_rel = RelPath::parse("CON").expect("dir rel");
    let dir_id = seed_meta.upsert_dir(&dir_rel).expect("upsert CON dir");
    let child_rel = RelPath::parse("CON/child.txt").expect("child rel");
    let child_id = NodeId::new();
    let uploaded = transport
        .upload_bytes(channel.id, payload, "child.txt", "seed")
        .await
        .expect("upload child");
    seed_meta
        .upsert_file(&FileEntry {
            node_id: child_id,
            rel_path: child_rel,
            name: "child.txt".to_owned(),
            size: payload.len() as u64,
            mtime: clock.now_unix(),
            sha256,
            msg_id: Some(uploaded.msg_id),
            remote_file_id: uploaded.remote_file_id.clone(),
            device_id: seed_device,
        })
        .expect("upsert CON/child.txt");
    seed_remote_snapshot(&transport, channel.id, &seed_meta, seed_device, &clock);

    let db_dir = TempDir::new().expect("db dir");
    let db_path = db_dir.path().join("local.db");
    let sync_dir = TempDir::new().expect("sync dir");
    let store_b = SqliteLocalStore::open(&db_path).expect("open store B");
    store_b
        .save_app_state(&AppState {
            device_id: DeviceId::new(),
            channel_id: Some(channel.id),
            sync_root: Some(sync_dir.path().to_path_buf()),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            paused: false,
        })
        .expect("seed app_state");
    // Reject only the dir path itself to prove same-pass subtree suppression protects children.
    let engine_b = TgTrunkEngine::new(
        transport.clone(),
        LoroMetadataStore::new(2).expect("meta B"),
        store_b,
        RejectPathFs {
            inner: LocalFs::new(sync_dir.path().to_path_buf(), Arc::new(EchoGuard::new())),
            rejected_rel: dir_rel.clone(),
        },
        clock,
        EngineConfig::default(),
    );

    let mut events_rx = engine_b.subscribe();
    let summary = engine_b
        .sync_once()
        .await
        .expect("sync should skip invalid dir instead of aborting");
    let events = collect_events(&mut events_rx);

    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.downloaded, 0);
    assert!(!sync_dir.path().join("CON").exists());
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SyncEvent::Skipped { rel_path, .. } if *rel_path == dir_rel)),
        "expected Skipped event for CON dir, got {events:?}"
    );
    let child_file_id = uploaded.remote_file_id.expect("child remote_file_id");
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == child_file_id)
            .count(),
        0,
        "child inside OS-invalid dir must transfer zero bytes"
    );
    let inspect = SqliteLocalStore::open(&db_path).expect("reopen local.db");
    let skipped_nodes = inspect.list_os_skipped().expect("list_os_skipped");
    assert!(
        skipped_nodes.contains(&dir_id),
        "OS-invalid dir node_id must be marked in os_skipped_nodes"
    );
    assert!(
        !skipped_nodes.contains(&child_id),
        "same-pass dir skip should suppress child without marking it separately"
    );

    let second = engine_b.sync_once().await.expect("second sync");
    assert_eq!(second.downloaded, 0);
    assert_eq!(second.deleted_remote, 0);
    assert_eq!(
        transport
            .download_calls()
            .iter()
            .filter(|id| id.as_str() == child_file_id)
            .count(),
        0
    );
}
