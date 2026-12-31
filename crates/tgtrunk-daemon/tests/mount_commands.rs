//! Integration tests for `CoordinatorDaemonBackend` virtual-mount IPC commands (`M3.5a`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use tgtrunk_daemon::{AutoStartRegistrar, CoordinatorDaemonBackend};
use tgtrunk_ipc::DaemonRequestHandler;
use tgtrunk_model::{
    BindingDraft, BindingId, ChannelId, ChannelRecord, DaemonCommand, DaemonResponse, DeletePolicy,
    DeviceId, FileEntry, HydrationState, MountNodeState, NodeId, RelPath, Sha256Hex, SyncBinding,
    SyncMode, TgTrunkError, WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tokio_util::sync::CancellationToken;

struct NoopAutostart;

impl AutoStartRegistrar for NoopAutostart {
    fn is_enabled(&self) -> Result<bool, TgTrunkError> {
        Ok(true)
    }

    fn set_enabled(&self, _enabled: bool) -> Result<(), TgTrunkError> {
        Ok(())
    }
}

fn setup_backend() -> (
    tempfile::TempDir,
    Arc<SqliteWorkspaceStore>,
    CoordinatorDaemonBackend,
    BindingId,
    BindingId,
    NodeId,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
    let ch1 = ChannelId::new(-1_001);
    let ch2 = ChannelId::new(-1_002);
    for (id, title) in [(ch1, "Courses"), (ch2, "Work")] {
        ws.upsert_channel(&ChannelRecord {
            channel_id: id,
            title: title.to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(1),
        })
        .expect("channel");
    }
    let b1 = BindingId::new();
    let b2 = BindingId::new();
    for (bid, ch) in [(b1, ch1), (b2, ch2)] {
        ws.create_mount_only_binding(&SyncBinding {
            binding_id: bid,
            channel_id: ch,
            local_root: None,
            remote_prefix: None,
            sync_mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 1,
        })
        .expect("mount binding");
    }
    let node_id = NodeId::new();
    ws.binding_store(b1)
        .upsert_synced_file(&FileEntry {
            node_id,
            rel_path: RelPath::parse("notes.pdf").expect("rel"),
            name: "notes.pdf".to_owned(),
            size: 512,
            mtime: 10,
            sha256: Sha256Hex::parse(&"a".repeat(64)).expect("sha"),
            msg_id: None,
            remote_file_id: None,
            device_id: DeviceId::new(),
        })
        .expect("seed file");

    let backend = CoordinatorDaemonBackend::new(
        temp.path().to_path_buf(),
        "0.1.0",
        Arc::clone(&ws),
        Arc::new(NoopAutostart),
        CancellationToken::new(),
    )
    .with_mount_provider(None);
    (temp, ws, backend, b1, b2, node_id)
}

#[tokio::test]
async fn pin_blocks_dehydrate_cross_channel_rename_rejected_and_keep_remote_delete_dismisses() {
    let (_temp, ws, backend, b1, b2, node_id) = setup_backend();

    let pin = backend
        .handle_command(DaemonCommand::PinNode {
            binding_id: b1,
            node_id,
            pinned: true,
        })
        .await;
    assert!(matches!(pin, DaemonResponse::Ack));
    assert_eq!(
        ws.get_mount_node_state(b1, &node_id)
            .expect("get")
            .map(|s| s.hydration_state),
        Some(HydrationState::PinnedOffline)
    );

    let dehydrate_pinned = backend
        .handle_command(DaemonCommand::DehydrateNode {
            binding_id: b1,
            node_id,
        })
        .await;
    assert!(matches!(dehydrate_pinned, DaemonResponse::Error { .. }));

    // Unpinning returns to Synced, allowing dehydration back to Cloud.
    assert!(matches!(
        backend
            .handle_command(DaemonCommand::PinNode {
                binding_id: b1,
                node_id,
                pinned: false,
            })
            .await,
        DaemonResponse::Ack
    ));
    assert!(matches!(
        backend
            .handle_command(DaemonCommand::DehydrateNode {
                binding_id: b1,
                node_id,
            })
            .await,
        DaemonResponse::Ack
    ));
    assert_eq!(
        ws.get_mount_node_state(b1, &node_id)
            .expect("get")
            .map(|s: MountNodeState| s.hydration_state),
        Some(HydrationState::Cloud)
    );

    let rename_cross = backend
        .handle_command(DaemonCommand::RenameVirtualPath {
            from_binding: b1,
            to_binding: b2,
            node_id,
            new_rel_path: RelPath::parse("moved.pdf").expect("rel"),
        })
        .await;
    assert!(matches!(rename_cross, DaemonResponse::Error { .. }));

    let rename_same = backend
        .handle_command(DaemonCommand::RenameVirtualPath {
            from_binding: b1,
            to_binding: b1,
            node_id,
            new_rel_path: RelPath::parse("renamed.pdf").expect("rel"),
        })
        .await;
    assert!(matches!(rename_same, DaemonResponse::Ack));
    assert_eq!(
        ws.binding_store(b1)
            .get_synced_file_by_node(&node_id)
            .expect("get renamed")
            .expect("row exists")
            .rel_path
            .as_str(),
        "renamed.pdf"
    );

    let delete_keep = backend
        .handle_command(DaemonCommand::DeleteVirtualPath {
            binding_id: b1,
            node_id,
        })
        .await;
    assert!(matches!(delete_keep, DaemonResponse::Ack));
    assert!(
        ws.binding_store(b1)
            .list_local_dismissed()
            .expect("dismissed")
            .contains(&node_id)
    );
}

#[tokio::test]
async fn create_binding_rejects_local_root_overlapping_mount_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mount_root = temp.path().join("TgTrunk");
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
    let backend = CoordinatorDaemonBackend::new(
        temp.path().to_path_buf(),
        "0.1.0",
        ws,
        Arc::new(NoopAutostart),
        CancellationToken::new(),
    )
    .with_mount_provider(None)
    .with_mount_root(mount_root.clone());

    let reply = backend
        .handle_command(DaemonCommand::CreateBinding(BindingDraft {
            local_root: Some(mount_root.join("Courses")),
            channel_id: ChannelId::new(-1_009),
            channel_title: "Courses".to_owned(),
            remote_prefix: None,
            mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
        }))
        .await;
    match reply {
        DaemonResponse::Error { message, .. } => {
            assert!(
                message.contains("virtual mount root"),
                "unexpected error: {message}"
            );
        }
        other => panic!("expected overlap error, got {other:?}"),
    }
}

