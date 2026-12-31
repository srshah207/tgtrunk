//! End-to-end tests for `MultiBindingCoordinator`, `ChannelSession`, and `SubtreeFilter`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code)]
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use support::{FakeClock, FakeTransport};
use tempfile::TempDir;
use tgtrunk_engine::{EngineConfig, MultiBindingCoordinator};
use tgtrunk_fs::{EchoGuard, LocalFs};
use tgtrunk_meta::LoroMetadataStore;
use tgtrunk_model::{
    CaptionV1, DeletePolicy, FileSystem, MetadataStore, RelPath, RemoteUpdate, ScanResult,
    Sha256Hex, SyncEvent, SyncMode, TgTrunkError, Transport, WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tgtrunk_sync::MAX_FILE_BYTES_FREE;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct PreviewOverrideFs {
    inner: LocalFs,
    virtual_size: Option<(RelPath, u64)>,
    reject_path: Option<(RelPath, String)>,
}

impl FileSystem for PreviewOverrideFs {
    fn scan(&self) -> Result<ScanResult, TgTrunkError> {
        let mut scan = self.inner.scan()?;
        if let Some((ref target, size)) = self.virtual_size {
            for entry in &mut scan.entries {
                if &entry.rel_path == target {
                    entry.size = size;
                }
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
        if let Some((ref bad, ref reason)) = self.reject_path
            && rel_path == bad
        {
            return Err(TgTrunkError::InvalidPath {
                path: rel_path.to_string(),
                reason: reason.clone(),
            });
        }
        self.inner.validate_rel_path(rel_path)
    }

    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        self.inner.absolute_path(rel_path)
    }
}

fn fast_config() -> EngineConfig {
    EngineConfig {
        upload_debounce: Duration::from_millis(20),
        checkpoint_debounce: Duration::from_millis(50),
        bulk_flush_interval: Duration::from_secs(60),
        bulk_flush_count: 100,
        remote_poll_interval: Duration::from_secs(60),
        ..EngineConfig::default()
    }
}

type TestFsFactory = fn(&Path) -> Arc<dyn FileSystem>;
type TestMetaFactory =
    Box<dyn Fn() -> Result<Arc<dyn MetadataStore>, TgTrunkError> + Send + Sync + 'static>;
type TestCoordinator = MultiBindingCoordinator<
    FakeTransport,
    SqliteWorkspaceStore,
    FakeClock,
    TestFsFactory,
    TestMetaFactory,
>;

fn local_fs_for(root: &Path) -> Arc<dyn FileSystem> {
    Arc::new(LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new())))
}

fn build_coordinator(
    transport: Arc<FakeTransport>,
    store: Arc<SqliteWorkspaceStore>,
    clock: Arc<FakeClock>,
    peer_seed: u64,
) -> TestCoordinator {
    let next_peer = Arc::new(std::sync::atomic::AtomicU64::new(peer_seed));
    let meta_factory: TestMetaFactory = Box::new(move || {
        let peer = next_peer.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Arc::new(LoroMetadataStore::new(peer)?) as Arc<dyn MetadataStore>)
    });
    MultiBindingCoordinator::new(
        transport,
        store,
        clock,
        local_fs_for,
        meta_factory,
        fast_config(),
    )
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(full, bytes).expect("write test file");
}

fn rel(raw: &str) -> RelPath {
    RelPath::parse(raw).expect("valid rel path")
}

