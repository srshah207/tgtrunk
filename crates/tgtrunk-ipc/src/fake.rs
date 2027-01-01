//! In-memory `SyncDaemonClient` fake gated under `test-support` for TUI, tray, and IPC contract tests.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tgtrunk_model::{
    AccountInfo, BindingDraft, BindingId, BindingStatus, BindingUpdate, BindingUpdateOutcome,
    CachedFileEntry, ChannelSummary, DaemonAuthStep, DaemonEvent, DaemonHandshake, DaemonHealth,
    DaemonProtocolVersion, DaemonStatus, DeletePolicy, DryRunPreview, FileEntry, NodeId, RelPath,
    SyncBinding, SyncDaemonClient, SyncMode, TgTrunkError, UiPreferences,
};
use tokio::sync::{RwLock, broadcast, mpsc};

#[derive(Debug)]
struct FakeState {
    daemon_version: String,
    bindings: Vec<BindingStatus>,
    cached_files: HashMap<BindingId, Vec<CachedFileEntry>>,
    remote_files: HashMap<BindingId, Vec<FileEntry>>,
    blocked_delete_paths: HashMap<BindingId, Vec<RelPath>>,
    dismissed_counts: Vec<(BindingId, usize)>,
    channels: Vec<ChannelSummary>,
    prefs: UiPreferences,
    autostart_enabled: bool,
    health: DaemonHealth,
    auth_step: DaemonAuthStep,
    account_info: Option<AccountInfo>,
    tdlib_cache_bytes: u64,
    shutdown_calls: usize,
    set_autostart_calls: Vec<bool>,
    sync_all_calls: usize,
    sync_all_user_calls: usize,
    sync_binding_calls: Vec<BindingId>,
    fetch_calls: Vec<(BindingId, NodeId)>,
    sign_out_calls: usize,
    preview_result: DryRunPreview,
    version_mismatch: Option<(String, String)>,
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            daemon_version: String::new(),
            bindings: Vec::new(),
            cached_files: HashMap::new(),
            remote_files: HashMap::new(),
            blocked_delete_paths: HashMap::new(),
            dismissed_counts: Vec::new(),
            channels: Vec::new(),
            prefs: UiPreferences::default(),
            autostart_enabled: true,
            health: DaemonHealth::Running,
            auth_step: DaemonAuthStep::Ready,
            account_info: None,
            tdlib_cache_bytes: 0,
            shutdown_calls: 0,
            set_autostart_calls: Vec::new(),
            sync_all_calls: 0,
            sync_all_user_calls: 0,
            sync_binding_calls: Vec::new(),
            fetch_calls: Vec::new(),
            sign_out_calls: 0,
            preview_result: DryRunPreview::default(),
            version_mismatch: None,
        }
    }
}

/// Thread-safe in-memory fake implementing `SyncDaemonClient` without `TDLib` or OS sockets.
#[derive(Clone)]
pub struct FakeDaemonClient {
    inner: Arc<RwLock<FakeState>>,
    events: broadcast::Sender<DaemonEvent>,
}

impl FakeDaemonClient {
    pub fn new(daemon_version: impl Into<String>) -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Arc::new(RwLock::new(FakeState {
                daemon_version: daemon_version.into(),
                autostart_enabled: true,
                health: DaemonHealth::Running,
                auth_step: DaemonAuthStep::Ready,
                ..Default::default()
            })),
            events,
        }
    }

    pub async fn emit_event(&self, event: DaemonEvent) {
        let _ = self.events.send(event);
    }

    pub async fn set_version_mismatch(&self, running: &str, expected: &str) {
        self.inner.write().await.version_mismatch = Some((running.to_owned(), expected.to_owned()));
    }

    pub async fn set_health(&self, health: DaemonHealth) {
        self.inner.write().await.health = health;
    }

    pub async fn set_auth_step(&self, auth_step: DaemonAuthStep) {
        self.inner.write().await.auth_step = auth_step;
    }

    pub async fn set_bindings(&self, bindings: Vec<BindingStatus>) {
        self.inner.write().await.bindings = bindings;
    }

    pub async fn set_cached_files(&self, binding_id: BindingId, files: Vec<CachedFileEntry>) {
        self.inner
            .write()
            .await
            .cached_files
            .insert(binding_id, files);
    }

    pub async fn set_preview(&self, preview: DryRunPreview) {
        self.inner.write().await.preview_result = preview;
    }

    pub async fn set_autostart_calls(&self) -> Vec<bool> {
        self.inner.read().await.set_autostart_calls.clone()
    }

    pub async fn shutdown_calls(&self) -> usize {
        self.inner.read().await.shutdown_calls
    }

    pub async fn sign_out_calls(&self) -> usize {
        self.inner.read().await.sign_out_calls
    }

    pub async fn sync_all_calls(&self) -> usize {
        self.inner.read().await.sync_all_calls
    }
}

