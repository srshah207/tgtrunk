//! Tokio local-socket client implementing `SyncDaemonClient` with handshake version guard.

use std::sync::Arc;

use async_trait::async_trait;
use interprocess::local_socket::tokio::Stream as TokioStream;
use interprocess::local_socket::traits::tokio::Stream as _;
use tgtrunk_model::{
    BindingDraft, BindingId, BindingStatus, BindingUpdate, BindingUpdateOutcome, CachedFilePage,
    ChannelSummary, DaemonCommand, DaemonEvent, DaemonHandshake, DaemonProtocolVersion,
    DaemonResponse, DaemonStatus, DeletePolicy, DryRunPreview, FileEntry, NodeId, RelPath,
    SyncBinding, SyncDaemonClient, SyncMode, TgTrunkError, UiPreferences,
};
use tokio::sync::{Mutex, mpsc};

use crate::endpoint::IpcEndpoint;
use crate::framing::{read_frame, write_frame};
use crate::server::{ConnectionRole, endpoint_to_name};

const EVENT_CHANNEL_CAPACITY: usize = 64;

/// Connected thin client speaking length-prefixed JSON to `tgtrunkd`.
#[derive(Clone)]
pub struct IpcDaemonClient {
    endpoint: IpcEndpoint,
    rpc: Arc<Mutex<TokioStream>>,
    handshake: DaemonHandshake,
}

impl std::fmt::Debug for IpcDaemonClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcDaemonClient")
            .field("endpoint", &self.endpoint)
            .field("handshake", &self.handshake)
            .finish_non_exhaustive()
    }
}

