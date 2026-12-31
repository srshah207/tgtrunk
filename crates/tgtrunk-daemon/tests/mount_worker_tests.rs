//! Offline integration tests for Slice 5c multi-binding routing, writer probe, CAS, and upload drain.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tgtrunk_daemon::mount_worker::{
    DrainMountContext, MountFolderMaps, MountWritebackState, PlaceholderSyncMarker,
    build_folder_maps_from_labels, drain_mount_upload_queue_once, evaluate_mount_rename,
    resolve_mount_event_target,
};
use tgtrunk_engine::mount_state::MountBindingLabel;
use tgtrunk_engine::writeback::FloodWaitScheduler;
use tgtrunk_meta::LoroMetadataStore;
use tgtrunk_model::{
    AccountInfo, BindingId, ChannelId, ChannelRecord, ChannelSummary, DeletePolicy, DeviceId,
    FileEntry, HydrationState, MessageId, MountNodeState, NodeId, QueueJobKind, RelPath,
    RemoteMessage, RemoteUpdate, Sha256Hex, SyncBinding, SyncMode, TgTrunkError, TransferProgress,
    Transport, WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tokio::sync::{broadcast, mpsc};

#[derive(Default)]
struct TransportState {
    next_msg_id: i64,
    call_log: Vec<String>,
    upload_doc_calls: Vec<(ChannelId, String)>,
    deleted_calls: Vec<(ChannelId, Vec<MessageId>)>,
    fail_upload_for_channel: Option<(ChannelId, String)>,
    mutate_on_upload: Option<(PathBuf, Vec<u8>)>,
}

struct FakeTransport {
    state: Mutex<TransportState>,
    updates: broadcast::Sender<RemoteUpdate>,
}

impl FakeTransport {
    fn new() -> Self {
        let (updates, _) = broadcast::channel(8);
        Self {
            state: Mutex::new(TransportState {
                next_msg_id: 100,
                ..TransportState::default()
            }),
            updates,
        }
    }

    fn take_log(&self) -> Vec<String> {
        self.state.lock().unwrap().call_log.clone()
    }

    fn upload_doc_calls(&self) -> Vec<(ChannelId, String)> {
        self.state.lock().unwrap().upload_doc_calls.clone()
    }

    fn deleted_calls(&self) -> Vec<(ChannelId, Vec<MessageId>)> {
        self.state.lock().unwrap().deleted_calls.clone()
    }

    fn fail_channel(&self, channel_id: ChannelId, err: &str) {
        self.state.lock().unwrap().fail_upload_for_channel = Some((channel_id, err.to_owned()));
    }

    fn mutate_file_during_upload(&self, path: PathBuf, new_bytes: Vec<u8>) {
        self.state.lock().unwrap().mutate_on_upload = Some((path, new_bytes));
    }
}

#[async_trait]
impl Transport for FakeTransport {
    async fn auth_login(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
        Ok(Vec::new())
    }
    async fn create_private_channel(&self, _title: &str) -> Result<ChannelSummary, TgTrunkError> {
        Err(TgTrunkError::InvalidState("unused".to_owned()))
    }
    async fn get_pinned_message(
        &self,
        _channel_id: ChannelId,
    ) -> Result<Option<RemoteMessage>, TgTrunkError> {
        Ok(None)
    }
    async fn list_messages_after(
        &self,
        _channel_id: ChannelId,
        _after_msg_id: MessageId,
    ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
        Ok(Vec::new())
    }
    async fn upload_document(
        &self,
        channel_id: ChannelId,
        _path: &Path,
        file_name: &str,
        _caption: &str,
        _progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let mut st = self.state.lock().unwrap();
        st.upload_doc_calls.push((channel_id, file_name.to_owned()));
        st.call_log
            .push(format!("upload_document:{}:{file_name}", channel_id.get()));
        if let Some((fail_ch, msg)) = &st.fail_upload_for_channel
            && *fail_ch == channel_id
        {
            return Err(TgTrunkError::Transport(msg.clone()));
        }
        if let Some((target_path, new_bytes)) = st.mutate_on_upload.take() {
            std::fs::write(&target_path, new_bytes).expect("simulate concurrent user save v2");
        }
        st.next_msg_id += 1;
        let msg_id = MessageId::new(st.next_msg_id);
        Ok(RemoteMessage {
            msg_id,
            file_name: Some(file_name.to_owned()),
            caption: Some(String::new()),
            remote_file_id: Some(format!("rf-{}", msg_id.get())),
            file_size: 12,
            edit_date: 0,
            is_pinned: false,
            date: 1_700_000_000,
        })
    }
    async fn upload_bytes(
        &self,
        channel_id: ChannelId,
        _bytes: &[u8],
        file_name: &str,
        _caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let mut st = self.state.lock().unwrap();
        st.call_log
            .push(format!("upload_bytes:{}:{file_name}", channel_id.get()));
        st.next_msg_id += 1;
        Ok(RemoteMessage {
            msg_id: MessageId::new(st.next_msg_id),
            file_name: Some(file_name.to_owned()),
            caption: Some(String::new()),
            remote_file_id: None,
            file_size: 1,
            edit_date: 0,
            is_pinned: false,
            date: 1_700_000_000,
        })
    }
    async fn edit_message_media_bytes(
        &self,
        _channel_id: ChannelId,
        _msg_id: MessageId,
        _bytes: &[u8],
        _file_name: &str,
        _caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        Err(TgTrunkError::InvalidState("unused".to_owned()))
    }
    async fn download_to_staging(
        &self,
        _remote_file_id: &str,
        _file_id: Option<i32>,
        _progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError> {
        Err(TgTrunkError::InvalidState("unused".to_owned()))
    }
    async fn remove_staged_file(&self, _staged_path: &Path) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn delete_messages(
        &self,
        channel_id: ChannelId,
        msg_ids: &[MessageId],
    ) -> Result<(), TgTrunkError> {
        let mut st = self.state.lock().unwrap();
        st.deleted_calls.push((channel_id, msg_ids.to_vec()));
        st.call_log
            .push(format!("delete_messages:{}:{msg_ids:?}", channel_id.get()));
        Ok(())
    }
    async fn pin_message(
        &self,
        _channel_id: ChannelId,
        _msg_id: MessageId,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn is_premium(&self) -> Result<bool, TgTrunkError> {
        Ok(false)
    }
    async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
        Err(TgTrunkError::InvalidState("unused".to_owned()))
    }
    async fn log_out(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }
    fn subscribe_updates(&self) -> broadcast::Receiver<RemoteUpdate> {
        self.updates.subscribe()
    }
}

fn seed_binding(
    ws: &SqliteWorkspaceStore,
    channel_id: ChannelId,
    title: &str,
    remote_prefix: Option<RelPath>,
) -> BindingId {
    ws.upsert_channel(&ChannelRecord {
        channel_id,
        title: title.to_owned(),
        checkpoint_msg_id: None,
        last_loro_vv: None,
        last_snapshot_edit_date: 0,
        last_seen_at: Some(1),
    })
    .unwrap();
    let bid = BindingId::new();
    ws.create_mount_only_binding(&SyncBinding {
        binding_id: bid,
        channel_id,
        local_root: None,
        remote_prefix,
        sync_mode: SyncMode::OnDemand,
        delete_policy: DeletePolicy::Mirror,
        paused: false,
        created_at: 1,
    })
    .unwrap();
    bid
}

fn make_maps(
    bindings: &[(BindingId, &str, Option<&str>)],
    case_insensitive: bool,
) -> MountFolderMaps {
    let labels: Vec<MountBindingLabel> = bindings
        .iter()
        .map(|(bid, title, prefix)| MountBindingLabel {
            binding_id: *bid,
            channel_title: (*title).to_owned(),
            remote_prefix: prefix.map(|p| RelPath::parse(p).unwrap()),
        })
        .collect();
    build_folder_maps_from_labels(&labels, case_insensitive)
}

#[test]
fn multi_binding_router_handles_two_channels_duplicates_prefix_and_root_drop() {
    let root = Path::new("TgTrunk");
    let b_courses = BindingId::new();
    let b_photos = BindingId::new();
    let mut work_ids = [BindingId::new(), BindingId::new()];
    work_ids.sort();
    let [b_work_1, b_work_2] = work_ids;
    let b_prefix = BindingId::new();
    let maps = make_maps(
        &[
            (b_courses, "Courses", None),
            (b_photos, "Photos", None),
            (b_work_1, "Work", None),
            (b_work_2, "Work", None),
            (b_prefix, "Docs", Some("2026")),
        ],
        true,
    );

    assert_eq!(
        resolve_mount_event_target(root, &root.join("Courses").join("a.txt"), &maps, true),
        Some((b_courses, RelPath::parse("a.txt").unwrap()))
    );
    assert_eq!(
        resolve_mount_event_target(
            root,
            &root.join("photos").join("sub").join("b.txt"),
            &maps,
            true
        ),
        Some((b_photos, RelPath::parse("sub/b.txt").unwrap()))
    );
    assert_eq!(
        resolve_mount_event_target(root, &root.join("Work").join("one.txt"), &maps, true),
        Some((b_work_1, RelPath::parse("one.txt").unwrap()))
    );
    assert_eq!(
        resolve_mount_event_target(root, &root.join("Work (2)").join("two.txt"), &maps, true),
        Some((b_work_2, RelPath::parse("two.txt").unwrap()))
    );
    assert_eq!(
        resolve_mount_event_target(root, &root.join("Docs - 2026").join("tax.pdf"), &maps, true),
        Some((b_prefix, RelPath::parse("tax.pdf").unwrap()))
    );
    // Root-level drops and temp files inside channels must never route to bindings.first().
    assert_eq!(
        resolve_mount_event_target(root, &root.join("stray.txt"), &maps, true),
        None
    );
    assert_eq!(
        resolve_mount_event_target(root, &root.join("Unknown").join("x.txt"), &maps, true),
        None
    );
    assert_eq!(
        resolve_mount_event_target(root, &root.join("Courses").join("~$doc.docx"), &maps, true),
        None
    );
}

#[test]
fn evaluate_mount_rename_allows_same_channel_and_rejects_cross_channel_and_root_moves() {
    let root = Path::new("TgTrunk");
    let mut ids = [BindingId::new(), BindingId::new()];
    ids.sort();
    let [b1, b2] = ids;
    let maps = make_maps(&[(b1, "Work", None), (b2, "Work", None)], true);

    assert_eq!(
        evaluate_mount_rename(
            root,
            b1,
            &root.join("Work").join("2027").join("plan.md"),
            &maps,
            true
        )
        .unwrap(),
        RelPath::parse("2027/plan.md").unwrap()
    );
    assert!(
        evaluate_mount_rename(
            root,
            b1,
            &root.join("Work (2)").join("plan.md"),
            &maps,
            true
        )
        .is_err(),
        "duplicate-title sibling channel move must fail"
    );
    assert!(
        evaluate_mount_rename(root, b1, &root.join("Work"), &maps, true).is_err(),
        "channel-root folder rename/move must fail"
    );
    assert!(
        evaluate_mount_rename(
            root,
            b1,
            Path::new("Outside").join("plan.md").as_path(),
            &maps,
            true
        )
        .is_err(),
        "move outside mount_root must fail"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_share_mode_zero_catches_file_share_read_active_writer() {
    use std::os::windows::fs::OpenOptionsExt;
    use tgtrunk_daemon::mount_worker::{MountFileClassification, classify_mount_file_change};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("copying.bin");
    // Simulate Explorer Copy-Item / Chrome / ffmpeg holding a write handle with FILE_SHARE_READ (1).
    let writer = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    assert_eq!(
        classify_mount_file_change(&path),
        MountFileClassification::RetrySharingViolation
    );
    drop(writer);
    assert_eq!(
        classify_mount_file_change(&path),
        MountFileClassification::NewOrSwappedRegularFile
    );
}

#[tokio::test]
async fn zero_byte_upload_commits_metadata_without_calling_upload_document() {
    let temp = tempfile::tempdir().unwrap();
    let mount_root = temp.path().join("TgTrunk");
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(mount_root.join("Notes")).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(mount_root.join("Notes").join("empty.txt"), b"").unwrap();

    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().unwrap());
    let ch = ChannelId::new(-1_001);
    let bid = seed_binding(&ws, ch, "Notes", None);
    let maps = make_maps(&[(bid, "Notes", None)], true);
    let rel = RelPath::parse("empty.txt").unwrap();
    ws.binding_store(bid)
        .enqueue_job(QueueJobKind::Upload, None, &rel, None)
        .unwrap();

    let transport = Arc::new(FakeTransport::new());
    let meta = Arc::new(LoroMetadataStore::new(1).unwrap());
    let (events, _) = broadcast::channel(16);
    let wb = MountWritebackState::default();
    let flood = Arc::new(Mutex::new(FloodWaitScheduler::default()));
    let marker_calls = Arc::new(Mutex::new(Vec::<(PathBuf, NodeId, bool)>::new()));
    let marker_ref = Arc::clone(&marker_calls);
    let marker: PlaceholderSyncMarker = Arc::new(move |p, nid, is_existing| {
        marker_ref
            .lock()
            .unwrap()
            .push((p.to_path_buf(), nid, is_existing));
        Ok(())
    });

    let ctx = DrainMountContext {
        mount_root: &mount_root,
        data_dir: &data_dir,
        device_id: DeviceId::new(),
        is_premium: false,
        now_unix: 1_700_000_000,
        folder_maps: &maps,
        channel_spacing: Duration::ZERO,
        sync_marker: Some(&marker),
    };
    let n = drain_mount_upload_queue_once(&ws, &transport, &meta, &wb, &flood, &events, &ctx)
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert!(
        transport.upload_doc_calls().is_empty(),
        "0-byte file must never invoke upload_document"
    );
    let entry = ws
        .binding_store(bid)
        .get_synced_file_by_path(&rel)
        .unwrap()
        .expect("0-byte file committed");
    assert_eq!(entry.size, 0);
    assert_eq!(entry.msg_id, None);
    assert_eq!(marker_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn flood_wait_on_channel_a_isolates_channel_b() {
    let temp = tempfile::tempdir().unwrap();
    let mount_root = temp.path().join("TgTrunk");
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(mount_root.join("ChanA")).unwrap();
    std::fs::create_dir_all(mount_root.join("ChanB")).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(mount_root.join("ChanA").join("a.txt"), b"alpha").unwrap();
    std::fs::write(mount_root.join("ChanB").join("b.txt"), b"bravo").unwrap();

    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().unwrap());
    let ch_a = ChannelId::new(-10_010);
    let ch_b = ChannelId::new(-10_020);
    let bid_a = seed_binding(&ws, ch_a, "ChanA", None);
    let bid_b = seed_binding(&ws, ch_b, "ChanB", None);
    let maps = make_maps(&[(bid_a, "ChanA", None), (bid_b, "ChanB", None)], true);
    let rel_a = RelPath::parse("a.txt").unwrap();
    let rel_b = RelPath::parse("b.txt").unwrap();
    ws.binding_store(bid_a)
        .enqueue_job(QueueJobKind::Upload, None, &rel_a, None)
        .unwrap();
    ws.binding_store(bid_b)
        .enqueue_job(QueueJobKind::Upload, None, &rel_b, None)
        .unwrap();

    let transport = Arc::new(FakeTransport::new());
    transport.fail_channel(ch_a, "420 FLOOD_WAIT_60");
    let meta = Arc::new(LoroMetadataStore::new(2).unwrap());
    let (events, _) = broadcast::channel(16);
    let wb = MountWritebackState::default();
    let flood = Arc::new(Mutex::new(FloodWaitScheduler::default()));
    let now = 1_700_000_000;
    let ctx = DrainMountContext {
        mount_root: &mount_root,
        data_dir: &data_dir,
        device_id: DeviceId::new(),
        is_premium: false,
        now_unix: now,
        folder_maps: &maps,
        channel_spacing: Duration::ZERO,
        sync_marker: None,
    };

    let n = drain_mount_upload_queue_once(&ws, &transport, &meta, &wb, &flood, &events, &ctx)
        .await
        .unwrap();
    assert_eq!(n, 1, "Channel B must drain despite Channel A FLOOD_WAIT");
    assert!(
        ws.binding_store(bid_b)
            .get_synced_file_by_path(&rel_b)
            .unwrap()
            .is_some()
    );
    assert!(
        ws.binding_store(bid_a)
            .get_synced_file_by_path(&rel_a)
            .unwrap()
            .is_none()
    );
    assert!(
        ws.list_due_jobs(bid_a, now + 59).unwrap().is_empty(),
        "next_retry_at must be persisted for Channel A"
    );
    assert_eq!(ws.list_due_jobs(bid_a, now + 65).unwrap().len(), 1);
}

#[tokio::test]
async fn superseded_delete_messages_executes_strictly_after_delta_commit() {
    let temp = tempfile::tempdir().unwrap();
    let mount_root = temp.path().join("TgTrunk");
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(mount_root.join("Docs")).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let file_path = mount_root.join("Docs").join("spec.md");
    std::fs::write(&file_path, b"updated-content").unwrap();

    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().unwrap());
    let ch = ChannelId::new(-10_030);
    let bid = seed_binding(&ws, ch, "Docs", None);
    let maps = make_maps(&[(bid, "Docs", None)], true);
    let rel = RelPath::parse("spec.md").unwrap();
    let nid = NodeId::new();
    let old_msg = MessageId::new(77);
    ws.binding_store(bid)
        .upsert_synced_file(&FileEntry {
            node_id: nid,
            rel_path: rel.clone(),
            name: "spec.md".to_owned(),
            size: 3,
            mtime: 1,
            sha256: Sha256Hex::parse(&"1".repeat(64)).unwrap(),
            msg_id: Some(old_msg),
            remote_file_id: Some("old-rf".to_owned()),
            device_id: DeviceId::new(),
        })
        .unwrap();
    ws.binding_store(bid)
        .enqueue_job(QueueJobKind::Upload, Some(nid), &rel, Some(old_msg))
        .unwrap();

    let transport = Arc::new(FakeTransport::new());
    let meta = Arc::new(LoroMetadataStore::new(3).unwrap());
    let (events, _) = broadcast::channel(16);
    let wb = MountWritebackState::default();
    let flood = Arc::new(Mutex::new(FloodWaitScheduler::default()));
    let ctx = DrainMountContext {
        mount_root: &mount_root,
        data_dir: &data_dir,
        device_id: DeviceId::new(),
        is_premium: false,
        now_unix: 1_700_000_000,
        folder_maps: &maps,
        channel_spacing: Duration::ZERO,
        sync_marker: None,
    };

    let n = drain_mount_upload_queue_once(&ws, &transport, &meta, &wb, &flood, &events, &ctx)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let log = transport.take_log();
    let delta_idx = log
        .iter()
        .position(|s| s.starts_with("upload_bytes:") && s.contains("delta-"))
        .expect("delta commit logged");
    let del_idx = log
        .iter()
        .position(|s| s.starts_with("delete_messages:"))
        .expect("delete_messages logged");
    assert!(
        delta_idx < del_idx,
        "delete_messages must run strictly after delta commit; log={log:?}"
    );
    assert_eq!(transport.deleted_calls(), vec![(ch, vec![old_msg])]);
}

#[tokio::test]
async fn edit_during_upload_cas_keeps_dirty_local_and_requeues_v2() {
    let temp = tempfile::tempdir().unwrap();
    let mount_root = temp.path().join("TgTrunk");
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(mount_root.join("Notes")).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let file_path = mount_root.join("Notes").join("live.txt");
    std::fs::write(&file_path, b"version-1").unwrap();

    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().unwrap());
    let ch = ChannelId::new(-10_040);
    let bid = seed_binding(&ws, ch, "Notes", None);
    let maps = make_maps(&[(bid, "Notes", None)], true);
    let rel = RelPath::parse("live.txt").unwrap();
    let nid = NodeId::new();
    ws.binding_store(bid)
        .enqueue_job(QueueJobKind::Upload, Some(nid), &rel, None)
        .unwrap();
    ws.upsert_mount_node_state(&MountNodeState {
        binding_id: bid,
        node_id: nid,
        hydration_state: HydrationState::DirtyLocal,
        pinned_offline: false,
        staged_path: Some(file_path.clone()),
        staged_sha256: Some(tgtrunk_fs::sha256_path(&file_path).unwrap()),
        staged_mtime: Some(1_700_000_000),
        size_bytes: 9,
        last_error: None,
        updated_at: 1_700_000_000,
    })
    .unwrap();

    let transport = Arc::new(FakeTransport::new());
    transport.mutate_file_during_upload(file_path.clone(), b"version-2-concurrent".to_vec());
    let meta = Arc::new(LoroMetadataStore::new(4).unwrap());
    let (events, _) = broadcast::channel(16);
    let wb = MountWritebackState::default();
    let flood = Arc::new(Mutex::new(FloodWaitScheduler::default()));
    let marker_calls = Arc::new(Mutex::new(0_usize));
    let marker_ref = Arc::clone(&marker_calls);
    let marker: PlaceholderSyncMarker = Arc::new(move |_p, _nid, _is_existing| {
        *marker_ref.lock().unwrap() += 1;
        Ok(())
    });

    let ctx = DrainMountContext {
        mount_root: &mount_root,
        data_dir: &data_dir,
        device_id: DeviceId::new(),
        is_premium: false,
        now_unix: 1_700_000_000,
        folder_maps: &maps,
        channel_spacing: Duration::ZERO,
        sync_marker: Some(&marker),
    };
    let n = drain_mount_upload_queue_once(&ws, &transport, &meta, &wb, &flood, &events, &ctx)
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        *marker_calls.lock().unwrap(),
        0,
        "must NOT stamp IN_SYNC when file changed mid-upload"
    );
    let st = ws.get_mount_node_state(bid, &nid).unwrap().unwrap();
    assert_eq!(st.hydration_state, HydrationState::DirtyLocal);
    let v2_sha = tgtrunk_fs::sha256_path(&file_path).unwrap();
    assert_eq!(st.staged_sha256, Some(v2_sha));
    let pending = ws.binding_store(bid).list_pending_jobs().unwrap();
    assert_eq!(pending.len(), 1, "v2 must be re-enqueued");
    assert_eq!(pending[0].kind, QueueJobKind::Upload);
    assert_eq!(
        pending[0].target_msg_id,
        Some(MessageId::new(101)),
        "v2 base_msg_id must advance to committed v1 msg_id"
    );
}

#[tokio::test]
async fn mount_worker_keeps_superseded_message_by_default() {
    let temp = tempfile::tempdir().unwrap();
    let mount_root = temp.path().join("TgTrunk");
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(mount_root.join("Notes")).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().unwrap());
    let ch = ChannelId::new(-10_050);
    let bid = seed_binding(&ws, ch, "Notes", None);
    let maps = make_maps(&[(bid, "Notes", None)], true);
    let rel = RelPath::parse("doc.txt").unwrap();
    let old_msg_id = MessageId::new(77);
    ws.binding_store(bid)
        .enqueue_job(
            QueueJobKind::DeleteSupersededMsg,
            None,
            &rel,
            Some(old_msg_id),
        )
        .unwrap();

    let transport = Arc::new(FakeTransport::new());
    let meta = Arc::new(LoroMetadataStore::new(5).unwrap());
    let (events, _) = broadcast::channel(16);
    let wb = MountWritebackState::default();
    let flood = Arc::new(Mutex::new(FloodWaitScheduler::default()));
    let ctx = DrainMountContext {
        mount_root: &mount_root,
        data_dir: &data_dir,
        device_id: DeviceId::new(),
        is_premium: false,
        now_unix: 1_700_000_000,
        folder_maps: &maps,
        channel_spacing: Duration::ZERO,
        sync_marker: None,
    };

    let processed =
        drain_mount_upload_queue_once(&ws, &transport, &meta, &wb, &flood, &events, &ctx)
            .await
            .unwrap();
    assert_eq!(processed, 1);
    assert_eq!(
        transport.deleted_calls(),
        vec![],
        "keep_old_versions defaults to true, so DeleteSupersededMsg must NOT delete old_msg_id"
    );

    // Flipping the single source of truth live takes effect on the next drain without restart.
    let mut prefs = ws.load_ui_preferences().unwrap();
    prefs.keep_old_versions = false;
    ws.save_ui_preferences(&prefs).unwrap();
    let msg_to_delete = MessageId::new(78);
    ws.binding_store(bid)
        .enqueue_job(
            QueueJobKind::DeleteSupersededMsg,
            None,
            &rel,
            Some(msg_to_delete),
        )
        .unwrap();
    let processed2 =
        drain_mount_upload_queue_once(&ws, &transport, &meta, &wb, &flood, &events, &ctx)
            .await
            .unwrap();
    assert_eq!(processed2, 1);
    assert_eq!(transport.deleted_calls(), vec![(ch, vec![msg_to_delete])]);
}