#[async_trait]
impl SyncDaemonClient for FakeDaemonClient {
    async fn handshake(&self) -> Result<DaemonHandshake, TgTrunkError> {
        let st = self.inner.read().await;
        if let Some((running, expected)) = &st.version_mismatch {
            return Err(TgTrunkError::DaemonVersionMismatch {
                running: running.clone(),
                expected: expected.clone(),
            });
        }
        Ok(DaemonHandshake {
            protocol_version: DaemonProtocolVersion::CURRENT,
            daemon_version: st.daemon_version.clone(),
            pid: std::process::id(),
        })
    }

    async fn status(&self) -> Result<DaemonStatus, TgTrunkError> {
        let st = self.inner.read().await;
        Ok(DaemonStatus {
            protocol_version: DaemonProtocolVersion::CURRENT,
            daemon_version: st.daemon_version.clone(),
            pid: std::process::id(),
            health: st.health,
            auth_step: st.auth_step,
            autostart_enabled: st.autostart_enabled,
            account_info: st.account_info.clone(),
            bindings_count: st.bindings.len(),
            active_transfers: st.bindings.iter().map(|b| b.active_transfers).sum(),
            paused_deletes_total: st.bindings.iter().map(|b| b.blocked_deletes).sum(),
            tdlib_cache_bytes: st.tdlib_cache_bytes,
            flood_wait_secs: None,
        })
    }

    async fn list_bindings(&self) -> Result<Vec<BindingStatus>, TgTrunkError> {
        Ok(self.inner.read().await.bindings.clone())
    }

    async fn list_cached_files_page(
        &self,
        binding_id: BindingId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<tgtrunk_model::CachedFilePage, TgTrunkError> {
        let all = self
            .inner
            .read()
            .await
            .cached_files
            .get(&binding_id)
            .cloned()
            .unwrap_or_default();
        let page_size = usize::try_from(limit.max(1)).unwrap_or(500);
        let start = cursor
            .as_deref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0)
            .min(all.len());
        let end = start.saturating_add(page_size).min(all.len());
        let next_cursor = (end < all.len()).then(|| end.to_string());
        Ok(tgtrunk_model::CachedFilePage {
            entries: all[start..end].to_vec(),
            next_cursor,
        })
    }

    async fn list_dismissed_counts(&self) -> Result<Vec<(BindingId, usize)>, TgTrunkError> {
        Ok(self.inner.read().await.dismissed_counts.clone())
    }

    async fn get_ui_preferences(&self) -> Result<UiPreferences, TgTrunkError> {
        Ok(self.inner.read().await.prefs.clone())
    }

    async fn subscribe_events(&self) -> Result<mpsc::Receiver<DaemonEvent>, TgTrunkError> {
        let mut rx = self.events.subscribe();
        let (tx, out_rx) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if tx.send(ev).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if tx.send(DaemonEvent::ResyncRequired).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(out_rx)
    }

    async fn sync_all(&self) -> Result<(), TgTrunkError> {
        self.inner.write().await.sync_all_calls += 1;
        Ok(())
    }

    async fn sync_all_user_requested(&self) -> Result<(), TgTrunkError> {
        self.inner.write().await.sync_all_user_calls += 1;
        Ok(())
    }