impl IpcDaemonClient {
    /// Connects to `endpoint`, sends `Handshake`, and rejects protocol or version mismatch.
    pub async fn connect(
        endpoint: IpcEndpoint,
        expected_version: &str,
    ) -> Result<Self, TgTrunkError> {
        let name = endpoint_to_name(&endpoint)?;
        let mut stream = TokioStream::connect(name).await.map_err(|err| {
            TgTrunkError::DaemonUnavailable(format!(
                "failed to connect to {}: {err}",
                endpoint.display_label()
            ))
        })?;
        write_frame(&mut stream, &ConnectionRole::Rpc).await?;
        let client_hs = DaemonHandshake {
            protocol_version: DaemonProtocolVersion::CURRENT,
            daemon_version: expected_version.to_owned(),
            pid: std::process::id(),
        };
        write_frame(&mut stream, &DaemonCommand::Handshake(client_hs)).await?;
        let response: DaemonResponse =
            tokio::time::timeout(std::time::Duration::from_secs(5), read_frame(&mut stream))
                .await
                .map_err(|_| {
                    TgTrunkError::DaemonUnavailable("ipc handshake timed out".to_owned())
                })??;
        let server_hs = match response {
            DaemonResponse::Handshake(hs) => hs,
            DaemonResponse::Error {
                version_mismatch: Some((running, expected)),
                ..
            } => {
                return Err(TgTrunkError::DaemonVersionMismatch { running, expected });
            }
            DaemonResponse::Error { message, .. } => {
                return Err(TgTrunkError::DaemonUnavailable(message));
            }
            other => {
                return Err(TgTrunkError::InvalidState(format!(
                    "unexpected handshake reply: {other:?}"
                )));
            }
        };
        if server_hs.protocol_version != DaemonProtocolVersion::CURRENT
            || server_hs.daemon_version != expected_version
        {
            return Err(TgTrunkError::DaemonVersionMismatch {
                running: server_hs.daemon_version,
                expected: expected_version.to_owned(),
            });
        }
        Ok(Self {
            endpoint,
            rpc: Arc::new(Mutex::new(stream)),
            handshake: server_hs,
        })
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Sends a version-independent shutdown request so upgrades/rollbacks can stop older daemons.
    pub async fn send_shutdown_ignoring_version(
        endpoint: &IpcEndpoint,
    ) -> Result<(), TgTrunkError> {
        let name = endpoint_to_name(endpoint)?;
        let mut stream = TokioStream::connect(name).await.map_err(|err| {
            TgTrunkError::DaemonUnavailable(format!(
                "failed to connect to {}: {err}",
                endpoint.display_label()
            ))
        })?;
        write_frame(&mut stream, &ConnectionRole::Shutdown).await?;
        let response: DaemonResponse =
            tokio::time::timeout(std::time::Duration::from_secs(5), read_frame(&mut stream))
                .await
                .map_err(|_| {
                    TgTrunkError::DaemonUnavailable("ipc handshake timed out".to_owned())
                })??;
        match response {
            DaemonResponse::Ack => Ok(()),
            DaemonResponse::Error { message, .. } => Err(TgTrunkError::InvalidState(message)),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn call(&self, cmd: DaemonCommand) -> Result<DaemonResponse, TgTrunkError> {
        let mut stream = self.rpc.lock().await;
        write_frame(&mut *stream, &cmd).await?;
        let response: DaemonResponse = read_frame(&mut *stream).await?;
        match response {
            DaemonResponse::Error {
                version_mismatch: Some((running, expected)),
                ..
            } => Err(TgTrunkError::DaemonVersionMismatch { running, expected }),
            DaemonResponse::Error { message, .. } => Err(TgTrunkError::InvalidState(message)),
            other => Ok(other),
        }
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "formats unexpected response variants concisely at match arms"
)]
fn unexpected(expected: &str, got: DaemonResponse) -> TgTrunkError {
    TgTrunkError::InvalidState(format!("expected {expected}, got {got:?}"))
}

#[async_trait]
impl SyncDaemonClient for IpcDaemonClient {
    async fn handshake(&self) -> Result<DaemonHandshake, TgTrunkError> {
        Ok(self.handshake.clone())
    }

    async fn status(&self) -> Result<DaemonStatus, TgTrunkError> {
        match self.call(DaemonCommand::Status).await? {
            DaemonResponse::Status(s) => Ok(s),
            other => Err(unexpected("Status", other)),
        }
    }

    async fn list_bindings(&self) -> Result<Vec<BindingStatus>, TgTrunkError> {
        match self.call(DaemonCommand::ListBindings).await? {
            DaemonResponse::Bindings(b) => Ok(b),
            other => Err(unexpected("Bindings", other)),
        }
    }

    async fn list_cached_files_page(
        &self,
        binding_id: BindingId,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<CachedFilePage, TgTrunkError> {
        match self
            .call(DaemonCommand::ListCachedFiles {
                binding_id,
                cursor,
                limit,
            })
            .await?
        {
            DaemonResponse::CachedFiles(page) => Ok(page),
            other => Err(unexpected("CachedFiles", other)),
        }
    }

    async fn list_dismissed_counts(&self) -> Result<Vec<(BindingId, usize)>, TgTrunkError> {
        match self.call(DaemonCommand::ListDismissedCounts).await? {
            DaemonResponse::DismissedCounts(counts) => Ok(counts),
            other => Err(unexpected("DismissedCounts", other)),
        }
    }

    async fn get_ui_preferences(&self) -> Result<UiPreferences, TgTrunkError> {
        match self.call(DaemonCommand::GetUiPreferences).await? {
            DaemonResponse::UiPreferences(prefs) => Ok(prefs),
            other => Err(unexpected("UiPreferences", other)),
        }
    }

    async fn subscribe_events(&self) -> Result<mpsc::Receiver<DaemonEvent>, TgTrunkError> {
        let name = endpoint_to_name(&self.endpoint)?;
        let mut stream = TokioStream::connect(name).await.map_err(|err| {
            TgTrunkError::DaemonUnavailable(format!("event stream connect failed: {err}"))
        })?;
        write_frame(&mut stream, &ConnectionRole::Events).await?;
        let client_hs = DaemonHandshake {
            protocol_version: DaemonProtocolVersion::CURRENT,
            daemon_version: self.handshake.daemon_version.clone(),
            pid: std::process::id(),
        };
        write_frame(&mut stream, &DaemonCommand::Handshake(client_hs)).await?;
        match read_frame::<_, DaemonResponse>(&mut stream).await? {
            DaemonResponse::Handshake(_) => {}
            DaemonResponse::Error {
                version_mismatch: Some((running, expected)),
                ..
            } => {
                return Err(TgTrunkError::DaemonVersionMismatch { running, expected });
            }
            DaemonResponse::Error { message, .. } => {
                return Err(TgTrunkError::DaemonUnavailable(message));
            }
            other => return Err(unexpected("Handshake", other)),
        }
        let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        tokio::spawn(async move {
            while let Ok(ev) = read_frame::<_, DaemonEvent>(&mut stream).await {
                if tx.send(ev).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn sync_all(&self) -> Result<(), TgTrunkError> {
        match self.call(DaemonCommand::SyncAll).await? {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn sync_all_user_requested(&self) -> Result<(), TgTrunkError> {
        match self.call(DaemonCommand::SyncAllUserRequested).await? {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn sync_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        match self.call(DaemonCommand::SyncBinding { binding_id }).await? {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn fetch_node(&self, binding_id: BindingId, node_id: NodeId) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::FetchNode {
                binding_id,
                node_id,
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn pin_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
        pinned: bool,
    ) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::PinNode {
                binding_id,
                node_id,
                pinned,
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn dehydrate_node(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::DehydrateNode {
                binding_id,
                node_id,
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn rename_virtual_path(
        &self,
        from_binding: BindingId,
        to_binding: BindingId,
        node_id: NodeId,
        new_rel_path: tgtrunk_model::RelPath,
    ) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::RenameVirtualPath {
                from_binding,
                to_binding,
                node_id,
                new_rel_path,
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn delete_virtual_path(
        &self,
        binding_id: BindingId,
        node_id: NodeId,
    ) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::DeleteVirtualPath {
                binding_id,
                node_id,
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn confirm_blocked_deletes(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::ConfirmBlockedDeletes { binding_id })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn set_paused(&self, binding_id: BindingId, paused: bool) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::SetPaused { binding_id, paused })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn set_all_paused(&self, paused: bool) -> Result<(), TgTrunkError> {
        match self.call(DaemonCommand::SetAllPaused { paused }).await? {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn preview_binding(&self, draft: BindingDraft) -> Result<DryRunPreview, TgTrunkError> {
        match self.call(DaemonCommand::PreviewBinding(draft)).await? {
            DaemonResponse::Preview(p) => Ok(p),
            other => Err(unexpected("Preview", other)),
        }
    }

    async fn create_binding(&self, draft: BindingDraft) -> Result<SyncBinding, TgTrunkError> {
        match self.call(DaemonCommand::CreateBinding(draft)).await? {
            DaemonResponse::Binding(b) => Ok(b),
            other => Err(unexpected("Binding", other)),
        }
    }

    async fn update_binding_rules(
        &self,
        binding_id: BindingId,
        mode: SyncMode,
        delete_policy: DeletePolicy,
    ) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::UpdateBindingRules {
                binding_id,
                mode,
                delete_policy,
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn update_binding(
        &self,
        update: BindingUpdate,
    ) -> Result<BindingUpdateOutcome, TgTrunkError> {
        match self.call(DaemonCommand::UpdateBinding(update)).await? {
            DaemonResponse::BindingUpdated(out) => Ok(out),
            other => Err(unexpected("BindingUpdated", other)),
        }
    }

    async fn list_remote_files(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<FileEntry>, TgTrunkError> {
        match self
            .call(DaemonCommand::ListRemoteFiles { binding_id })
            .await?
        {
            DaemonResponse::RemoteFiles(files) => Ok(files),
            other => Err(unexpected("RemoteFiles", other)),
        }
    }

    async fn list_blocked_delete_paths(
        &self,
        binding_id: BindingId,
    ) -> Result<Vec<RelPath>, TgTrunkError> {
        match self
            .call(DaemonCommand::ListBlockedDeletePaths { binding_id })
            .await?
        {
            DaemonResponse::BlockedDeletePaths(paths) => Ok(paths),
            other => Err(unexpected("BlockedDeletePaths", other)),
        }
    }

    async fn resync_dismissed(&self, binding_id: BindingId) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::ResyncDismissed { binding_id })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn remove_binding(&self, binding_id: BindingId) -> Result<bool, TgTrunkError> {
        match self
            .call(DaemonCommand::RemoveBinding { binding_id })
            .await?
        {
            DaemonResponse::BindingRemoved(removed) => Ok(removed),
            other => Err(unexpected("BindingRemoved", other)),
        }
    }

    async fn create_channel(&self, title: &str) -> Result<ChannelSummary, TgTrunkError> {
        match self
            .call(DaemonCommand::CreateChannel {
                title: title.to_owned(),
            })
            .await?
        {
            DaemonResponse::Channel(ch) => Ok(ch),
            other => Err(unexpected("Channel", other)),
        }
    }

    async fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::SaveUiPreferences(prefs.clone()))
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn set_autostart(&self, enabled: bool) -> Result<bool, TgTrunkError> {
        match self.call(DaemonCommand::SetAutostart { enabled }).await? {
            DaemonResponse::Autostart(v) => Ok(v),
            other => Err(unexpected("Autostart", other)),
        }
    }

    async fn clear_cache(&self) -> Result<u64, TgTrunkError> {
        match self.call(DaemonCommand::ClearCache).await? {
            DaemonResponse::CacheCleared(bytes) => Ok(bytes),
            other => Err(unexpected("CacheCleared", other)),
        }
    }

    async fn onboarding_submit_credentials(
        &self,
        api_id: i32,
        api_hash: &str,
    ) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::OnboardingSubmitCredentials {
                api_id,
                api_hash: api_hash.to_owned(),
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn onboarding_submit_phone(&self, phone: &str) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::OnboardingSubmitPhone {
                phone: phone.to_owned(),
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn onboarding_submit_code(&self, code: &str) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::OnboardingSubmitCode {
                code: code.to_owned(),
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn onboarding_submit_password(&self, password: &str) -> Result<(), TgTrunkError> {
        match self
            .call(DaemonCommand::OnboardingSubmitPassword {
                password: password.to_owned(),
            })
            .await?
        {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn list_telegram_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
        match self.call(DaemonCommand::ListTelegramChannels).await? {
            DaemonResponse::Channels(list) => Ok(list),
            other => Err(unexpected("Channels", other)),
        }
    }

    async fn sign_out(&self) -> Result<(), TgTrunkError> {
        match self.call(DaemonCommand::SignOut).await? {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }

    async fn shutdown_for_update(&self) -> Result<(), TgTrunkError> {
        match self.call(DaemonCommand::ShutdownForUpdate).await? {
            DaemonResponse::Ack => Ok(()),
            other => Err(unexpected("Ack", other)),
        }
    }
}
