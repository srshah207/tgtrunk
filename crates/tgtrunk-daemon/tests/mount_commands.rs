//! Integration tests for `CoordinatorDaemonBackend` virtual-mount IPC commands (`M3.5a`).

use std::sync::Arc;

use tgtrunk_daemon::{AutoStartRegistrar, CoordinatorDaemonBackend};
use tgtrunk_ipc::DaemonRequestHandler;
use tgtrunk_model::{
    BindingId, ChannelId, ChannelRecord, DaemonCommand, DaemonResponse, DeletePolicy, DeviceId,
    FileEntry, HydrationState, MountBindingRecord, MountNodeState, NodeId, RelPath, Sha256Hex,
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
        ws.create_mount_only_binding(&MountBindingRecord {
            binding_id: bid,
            channel_id: ch,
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
    match rename_same {
        DaemonResponse::Error { message, .. } => assert!(
            message.contains("M3.5b"),
            "expected honest M3.5b deferral instead of fake Ack, got: {message}"
        ),
        other => panic!("expected Error for unimplemented live rename, got: {other:?}"),
    }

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