#[tokio::test]
async fn list_cached_files_paginates_deterministically() {
    let (_temp, ws, backend, b1, _b2, _node_id) = setup_backend();
    for idx in 0..3 {
        ws.binding_store(b1)
            .upsert_synced_file(&FileEntry {
                node_id: NodeId::new(),
                rel_path: RelPath::parse(&format!("extra-{idx}.txt")).expect("rel"),
                name: format!("extra-{idx}.txt"),
                size: 10,
                mtime: 1,
                sha256: Sha256Hex::parse(&"c".repeat(64)).expect("sha"),
                msg_id: None,
                remote_file_id: None,
                device_id: DeviceId::new(),
            })
            .expect("seed extra");
    }
    let DaemonResponse::CachedFiles(page1) = backend
        .handle_command(DaemonCommand::ListCachedFiles {
            binding_id: b1,
            cursor: None,
            limit: 2,
        })
        .await
    else {
        panic!("expected CachedFiles page 1");
    };
    assert_eq!(page1.entries.len(), 2);
    assert!(page1.next_cursor.is_some());

    let DaemonResponse::CachedFiles(page2) = backend
        .handle_command(DaemonCommand::ListCachedFiles {
            binding_id: b1,
            cursor: page1.next_cursor,
            limit: 2,
        })
        .await
    else {
        panic!("expected CachedFiles page 2");
    };
    assert_eq!(page2.entries.len(), 2);
    assert!(page2.next_cursor.is_none());
}

struct RecordingMountProvider {
    published: std::sync::Mutex<Vec<usize>>,
}