    async fn sync_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        self.inner.write().await.sync_binding_calls.push(binding_id);
        Ok(())
    }

    async fn fetch_node(&self, binding_id: BindingId, node_id: NodeId) -> Result<(), TgTrunkError> {
        self.inner
            .write()
            .await
            .fetch_calls
            .push((binding_id, node_id));
        Ok(())
    }

    async fn pin_node(
        &self,
        _binding_id: BindingId,
        _node_id: NodeId,
        _pinned: bool,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn dehydrate_node(
        &self,
        _binding_id: BindingId,
        _node_id: NodeId,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn rename_virtual_path(
        &self,
        _from_binding: BindingId,
        _to_binding: BindingId,
        _node_id: NodeId,
        _new_rel_path: tgtrunk_model::RelPath,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn delete_virtual_path(
        &self,
        _binding_id: BindingId,
        _node_id: NodeId,
    ) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn confirm_blocked_deletes(&self, _binding_id: BindingId) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn set_paused(&self, binding_id: BindingId, paused: bool) -> Result<(), TgTrunkError> {
        let mut st = self.inner.write().await;
        if let Some(b) = st
            .bindings
            .iter_mut()
            .find(|s| s.binding.binding_id == binding_id)
        {
            b.binding.paused = paused;
        }
        Ok(())
    }

    async fn set_all_paused(&self, paused: bool) -> Result<(), TgTrunkError> {
        let mut st = self.inner.write().await;
        for b in &mut st.bindings {
            b.binding.paused = paused;
        }
        Ok(())
    }

    async fn preview_binding(&self, _draft: BindingDraft) -> Result<DryRunPreview, TgTrunkError> {
        Ok(self.inner.read().await.preview_result.clone())
    }

    async fn create_binding(&self, draft: BindingDraft) -> Result<SyncBinding, TgTrunkError> {
        let binding = SyncBinding {
            binding_id: BindingId::new(),
            channel_id: draft.channel_id,
            local_root: draft.local_root,
            remote_prefix: draft.remote_prefix,
            sync_mode: draft.mode,
            delete_policy: draft.delete_policy,
            paused: false,
            created_at: 0,
        };
        let mut st = self.inner.write().await;
        st.bindings.push(BindingStatus {
            binding: binding.clone(),
            channel_title: draft.channel_title,
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 0,
            sync_in_flight: false,
            flood_wait_secs: None,
        });
        Ok(binding)
    }

    async fn update_binding_rules(
        &self,
        binding_id: BindingId,
        mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<(), TgTrunkError> {
        let mut st = self.inner.write().await;
        if let Some(b) = st
            .bindings
            .iter_mut()
            .find(|s| s.binding.binding_id == binding_id)
        {
            b.binding.sync_mode = mode;
            b.binding.delete_policy = delete_policy;
        }
        Ok(())
    }

    async fn update_binding(
        &self,
        update: BindingUpdate,
    ) -> Result<BindingUpdateOutcome, TgTrunkError> {
        let mut st = self.inner.write().await;
        let Some(status) = st
            .bindings
            .iter_mut()
            .find(|s| s.binding.binding_id == update.binding_id)
        else {
            return Err(TgTrunkError::NotFound("binding not found".to_owned()));
        };
        let prefix_changed = status.binding.remote_prefix != update.remote_prefix;
        let switched_to_mirror =
            status.binding.sync_mode == SyncMode::OnDemand && update.sync_mode == SyncMode::Mirror;
        status.binding.sync_mode = update.sync_mode;
        status.binding.delete_policy = update.delete_policy;
        status.binding.remote_prefix = update.remote_prefix;
        Ok(BindingUpdateOutcome {
            binding: status.binding.clone(),
            prefix_changed,
            switched_to_mirror,
            eviction: None,
        })
    }

    async fn list_remote_files(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<FileEntry>, TgTrunkError> {
        Ok(self
            .inner
            .read()
            .await
            .remote_files
            .get(&binding_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn list_blocked_delete_paths(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<RelPath>, TgTrunkError> {
        Ok(self
            .inner
            .read()
            .await
            .blocked_delete_paths
            .get(&binding_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn resync_dismissed(&self, _binding_id: BindingId) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn remove_binding(&self, binding_id: BindingId) -> Result<bool, TgTrunkError> {
        let mut st = self.inner.write().await;
        let before = st.bindings.len();
        st.bindings.retain(|b| b.binding.binding_id != binding_id);
        Ok(st.bindings.len() != before)
    }

    async fn create_channel(&self, title: &str) -> Result<ChannelSummary, TgTrunkError> {
        let mut st = self.inner.write().await;
        let id = tgtrunk_model::ChannelId::new(-(100_000 + st.channels.len() as i64));
        let summary = ChannelSummary {
            id,
            title: title.to_owned(),
        };
        st.channels.push(summary.clone());
        Ok(summary)
    }

    async fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<(), TgTrunkError> {
        self.inner.write().await.prefs = prefs.clone();
        Ok(())
    }

    async fn set_autostart(&self, enabled: bool) -> Result<bool, TgTrunkError> {
        let mut st = self.inner.write().await;
        st.autostart_enabled = enabled;
        st.prefs.start_at_login = enabled;
        st.set_autostart_calls.push(enabled);
        Ok(enabled)
    }

    async fn clear_cache(&self) -> Result<u64, TgTrunkError> {
        let mut st = self.inner.write().await;
        st.tdlib_cache_bytes = 0;
        Ok(0)
    }

    async fn onboarding_submit_credentials(
        &self,
        _api_id: i32,
        _api_hash: &str,
    ) -> Result<(), TgTrunkError> {
        self.inner.write().await.auth_step = DaemonAuthStep::WaitPhone;
        Ok(())
    }

    async fn onboarding_submit_phone(&self, _phone: &str) -> Result<(), TgTrunkError> {
        self.inner.write().await.auth_step = DaemonAuthStep::WaitCode;
        Ok(())
    }

    async fn onboarding_submit_code(&self, _code: &str) -> Result<(), TgTrunkError> {
        self.inner.write().await.auth_step = DaemonAuthStep::Ready;
        Ok(())
    }

    async fn onboarding_submit_password(&self, _password: &str) -> Result<(), TgTrunkError> {
        self.inner.write().await.auth_step = DaemonAuthStep::Ready;
        Ok(())
    }

    async fn list_telegram_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
        Ok(self.inner.read().await.channels.clone())
    }

    async fn sign_out(&self) -> Result<(), TgTrunkError> {
        let mut st = self.inner.write().await;
        st.sign_out_calls += 1;
        st.account_info = None;
        st.auth_step = DaemonAuthStep::WaitPhone;
        Ok(())
    }

    async fn shutdown_for_update(&self) -> Result<(), TgTrunkError> {
        self.inner.write().await.shutdown_calls += 1;
        let _ = self.events.send(DaemonEvent::ShuttingDown);
        Ok(())
    }
}
