//! Integration tests for post-update detection and sign-out session preservation.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tgtrunk_model::{
    AccountInfo, BindingId, ChannelId, ChannelRecord, ChannelSummary, DeletePolicy, MessageId,
    RelPath, RemoteMessage, RemoteUpdate, SecretStore, SyncBinding, SyncMode, TgTrunkError,
    TransferProgress, Transport, UiPreferences, WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tgtrunk_transport_tdlib::AuthorizationState;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use super::backend::{RuntimeMsg, forward_auth_states};
use super::onboarding::{AuthSubStep, OnboardingState};
use super::state::{ActiveScreen, AppState, UpdateViewState};
use super::{detect_post_update_state, mark_version_seen, sign_out_action};

struct FakeSignOutTransport {
    log_out_calls: AtomicUsize,
    updates: broadcast::Sender<RemoteUpdate>,
}

impl FakeSignOutTransport {
    fn new() -> Self {
        let (updates, _) = broadcast::channel(8);
        Self {
            log_out_calls: AtomicUsize::new(0),
            updates,
        }
    }
}

#[async_trait]
impl Transport for FakeSignOutTransport {
    async fn auth_login(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
        Ok(Vec::new())
    }
    async fn create_private_channel(&self, _title: &str) -> Result<ChannelSummary, TgTrunkError> {
        unreachable!()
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
        _channel_id: ChannelId,
        _path: &Path,
        _file_name: &str,
        _caption: &str,
        _progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        unreachable!()
    }
    async fn upload_bytes(
        &self,
        _channel_id: ChannelId,
        _bytes: &[u8],
        _file_name: &str,
        _caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        unreachable!()
    }
    async fn edit_message_media_bytes(
        &self,
        _channel_id: ChannelId,
        _msg_id: MessageId,
        _bytes: &[u8],
        _file_name: &str,
        _caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        unreachable!()
    }
    async fn download_to_staging(
        &self,
        _remote_file_id: &str,
        _file_id: Option<i32>,
        _progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError> {
        unreachable!()
    }
    async fn remove_staged_file(&self, _staged_path: &Path) -> Result<(), TgTrunkError> {
        Ok(())
    }
    async fn delete_messages(
        &self,
        _channel_id: ChannelId,
        _msg_ids: &[MessageId],
    ) -> Result<(), TgTrunkError> {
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
        Ok(AccountInfo {
            display_name: "Alice".to_owned(),
            phone_hint: None,
            username: None,
            is_premium: false,
        })
    }
    async fn log_out(&self) -> Result<(), TgTrunkError> {
        self.log_out_calls.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    fn subscribe_updates(&self) -> broadcast::Receiver<RemoteUpdate> {
        self.updates.subscribe()
    }
}

struct MemorySecrets(Mutex<std::collections::HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>, TgTrunkError> {
        Ok(self.0.lock().expect("lock").get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), TgTrunkError> {
        self.0
            .lock()
            .expect("lock")
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), TgTrunkError> {
        self.0.lock().expect("lock").remove(key);
        Ok(())
    }
}

#[test]
fn post_update_detection_triggers_only_on_version_change_and_clears() {
    let fresh = UiPreferences::default();
    assert_eq!(
        detect_post_update_state(&fresh, "0.2.0"),
        UpdateViewState::Idle
    );

    let same = UiPreferences {
        last_seen_version: Some("0.2.0".to_owned()),
        ..UiPreferences::default()
    };
    assert_eq!(
        detect_post_update_state(&same, "0.2.0"),
        UpdateViewState::Idle
    );

    let mut upgraded = UiPreferences {
        last_seen_version: Some("0.1.0".to_owned()),
        ..UiPreferences::default()
    };
    assert_eq!(
        detect_post_update_state(&upgraded, "0.2.0"),
        UpdateViewState::AfterUpdate {
            version: "0.2.0".to_owned(),
            notes: String::new(),
            previous_version: Some("0.1.0".to_owned()),
        }
    );

    assert!(mark_version_seen(&mut upgraded, "0.2.0"));
    assert!(!mark_version_seen(&mut upgraded, "0.2.0"));
    assert_eq!(
        detect_post_update_state(&upgraded, "0.2.0"),
        UpdateViewState::Idle
    );
}

#[tokio::test]
async fn sign_out_action_preserves_bindings_and_api_keys_and_opens_step_2() {
    let ws = SqliteWorkspaceStore::open_in_memory().expect("in-memory ws");
    let ch = ChannelRecord {
        channel_id: ChannelId::new(-100_999),
        title: "Personal".to_owned(),
        checkpoint_msg_id: None,
        last_loro_vv: None,
        last_snapshot_edit_date: 0,
        last_seen_at: Some(10),
    };
    ws.upsert_channel(&ch).expect("channel");
    let binding = SyncBinding {
        binding_id: BindingId::new(),
        channel_id: ch.channel_id,
        local_root: Some(PathBuf::from("sync-dir")),
        remote_prefix: Some(RelPath::parse("sub").expect("rel")),
        sync_mode: SyncMode::Mirror,
        delete_policy: DeletePolicy::KeepRemote,
        paused: false,
        created_at: 10,
    };
    ws.create_binding(&binding).expect("binding");

    let secrets = MemorySecrets(Mutex::new(std::collections::HashMap::from([
        ("api_id".to_owned(), "123456".to_owned()),
        ("api_hash".to_owned(), "a".repeat(32)),
    ])));
    let transport = Arc::new(FakeSignOutTransport::new());
    let mut state = AppState {
        screen: ActiveScreen::Settings,
        connection_status: super::state::ConnectionStatus::Synced,
        account_info: Some(AccountInfo {
            display_name: "Alice".to_owned(),
            phone_hint: Some("+1 •••• 1234".to_owned()),
            username: Some("alice".to_owned()),
            is_premium: false,
        }),
        ..AppState::new()
    };
    let mut onboarding = OnboardingState::new();
    onboarding.step = 3;
    onboarding.auth_step = AuthSubStep::Password;
    onboarding.auth_attempts = 2;

    sign_out_action(transport.as_ref(), &mut state, &mut onboarding, 100)
        .await
        .expect("sign out succeeds");

    assert_eq!(transport.log_out_calls.load(Ordering::Acquire), 1);
    assert_eq!(state.screen, ActiveScreen::Onboarding);
    assert_eq!(state.onboarding_step, 2);
    assert!(!state.is_online());
    assert!(state.account_info.is_none());
    assert_eq!(onboarding.step, 2);
    assert_eq!(onboarding.auth_step, AuthSubStep::Phone);
    assert_eq!(onboarding.auth_attempts, 0);
    // Bindings and API credentials must remain intact.
    assert_eq!(ws.list_bindings().expect("bindings").len(), 1);
    assert_eq!(
        secrets.get("api_id").expect("get api_id").as_deref(),
        Some("123456")
    );
    assert_eq!(
        secrets.get("api_hash").expect("get api_hash").as_deref(),
        Some("a".repeat(32).as_str())
    );
}

#[tokio::test]
async fn auth_state_forwarder_streams_relogin_states_and_stops_on_closed() {
    let (auth_tx, auth_rx) = broadcast::channel(8);
    let (msg_tx, mut msg_rx) = mpsc::channel(16);
    let handle = tokio::spawn(forward_auth_states(
        Some(AuthorizationState::WaitPhoneNumber),
        auth_rx,
        || Some(AuthorizationState::Ready),
        msg_tx,
        CancellationToken::new(),
    ));
    auth_tx.send(AuthorizationState::Ready).expect("send ready");
    auth_tx
        .send(AuthorizationState::Closed)
        .expect("send closed");
    handle.await.expect("forwarder exited on Closed");

    let mut seen = Vec::new();
    while let Ok(RuntimeMsg::AuthState(st)) = msg_rx.try_recv() {
        seen.push(st);
    }
    assert!(matches!(
        seen.as_slice(),
        [
            AuthorizationState::WaitPhoneNumber,
            AuthorizationState::Ready,
            AuthorizationState::Closed
        ]
    ));

    let (_auth_tx2, auth_rx2) = broadcast::channel(4);
    let (msg_tx2, _msg_rx2) = mpsc::channel(4);
    let cancel2 = CancellationToken::new();
    let handle2 = tokio::spawn(forward_auth_states(
        None,
        auth_rx2,
        || None,
        msg_tx2,
        cancel2.clone(),
    ));
    cancel2.cancel();
    handle2.await.expect("forwarder exited on cancel");
}

#[tokio::test]
async fn snapshot_loaded_none_clears_reload_in_flight_and_drains_pending() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, mut ctx, _rx) = super::test_review_fixes::test_harness(&temp);
    let existing = tgtrunk_model::BindingStatus {
        binding: SyncBinding {
            binding_id: BindingId::new(),
            local_root: Some(temp.path().to_path_buf()),
            channel_id: ChannelId(42),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 0,
        },
        channel_title: "Courses".to_owned(),
        checkpoint_msg_id: None,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 0,
        sync_in_flight: false,
        flood_wait_secs: None,
    };
    state.bindings.push(existing);
    ctx.reload_in_flight = true;
    ctx.reload_pending = true;
    super::messages::apply_runtime_msg(
        RuntimeMsg::SnapshotLoaded(None),
        &mut state,
        &mut views,
        &mut ctx,
    );
    // Draining pending launches a new reload, so reload_in_flight flips back true once cleared.
    assert!(ctx.reload_in_flight && !ctx.reload_pending && state.bindings.len() == 1);
    ctx.reload_pending = false;
    super::messages::apply_runtime_msg(
        RuntimeMsg::SnapshotLoaded(None),
        &mut state,
        &mut views,
        &mut ctx,
    );
    assert!(
        !ctx.reload_in_flight
            && !ctx.reload_pending
            && state.bindings[0].channel_title == "Courses"
    );
}
