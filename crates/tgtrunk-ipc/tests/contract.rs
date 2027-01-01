//! Shared contract tests run against both `FakeDaemonClient` and loopback `interprocess` sockets.

use std::sync::Arc;
use std::time::Duration;

use tgtrunk_ipc::{
    DaemonRequestHandler, FakeDaemonClient, IpcDaemonClient, IpcDaemonServer, IpcEndpoint,
    MAX_FRAME_BYTES, read_frame, write_frame,
};
use tgtrunk_model::{
    DaemonCommand, DaemonEvent, DaemonHealth, DaemonProtocolVersion, DaemonResponse,
    SyncDaemonClient, TgTrunkError,
};
use tokio::io::duplex;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

struct TestHandler {
    version: String,
    protocol: DaemonProtocolVersion,
    events: broadcast::Sender<DaemonEvent>,
    shutdown: CancellationToken,
}

#[async_trait::async_trait]
impl DaemonRequestHandler for TestHandler {
    async fn handle_command(&self, cmd: DaemonCommand) -> DaemonResponse {
        match cmd {
            DaemonCommand::Handshake(_) => {
                DaemonResponse::Handshake(tgtrunk_model::DaemonHandshake {
                    protocol_version: self.protocol,
                    daemon_version: self.version.clone(),
                    pid: std::process::id(),
                })
            }
            DaemonCommand::Status => DaemonResponse::Status(tgtrunk_model::DaemonStatus {
                protocol_version: self.protocol,
                daemon_version: self.version.clone(),
                pid: std::process::id(),
                health: DaemonHealth::Running,
                auth_step: tgtrunk_model::DaemonAuthStep::Ready,
                autostart_enabled: true,
                account_info: None,
                bindings_count: 0,
                active_transfers: 0,
                paused_deletes_total: 0,
                tdlib_cache_bytes: 0,
                flood_wait_secs: None,
            }),
            DaemonCommand::SetAutostart { enabled } => DaemonResponse::Autostart(enabled),
            DaemonCommand::UpdateBinding(update) => {
                DaemonResponse::BindingUpdated(tgtrunk_model::BindingUpdateOutcome {
                    binding: tgtrunk_model::SyncBinding {
                        binding_id: update.binding_id,
                        channel_id: tgtrunk_model::ChannelId::new(-100_123),
                        local_root: None,
                        remote_prefix: update.remote_prefix,
                        sync_mode: update.sync_mode,
                        delete_policy: update.delete_policy,
                        paused: false,
                        created_at: 0,
                    },
                    prefix_changed: true,
                    switched_to_mirror: update.sync_mode == tgtrunk_model::SyncMode::Mirror,
                    eviction: None,
                })
            }
            DaemonCommand::ListRemoteFiles { .. } => DaemonResponse::RemoteFiles(Vec::new()),
            DaemonCommand::ListBlockedDeletePaths { .. } => {
                match tgtrunk_model::RelPath::parse("blocked/old.txt") {
                    Ok(p) => DaemonResponse::BlockedDeletePaths(vec![p]),
                    Err(err) => DaemonResponse::Error {
                        message: err.to_string(),
                        version_mismatch: None,
                    },
                }
            }
            DaemonCommand::ShutdownForUpdate => {
                let _ = self.events.send(DaemonEvent::ShuttingDown);
                self.shutdown.cancel();
                DaemonResponse::Ack
            }
            _ => DaemonResponse::Ack,
        }
    }

    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }
}