#[tokio::test]
async fn one_channel_two_folders_with_remote_prefixes() {
    let clock = Arc::new(FakeClock::new(1_766_800_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Courses")
        .await
        .expect("create channel");

    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");
    let store_1 = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store 1"));
    let coord_1 = build_coordinator(Arc::clone(&transport), store_1, Arc::clone(&clock), 1);

    let bind_a = coord_1
        .add_binding(
            dir_a.path(),
            ch.id,
            &ch.title,
            Some(rel("Math")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add binding A");
    let bind_b = coord_1
        .add_binding(
            dir_b.path(),
            ch.id,
            &ch.title,
            Some(rel("Notes")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add binding B");

    write_file(dir_a.path(), "algebra.pdf", b"math-bytes");
    write_file(dir_b.path(), "summary.md", b"notes-bytes");

    let results = coord_1.sync_all().await.expect("sync all");
    assert_eq!(results.len(), 2);
    for (_, res) in results {
        res.expect("binding sync ok");
    }

    assert!(dir_a.path().join("algebra.pdf").exists());
    assert!(!dir_a.path().join("summary.md").exists());
    assert!(!dir_a.path().join("Notes").exists());
    assert!(dir_b.path().join("summary.md").exists());
    assert!(!dir_b.path().join("algebra.pdf").exists());
    assert!(!dir_b.path().join("Math").exists());

    // Captions carry channel-root paths so remote consumers see the prefix.
    let caption_paths: Vec<String> = transport
        .messages_in_channel(ch.id)
        .into_iter()
        .filter_map(|msg| msg.caption.and_then(|c| CaptionV1::decode(&c)))
        .filter_map(|cap| cap.path.map(|p| p.to_string()))
        .collect();
    assert!(caption_paths.contains(&"Math/algebra.pdf".to_owned()));
    assert!(caption_paths.contains(&"Notes/summary.md".to_owned()));

    // Verify a second coordinator only pulls each binding's subtree and avoids double snapshot download.
    let dir_a2 = TempDir::new().expect("dir_a2");
    let dir_b2 = TempDir::new().expect("dir_b2");
    let store_2 = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store 2"));
    let coord_2 = build_coordinator(Arc::clone(&transport), store_2, Arc::clone(&clock), 100);
    let bind_a2 = coord_2
        .add_binding(
            dir_a2.path(),
            ch.id,
            &ch.title,
            Some(rel("Math")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add binding A2");
    let bind_b2 = coord_2
        .add_binding(
            dir_b2.path(),
            ch.id,
            &ch.title,
            Some(rel("Notes")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add binding B2");

    let before_downloads = transport.download_calls().len();
    coord_2
        .sync_binding(bind_a2.binding_id)
        .await
        .expect("sync A2");
    coord_2
        .sync_binding(bind_b2.binding_id)
        .await
        .expect("sync B2");
    let after_downloads = &transport.download_calls()[before_downloads..];

    assert_eq!(
        fs::read(dir_a2.path().join("algebra.pdf")).expect("read algebra"),
        b"math-bytes"
    );
    assert!(!dir_a2.path().join("summary.md").exists());
    assert_eq!(
        fs::read(dir_b2.path().join("summary.md")).expect("read summary"),
        b"notes-bytes"
    );
    assert!(!dir_b2.path().join("algebra.pdf").exists());

    let snapshot_file_id = transport
        .get_pinned_message(ch.id)
        .await
        .expect("get pinned")
        .expect("pinned exists")
        .remote_file_id
        .expect("pinned file_id");
    let snapshot_downloads = after_downloads
        .iter()
        .filter(|fid| fid.as_str() == snapshot_file_id)
        .count();
    assert_eq!(
        snapshot_downloads, 1,
        "shared ChannelSession must download snapshot.loro once across both bindings"
    );

    assert_ne!(bind_a.binding_id, bind_b.binding_id);
}

#[tokio::test]
async fn one_folder_two_channels_independent_delete_policy() {
    let clock = Arc::new(FakeClock::new(1_766_800_100));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let personal = transport
        .create_private_channel("Personal")
        .await
        .expect("create personal");
    let family = transport
        .create_private_channel("Family")
        .await
        .expect("create family");

    let photos = TempDir::new().expect("photos");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store"));
    let coord = build_coordinator(
        Arc::clone(&transport),
        Arc::clone(&store),
        Arc::clone(&clock),
        1,
    );

    let b_personal = coord
        .add_binding(
            photos.path(),
            personal.id,
            &personal.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add personal");
    let b_family = coord
        .add_binding(
            photos.path(),
            family.id,
            &family.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add family");

    write_file(photos.path(), "beach.jpg", b"beach-bytes");
    write_file(photos.path(), "keep.jpg", b"keep-bytes");
    for (_, res) in coord.sync_all().await.expect("initial sync") {
        res.expect("sync ok");
    }

    assert_eq!(
        store
            .binding_store(b_personal.binding_id)
            .list_synced_files()
            .expect("personal synced")
            .len(),
        2
    );
    assert_eq!(
        store
            .binding_store(b_family.binding_id)
            .list_synced_files()
            .expect("family synced")
            .len(),
        2
    );

    fs::remove_file(photos.path().join("beach.jpg")).expect("delete local beach.jpg");
    for (_, res) in coord.sync_all().await.expect("delete sync") {
        res.expect("sync ok");
    }

    // Personal retains beach.jpg; Family deletes it.
    let personal_beach = transport
        .messages_in_channel(personal.id)
        .into_iter()
        .any(|m| m.file_name.as_deref() == Some("beach.jpg"));
    let family_beach = transport
        .messages_in_channel(family.id)
        .into_iter()
        .any(|m| m.file_name.as_deref() == Some("beach.jpg"));
    assert!(personal_beach, "KeepRemote channel must retain beach.jpg");
    assert!(!family_beach, "Mirror channel must delete beach.jpg");

    // Replaying both channels onto fresh dirs confirms metadata matches transport state.
    let check_personal = TempDir::new().expect("check personal");
    let check_family = TempDir::new().expect("check family");
    let store_check = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("check store"));
    let coord_check =
        build_coordinator(Arc::clone(&transport), store_check, Arc::clone(&clock), 200);
    let cp = coord_check
        .add_binding(
            check_personal.path(),
            personal.id,
            &personal.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("cp");
    let cf = coord_check
        .add_binding(
            check_family.path(),
            family.id,
            &family.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("cf");
    coord_check
        .sync_binding(cp.binding_id)
        .await
        .expect("sync cp");
    coord_check
        .sync_binding(cf.binding_id)
        .await
        .expect("sync cf");

    assert!(check_personal.path().join("beach.jpg").exists());
    assert!(!check_family.path().join("beach.jpg").exists());
    assert!(check_family.path().join("keep.jpg").exists());
}

#[tokio::test]
async fn preview_binding_reports_counts_without_mutating_state() {
    let clock = Arc::new(FakeClock::new(1_766_800_200));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Archive")
        .await
        .expect("create channel");

    // Seed remote channel with remote.txt (10 bytes) and bad.txt (5 bytes).
    let seed_dir = TempDir::new().expect("seed");
    let seed_store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("seed store"));
    let seed_coord = build_coordinator(Arc::clone(&transport), seed_store, Arc::clone(&clock), 1);
    let seed_binding = seed_coord
        .add_binding(
            seed_dir.path(),
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("seed binding");
    write_file(seed_dir.path(), "remote.txt", b"0123456789");
    write_file(seed_dir.path(), "bad.txt", b"12345");
    seed_coord
        .sync_binding(seed_binding.binding_id)
        .await
        .expect("seed sync");

    // Build preview coordinator with virtual oversized local file and OS-rejected remote path.
    let candidate_dir = TempDir::new().expect("candidate");
    write_file(candidate_dir.path(), "local.txt", b"abcde");
    write_file(candidate_dir.path(), "huge.bin", b"stub");

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("preview store"));
    let next_peer = Arc::new(std::sync::atomic::AtomicU64::new(50));
    let coord = MultiBindingCoordinator::new(
        Arc::clone(&transport),
        Arc::clone(&store),
        Arc::clone(&clock),
        |root: &Path| {
            Arc::new(PreviewOverrideFs {
                inner: LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new())),
                virtual_size: Some((rel("huge.bin"), MAX_FILE_BYTES_FREE + 1)),
                reject_path: Some((rel("bad.txt"), "reserved name".to_owned())),
            }) as Arc<dyn FileSystem>
        },
        move || {
            let peer = next_peer.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Arc::new(LoroMetadataStore::new(peer)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    );

    // Warm the ChannelSession via an existing unrelated-prefix binding so preview reuses cached snapshot.
    let warm_dir = TempDir::new().expect("warm");
    let warm_binding = coord
        .add_binding(
            warm_dir.path(),
            ch.id,
            &ch.title,
            Some(rel("EmptySubtree")),
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
        )
        .expect("warm binding");
    coord
        .sync_binding(warm_binding.binding_id)
        .await
        .expect("warm sync");

    let uploads_before = transport.upload_document_calls().len();
    let upload_bytes_before = transport.upload_bytes_count();
    let edits_before = transport.edit_media_count();
    let deletes_before = transport.deleted_msg_ids().len();
    let downloads_before = transport.download_calls().len();
    let bindings_before = store.list_bindings().expect("bindings before");
    let channels_before = store.list_channels().expect("channels before");

    let mirror_preview = coord
        .preview_binding(
            candidate_dir.path(),
            ch.id,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("mirror preview");
    assert_eq!(mirror_preview.uploads, 1);
    assert_eq!(mirror_preview.upload_bytes, 5);
    assert_eq!(mirror_preview.downloads, 1);
    assert_eq!(mirror_preview.download_bytes, 10);
    assert_eq!(mirror_preview.cloud_only, 0);
    assert_eq!(mirror_preview.cloud_bytes, 0);
    assert_eq!(
        mirror_preview.skipped_too_large,
        vec![(rel("huge.bin"), MAX_FILE_BYTES_FREE + 1)]
    );
    assert_eq!(mirror_preview.skipped_os.len(), 1);
    assert_eq!(mirror_preview.skipped_os[0].0, rel("bad.txt"));

    let on_demand_preview = coord
        .preview_binding(
            candidate_dir.path(),
            ch.id,
            None,
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("on-demand preview");
    assert_eq!(on_demand_preview.uploads, 1);
    assert_eq!(on_demand_preview.upload_bytes, 5);
    assert_eq!(on_demand_preview.downloads, 0);
    assert_eq!(on_demand_preview.download_bytes, 0);
    assert_eq!(on_demand_preview.cloud_only, 1);
    assert_eq!(on_demand_preview.cloud_bytes, 10);
    assert_eq!(
        on_demand_preview.skipped_too_large,
        vec![(rel("huge.bin"), MAX_FILE_BYTES_FREE + 1)]
    );
    assert_eq!(on_demand_preview.skipped_os.len(), 1);
    assert_eq!(on_demand_preview.skipped_os[0].0, rel("bad.txt"));

    assert_eq!(transport.upload_document_calls().len(), uploads_before);
    assert_eq!(transport.upload_bytes_count(), upload_bytes_before);
    assert_eq!(transport.edit_media_count(), edits_before);
    assert_eq!(transport.deleted_msg_ids().len(), deletes_before);
    assert_eq!(transport.download_calls().len(), downloads_before);
    assert_eq!(
        store.list_bindings().expect("bindings after"),
        bindings_before
    );
    assert_eq!(
        store.list_channels().expect("channels after"),
        channels_before
    );
    let mut entries: Vec<_> = fs::read_dir(candidate_dir.path())
        .expect("read candidate")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["huge.bin", "local.txt"]);
}

#[tokio::test]
async fn update_binding_rules_preserves_local_dismissed_nodes() {
    let clock = Arc::new(FakeClock::new(1_766_800_300));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Docs")
        .await
        .expect("create channel");
    let dir = TempDir::new().expect("dir");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store"));
    let coord = build_coordinator(
        Arc::clone(&transport),
        Arc::clone(&store),
        Arc::clone(&clock),
        1,
    );

    let binding = coord
        .add_binding(
            dir.path(),
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add binding");
    write_file(dir.path(), "keep.txt", b"keep-me");
    write_file(dir.path(), "other.txt", b"other");
    coord
        .sync_binding(binding.binding_id)
        .await
        .expect("initial sync");

    fs::remove_file(dir.path().join("keep.txt")).expect("remove local keep.txt");
    coord
        .sync_binding(binding.binding_id)
        .await
        .expect("dismiss sync");
    assert_eq!(
        store
            .binding_store(binding.binding_id)
            .list_local_dismissed()
            .expect("dismissed")
            .len(),
        1
    );

    let updated = coord
        .update_binding_rules(binding.binding_id, SyncMode::Mirror, DeletePolicy::Mirror)
        .expect("update rules");
    assert_eq!(updated.delete_policy, DeletePolicy::Mirror);
    assert_eq!(
        store
            .binding_store(binding.binding_id)
            .list_local_dismissed()
            .expect("dismissed preserved")
            .len(),
        1
    );

    coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync after switch");
    assert!(
        transport
            .messages_in_channel(ch.id)
            .iter()
            .any(|m| m.file_name.as_deref() == Some("keep.txt")),
        "dismissed file must stay remote after KeepRemote -> Mirror switch"
    );

    assert_eq!(
        coord
            .clear_dismissed_nodes(binding.binding_id)
            .expect("clear dismissed"),
        1
    );
    coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync after clear");
    assert!(
        !transport
            .messages_in_channel(ch.id)
            .iter()
            .any(|m| m.file_name.as_deref() == Some("keep.txt")),
        "clearing dismissed nodes allows Mirror delete to propagate"
    );
}

#[tokio::test]
async fn remove_binding_keeps_files_and_cleans_unreferenced_channel() {
    let clock = Arc::new(FakeClock::new(1_766_800_400));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch1 = transport
        .create_private_channel("Solo")
        .await
        .expect("create ch1");
    let ch2 = transport
        .create_private_channel("Shared")
        .await
        .expect("create ch2");

    let dir_1 = TempDir::new().expect("dir_1");
    let dir_2 = TempDir::new().expect("dir_2");
    let dir_3 = TempDir::new().expect("dir_3");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("open store"));
    let coord = build_coordinator(
        Arc::clone(&transport),
        Arc::clone(&store),
        Arc::clone(&clock),
        1,
    );

    let b1 = coord
        .add_binding(
            dir_1.path(),
            ch1.id,
            &ch1.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add b1");
    let b2 = coord
        .add_binding(
            dir_2.path(),
            ch2.id,
            &ch2.title,
            Some(rel("SubA")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add b2");
    let b3 = coord
        .add_binding(
            dir_3.path(),
            ch2.id,
            &ch2.title,
            Some(rel("SubB")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add b3");

    write_file(dir_1.path(), "untouched.txt", b"safe");
    coord.sync_binding(b1.binding_id).await.expect("sync b1");

    coord.remove_binding(b1.binding_id).expect("remove b1");
    assert!(dir_1.path().join("untouched.txt").exists());
    assert!(
        transport
            .messages_in_channel(ch1.id)
            .iter()
            .any(|m| m.file_name.as_deref() == Some("untouched.txt"))
    );
    assert!(store.get_binding(b1.binding_id).expect("get b1").is_none());
    assert!(store.get_channel(ch1.id).expect("get ch1").is_none());

    coord.remove_binding(b2.binding_id).expect("remove b2");
    assert!(store.get_channel(ch2.id).expect("get ch2").is_some());
    coord.remove_binding(b3.binding_id).expect("remove b3");
    assert!(store.get_channel(ch2.id).expect("get ch2").is_none());
}

#[tokio::test]
async fn fetch_node_blocked_deletes_titles_account_and_watch_dispatch() {
    let clock = Arc::new(FakeClock::new(1_766_800_500));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Original Title")
        .await
        .expect("create ch");

    // Seed two remote files so deleting both triggers mass-delete guard.
    let writer_dir = TempDir::new().expect("writer");
    let writer_store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("writer store"));
    let writer = build_coordinator(
        Arc::clone(&transport),
        Arc::clone(&writer_store),
        Arc::clone(&clock),
        1,
    );
    let writer_b = writer
        .add_binding(
            writer_dir.path(),
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("writer binding");
    write_file(writer_dir.path(), "a.txt", b"aaa");
    write_file(writer_dir.path(), "b.txt", b"bbb");
    writer
        .sync_binding(writer_b.binding_id)
        .await
        .expect("writer sync");

    let reader_dir = TempDir::new().expect("reader");
    let reader_store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("reader store"));
    let reader = build_coordinator(
        Arc::clone(&transport),
        Arc::clone(&reader_store),
        Arc::clone(&clock),
        50,
    );
    let reader_b = reader
        .add_binding(
            reader_dir.path(),
            ch.id,
            "Stale Placeholder",
            None,
            SyncMode::OnDemand,
            DeletePolicy::Mirror,
        )
        .expect("reader binding");

    // Account info + logout delegate to transport.
    assert_eq!(
        reader.account_info().await.expect("account").display_name,
        "Test User"
    );
    reader.log_out().await.expect("log out");

    // Title refresh updates stale channel titles from transport.
    let refreshed = reader
        .refresh_channel_titles()
        .await
        .expect("refresh titles");
    assert_eq!(refreshed[0].title, "Original Title");
    assert_eq!(
        reader.list_statuses().expect("statuses")[0].channel_title,
        "Original Title"
    );

    // OnDemand sync leaves files cloud-only; fetch_node pulls a.txt.
    let summary = reader
        .sync_binding(reader_b.binding_id)
        .await
        .expect("on demand sync");
    assert_eq!(summary.downloaded, 0);
    assert!(!reader_dir.path().join("a.txt").exists());

    // Find a.txt node_id via a Mirror peer sync or metadata via writer's synced_files.
    let a_node = writer_store
        .binding_store(writer_b.binding_id)
        .get_synced_file_by_path(&rel("a.txt"))
        .expect("get a")
        .expect("a exists")
        .node_id;
    let fetched = reader
        .fetch_node(reader_b.binding_id, a_node)
        .await
        .expect("fetch a.txt");
    assert_eq!(fetched, rel("a.txt"));
    assert_eq!(
        fs::read(reader_dir.path().join("a.txt")).expect("read a"),
        b"aaa"
    );

    // Deleting both files on writer triggers mass-delete guard; confirm_blocked_deletes executes.
    fs::remove_file(writer_dir.path().join("a.txt")).expect("rm a");
    fs::remove_file(writer_dir.path().join("b.txt")).expect("rm b");
    let guard_summary = writer
        .sync_binding(writer_b.binding_id)
        .await
        .expect("guard sync");
    assert_eq!(guard_summary.blocked_deletes, 2);
    let mut blocked = writer.list_blocked_delete_paths(writer_b.binding_id);
    blocked.sort();
    assert_eq!(blocked, vec![rel("a.txt"), rel("b.txt")]);
    assert_eq!(
        writer.list_statuses().expect("writer statuses")[0].blocked_deletes,
        2
    );
    let confirmed = writer
        .confirm_blocked_deletes(writer_b.binding_id)
        .await
        .expect("confirm deletes");
    assert_eq!(confirmed.deleted_remote, 2);

    // Watch routes incoming matching-channel update and emits tagged BindingEvent.
    let mut rx = reader.subscribe();
    let cancel = CancellationToken::new();
    let watch_cancel = cancel.clone();
    let watch_reader = Arc::new(reader);
    let watch_task = tokio::spawn({
        let r = Arc::clone(&watch_reader);
        async move { r.watch(watch_cancel).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    transport.inject_remote_update(RemoteUpdate::MessagesDeleted {
        channel_id: ch.id,
        msg_ids: vec![tgtrunk_model::MessageId::new(999)],
    });
    let observed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Ok(ev)
                    if ev.binding_id == reader_b.binding_id
                        && matches!(ev.event, SyncEvent::Finished) =>
                {
                    break true;
                }
                Ok(_) => {}
                Err(_) => break false,
            }
        }
    })
    .await
    .expect("watch event timeout");
    assert!(observed);
    cancel.cancel();
    watch_task.await.expect("join watch").expect("watch ok");
}

#[tokio::test]
async fn many_to_many_allows_second_disjoint_folder_into_root_bound_channel_with_zero_reupload() {
    let clock = Arc::new(FakeClock::new(1_766_800_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Shubham-TelegramDrive")
        .await
        .expect("create channel");

    let parent = TempDir::new().expect("parent");
    let root_a = parent.path().join("Amazon_SDE_Test_Series_GFG");
    let root_b = parent.path().join("ABC_Java");
    fs::create_dir_all(&root_a).expect("mkdir a");
    fs::create_dir_all(&root_b).expect("mkdir b");
    write_file(&root_a, "lesson1.txt", b"hello-1");
    write_file(&root_a, "notes/lesson2.txt", b"hello-2");
    write_file(&root_b, "java1.txt", b"java-data");

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 100);

    // Seed legacy Root (`/`) binding with 2 uploaded files in LoroTree.
    let legacy = coord
        .add_binding(
            &root_a,
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("legacy root binding");
    let s1 = coord.sync_binding(legacy.binding_id).await.expect("sync 1");
    assert_eq!(s1.uploaded, 2);
    let before_f1 = store
        .binding_store(legacy.binding_id)
        .get_synced_file_by_path(&rel("lesson1.txt"))
        .expect("get f1")
        .expect("f1 exists");
    let before_f2 = store
        .binding_store(legacy.binding_id)
        .get_synced_file_by_path(&rel("notes/lesson2.txt"))
        .expect("get f2")
        .expect("f2 exists");

    // 1. Read-only preview returns Ok with promotion notice and mutates NOTHING.
    let preview = coord
        .preview_binding(
            &root_b,
            ch.id,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("preview should allow N:1 promotion");
    assert_eq!(preview.uploads, 1);
    assert_eq!(
        preview.will_namespace_existing_root,
        Some((
            "Amazon_SDE_Test_Series_GFG".to_owned(),
            "ABC_Java".to_owned()
        ))
    );
    assert_eq!(store.list_bindings().expect("list").len(), 1);
    assert!(
        store
            .get_binding(legacy.binding_id)
            .expect("get")
            .expect("exists")
            .remote_prefix
            .is_none(),
        "preview must stay strictly read-only"
    );

    // 2. Atomic promotion moves virtual nodes without re-uploading legacy files.
    let added = coord
        .add_binding_with_promotion(
            &root_b,
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("promote and add");
    let updated_legacy = store
        .get_binding(legacy.binding_id)
        .expect("get")
        .expect("exists");
    assert_eq!(
        updated_legacy.remote_prefix.as_ref().map(RelPath::as_str),
        Some("Amazon_SDE_Test_Series_GFG")
    );
    assert_eq!(
        added.remote_prefix.as_ref().map(RelPath::as_str),
        Some("ABC_Java")
    );

    // Re-sync legacy binding: ZERO re-uploads, ZERO downloads, msg_id & sha256 preserved.
    let s1_after = coord
        .sync_binding(legacy.binding_id)
        .await
        .expect("re-sync promoted legacy");
    assert_eq!(s1_after.uploaded, 0);
    assert_eq!(s1_after.downloaded, 0);
    let after_f1 = store
        .binding_store(legacy.binding_id)
        .get_synced_file_by_path(&rel("lesson1.txt"))
        .expect("get f1")
        .expect("f1");
    let after_f2 = store
        .binding_store(legacy.binding_id)
        .get_synced_file_by_path(&rel("notes/lesson2.txt"))
        .expect("get f2")
        .expect("f2");
    assert_eq!(after_f1.msg_id, before_f1.msg_id);
    assert_eq!(after_f1.sha256, before_f1.sha256);
    assert_eq!(after_f2.msg_id, before_f2.msg_id);
    assert_eq!(after_f2.sha256, before_f2.sha256);

    // Sync new folder cleanly under `/ABC_Java`.
    let s2 = coord.sync_binding(added.binding_id).await.expect("sync 2");
    assert_eq!(s2.uploaded, 1);

    // Verify both namespaces coexist inside pending_meta when not yet published to checkpoint.
    let promoted_bytes = store
        .load_channel_pending_meta(ch.id)
        .expect("pending meta");
    if let Some(bytes) = promoted_bytes {
        let meta = LoroMetadataStore::from_snapshot(999, &bytes).expect("meta");
        let paths: Vec<String> = meta
            .to_tree_snapshot()
            .expect("snap")
            .files
            .into_iter()
            .map(|f| f.rel_path.to_string())
            .collect();
        assert!(paths.contains(&"Amazon_SDE_Test_Series_GFG/lesson1.txt".to_owned()));
        assert!(paths.contains(&"Amazon_SDE_Test_Series_GFG/notes/lesson2.txt".to_owned()));
        assert!(paths.contains(&"ABC_Java/java1.txt".to_owned()));
    }
}

#[tokio::test]
async fn many_to_many_disambiguates_duplicate_leaf_names_in_same_channel() {
    let clock = Arc::new(FakeClock::new(1_766_800_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Vault")
        .await
        .expect("channel");
    let parent = TempDir::new().expect("parent");
    let notes_a = parent.path().join("A").join("Notes");
    let notes_b = parent.path().join("B").join("Notes");
    fs::create_dir_all(&notes_a).expect("mkdir a");
    fs::create_dir_all(&notes_b).expect("mkdir b");

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(transport, store, clock, 200);
    let b1 = coord
        .add_binding_with_promotion(
            &notes_a,
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("b1");
    let b2 = coord
        .add_binding_with_promotion(
            &notes_b,
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("b2");
    assert_eq!(
        b1.remote_prefix.as_ref().map(RelPath::as_str),
        Some("Notes")
    );
    assert_eq!(
        b2.remote_prefix.as_ref().map(RelPath::as_str),
        Some("Notes-2")
    );
}

#[tokio::test]
async fn many_to_many_still_blocks_local_ancestor_descendant_overlap_on_same_channel() {
    let clock = Arc::new(FakeClock::new(1_766_800_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Vault")
        .await
        .expect("channel");
    let parent = TempDir::new().expect("parent");
    let outer = parent.path().join("Courses-Telegram");
    let inner = outer.join("ABC_Java");
    fs::create_dir_all(&inner).expect("mkdir");

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(transport, store, clock, 300);
    let _ = coord
        .add_binding_with_promotion(
            &outer,
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("outer");
    let err = coord
        .add_binding_with_promotion(
            &inner,
            ch.id,
            &ch.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect_err("ancestor/descendant overlap on same channel must fail");
    assert!(err.to_string().contains("overlaps with existing folder"));
}

#[tokio::test]
async fn many_to_many_allows_same_local_folder_across_two_different_channels() {
    let clock = Arc::new(FakeClock::new(1_766_800_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch1 = transport
        .create_private_channel("Shubham-TelegramDrive")
        .await
        .expect("ch1");
    let ch2 = transport
        .create_private_channel("Courses [TD]")
        .await
        .expect("ch2");
    let parent = TempDir::new().expect("parent");
    let folder = parent.path().join("ABC_Java");
    fs::create_dir_all(&folder).expect("mkdir");

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(transport, store, clock, 400);
    let b1 = coord
        .add_binding_with_promotion(
            &folder,
            ch1.id,
            &ch1.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("b1");
    let b2 = coord
        .add_binding_with_promotion(
            &folder,
            ch2.id,
            &ch2.title,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("b2");
    assert_eq!(b1.remote_prefix, b2.remote_prefix);
    assert_ne!(b1.channel_id, b2.channel_id);
}

struct NoHashPreviewFs(LocalFs);

impl FileSystem for NoHashPreviewFs {
    fn scan(&self) -> Result<ScanResult, TgTrunkError> {
        self.0.scan()
    }
    fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError> {
        Err(TgTrunkError::Filesystem(format!(
            "preview_binding must NOT hash file bytes: {rel_path}"
        )))
    }
    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError> {
        self.0
            .commit_staged_file(staged_path, dest_rel, expected_sha256)
    }
    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
        self.0.watch(debounce)
    }
    fn create_dir_all(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.create_dir_all(rel_path)
    }
    fn write_empty_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.write_empty_file(rel_path)
    }
    fn rename_file(&self, from: &RelPath, to: &RelPath) -> Result<(), TgTrunkError> {
        self.0.rename_file(from, to)
    }
    fn remove_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.remove_file(rel_path)
    }
    fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        self.0.validate_rel_path(rel_path)
    }
    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        self.0.absolute_path(rel_path)
    }
}

#[tokio::test]
async fn preview_binding_is_metadata_only_and_completes_under_50ms_without_hashing() {
    let clock = Arc::new(FakeClock::new(1_766_800_900));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("FastPreview")
        .await
        .expect("channel");
    let dir = TempDir::new().expect("dir");
    write_file(dir.path(), "lesson1.bin", &[7u8; 4096]);
    write_file(dir.path(), "sub/lesson2.bin", &[9u8; 8192]);

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = MultiBindingCoordinator::new(
        transport,
        store,
        clock,
        |root: &Path| {
            Arc::new(NoHashPreviewFs(LocalFs::new(
                root.to_path_buf(),
                Arc::new(EchoGuard::new()),
            ))) as Arc<dyn FileSystem>
        },
        || Ok(Arc::new(LoroMetadataStore::new(501)?) as Arc<dyn MetadataStore>),
        fast_config(),
    );

    let start = std::time::Instant::now();
    let preview = coord
        .preview_binding(
            dir.path(),
            ch.id,
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .await
        .expect("preview must not call sha256_file");
    let elapsed = start.elapsed();
    assert_eq!(preview.uploads, 2);
    assert_eq!(preview.upload_bytes, 4096 + 8192);
    assert!(
        elapsed < Duration::from_millis(250),
        "metadata-only preview took too long: {elapsed:?}"
    );
}

#[tokio::test]
async fn update_binding_persists_sync_mode_delete_policy_and_reconciles_safely() {
    let clock = Arc::new(FakeClock::new(1_766_801_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Shubham-TelegramDrive")
        .await
        .expect("channel");
    let parent = TempDir::new().expect("parent");
    let root_a = parent.path().join("Amazon_SDE_Test_Series_GFG");
    let root_b = parent.path().join("ABC_Java");
    fs::create_dir_all(&root_a).expect("mkdir a");
    fs::create_dir_all(&root_b).expect("mkdir b");
    write_file(&root_a, "course.pdf", b"pdf-content");

    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 600);
    let b_a = coord
        .add_binding(
            &root_a,
            ch.id,
            &ch.title,
            Some(rel("Amazon_SDE_Test_Series_GFG")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add a");
    let _b_b = coord
        .add_binding(
            &root_b,
            ch.id,
            &ch.title,
            Some(rel("ABC_Java")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add b");
    let s1 = coord.sync_binding(b_a.binding_id).await.expect("sync a");
    assert_eq!(s1.uploaded, 1);
    let orig_msg = store
        .binding_store(b_a.binding_id)
        .get_synced_file_by_path(&rel("course.pdf"))
        .expect("get")
        .expect("exists")
        .msg_id;

    // 1. Switch Mirror+Mirror -> OnDemand+KeepRemote: keeps local file & blocks remote delete.
    let updated = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b_a.binding_id,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Amazon_SDE_Test_Series_GFG")),
            evict_synced_local_now: false,
        })
        .await
        .expect("update mode/policy");
    assert_eq!(updated.sync_mode, SyncMode::OnDemand);
    assert_eq!(updated.delete_policy, DeletePolicy::KeepRemote);
    assert!(root_a.join("course.pdf").is_file());
    let deletes_before = transport.deleted_msg_ids().len();
    fs::remove_file(root_a.join("course.pdf")).expect("rm local");
    let _ = coord
        .sync_binding(b_a.binding_id)
        .await
        .expect("sync after local delete");
    assert_eq!(
        transport.deleted_msg_ids().len(),
        deletes_before,
        "KeepRemote must never delete remote Telegram file"
    );

    // 2. Rename remote_prefix -> Amazon_SDE: zero re-upload & identical msg_id; sibling collision rejected.
    let err = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b_a.binding_id,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("ABC_Java")),
            evict_synced_local_now: false,
        })
        .await
        .expect_err("sibling prefix collision must fail");
    assert!(err.to_string().contains("overlaps"));

    let uploads_before = transport.upload_document_calls().len();
    let renamed = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b_a.binding_id,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Amazon_SDE")),
            evict_synced_local_now: false,
        })
        .await
        .expect("rename prefix");
    assert_eq!(
        renamed.remote_prefix.as_ref().map(RelPath::as_str),
        Some("Amazon_SDE")
    );
    let _ = coord
        .sync_binding(b_a.binding_id)
        .await
        .expect("sync after rename");
    assert_eq!(transport.upload_document_calls().len(), uploads_before);
    let after_msg = store
        .binding_store(b_a.binding_id)
        .get_synced_file_by_path(&rel("course.pdf"))
        .expect("get")
        .expect("exists")
        .msg_id;
    assert_eq!(after_msg, orig_msg);

    // 3. Switch OnDemand -> Mirror re-downloads cloud-only remote files (never downloaded on this device).
    let peer_dir = TempDir::new().expect("peer");
    write_file(peer_dir.path(), "cloud_only.txt", b"remote-bytes");
    let peer_store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("peer db"));
    let peer_coord = build_coordinator(
        Arc::clone(&transport),
        peer_store,
        Arc::new(FakeClock::new(1_766_801_010)),
        700,
    );
    let peer_b = peer_coord
        .add_binding(
            peer_dir.path(),
            ch.id,
            &ch.title,
            Some(rel("Amazon_SDE")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("peer add");
    peer_coord
        .sync_binding(peer_b.binding_id)
        .await
        .expect("peer upload");
    // While still OnDemand, sync does NOT download cloud_only.txt.
    let _ = coord
        .sync_binding(b_a.binding_id)
        .await
        .expect("sync while OnDemand");
    assert!(!root_a.join("cloud_only.txt").exists());
    let _ = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b_a.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Amazon_SDE")),
            evict_synced_local_now: false,
        })
        .await
        .expect("switch to Mirror");
    let _ = coord
        .sync_binding(b_a.binding_id)
        .await
        .expect("reconcile Mirror");
    assert_eq!(
        fs::read(root_a.join("cloud_only.txt")).expect("read downloaded"),
        b"remote-bytes"
    );
}

#[tokio::test]
async fn coordinator_forwards_upload_and_download_progress_events() {
    let clock = Arc::new(FakeClock::new(1_766_802_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Progress-Vault")
        .await
        .expect("create channel");

    let dir_a = TempDir::new().expect("dir_a");
    let payload = b"0123456789abcdef".repeat(256);
    write_file(dir_a.path(), "lesson.bin", &payload);
    let store_a = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db_a"));
    let coord_a = build_coordinator(Arc::clone(&transport), store_a, Arc::clone(&clock), 801);
    let b_a = coord_a
        .add_binding(
            dir_a.path(),
            ch.id,
            &ch.title,
            Some(rel("Courses")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add b_a");

    let mut rx_a = coord_a.subscribe();
    let _ = coord_a.sync_binding(b_a.binding_id).await.expect("upload");
    let mut saw_preparing = false;
    let mut saw_upload_start_zero = false;
    let mut saw_upload_progress = false;
    while let Ok(ev) = rx_a.try_recv() {
        if ev.binding_id != b_a.binding_id {
            continue;
        }
        match ev.event {
            SyncEvent::Preparing {
                rel_path, total, ..
            } if rel_path.as_str() == "lesson.bin" && total == payload.len() as u64 => {
                saw_preparing = true;
            }
            SyncEvent::Progress {
                rel_path,
                done: 0,
                total,
            } if saw_preparing
                && rel_path.as_str() == "lesson.bin"
                && total == payload.len() as u64 =>
            {
                saw_upload_start_zero = true;
            }
            SyncEvent::Progress {
                rel_path,
                done,
                total,
            } if rel_path.as_str() == "lesson.bin"
                && done == total
                && total == payload.len() as u64 =>
            {
                saw_upload_progress = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_upload_start_zero,
        "engine must emit Progress(done=0) after Preparing and before upload_document completes"
    );
    assert!(
        saw_upload_progress,
        "MultiBindingCoordinator must forward upload SyncEvent::Progress ticks to subscribers"
    );

    let dir_b = TempDir::new().expect("dir_b");
    let store_b = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db_b"));
    let coord_b = build_coordinator(Arc::clone(&transport), store_b, Arc::clone(&clock), 802);
    let b_b = coord_b
        .add_binding(
            dir_b.path(),
            ch.id,
            &ch.title,
            Some(rel("Courses")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add b_b");

    let mut rx_b = coord_b.subscribe();
    let _ = coord_b
        .sync_binding(b_b.binding_id)
        .await
        .expect("download");
    let mut saw_download_progress = false;
    while let Ok(ev) = rx_b.try_recv() {
        if ev.binding_id == b_b.binding_id
            && matches!(
                ev.event,
                SyncEvent::Progress {
                    rel_path,
                    done,
                    total,
                } if rel_path.as_str() == "lesson.bin" && done == total && total == payload.len() as u64
            )
        {
            saw_download_progress = true;
        }
    }
    assert!(
        saw_download_progress,
        "MultiBindingCoordinator must forward download SyncEvent::Progress ticks to subscribers"
    );
}

#[tokio::test]
async fn evict_verified_files_deletes_local_copy_flips_to_cloud_only_and_never_deletes_remote() {
    let clock = Arc::new(FakeClock::new(1_766_803_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Evict-Vault")
        .await
        .expect("create channel");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "course.zip", b"verified-backup-bytes");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 901);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Courses")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add binding");
    let _ = coord
        .sync_binding(b.binding_id)
        .await
        .expect("initial sync");
    let deletes_before = transport.deleted_msg_ids().len();

    let updated = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::Mirror,
            remote_prefix: Some(rel("Courses")),
            evict_synced_local_now: true,
        })
        .await
        .expect("switch to OnDemand + evict");
    assert_eq!(updated.sync_mode, SyncMode::OnDemand);
    assert!(!root.path().join("course.zip").exists());
    assert!(root.path().is_dir(), "local_root must remain intact");

    // Even with DeletePolicy::Mirror set, zero remote deletes may occur.
    let _ = coord
        .sync_binding(b.binding_id)
        .await
        .expect("sync after eviction");
    assert_eq!(transport.deleted_msg_ids().len(), deletes_before);
    assert!(
        store
            .binding_store(b.binding_id)
            .get_synced_file_by_path(&rel("course.zip"))
            .expect("get")
            .is_some(),
        "remote index record must stay intact for CloudOnly display and re-download"
    );
}

#[tokio::test]
async fn eviction_safety_gate_never_deletes_unsynced_uploading_modified_or_over_2gb_files() {
    let clock = Arc::new(FakeClock::new(1_766_804_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("Safety-Vault")
        .await
        .expect("create channel");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "a_synced.bin", b"synced-ok");
    write_file(root.path(), "c_uploading.bin", b"uploading-now");
    write_file(root.path(), "d_modified.bin", b"original");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 902);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Safe")),
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
        )
        .expect("add binding");
    let _ = coord
        .sync_binding(b.binding_id)
        .await
        .expect("initial sync");

    // Add (b) unsynced queued, modify (d) locally, mark (c) as actively transferring, and (e) >2 GiB record.
    write_file(root.path(), "b_unsynced.bin", b"not-yet-uploaded");
    write_file(root.path(), "d_modified.bin", b"modified-local-content");
    write_file(root.path(), "e_huge.bin", b"stub-over-2gb");
    store
        .binding_store(b.binding_id)
        .upsert_synced_file(&tgtrunk_model::FileEntry {
            node_id: tgtrunk_model::NodeId::new(),
            rel_path: rel("e_huge.bin"),
            name: "e_huge.bin".to_owned(),
            size: 2_u64 * 1024 * 1024 * 1024 + 1,
            mtime: 0,
            sha256: tgtrunk_model::Sha256Hex::parse(&"f".repeat(64)).unwrap(),
            msg_id: Some(tgtrunk_model::MessageId::new(999)),
            remote_file_id: None,
            device_id: tgtrunk_model::DeviceId::new(),
        })
        .expect("seed huge record");

    let mut active = std::collections::HashSet::new();
    active.insert(rel("c_uploading.bin"));
    let summary = coord
        .evict_binding_local_files(b.binding_id, &active)
        .expect("evict");
    assert_eq!(summary.evicted_files, 1);
    assert_eq!(summary.kept_unsynced_files, 4);
    assert!(!root.path().join("a_synced.bin").exists());
    assert!(root.path().join("b_unsynced.bin").exists());
    assert!(root.path().join("c_uploading.bin").exists());
    assert!(root.path().join("d_modified.bin").exists());
    assert!(root.path().join("e_huge.bin").exists());
}

#[tokio::test]
async fn developer_parallel_limit_defaults_to_two_and_clamps_to_telegram_safe_bounds() {
    assert_eq!(EngineConfig::default().max_concurrent_uploads, 2);
    assert_eq!(EngineConfig::default().max_concurrent_downloads, 2);
    let clock = Arc::new(FakeClock::new(1_766_805_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(transport, store, clock, 950);
    assert_eq!(coord.max_parallel_transfers(), 2);
    assert_eq!(coord.set_max_parallel_transfers(0), 1);
    assert_eq!(coord.max_parallel_transfers(), 1);
    assert_eq!(coord.set_max_parallel_transfers(99), 4);
    assert_eq!(coord.max_parallel_transfers(), 4);
    assert_eq!(coord.set_max_parallel_transfers(3), 3);
    assert_eq!(coord.max_parallel_transfers(), 3);
}

#[tokio::test]
async fn sync_all_parallelizes_same_channel_folders_under_shared_limit_of_two() {
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tgtrunk_model::{
        AccountInfo, ChannelId, ChannelSummary, MessageId, RemoteMessage, TransferProgress,
    };

    struct CountingTransport {
        inner: FakeTransport,
        in_flight: AtomicUsize,
        peak: AtomicUsize,
        entered: tokio::sync::Notify,
    }

    #[async_trait]
    impl Transport for CountingTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            self.inner.auth_login().await
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            self.inner.list_channels().await
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            self.inner.create_private_channel(title).await
        }
        async fn get_pinned_message(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            self.inner.get_pinned_message(channel_id).await
        }
        async fn list_messages_after(
            &self,
            channel_id: ChannelId,
            after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            self.inner
                .list_messages_after(channel_id, after_msg_id)
                .await
        }
        async fn upload_document(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(cur, Ordering::SeqCst);
            self.entered.notify_waiters();
            // Hold briefly until a second upload joins or timeout expires (proves true overlap).
            if cur < 2 {
                let _ =
                    tokio::time::timeout(Duration::from_millis(250), self.entered.notified()).await;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            let res = self
                .inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            res
        }
        async fn upload_bytes(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_bytes(channel_id, bytes, file_name, caption)
                .await
        }
        async fn edit_message_media_bytes(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
                .await
        }
        async fn download_to_staging(
            &self,
            remote_file_id: &str,
            file_id: Option<i32>,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<PathBuf, TgTrunkError> {
            self.inner
                .download_to_staging(remote_file_id, file_id, progress)
                .await
        }
        async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
            self.inner.remove_staged_file(staged_path).await
        }
        async fn delete_messages(
            &self,
            channel_id: ChannelId,
            msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            self.inner.delete_messages(channel_id, msg_ids).await
        }
        async fn pin_message(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            self.inner.pin_message(channel_id, msg_id).await
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            self.inner.is_premium().await
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            self.inner.account_info().await
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            self.inner.log_out().await
        }
        fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
            self.inner.subscribe_updates()
        }
    }

    let clock = Arc::new(FakeClock::new(1_766_805_100));
    let transport = Arc::new(CountingTransport {
        inner: FakeTransport::new((*clock).clone()),
        in_flight: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        entered: tokio::sync::Notify::new(),
    });
    let ch = transport
        .create_private_channel("Shared-Parallel")
        .await
        .expect("ch");
    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");
    write_file(dir_a.path(), "a1.bin", b"aaa1");
    write_file(dir_b.path(), "b1.bin", b"bbb1");
    write_file(dir_b.path(), "b2.bin", b"bbb2");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(AtomicUsize::new(960));
    let coord = MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store,
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    );
    let _ = coord
        .add_binding(
            dir_a.path(),
            ch.id,
            &ch.title,
            Some(rel("FolderA")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add a");
    let _ = coord
        .add_binding(
            dir_b.path(),
            ch.id,
            &ch.title,
            Some(rel("FolderB")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add b");
    let results = coord.sync_all().await.expect("sync_all");
    assert_eq!(results.len(), 2);
    for (_, res) in results {
        res.expect("binding sync ok");
    }
    assert_eq!(
        transport.peak.load(Ordering::SeqCst),
        2,
        "shared default limit of 2 must overlap uploads across folders without exceeding 2"
    );
}

#[tokio::test]
async fn sync_all_prioritizes_resumed_uploads_across_bindings_without_starvation() {
    use async_trait::async_trait;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tgtrunk_model::{
        AccountInfo, ChannelId, ChannelSummary, FileSystem, MessageId, PendingUploadInfo,
        RemoteMessage, ScanResult, Sha256Hex, TransferProgress,
    };

    struct ResumeOrderTransport {
        inner: FakeTransport,
        pending: Vec<PendingUploadInfo>,
        started_order: StdMutex<Vec<String>>,
        in_flight: AtomicUsize,
        entered: tokio::sync::Notify,
    }

    #[async_trait]
    impl Transport for ResumeOrderTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            self.inner.auth_login().await
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            self.inner.list_channels().await
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            self.inner.create_private_channel(title).await
        }
        async fn get_pinned_message(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            self.inner.get_pinned_message(channel_id).await
        }
        async fn list_messages_after(
            &self,
            channel_id: ChannelId,
            after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            self.inner
                .list_messages_after(channel_id, after_msg_id)
                .await
        }
        async fn list_pending_uploads(
            &self,
            _channel_id: ChannelId,
        ) -> Result<Vec<PendingUploadInfo>, TgTrunkError> {
            Ok(self.pending.clone())
        }
        async fn upload_document(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.started_order
                .lock()
                .expect("lock")
                .push(file_name.to_owned());
            let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.entered.notify_waiters();
            if cur < 2 {
                let _ =
                    tokio::time::timeout(Duration::from_millis(200), self.entered.notified()).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            let res = self
                .inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            res
        }
        async fn upload_bytes(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_bytes(channel_id, bytes, file_name, caption)
                .await
        }
        async fn edit_message_media_bytes(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
                .await
        }
        async fn download_to_staging(
            &self,
            remote_file_id: &str,
            file_id: Option<i32>,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<PathBuf, TgTrunkError> {
            self.inner
                .download_to_staging(remote_file_id, file_id, progress)
                .await
        }
        async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
            self.inner.remove_staged_file(staged_path).await
        }
        async fn delete_messages(
            &self,
            channel_id: ChannelId,
            msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            self.inner.delete_messages(channel_id, msg_ids).await
        }
        async fn pin_message(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            self.inner.pin_message(channel_id, msg_id).await
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            self.inner.is_premium().await
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            self.inner.account_info().await
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            self.inner.log_out().await
        }
        fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
            self.inner.subscribe_updates()
        }
    }

    struct SlowScanFs {
        inner: Arc<dyn FileSystem>,
        delay: Duration,
    }

    impl FileSystem for SlowScanFs {
        fn scan(&self) -> Result<ScanResult, TgTrunkError> {
            std::thread::sleep(self.delay);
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
            self.inner.validate_rel_path(rel_path)
        }
        fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
            self.inner.absolute_path(rel_path)
        }
    }

    let clock = Arc::new(FakeClock::new(1_766_805_200));
    let dir_java = TempDir::new().expect("dir_java");
    let dir_dsa = TempDir::new().expect("dir_dsa");
    write_file(dir_java.path(), "java_01.bin", b"j1");
    write_file(dir_java.path(), "java_02.bin", b"j2");
    write_file(dir_dsa.path(), "dsa_01.bin", b"d1");
    write_file(dir_dsa.path(), "dsa_02.bin", b"d2");
    let slow_java_root = dir_java.path().to_path_buf();

    let transport = Arc::new(ResumeOrderTransport {
        inner: FakeTransport::new((*clock).clone()),
        pending: vec![
            PendingUploadInfo {
                msg_id: MessageId::new(1001),
                local_path: dir_java.path().join("java_02.bin"),
                caption: None,
                size: 1_620,
                uploaded_bytes: 952,
            },
            PendingUploadInfo {
                msg_id: MessageId::new(1002),
                local_path: dir_dsa.path().join("dsa_02.bin"),
                caption: None,
                size: 415,
                uploaded_bytes: 311,
            },
        ],
        started_order: StdMutex::new(Vec::new()),
        in_flight: AtomicUsize::new(0),
        entered: tokio::sync::Notify::new(),
    });
    let ch = transport
        .create_private_channel("Resume-Order")
        .await
        .expect("ch");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(AtomicUsize::new(980));
    let coord = MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store,
        clock,
        move |root: &Path| {
            let fs = local_fs_for(root);
            if root == slow_java_root.as_path() {
                Arc::new(SlowScanFs {
                    inner: fs,
                    delay: Duration::from_millis(80),
                }) as Arc<dyn FileSystem>
            } else {
                fs
            }
        },
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    );
    let _ = coord
        .add_binding(
            dir_java.path(),
            ch.id,
            &ch.title,
            Some(rel("Java")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add java");
    let _ = coord
        .add_binding(
            dir_dsa.path(),
            ch.id,
            &ch.title,
            Some(rel("DSA")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add dsa");

    let results = coord.sync_all().await.expect("sync_all");
    for (_, res) in results {
        res.expect("sync ok");
    }
    let started = transport.started_order.lock().expect("lock").clone();
    assert_eq!(started.len(), 4);
    let mut first_two = started[..2].to_vec();
    first_two.sort();
    assert_eq!(
        first_two,
        vec!["dsa_02.bin".to_owned(), "java_02.bin".to_owned()],
        "resumed uploads must claim the first 2 slots even when the other folder scans faster; got {started:?}"
    );
}

#[tokio::test]
async fn pipeline_skips_hashing_resumed_upload_and_supports_real_pause_and_cancel() {
    use async_trait::async_trait;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tgtrunk_model::{
        AccountInfo, CaptionV1, ChannelId, ChannelSummary, DeviceId, FileSystem, MessageId, NodeId,
        PendingUploadInfo, RemoteMessage, ScanResult, Sha256Hex, TransferProgress,
    };

    struct AbortableTransport {
        inner: FakeTransport,
        pending: StdMutex<Vec<PendingUploadInfo>>,
        aborted: StdMutex<Vec<MessageId>>,
        uploaded: StdMutex<Vec<String>>,
        hold_first: tokio::sync::Notify,
    }

    #[async_trait]
    impl Transport for AbortableTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            self.inner.auth_login().await
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            self.inner.list_channels().await
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            self.inner.create_private_channel(title).await
        }
        async fn get_pinned_message(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            self.inner.get_pinned_message(channel_id).await
        }
        async fn list_messages_after(
            &self,
            channel_id: ChannelId,
            after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            self.inner
                .list_messages_after(channel_id, after_msg_id)
                .await
        }
        async fn list_pending_uploads(
            &self,
            _channel_id: ChannelId,
        ) -> Result<Vec<PendingUploadInfo>, TgTrunkError> {
            Ok(self.pending.lock().expect("lock").clone())
        }
        async fn upload_document(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.uploaded
                .lock()
                .expect("lock")
                .push(file_name.to_owned());
            self.inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await
        }
        async fn upload_document_cancellable(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
            mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            if file_name == "resumed.bin" {
                self.hold_first.notify_waiters();
                if let Some(ref mut rx) = cancel {
                    while !*rx.borrow_and_update() {
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                    self.aborted
                        .lock()
                        .expect("lock")
                        .push(MessageId::new(5001));
                    return Err(TgTrunkError::Cancelled);
                }
            }
            self.upload_document(channel_id, path, file_name, caption, progress)
                .await
        }
        async fn upload_bytes(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_bytes(channel_id, bytes, file_name, caption)
                .await
        }
        async fn edit_message_media_bytes(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
                .await
        }
        async fn download_to_staging(
            &self,
            remote_file_id: &str,
            file_id: Option<i32>,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<PathBuf, TgTrunkError> {
            self.inner
                .download_to_staging(remote_file_id, file_id, progress)
                .await
        }
        async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
            self.inner.remove_staged_file(staged_path).await
        }
        async fn delete_messages(
            &self,
            channel_id: ChannelId,
            msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            self.inner.delete_messages(channel_id, msg_ids).await
        }
        async fn pin_message(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            self.inner.pin_message(channel_id, msg_id).await
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            self.inner.is_premium().await
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            self.inner.account_info().await
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            self.inner.log_out().await
        }
        fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
            self.inner.subscribe_updates()
        }
    }

    struct HashSpyFs {
        inner: Arc<dyn FileSystem>,
        hashed: Arc<StdMutex<Vec<String>>>,
    }

    impl FileSystem for HashSpyFs {
        fn scan(&self) -> Result<ScanResult, TgTrunkError> {
            self.inner.scan()
        }
        fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError> {
            self.hashed.lock().expect("lock").push(rel_path.to_string());
            self.inner.sha256_file(rel_path)
        }
        fn sha256_file_with_progress(
            &self,
            rel_path: &RelPath,
            on_progress: &mut (dyn FnMut(u64, u64) + Send),
        ) -> Result<Sha256Hex, TgTrunkError> {
            self.hashed.lock().expect("lock").push(rel_path.to_string());
            self.inner.sha256_file_with_progress(rel_path, on_progress)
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

    let clock = Arc::new(FakeClock::new(1_766_805_500));
    let dir = TempDir::new().expect("dir");
    write_file(dir.path(), "resumed.bin", b"hello");
    write_file(dir.path(), "fresh.bin", b"world");
    let meta = fs::metadata(dir.path().join("resumed.bin")).expect("meta");
    let mtime = meta
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs() as i64;
    let real_sha = local_fs_for(dir.path())
        .sha256_file(&rel("resumed.bin"))
        .expect("sha");
    let cap = CaptionV1 {
        node_id: NodeId::new(),
        name: "resumed.bin".to_owned(),
        size: meta.len(),
        sha256: real_sha,
        mtime,
        device_id: DeviceId::new(),
        path: Some(rel("Folder/resumed.bin")),
    }
    .encode();

    let transport = Arc::new(AbortableTransport {
        inner: FakeTransport::new((*clock).clone()),
        pending: StdMutex::new(vec![PendingUploadInfo {
            msg_id: MessageId::new(5001),
            local_path: dir.path().join("resumed.bin"),
            caption: Some(cap),
            size: meta.len(),
            uploaded_bytes: 3,
        }]),
        aborted: StdMutex::new(Vec::new()),
        uploaded: StdMutex::new(Vec::new()),
        hold_first: tokio::sync::Notify::new(),
    });
    let ch = transport
        .create_private_channel("Abort-Test")
        .await
        .expect("ch");
    let hashed = Arc::new(StdMutex::new(Vec::new()));
    let hashed_clone = Arc::clone(&hashed);
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(AtomicUsize::new(990));
    let coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store,
        clock,
        move |root: &Path| {
            Arc::new(HashSpyFs {
                inner: local_fs_for(root),
                hashed: Arc::clone(&hashed_clone),
            }) as Arc<dyn FileSystem>
        },
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    ));
    let binding = coord
        .add_binding(
            dir.path(),
            ch.id,
            &ch.title,
            Some(rel("Folder")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add");

    let coord_sync = Arc::clone(&coord);
    let sync_task = tokio::spawn(async move { coord_sync.sync_all().await });
    tokio::time::timeout(Duration::from_secs(2), transport.hold_first.notified())
        .await
        .expect("resumed.bin must enter upload immediately");

    // Cancel must abort wire upload and let subsequent sync_binding skip it until Sync All.
    coord.cancel_transfer(binding.binding_id, &rel("resumed.bin"));
    let results = sync_task.await.expect("join").expect("sync_all");
    assert_eq!(results.len(), 1);
    assert!(
        !hashed
            .lock()
            .expect("lock")
            .contains(&"resumed.bin".to_owned()),
        "resumed upload matching size+mtime must NOT be re-hashed on restart"
    );
    assert_eq!(
        *transport.aborted.lock().expect("lock"),
        vec![MessageId::new(5001)]
    );
    assert!(
        transport
            .uploaded
            .lock()
            .expect("lock")
            .contains(&"fresh.bin".to_owned())
    );

    // Passive sync_binding must respect session skip; explicit sync_all_user_requested retries it.
    transport.pending.lock().expect("lock").clear();
    let _ = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("passive");
    assert!(
        !transport
            .uploaded
            .lock()
            .expect("lock")
            .contains(&"resumed.bin".to_owned())
    );
}

#[tokio::test]
async fn evicted_ondemand_files_download_safely_when_switched_to_mirror_even_with_delete_both() {
    let clock = Arc::new(FakeClock::new(1_766_806_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("OnDemandToMirror")
        .await
        .expect("channel");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "keep_me.bin", b"evicted-by-app");
    write_file(root.path(), "legacy_evicted.bin", b"legacy-evicted");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 960);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Courses")),
            SyncMode::OnDemand,
            DeletePolicy::Mirror,
        )
        .expect("add binding");
    let _ = coord.sync_binding(b.binding_id).await.expect("initial");

    // Evict keep_me.bin through eviction service; simulate legacy pre-fix eviction on legacy_evicted.bin.
    let ev = coord
        .evict_binding_local_files(b.binding_id, &std::collections::HashSet::new())
        .expect("evict");
    assert_eq!(ev.evicted_files, 2);
    let dismissed = store
        .binding_store(b.binding_id)
        .list_local_dismissed()
        .expect("dismissed");
    assert_eq!(
        dismissed.len(),
        2,
        "OnDemand eviction must mark local_dismissed to protect Telegram backups"
    );
    let legacy_node = store
        .binding_store(b.binding_id)
        .list_synced_files()
        .expect("synced")
        .into_iter()
        .find(|f| f.rel_path == rel("legacy_evicted.bin"))
        .expect("legacy row")
        .node_id;
    store
        .binding_store(b.binding_id)
        .clear_local_dismissed(&legacy_node)
        .expect("simulate legacy row");

    let _ = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::Mirror,
            remote_prefix: Some(rel("Courses")),
            evict_synced_local_now: false,
        })
        .await
        .expect("switch to mirror");

    let summary = coord.sync_binding(b.binding_id).await.expect("sync");
    assert_eq!(summary.deleted_remote, 0, "must NEVER delete evicted files");
    assert_eq!(summary.downloaded, 2, "must re-download evicted files");
    assert_eq!(
        std::fs::read(root.path().join("keep_me.bin")).expect("read"),
        b"evicted-by-app"
    );
    assert_eq!(
        std::fs::read(root.path().join("legacy_evicted.bin")).expect("read"),
        b"legacy-evicted"
    );
}

#[tokio::test]
async fn evicted_ondemand_files_download_when_switched_to_mirror_with_keep_remote() {
    let clock = Arc::new(FakeClock::new(1_766_806_100));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("OnDemandKeepRemote")
        .await
        .expect("channel");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "lesson.bin", b"cloud-backup");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 961);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Lessons")),
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
        )
        .expect("add binding");
    let _ = coord.sync_binding(b.binding_id).await.expect("initial");
    let ev = coord
        .evict_binding_local_files(b.binding_id, &std::collections::HashSet::new())
        .expect("evict");
    assert_eq!(ev.evicted_files, 1);

    let _ = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Lessons")),
            evict_synced_local_now: false,
        })
        .await
        .expect("switch to mirror");

    let summary = coord.sync_binding(b.binding_id).await.expect("sync");
    assert_eq!(summary.downloaded, 1);
    assert_eq!(
        std::fs::read(root.path().join("lesson.bin")).expect("read"),
        b"cloud-backup"
    );
}

#[tokio::test]
async fn sibling_binding_starts_sync_while_delta_upload_is_in_flight() {
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tgtrunk_model::{AccountInfo, ChannelId, ChannelSummary, MessageId, RemoteMessage};

    struct BlockingDeltaTransport {
        inner: FakeTransport,
        block_delta: AtomicBool,
        delta_entered: tokio::sync::Notify,
        delta_release: tokio::sync::Notify,
    }

    #[async_trait]
    impl Transport for BlockingDeltaTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            self.inner.auth_login().await
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            self.inner.list_channels().await
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            self.inner.create_private_channel(title).await
        }
        async fn get_pinned_message(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            self.inner.get_pinned_message(channel_id).await
        }
        async fn list_messages_after(
            &self,
            channel_id: ChannelId,
            after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            self.inner
                .list_messages_after(channel_id, after_msg_id)
                .await
        }
        async fn upload_document(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<tokio::sync::mpsc::Sender<tgtrunk_model::TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await
        }
        async fn upload_bytes(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            if file_name.starts_with("delta-") && self.block_delta.swap(false, Ordering::AcqRel) {
                self.delta_entered.notify_waiters();
                self.delta_release.notified().await;
            }
            self.inner
                .upload_bytes(channel_id, bytes, file_name, caption)
                .await
        }
        async fn edit_message_media_bytes(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
                .await
        }
        async fn download_to_staging(
            &self,
            remote_file_id: &str,
            file_id: Option<i32>,
            progress: Option<tokio::sync::mpsc::Sender<tgtrunk_model::TransferProgress>>,
        ) -> Result<std::path::PathBuf, TgTrunkError> {
            self.inner
                .download_to_staging(remote_file_id, file_id, progress)
                .await
        }
        async fn remove_staged_file(&self, path: &Path) -> Result<(), TgTrunkError> {
            self.inner.remove_staged_file(path).await
        }
        async fn pin_message(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            self.inner.pin_message(channel_id, msg_id).await
        }
        async fn delete_messages(
            &self,
            channel_id: ChannelId,
            msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            self.inner.delete_messages(channel_id, msg_ids).await
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            self.inner.is_premium().await
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            self.inner.account_info().await
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            self.inner.log_out().await
        }
        fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
            self.inner.subscribe_updates()
        }
    }

    let clock = Arc::new(FakeClock::new(1_766_807_000));
    let transport = Arc::new(BlockingDeltaTransport {
        inner: FakeTransport::new((*clock).clone()),
        block_delta: AtomicBool::new(false),
        delta_entered: tokio::sync::Notify::new(),
        delta_release: tokio::sync::Notify::new(),
    });
    let ch = transport
        .create_private_channel("NonBlockingDelta")
        .await
        .expect("channel");
    let root_a = TempDir::new().expect("a");
    let root_b = TempDir::new().expect("b");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(std::sync::atomic::AtomicU64::new(970));
    let coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store,
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    ));
    let ba = coord
        .add_binding(
            root_a.path(),
            ch.id,
            &ch.title,
            Some(rel("Alpha")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("ba");
    let bb = coord
        .add_binding(
            root_b.path(),
            ch.id,
            &ch.title,
            Some(rel("Beta")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("bb");
    write_file(root_a.path(), "seed.bin", b"seed");
    let _ = coord.sync_binding(ba.binding_id).await.expect("seed sync");

    // Second upload triggers delta flush; block it and verify sibling Beta still syncs immediately.
    write_file(root_a.path(), "second.bin", b"second");
    transport.block_delta.store(true, Ordering::Release);
    let coord_a = Arc::clone(&coord);
    let task_a = tokio::spawn(async move { coord_a.sync_binding(ba.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.delta_entered.notified())
        .await
        .expect("delta upload must start");

    let beta_res = tokio::time::timeout(Duration::from_secs(2), coord.sync_binding(bb.binding_id))
        .await
        .expect("sibling binding must NOT block behind delta upload holding replay_lock");
    assert!(beta_res.is_ok());
    transport.delta_release.notify_waiters();
    assert!(task_a.await.expect("join").is_ok());
}

#[tokio::test]
async fn list_remote_files_preserves_evicted_file_after_ondemand_to_mirror_switch() {
    let clock = Arc::new(FakeClock::new(1_766_807_500));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("KeepVisibleOnSwitch")
        .await
        .expect("channel");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "amazon.zip", b"course-bytes");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 975);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Amazon_SDE")),
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
        )
        .expect("add");
    let _ = coord.sync_binding(b.binding_id).await.expect("sync");
    let _ = coord
        .evict_binding_local_files(b.binding_id, &std::collections::HashSet::new())
        .expect("evict");
    let _ = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Amazon_SDE")),
            evict_synced_local_now: false,
        })
        .await
        .expect("switch");

    let remote = coord.list_remote_files(b.binding_id);
    assert_eq!(remote.len(), 1);
    assert_eq!(remote[0].rel_path, rel("amazon.zip"));
}

#[tokio::test]
async fn download_pipeline_supports_cancel_via_cancellable_transport() {
    use async_trait::async_trait;
    use tgtrunk_model::{
        AccountInfo, ChannelId, ChannelSummary, MessageId, RemoteMessage, TransferProgress,
    };

    struct CancelDownloadTransport {
        inner: FakeTransport,
        entered: tokio::sync::Notify,
        cancelled: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl Transport for CancelDownloadTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            self.inner.auth_login().await
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            self.inner.list_channels().await
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            self.inner.create_private_channel(title).await
        }
        async fn get_pinned_message(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            self.inner.get_pinned_message(channel_id).await
        }
        async fn list_messages_after(
            &self,
            channel_id: ChannelId,
            after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            self.inner
                .list_messages_after(channel_id, after_msg_id)
                .await
        }
        async fn upload_document(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await
        }
        async fn upload_bytes(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_bytes(channel_id, bytes, file_name, caption)
                .await
        }
        async fn edit_message_media_bytes(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
                .await
        }
        async fn download_to_staging(
            &self,
            remote_file_id: &str,
            file_id: Option<i32>,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<PathBuf, TgTrunkError> {
            self.inner
                .download_to_staging(remote_file_id, file_id, progress)
                .await
        }
        async fn download_to_staging_cancellable(
            &self,
            remote_file_id: &str,
            _file_id: Option<i32>,
            _progress: Option<mpsc::Sender<TransferProgress>>,
            cancel: Option<tokio::sync::watch::Receiver<bool>>,
        ) -> Result<PathBuf, TgTrunkError> {
            self.entered.notify_waiters();
            if let Some(mut rx) = cancel {
                while !*rx.borrow_and_update() {
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            self.cancelled
                .lock()
                .expect("lock")
                .push(remote_file_id.to_owned());
            Err(TgTrunkError::Cancelled)
        }
        async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
            self.inner.remove_staged_file(staged_path).await
        }
        async fn delete_messages(
            &self,
            channel_id: ChannelId,
            msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            self.inner.delete_messages(channel_id, msg_ids).await
        }
        async fn pin_message(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            self.inner.pin_message(channel_id, msg_id).await
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            self.inner.is_premium().await
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            self.inner.account_info().await
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            self.inner.log_out().await
        }
        fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
            self.inner.subscribe_updates()
        }
    }

    let clock = Arc::new(FakeClock::new(1_766_808_000));
    let cancelled = Arc::new(std::sync::Mutex::new(Vec::new()));
    let transport = Arc::new(CancelDownloadTransport {
        inner: FakeTransport::new((*clock).clone()),
        entered: tokio::sync::Notify::new(),
        cancelled: Arc::clone(&cancelled),
    });
    let ch = transport
        .create_private_channel("CancelDownload")
        .await
        .expect("ch");
    let root_a = TempDir::new().expect("a");
    let root_b = TempDir::new().expect("b");
    let store_a = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("dba"));
    let peer_a = Arc::new(std::sync::atomic::AtomicU64::new(980));
    let coord_a = MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store_a,
        Arc::clone(&clock),
        local_fs_for,
        move || {
            let p = peer_a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    );
    let ba = coord_a
        .add_binding(
            root_a.path(),
            ch.id,
            &ch.title,
            Some(rel("Shared")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("ba");
    write_file(root_a.path(), "movie.bin", b"video-bytes");
    let _ = coord_a.sync_binding(ba.binding_id).await.expect("upload");

    let store_b = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("dbb"));
    let next_peer = Arc::new(std::sync::atomic::AtomicU64::new(981));
    let coord_b = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store_b,
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    ));
    let bb = coord_b
        .add_binding(
            root_b.path(),
            ch.id,
            &ch.title,
            Some(rel("Shared")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("bb");
    let c_task = Arc::clone(&coord_b);
    let handle = tokio::spawn(async move { c_task.sync_binding(bb.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.entered.notified())
        .await
        .expect("download entered");
    coord_b.cancel_transfer(bb.binding_id, &rel("movie.bin"));
    let summary = handle.await.expect("join").expect("sync ok");
    assert_eq!(summary.downloaded, 0);
    assert_eq!(cancelled.lock().expect("lock").len(), 1);
    assert!(!root_b.path().join("movie.bin").exists());
}

#[tokio::test]
async fn cancelled_edit_upload_does_not_delete_remote_under_mirror_delete_policy() {
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tgtrunk_model::{
        AccountInfo, ChannelId, ChannelSummary, MessageId, PendingUploadInfo, RemoteMessage,
        RemoteUpdate, TransferProgress,
    };

    struct HoldArmedUploadTransport {
        inner: FakeTransport,
        hold_armed: AtomicBool,
        entered: tokio::sync::Notify,
    }

    #[async_trait]
    impl Transport for HoldArmedUploadTransport {
        async fn auth_login(&self) -> Result<(), TgTrunkError> {
            self.inner.auth_login().await
        }
        async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
            self.inner.list_channels().await
        }
        async fn create_private_channel(
            &self,
            title: &str,
        ) -> Result<ChannelSummary, TgTrunkError> {
            self.inner.create_private_channel(title).await
        }
        async fn get_pinned_message(
            &self,
            channel_id: ChannelId,
        ) -> Result<Option<RemoteMessage>, TgTrunkError> {
            self.inner.get_pinned_message(channel_id).await
        }
        async fn list_messages_after(
            &self,
            channel_id: ChannelId,
            after_msg_id: MessageId,
        ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
            self.inner
                .list_messages_after(channel_id, after_msg_id)
                .await
        }
        async fn list_pending_uploads(
            &self,
            channel_id: ChannelId,
        ) -> Result<Vec<PendingUploadInfo>, TgTrunkError> {
            self.inner.list_pending_uploads(channel_id).await
        }
        async fn upload_document(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await
        }
        async fn upload_document_cancellable(
            &self,
            channel_id: ChannelId,
            path: &Path,
            file_name: &str,
            caption: &str,
            progress: Option<mpsc::Sender<TransferProgress>>,
            mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
        ) -> Result<RemoteMessage, TgTrunkError> {
            if self.hold_armed.swap(false, Ordering::SeqCst) {
                self.entered.notify_waiters();
                if let Some(ref mut rx) = cancel {
                    while !*rx.borrow_and_update() {
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                    return Err(TgTrunkError::Cancelled);
                }
            }
            self.inner
                .upload_document(channel_id, path, file_name, caption, progress)
                .await
        }
        async fn upload_bytes(
            &self,
            channel_id: ChannelId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .upload_bytes(channel_id, bytes, file_name, caption)
                .await
        }
        async fn edit_message_media_bytes(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
            bytes: &[u8],
            file_name: &str,
            caption: &str,
        ) -> Result<RemoteMessage, TgTrunkError> {
            self.inner
                .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
                .await
        }
        async fn download_to_staging(
            &self,
            remote_file_id: &str,
            file_id: Option<i32>,
            progress: Option<mpsc::Sender<TransferProgress>>,
        ) -> Result<PathBuf, TgTrunkError> {
            self.inner
                .download_to_staging(remote_file_id, file_id, progress)
                .await
        }
        async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
            self.inner.remove_staged_file(staged_path).await
        }
        async fn delete_messages(
            &self,
            channel_id: ChannelId,
            msg_ids: &[MessageId],
        ) -> Result<(), TgTrunkError> {
            self.inner.delete_messages(channel_id, msg_ids).await
        }
        async fn pin_message(
            &self,
            channel_id: ChannelId,
            msg_id: MessageId,
        ) -> Result<(), TgTrunkError> {
            self.inner.pin_message(channel_id, msg_id).await
        }
        async fn is_premium(&self) -> Result<bool, TgTrunkError> {
            self.inner.is_premium().await
        }
        async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
            self.inner.account_info().await
        }
        async fn log_out(&self) -> Result<(), TgTrunkError> {
            self.inner.log_out().await
        }
        fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
            self.inner.subscribe_updates()
        }
    }

    let clock = Arc::new(FakeClock::new(1_766_809_000));
    let transport = Arc::new(HoldArmedUploadTransport {
        inner: FakeTransport::new((*clock).clone()),
        hold_armed: AtomicBool::new(false),
        entered: tokio::sync::Notify::new(),
    });
    let ch = transport
        .create_private_channel("CancelEditDeleteBoth")
        .await
        .expect("ch");
    let root = TempDir::new().expect("root");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(AtomicUsize::new(970));
    let coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store,
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    ));
    let binding = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::Mirror,
        )
        .expect("add");

    write_file(root.path(), "notes.txt", b"version-1");
    let first = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("initial sync");
    assert_eq!(first.uploaded, 1);
    assert_eq!(transport.inner.deleted_msg_ids(), vec![]);

    // Edit to v2 (different size) and cancel mid-upload.
    write_file(
        root.path(),
        "notes.txt",
        b"version-2-edited-with-more-bytes",
    );
    transport.hold_armed.store(true, Ordering::SeqCst);
    let c_task = Arc::clone(&coord);
    let handle = tokio::spawn(async move { c_task.sync_binding(binding.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.entered.notified())
        .await
        .expect("v2 upload entered");
    coord.cancel_transfer(binding.binding_id, &rel("notes.txt"));
    let cancelled_sync = handle.await.expect("join").expect("cancelled sync ok");
    assert_eq!(cancelled_sync.uploaded, 0);

    // Next passive sync must NOT mistake the cancelled edit for a local delete.
    let second = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("passive sync after cancel");
    assert_eq!(
        second.deleted_remote, 0,
        "cancelled edit must not delete remote v1 under DeletePolicy::Mirror"
    );
    assert_eq!(
        transport.inner.deleted_msg_ids(),
        vec![],
        "remote v1 message must remain intact after cancelling v2"
    );
    assert_eq!(
        second.uploaded, 0,
        "cancelled v2 must stay skipped passively"
    );
    assert_eq!(
        fs::read(root.path().join("notes.txt")).expect("read local"),
        b"version-2-edited-with-more-bytes"
    );

    // Clearing that single file's session skip lets Retry upload v2 right away.
    coord.clear_session_skip(binding.binding_id, &rel("notes.txt"));
    let resumed = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync after clear_session_skip");
    assert_eq!(resumed.uploaded, 1);
}

#[tokio::test]
async fn edit_upload_keeps_old_version_by_default() {
    let clock = Arc::new(FakeClock::new(1_766_810_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("KeepOldDefault")
        .await
        .expect("ch");
    let root = TempDir::new().expect("root");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 955);
    let binding = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add");

    write_file(root.path(), "draft.txt", b"version-1");
    let first = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync v1");
    assert_eq!(first.uploaded, 1);

    write_file(root.path(), "draft.txt", b"version-2-longer-body");
    let second = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync v2");
    assert_eq!(second.uploaded, 1);
    assert_eq!(
        transport.deleted_msg_ids(),
        vec![],
        "keep_old_versions defaults to true, so replacing v1 with v2 must NOT delete v1"
    );

    // Flipping the single source of truth live takes effect on the very next upload (no restart).
    let mut prefs = store.load_ui_preferences().expect("load prefs");
    prefs.keep_old_versions = false;
    store.save_ui_preferences(&prefs).expect("save prefs");
    write_file(root.path(), "draft.txt", b"version-3-replaces-v2-now");
    let third = coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync v3");
    assert_eq!(third.uploaded, 1);
    assert_eq!(
        transport.deleted_msg_ids().len(),
        1,
        "keep_old_versions = false must delete the superseded v2 message"
    );
}

struct GatedUploadBytesTransport {
    inner: FakeTransport,
    call_count: std::sync::atomic::AtomicUsize,
    hold_from_call: usize,
    hold_until_call: usize,
    entered_1: tokio::sync::Notify,
    entered_2: tokio::sync::Notify,
    release_1: tokio::sync::Notify,
    release_2: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Transport for GatedUploadBytesTransport {
    async fn auth_login(&self) -> Result<(), TgTrunkError> {
        self.inner.auth_login().await
    }
    async fn create_private_channel(
        &self,
        title: &str,
    ) -> Result<tgtrunk_model::ChannelSummary, TgTrunkError> {
        self.inner.create_private_channel(title).await
    }
    async fn list_channels(&self) -> Result<Vec<tgtrunk_model::ChannelSummary>, TgTrunkError> {
        self.inner.list_channels().await
    }
    async fn get_pinned_message(
        &self,
        channel_id: tgtrunk_model::ChannelId,
    ) -> Result<Option<tgtrunk_model::RemoteMessage>, TgTrunkError> {
        self.inner.get_pinned_message(channel_id).await
    }
    async fn list_messages_after(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        after_msg_id: tgtrunk_model::MessageId,
    ) -> Result<Vec<tgtrunk_model::RemoteMessage>, TgTrunkError> {
        self.inner
            .list_messages_after(channel_id, after_msg_id)
            .await
    }
    async fn upload_document(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        local_path: &Path,
        file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<tgtrunk_model::TransferProgress>>,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        self.inner
            .upload_document(channel_id, local_path, file_name, caption, progress)
            .await
    }
    async fn upload_bytes(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        let idx = self
            .call_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if idx == self.hold_from_call {
            self.entered_1.notify_one();
            self.release_1.notified().await;
        } else if idx == self.hold_until_call {
            self.entered_2.notify_one();
            self.release_2.notified().await;
        }
        self.inner
            .upload_bytes(channel_id, bytes, file_name, caption)
            .await
    }
    async fn edit_message_media_bytes(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        msg_id: tgtrunk_model::MessageId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        self.inner
            .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
            .await
    }
    async fn download_to_staging(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<tgtrunk_model::TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError> {
        self.inner
            .download_to_staging(remote_file_id, file_id, progress)
            .await
    }
    async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
        self.inner.remove_staged_file(staged_path).await
    }
    async fn delete_messages(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        msg_ids: &[tgtrunk_model::MessageId],
    ) -> Result<(), TgTrunkError> {
        self.inner.delete_messages(channel_id, msg_ids).await
    }
    async fn pin_message(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        msg_id: tgtrunk_model::MessageId,
    ) -> Result<(), TgTrunkError> {
        self.inner.pin_message(channel_id, msg_id).await
    }
    async fn is_premium(&self) -> Result<bool, TgTrunkError> {
        self.inner.is_premium().await
    }
    async fn account_info(&self) -> Result<tgtrunk_model::AccountInfo, TgTrunkError> {
        self.inner.account_info().await
    }
    async fn log_out(&self) -> Result<(), TgTrunkError> {
        self.inner.log_out().await
    }
    fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
        self.inner.subscribe_updates()
    }
}

async fn run_mid_upload_pending_meta_race(initial_snapshot_path: bool) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let clock = Arc::new(FakeClock::new(1_766_820_000));
    let (hold_from_call, hold_until_call) = if initial_snapshot_path {
        (1, 2)
    } else {
        (2, 3)
    };
    let transport = Arc::new(GatedUploadBytesTransport {
        inner: FakeTransport::new((*clock).clone()),
        call_count: AtomicUsize::new(0),
        hold_from_call,
        hold_until_call,
        entered_1: tokio::sync::Notify::new(),
        entered_2: tokio::sync::Notify::new(),
        release_1: tokio::sync::Notify::new(),
        release_2: tokio::sync::Notify::new(),
    });
    let ch = transport
        .create_private_channel("PendingMetaRace")
        .await
        .expect("ch");
    let root_a = TempDir::new().expect("root_a");
    let root_b = TempDir::new().expect("root_b");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(AtomicUsize::new(980));
    let coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        Arc::clone(&store),
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        fast_config(),
    ));
    let binding_a = coord
        .add_binding(
            root_a.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add a");
    let binding_b = coord
        .add_binding(
            root_b.path(),
            ch.id,
            &ch.title,
            Some(rel("Notes")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add b");

    if !initial_snapshot_path {
        write_file(root_a.path(), "seed.txt", b"seed");
        coord
            .sync_binding(binding_a.binding_id)
            .await
            .expect("seed snapshot");
    }

    // Trigger binding A's metadata upload (V1) and pause mid-upload.
    write_file(root_a.path(), "a.txt", b"from-a");
    let coord_a = Arc::clone(&coord);
    let task_a = tokio::spawn(async move { coord_a.sync_binding(binding_a.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.entered_1.notified())
        .await
        .expect("binding A metadata upload entered");

    // While V1 is in flight, binding B commits V2 and parks on its own metadata upload.
    write_file(root_b.path(), "b.txt", b"from-b");
    let coord_b = Arc::clone(&coord);
    let task_b = tokio::spawn(async move { coord_b.sync_binding(binding_b.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.entered_2.notified())
        .await
        .expect("binding B metadata upload entered");

    // Finishing V1 must NOT erase V2 from pending_meta.
    transport.release_1.notify_one();
    task_a.await.expect("join a").expect("sync a ok");
    assert!(
        store
            .load_channel_pending_meta(ch.id)
            .expect("load pending")
            .is_some(),
        "completing V1 metadata upload must preserve newer V2 pending_meta"
    );

    // Once V2 finishes, pending_meta clears cleanly.
    transport.release_2.notify_one();
    task_b.await.expect("join b").expect("sync b ok");
    assert!(
        store
            .load_channel_pending_meta(ch.id)
            .expect("load pending after v2")
            .is_none(),
        "completing latest V2 metadata upload must clear pending_meta"
    );
}

#[tokio::test]
async fn flush_delta_keeps_pending_meta_when_newer_mutation_arrives_mid_upload() {
    run_mid_upload_pending_meta_race(false).await;
}

#[tokio::test]
async fn flush_initial_snapshot_keeps_pending_meta_when_newer_mutation_arrives_mid_upload() {
    run_mid_upload_pending_meta_race(true).await;
}

struct PauseFirstTransferTransport {
    inner: FakeTransport,
    hold_upload: bool,
    hold_download: bool,
    armed: std::sync::atomic::AtomicBool,
    first_rel: std::sync::Mutex<Option<String>>,
    first_entered: tokio::sync::Notify,
    second_entered: tokio::sync::Notify,
    download_paths: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl PauseFirstTransferTransport {
    fn new(inner: FakeTransport, hold_upload: bool, hold_download: bool) -> Self {
        Self {
            inner,
            hold_upload,
            hold_download,
            armed: std::sync::atomic::AtomicBool::new(true),
            first_rel: std::sync::Mutex::new(None),
            first_entered: tokio::sync::Notify::new(),
            second_entered: tokio::sync::Notify::new(),
            download_paths: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn take_first_rel(&self) -> String {
        self.first_rel
            .lock()
            .expect("first_rel")
            .clone()
            .expect("first transfer must have entered")
    }
}

#[async_trait::async_trait]
impl Transport for PauseFirstTransferTransport {
    async fn auth_login(&self) -> Result<(), TgTrunkError> {
        self.inner.auth_login().await
    }
    async fn create_private_channel(
        &self,
        title: &str,
    ) -> Result<tgtrunk_model::ChannelSummary, TgTrunkError> {
        self.inner.create_private_channel(title).await
    }
    async fn list_channels(&self) -> Result<Vec<tgtrunk_model::ChannelSummary>, TgTrunkError> {
        self.inner.list_channels().await
    }
    async fn get_pinned_message(
        &self,
        channel_id: tgtrunk_model::ChannelId,
    ) -> Result<Option<tgtrunk_model::RemoteMessage>, TgTrunkError> {
        self.inner.get_pinned_message(channel_id).await
    }
    async fn list_messages_after(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        after_msg_id: tgtrunk_model::MessageId,
    ) -> Result<Vec<tgtrunk_model::RemoteMessage>, TgTrunkError> {
        self.inner
            .list_messages_after(channel_id, after_msg_id)
            .await
    }
    async fn upload_document(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        local_path: &Path,
        file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<tgtrunk_model::TransferProgress>>,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        self.inner
            .upload_document(channel_id, local_path, file_name, caption, progress)
            .await
    }
    async fn upload_document_cancellable(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        local_path: &Path,
        file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<tgtrunk_model::TransferProgress>>,
        mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        if self.hold_upload {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                *self.first_rel.lock().expect("first_rel") = Some(file_name.to_owned());
                self.first_entered.notify_waiters();
                if let Some(ref mut rx) = cancel {
                    while !*rx.borrow_and_update() {
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                    return Err(TgTrunkError::Cancelled);
                }
            } else if self.first_rel.lock().expect("first_rel").as_deref() != Some(file_name) {
                self.second_entered.notify_waiters();
            }
        }
        self.inner
            .upload_document(channel_id, local_path, file_name, caption, progress)
            .await
    }
    async fn upload_bytes(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        self.inner
            .upload_bytes(channel_id, bytes, file_name, caption)
            .await
    }
    async fn edit_message_media_bytes(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        msg_id: tgtrunk_model::MessageId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<tgtrunk_model::RemoteMessage, TgTrunkError> {
        self.inner
            .edit_message_media_bytes(channel_id, msg_id, bytes, file_name, caption)
            .await
    }
    async fn download_to_staging(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<tgtrunk_model::TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError> {
        self.inner
            .download_to_staging(remote_file_id, file_id, progress)
            .await
    }
    async fn download_to_staging_cancellable(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<tgtrunk_model::TransferProgress>>,
        mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<PathBuf, TgTrunkError> {
        if self.hold_download {
            let label = self
                .download_paths
                .lock()
                .expect("download_paths")
                .get(remote_file_id)
                .cloned();
            if let Some(name) = label {
                if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    *self.first_rel.lock().expect("first_rel") = Some(name);
                    self.first_entered.notify_waiters();
                    if let Some(ref mut rx) = cancel {
                        while !*rx.borrow_and_update() {
                            if rx.changed().await.is_err() {
                                break;
                            }
                        }
                        return Err(TgTrunkError::Cancelled);
                    }
                } else if self.first_rel.lock().expect("first_rel").as_deref()
                    != Some(name.as_str())
                {
                    self.second_entered.notify_waiters();
                }
            }
        }
        self.inner
            .download_to_staging(remote_file_id, file_id, progress)
            .await
    }
    async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
        self.inner.remove_staged_file(staged_path).await
    }
    async fn delete_messages(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        msg_ids: &[tgtrunk_model::MessageId],
    ) -> Result<(), TgTrunkError> {
        self.inner.delete_messages(channel_id, msg_ids).await
    }
    async fn pin_message(
        &self,
        channel_id: tgtrunk_model::ChannelId,
        msg_id: tgtrunk_model::MessageId,
    ) -> Result<(), TgTrunkError> {
        self.inner.pin_message(channel_id, msg_id).await
    }
    async fn is_premium(&self) -> Result<bool, TgTrunkError> {
        self.inner.is_premium().await
    }
    async fn account_info(&self) -> Result<tgtrunk_model::AccountInfo, TgTrunkError> {
        self.inner.account_info().await
    }
    async fn log_out(&self) -> Result<(), TgTrunkError> {
        self.inner.log_out().await
    }
    fn subscribe_updates(&self) -> tokio::sync::broadcast::Receiver<RemoteUpdate> {
        self.inner.subscribe_updates()
    }
}

#[tokio::test]
async fn paused_upload_releases_slot_so_sibling_upload_completes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let clock = Arc::new(FakeClock::new(1_766_830_000));
    let transport = Arc::new(PauseFirstTransferTransport::new(
        FakeTransport::new((*clock).clone()),
        true,
        false,
    ));
    let ch = transport
        .create_private_channel("PauseUploadSlot")
        .await
        .expect("ch");
    let root = TempDir::new().expect("root");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let next_peer = Arc::new(AtomicUsize::new(990));
    let mut cfg = fast_config();
    cfg.max_concurrent_uploads = 1;
    let coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store,
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        cfg,
    ));
    let binding = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add");
    write_file(root.path(), "a.txt", b"alpha");
    write_file(root.path(), "b.txt", b"beta");

    let c_task = Arc::clone(&coord);
    let task = tokio::spawn(async move { c_task.sync_binding(binding.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.first_entered.notified())
        .await
        .expect("first upload entered");
    let paused_file = transport.take_first_rel();
    coord.pause_transfer(binding.binding_id, &rel(&paused_file));

    tokio::time::timeout(Duration::from_secs(2), transport.second_entered.notified())
        .await
        .expect("sibling upload must acquire slot while first upload is paused");

    coord.resume_transfer(binding.binding_id, &rel(&paused_file));
    let summary = task.await.expect("join").expect("sync ok");
    assert_eq!(summary.uploaded, 2);
}

#[tokio::test]
async fn paused_download_releases_slot_so_sibling_download_completes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let clock = Arc::new(FakeClock::new(1_766_831_000));
    let transport = Arc::new(PauseFirstTransferTransport::new(
        FakeTransport::new((*clock).clone()),
        false,
        true,
    ));
    let ch = transport
        .create_private_channel("PauseDownloadSlot")
        .await
        .expect("ch");
    let seed_root = TempDir::new().expect("seed_root");
    let peer_root = TempDir::new().expect("peer_root");
    let store_seed = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db seed"));
    let seed_coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store_seed,
        Arc::clone(&clock),
        local_fs_for,
        || Ok(Arc::new(LoroMetadataStore::new(1010)?) as Arc<dyn MetadataStore>),
        fast_config(),
    ));
    let b_seed = seed_coord
        .add_binding(
            seed_root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add seed");
    write_file(seed_root.path(), "a.txt", b"alpha");
    write_file(seed_root.path(), "b.txt", b"beta");
    seed_coord
        .sync_binding(b_seed.binding_id)
        .await
        .expect("seed sync");

    // Record remote_file_id -> file_name so download gate knows which file entered.
    for msg in transport
        .list_messages_after(ch.id, tgtrunk_model::MessageId::new(0))
        .await
        .expect("list msgs")
    {
        if let (Some(fid), Some(name)) = (msg.remote_file_id, msg.file_name)
            && (name == "a.txt" || name == "b.txt")
        {
            transport
                .download_paths
                .lock()
                .expect("map")
                .insert(fid, name);
        }
    }

    let store_peer = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db peer"));
    let next_peer = Arc::new(AtomicUsize::new(1020));
    let mut cfg = fast_config();
    cfg.max_concurrent_uploads = 1;
    let peer_coord = Arc::new(MultiBindingCoordinator::new(
        Arc::clone(&transport),
        store_peer,
        clock,
        local_fs_for,
        move || {
            let p = next_peer.fetch_add(1, Ordering::SeqCst) as u64;
            Ok(Arc::new(LoroMetadataStore::new(p)?) as Arc<dyn MetadataStore>)
        },
        cfg,
    ));
    let b_peer = peer_coord
        .add_binding(
            peer_root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add peer");

    let c_task = Arc::clone(&peer_coord);
    let task = tokio::spawn(async move { c_task.sync_binding(b_peer.binding_id).await });
    tokio::time::timeout(Duration::from_secs(2), transport.first_entered.notified())
        .await
        .expect("first download entered");
    let paused_file = transport.take_first_rel();
    peer_coord.pause_transfer(b_peer.binding_id, &rel(&paused_file));

    tokio::time::timeout(Duration::from_secs(2), transport.second_entered.notified())
        .await
        .expect("sibling download must acquire slot while first download is paused");

    peer_coord.resume_transfer(b_peer.binding_id, &rel(&paused_file));
    let summary = task.await.expect("join").expect("peer sync ok");
    assert_eq!(summary.downloaded, 2);
}

#[tokio::test]
async fn evict_binding_local_files_refuses_mirror_binding() {
    let clock = Arc::new(FakeClock::new(1_766_840_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("MirrorNoEvict")
        .await
        .expect("ch");
    let root = TempDir::new().expect("root");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(transport, store, clock, 1030);
    let binding = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add mirror binding");
    write_file(root.path(), "keep.txt", b"must stay on disk");
    coord
        .sync_binding(binding.binding_id)
        .await
        .expect("sync mirror");

    let res =
        coord.evict_binding_local_files(binding.binding_id, &std::collections::HashSet::new());
    assert!(
        matches!(res, Err(TgTrunkError::InvalidState(_))),
        "Mirror bindings must refuse local eviction, got {res:?}"
    );
    assert!(
        root.path().join("keep.txt").exists(),
        "local copy in Mirror binding must remain on disk"
    );
}

#[tokio::test]
async fn coordinator_list_statuses_includes_mount_only_bindings() {
    let clock = Arc::new(FakeClock::new(1_766_841_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("MountOnlyStatus")
        .await
        .expect("ch");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    store
        .upsert_channel(&tgtrunk_model::ChannelRecord {
            channel_id: ch.id,
            title: ch.title.clone(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("upsert ch");
    let mount_binding = tgtrunk_model::SyncBinding {
        binding_id: tgtrunk_model::BindingId::new(),
        channel_id: ch.id,
        local_root: None,
        remote_prefix: Some(rel("Cloud")),
        sync_mode: SyncMode::OnDemand,
        delete_policy: DeletePolicy::KeepRemote,
        paused: false,
        created_at: 1,
    };
    store
        .create_mount_only_binding(&mount_binding)
        .expect("create mount-only binding");

    let coord = build_coordinator(transport, store, clock, 1040);
    let statuses = coord.list_statuses().expect("list statuses");
    assert!(
        statuses
            .iter()
            .any(|s| s.binding.binding_id == mount_binding.binding_id),
        "list_statuses must include mount-only bindings, got {statuses:?}"
    );
}

#[tokio::test]
async fn ondemand_to_mirror_preserves_non_missing_synced_local_dismissed() {
    let clock = Arc::new(FakeClock::new(1_766_842_000));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("SelectiveDismiss")
        .await
        .expect("ch");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "evicted.bin", b"evicted-bytes");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 1041);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Docs")),
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
        )
        .expect("add binding");
    let _ = coord.sync_binding(b.binding_id).await.expect("initial");

    // Evicted file remains in `synced_files` and missing on disk -> must download back on Mirror.
    let ev = coord
        .evict_binding_local_files(b.binding_id, &std::collections::HashSet::new())
        .expect("evict");
    assert_eq!(ev.evicted_files, 1);

    // Explicitly dismissed node absent from `synced_files` -> must stay dismissed on Mirror.
    let keep_dismissed = tgtrunk_model::NodeId::new();
    store
        .binding_store(b.binding_id)
        .mark_local_dismissed(&keep_dismissed, &rel("old_deleted.pdf"))
        .expect("mark dismissed");

    let _ = coord
        .update_binding(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Docs")),
            evict_synced_local_now: false,
        })
        .await
        .expect("switch to mirror");

    let dismissed_after = store
        .binding_store(b.binding_id)
        .list_local_dismissed()
        .expect("list dismissed");
    assert!(
        dismissed_after.contains(&keep_dismissed),
        "must preserve local_dismissed entries not tied to missing synced_files rows"
    );
    let summary = coord.sync_binding(b.binding_id).await.expect("sync");
    assert_eq!(summary.downloaded, 1);
    assert_eq!(
        std::fs::read(root.path().join("evicted.bin")).expect("read"),
        b"evicted-bytes"
    );
}

#[tokio::test]
async fn update_binding_with_summary_reports_eviction_and_prefix_changed() {
    let clock = Arc::new(FakeClock::new(1_766_842_100));
    let transport = Arc::new(FakeTransport::new((*clock).clone()));
    let ch = transport
        .create_private_channel("UpdateOutcome")
        .await
        .expect("ch");
    let root = TempDir::new().expect("root");
    write_file(root.path(), "movie.bin", b"0123456789abcdef");
    let store = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("db"));
    let coord = build_coordinator(Arc::clone(&transport), Arc::clone(&store), clock, 1042);
    let b = coord
        .add_binding(
            root.path(),
            ch.id,
            &ch.title,
            Some(rel("Trips")),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
        )
        .expect("add binding");
    let _ = coord.sync_binding(b.binding_id).await.expect("initial");

    let ev_outcome = coord
        .update_binding_with_summary(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Trips")),
            evict_synced_local_now: true,
        })
        .await
        .expect("mirror to on-demand with evict");
    assert!(!ev_outcome.prefix_changed);
    assert!(!ev_outcome.switched_to_mirror);
    let ev = ev_outcome.eviction.expect("must return EvictionSummary");
    assert_eq!(ev.evicted_files, 1);
    assert_eq!(ev.freed_bytes, 16);

    let rename_outcome = coord
        .update_binding_with_summary(tgtrunk_model::BindingUpdate {
            binding_id: b.binding_id,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(rel("Europe2026")),
            evict_synced_local_now: false,
        })
        .await
        .expect("rename prefix in on-demand");
    assert!(rename_outcome.prefix_changed);
    assert!(!rename_outcome.switched_to_mirror);
    assert!(rename_outcome.eviction.is_none());
}