#[async_trait::async_trait]
impl tgtrunk_model::VirtualDriveProvider for RecordingMountProvider {
    async fn register_root(
        &self,
        _cfg: &tgtrunk_model::MountRootConfig,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn unregister_root(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn publish_entries(
        &self,
        entries: &[tgtrunk_model::VirtualMountEntry],
    ) -> Result<(), TgTrunkError> {
        self.published.lock().expect("lock").push(entries.len());
        Ok(())
    }
    async fn report_hydration_progress(
        &self,
        _node_id: NodeId,
        _done: u64,
        _total: u64,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn notify_entry_changed(
        &self,
        _entry: &tgtrunk_model::VirtualMountEntry,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }
}

#[tokio::test]
async fn create_mount_binding_dynamically_refreshes_live_provider() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
    let recorder = Arc::new(RecordingMountProvider {
        published: std::sync::Mutex::new(Vec::new()),
    });
    let backend = CoordinatorDaemonBackend::new(
        temp.path().to_path_buf(),
        "0.1.0",
        Arc::clone(&ws),
        Arc::new(NoopAutostart),
        CancellationToken::new(),
    )
    .with_mount_root(temp.path().join("TgTrunk"))
    .with_mount_provider(Some(
        std::sync::Arc::clone(&recorder) as std::sync::Arc<dyn tgtrunk_model::VirtualDriveProvider>
    ));

    let reply = backend
        .handle_command(DaemonCommand::CreateBinding(BindingDraft {
            local_root: None,
            channel_id: ChannelId::new(-1_055),
            channel_title: "Media".to_owned(),
            remote_prefix: None,
            mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
        }))
        .await;
    let DaemonResponse::Binding(binding) = reply else {
        panic!("expected created binding, got {reply:?}");
    };
    assert_eq!(recorder.published.lock().expect("lock").len(), 1);

    ws.binding_store(binding.binding_id)
        .upsert_synced_file(&FileEntry {
            node_id: NodeId::new(),
            rel_path: RelPath::parse("movie.mp4").expect("rel"),
            name: "movie.mp4".to_owned(),
            size: 1024,
            mtime: 10,
            sha256: Sha256Hex::parse(&"d".repeat(64)).expect("sha"),
            msg_id: None,
            remote_file_id: None,
            device_id: DeviceId::new(),
        })
        .expect("seed file");
    backend
        .refresh_mount_entries()
        .await
        .expect("refresh live mount");
    assert_eq!(*recorder.published.lock().expect("lock"), vec![0, 1]);
}

#[tokio::test]
async fn list_bindings_and_status_include_mount_only_bindings() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
    let backend = CoordinatorDaemonBackend::new(
        temp.path().to_path_buf(),
        "0.1.0",
        Arc::clone(&ws),
        Arc::new(NoopAutostart),
        CancellationToken::new(),
    )
    .with_mount_root(temp.path().join("TgTrunk"))
    .with_mount_provider(None);

    let DaemonResponse::Binding(binding) = backend
        .handle_command(DaemonCommand::CreateBinding(BindingDraft {
            local_root: None,
            channel_id: ChannelId::new(-1_099),
            channel_title: "CloudOnly".to_owned(),
            remote_prefix: Some(RelPath::parse("Media").expect("rel")),
            mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
        }))
        .await
    else {
        panic!("expected Binding response");
    };

    let DaemonResponse::Bindings(list) = backend.handle_command(DaemonCommand::ListBindings).await
    else {
        panic!("expected Bindings response");
    };
    assert!(
        list.iter()
            .any(|s| s.binding.binding_id == binding.binding_id),
        "ListBindings must include mount-only bindings, got {list:?}"
    );

    let DaemonResponse::Status(status) = backend.handle_command(DaemonCommand::Status).await else {
        panic!("expected Status response");
    };
    assert_eq!(status.bindings_count, 1);
}

#[tokio::test]
async fn mirror_delete_enforces_mass_delete_guard_and_dirty_replay_validates_sha_and_size() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("ws"));
    ws.upsert_channel(&ChannelRecord {
        channel_id: ChannelId::new(-1_077),
        title: "MirrorDocs".to_owned(),
        checkpoint_msg_id: None,
        last_loro_vv: None,
        last_snapshot_edit_date: 0,
        last_seen_at: Some(1),
    })
    .expect("channel");
    let bid = BindingId::new();
    ws.create_mount_only_binding(&SyncBinding {
        binding_id: bid,
        channel_id: ChannelId::new(-1_077),
        local_root: None,
        remote_prefix: None,
        sync_mode: SyncMode::OnDemand,
        delete_policy: DeletePolicy::Mirror,
        paused: false,
        created_at: 1,
    })
    .expect("binding");
    let sole_node = NodeId::new();
    let staged_ok = temp.path().join("edited.txt");
    std::fs::write(&staged_ok, b"fresh-bytes").expect("write staged");
    let ok_sha = tgtrunk_fs::sha256_path(&staged_ok).expect("hash");
    ws.binding_store(bid)
        .upsert_synced_file(&FileEntry {
            node_id: sole_node,
            rel_path: RelPath::parse("edited.txt").expect("rel"),
            name: "edited.txt".to_owned(),
            size: 11,
            mtime: 1,
            sha256: ok_sha.clone(),
            msg_id: None,
            remote_file_id: None,
            device_id: DeviceId::new(),
        })
        .expect("seed file");

    let backend = CoordinatorDaemonBackend::new(
        temp.path().to_path_buf(),
        "0.1.0",
        Arc::clone(&ws),
        Arc::new(NoopAutostart),
        CancellationToken::new(),
    )
    .with_mount_provider(None);

    // Single-node DeleteVirtualPath stages into the 2.5s coalescer without failing synchronously.
    let del = backend
        .handle_command(DaemonCommand::DeleteVirtualPath {
            binding_id: bid,
            node_id: sole_node,
        })
        .await;
    assert_eq!(del, DaemonResponse::Ack);
    let flush = backend
        .flush_mount_writebacks(std::time::Instant::now() + std::time::Duration::from_secs(5))
        .expect("flush");
    assert_eq!(flush.actions.len(), 1);
    assert_eq!(flush.blocked_mass_deletes, []);

    // Cumulative 80 of 100 sequential Explorer deletes MUST trip the Mass-Delete Guard at flush.
    let ch2 = ChannelId::new(-100_910);
    ws.upsert_channel(&ChannelRecord {
        channel_id: ch2,
        title: "Bulk".to_owned(),
        checkpoint_msg_id: None,
        last_loro_vv: None,
        last_snapshot_edit_date: 0,
        last_seen_at: Some(1),
    })
    .expect("ch2");
    let bid2 = BindingId::new();
    ws.create_mount_only_binding(&SyncBinding {
        binding_id: bid2,
        channel_id: ch2,
        local_root: None,
        remote_prefix: None,
        sync_mode: SyncMode::OnDemand,
        delete_policy: DeletePolicy::Mirror,
        paused: false,
        created_at: 2,
    })
    .expect("bid2");
    let mut bulk_nodes = Vec::new();
    for i in 0..100 {
        let nid = NodeId::new();
        ws.binding_store(bid2)
            .upsert_synced_file(&FileEntry {
                node_id: nid,
                rel_path: RelPath::parse(&format!("bulk/f-{i}.txt")).expect("rel"),
                name: format!("f-{i}.txt"),
                size: 4,
                mtime: 1,
                sha256: ok_sha.clone(),
                msg_id: Some(tgtrunk_model::MessageId::new(i + 1)),
                remote_file_id: None,
                device_id: DeviceId::new(),
            })
            .expect("seed bulk");
        bulk_nodes.push(nid);
    }
    for nid in bulk_nodes.into_iter().take(80) {
        let resp = backend
            .handle_command(DaemonCommand::DeleteVirtualPath {
                binding_id: bid2,
                node_id: nid,
            })
            .await;
        assert_eq!(resp, DaemonResponse::Ack);
    }
    let bulk_flush = backend
        .flush_mount_writebacks(std::time::Instant::now() + std::time::Duration::from_secs(5))
        .expect("bulk flush");
    assert_eq!(bulk_flush.blocked_mass_deletes.len(), 1);
    assert_eq!(bulk_flush.blocked_mass_deletes[0].deletes.len(), 80);
    assert!(
        ws.binding_store(bid2)
            .list_pending_jobs()
            .expect("jobs")
            .is_empty(),
        "blocked deletes must not enqueue remote deletions before confirm"
    );
    let confirm = backend
        .handle_command(DaemonCommand::ConfirmBlockedDeletes { binding_id: bid2 })
        .await;
    assert_eq!(confirm, DaemonResponse::Ack);
    assert_eq!(
        ws.binding_store(bid2)
            .list_pending_jobs()
            .expect("confirmed jobs")
            .len(),
        80
    );

    // Dirty replay queues valid file and rejects >2000 MiB file into Error state.
    let huge_node = NodeId::new();
    ws.upsert_mount_node_state(&MountNodeState {
        binding_id: bid,
        node_id: sole_node,
        hydration_state: HydrationState::DirtyLocal,
        pinned_offline: false,
        staged_path: Some(staged_ok),
        staged_sha256: Some(ok_sha),
        staged_mtime: Some(10),
        size_bytes: 11,
        last_error: None,
        updated_at: 1,
    })
    .expect("seed dirty ok");
    ws.upsert_mount_node_state(&MountNodeState {
        binding_id: bid,
        node_id: huge_node,
        hydration_state: HydrationState::DirtyLocal,
        pinned_offline: false,
        staged_path: Some(temp.path().join("huge.bin")),
        staged_sha256: None,
        staged_mtime: None,
        size_bytes: 3 * 1024 * 1024 * 1024,
        last_error: None,
        updated_at: 2,
    })
    .expect("seed dirty huge");

    let replayed = backend.replay_dirty_mount_nodes(false).expect("replay");
    assert_eq!(replayed, 1);
    assert_eq!(
        ws.get_mount_node_state(bid, &huge_node)
            .expect("get huge")
            .expect("huge row")
            .hydration_state,
        HydrationState::Error
    );
    assert_eq!(
        ws.binding_store(bid)
            .list_pending_jobs()
            .expect("pending")
            .len(),
        2,
        "1 delete job from sole_node flush + 1 replayed upload job"
    );
}