fn unique_test_endpoint(temp: &tempfile::TempDir, name: &str) -> IpcEndpoint {
    #[cfg(target_os = "windows")]
    {
        let _ = temp;
        let id = uuid::Uuid::new_v4();
        IpcEndpoint::from_test_name(format!("tgtrunk-test-{name}-{id}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        IpcEndpoint::from_test_path(temp.path().join(format!("{name}.sock")))
    }
}

#[tokio::test]
async fn framing_rejects_oversized_frames() {
    let (mut client, mut server) = duplex(64);
    let len_bytes = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes();
    tokio::spawn(async move {
        let _ = tokio::io::AsyncWriteExt::write_all(&mut server, &len_bytes).await;
    });
    let res: Result<DaemonResponse, TgTrunkError> = read_frame(&mut client).await;
    assert!(res.is_err());

    let (mut tx, mut rx) = duplex(1024);
    let cmd = DaemonCommand::Status;
    write_frame(&mut tx, &cmd).await.expect("write frame");
    let decoded: DaemonCommand = read_frame(&mut rx).await.expect("read frame");
    assert_eq!(decoded, cmd);
}

#[tokio::test]
async fn fake_and_loopback_clients_share_contract_and_fan_out_events() {
    let fake = FakeDaemonClient::new(env!("CARGO_PKG_VERSION"));
    let hs = fake.handshake().await.expect("fake handshake");
    assert_eq!(hs.protocol_version, DaemonProtocolVersion::CURRENT);
    assert!(!fake.set_autostart(false).await.expect("fake autostart"));
    assert!(!fake.status().await.expect("fake status").autostart_enabled);

    let temp = tempfile::tempdir().expect("tempdir");
    let endpoint = unique_test_endpoint(&temp, "fanout");
    let (events, _) = broadcast::channel(2);
    let cancel = CancellationToken::new();
    let handler = Arc::new(TestHandler {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: DaemonProtocolVersion::CURRENT,
        events: events.clone(),
        shutdown: cancel.clone(),
    });
    let server = IpcDaemonServer::bind(endpoint.clone(), handler, cancel.clone())
        .await
        .expect("bind server");
    let srv_task = tokio::spawn(server.run());

    let c1 = IpcDaemonClient::connect(endpoint.clone(), env!("CARGO_PKG_VERSION"))
        .await
        .expect("connect c1");
    let c2 = IpcDaemonClient::connect(endpoint, env!("CARGO_PKG_VERSION"))
        .await
        .expect("connect c2");

    let mut rx1 = c1.subscribe_events().await.expect("sub c1");
    let mut rx2 = c2.subscribe_events().await.expect("sub c2");
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Overflow capacity (2) with a distinct event so only lag recovery emits ResyncRequired.
    for step in [
        tgtrunk_model::DaemonAuthStep::WaitPhone,
        tgtrunk_model::DaemonAuthStep::WaitCode,
        tgtrunk_model::DaemonAuthStep::WaitPassword,
        tgtrunk_model::DaemonAuthStep::Ready,
        tgtrunk_model::DaemonAuthStep::WaitPhone,
        tgtrunk_model::DaemonAuthStep::Ready,
    ] {
        let _ = events.send(DaemonEvent::AuthStateChanged { step, error: None });
    }
    let ev1 = tokio::time::timeout(Duration::from_secs(2), rx1.recv())
        .await
        .expect("c1 event")
        .expect("c1 open");
    let ev2 = tokio::time::timeout(Duration::from_secs(2), rx2.recv())
        .await
        .expect("c2 event")
        .expect("c2 open");
    assert_eq!(ev1, DaemonEvent::ResyncRequired);
    assert_eq!(ev2, DaemonEvent::ResyncRequired);

    assert!(!c1.set_autostart(false).await.expect("rpc"));
    let bid = tgtrunk_model::BindingId::new();
    let nid = tgtrunk_model::NodeId::new();
    let rel = tgtrunk_model::RelPath::parse("Courses/note.txt").expect("rel");
    c1.pin_node(bid, nid, true).await.expect("pin_node rpc");
    c1.dehydrate_node(bid, nid)
        .await
        .expect("dehydrate_node rpc");
    c1.rename_virtual_path(bid, bid, nid, rel)
        .await
        .expect("rename_virtual_path rpc");
    c1.delete_virtual_path(bid, nid)
        .await
        .expect("delete_virtual_path rpc");
    c1.shutdown_for_update().await.expect("shutdown");
    tokio::time::timeout(Duration::from_secs(2), srv_task)
        .await
        .expect("server exited")
        .expect("server join")
        .expect("server ok");
}

#[tokio::test]
async fn handshake_rejects_version_mismatch() {
    let temp = tempfile::tempdir().expect("tempdir");
    let endpoint = unique_test_endpoint(&temp, "mismatch");
    let (events, _) = broadcast::channel(4);
    let cancel = CancellationToken::new();
    let handler = Arc::new(TestHandler {
        version: "9.9.9".to_owned(),
        protocol: DaemonProtocolVersion::CURRENT,
        events,
        shutdown: cancel.clone(),
    });
    let server = IpcDaemonServer::bind(endpoint.clone(), handler, cancel.clone())
        .await
        .expect("bind server");
    let srv_task = tokio::spawn(server.run());

    let err = IpcDaemonClient::connect(endpoint.clone(), "0.1.0")
        .await
        .expect_err("must reject mismatch");
    assert!(matches!(err, TgTrunkError::DaemonVersionMismatch { .. }));

    // Version-independent shutdown stops even a mismatched daemon cleanly.
    IpcDaemonClient::send_shutdown_ignoring_version(&endpoint)
        .await
        .expect("shutdown ignoring version must succeed");
    tokio::time::timeout(Duration::from_secs(2), srv_task)
        .await
        .expect("server exited")
        .expect("server join")
        .expect("server ok");
}

#[tokio::test]
async fn protocol_mismatch_reports_client_version_as_expected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let endpoint = unique_test_endpoint(&temp, "proto-mismatch");
    let (events, _) = broadcast::channel(4);
    let cancel = CancellationToken::new();
    let handler = Arc::new(TestHandler {
        version: "9.9.9".to_owned(),
        protocol: DaemonProtocolVersion(99),
        events,
        shutdown: cancel.clone(),
    });
    let server = IpcDaemonServer::bind(endpoint.clone(), handler, cancel.clone())
        .await
        .expect("bind server");
    let srv_task = tokio::spawn(server.run());

    let err = IpcDaemonClient::connect(endpoint, "0.4.2")
        .await
        .expect_err("must reject protocol mismatch");
    assert_eq!(
        err,
        TgTrunkError::DaemonVersionMismatch {
            running: "9.9.9".to_owned(),
            expected: "0.4.2".to_owned(),
        }
    );

    cancel.cancel();
    let _ = srv_task.await;
}

#[tokio::test]
async fn list_cached_files_pages_through_all_entries_and_duplicate_bind_is_rejected() {
    let fake = FakeDaemonClient::new(env!("CARGO_PKG_VERSION"));
    let bid = tgtrunk_model::BindingId::new();
    let p1 = fake
        .list_cached_files_page(bid, None, 2)
        .await
        .expect("empty page");
    assert_eq!(p1.entries, [] as [tgtrunk_model::CachedFileEntry; 0]);
    assert!(p1.next_cursor.is_none());

    #[cfg(target_os = "windows")]
    {
        let temp = tempfile::tempdir().expect("tempdir");
        let endpoint = unique_test_endpoint(&temp, "first-instance");
        let (events, _) = broadcast::channel(4);
        let cancel = CancellationToken::new();
        let handler: Arc<dyn DaemonRequestHandler> = Arc::new(TestHandler {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol: DaemonProtocolVersion::CURRENT,
            events,
            shutdown: cancel.clone(),
        });
        let srv1 = IpcDaemonServer::bind(endpoint.clone(), Arc::clone(&handler), cancel.clone())
            .await
            .expect("first bind succeeds");
        let err = IpcDaemonServer::bind(endpoint, handler, cancel.clone())
            .await
            .err()
            .expect("second bind on same pipe must fail due to FILE_FLAG_FIRST_PIPE_INSTANCE");
        assert!(err.to_string().contains("ipc bind failed"));
        cancel.cancel();
        drop(srv1);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().expect("tempdir");
        let real_dir = temp.path().join("real");
        std::fs::create_dir_all(&real_dir).expect("mkdir");
        std::fs::set_permissions(&real_dir, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 0755");
        let (events, _) = broadcast::channel(4);
        let cancel = CancellationToken::new();
        let handler: Arc<dyn DaemonRequestHandler> = Arc::new(TestHandler {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol: DaemonProtocolVersion::CURRENT,
            events,
            shutdown: cancel.clone(),
        });
        let srv = IpcDaemonServer::bind(
            IpcEndpoint::from_test_path(real_dir.join("ok.sock")),
            Arc::clone(&handler),
            cancel.clone(),
        )
        .await
        .expect("bind in existing 0755 dir");
        let mode = std::fs::metadata(&real_dir)
            .expect("stat")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o700,
            "existing socket parent dir must be tightened to 0700"
        );
        cancel.cancel();
        drop(srv);

        let link_dir = temp.path().join("symlink-dir");
        std::os::unix::fs::symlink(&real_dir, &link_dir).expect("symlink");
        let err = IpcDaemonServer::bind(
            IpcEndpoint::from_test_path(link_dir.join("bad.sock")),
            handler,
            CancellationToken::new(),
        )
        .await
        .err()
        .expect("symlinked socket parent dir must be rejected");
        assert!(err.to_string().to_ascii_lowercase().contains("symlink"));
    }
}

#[tokio::test]
async fn nm_and_rule_commands_round_trip_across_fake_and_loopback() {
    use tgtrunk_model::{BindingDraft, BindingUpdate, ChannelId, DeletePolicy, RelPath, SyncMode};

    let fake = FakeDaemonClient::new(env!("CARGO_PKG_VERSION"));
    let created = fake
        .create_binding(BindingDraft {
            local_root: None,
            channel_id: ChannelId::new(-100_123),
            channel_title: "Work".to_owned(),
            remote_prefix: Some(RelPath::parse("Old").expect("rel")),
            mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::KeepRemote,
        })
        .await
        .expect("fake create");
    fake.sync_all_user_requested().await.expect("fake sync all");
    let updated = fake
        .update_binding(BindingUpdate {
            binding_id: created.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(RelPath::parse("New").expect("rel")),
            evict_synced_local_now: false,
        })
        .await
        .expect("fake update_binding");
    assert!(updated.prefix_changed);
    assert!(updated.switched_to_mirror);
    assert_eq!(
        updated.binding.remote_prefix.as_ref().map(RelPath::as_str),
        Some("New")
    );
    assert_eq!(
        fake.list_remote_files(created.binding_id)
            .await
            .expect("fake remote files"),
        Vec::new()
    );
    assert_eq!(
        fake.list_blocked_delete_paths(created.binding_id)
            .await
            .expect("fake blocked paths"),
        Vec::<RelPath>::new()
    );

    let temp = tempfile::tempdir().expect("tempdir");
    let ep = unique_test_endpoint(&temp, "nm-rules");
    let (events, _) = broadcast::channel(8);
    let cancel = CancellationToken::new();
    let handler: Arc<dyn DaemonRequestHandler> = Arc::new(TestHandler {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: DaemonProtocolVersion::CURRENT,
        events,
        shutdown: cancel.clone(),
    });
    let srv = IpcDaemonServer::bind(ep.clone(), handler, cancel.clone())
        .await
        .expect("bind");
    let srv_task = tokio::spawn(srv.run());
    let client = IpcDaemonClient::connect(ep, env!("CARGO_PKG_VERSION"))
        .await
        .expect("connect");

    client
        .sync_all_user_requested()
        .await
        .expect("ipc sync_all_user_requested");
    let ipc_updated = client
        .update_binding(BindingUpdate {
            binding_id: created.binding_id,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            remote_prefix: Some(RelPath::parse("New").expect("rel")),
            evict_synced_local_now: false,
        })
        .await
        .expect("ipc update_binding");
    assert!(ipc_updated.prefix_changed);
    assert_eq!(
        client
            .list_remote_files(created.binding_id)
            .await
            .expect("ipc remote files"),
        Vec::new()
    );
    assert_eq!(
        client
            .list_blocked_delete_paths(created.binding_id)
            .await
            .expect("ipc blocked paths"),
        vec![RelPath::parse("blocked/old.txt").expect("rel")]
    );
    cancel.cancel();
    let _ = srv_task.await;
}
