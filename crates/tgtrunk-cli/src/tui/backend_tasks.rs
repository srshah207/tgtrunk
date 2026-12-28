//! Background sync, fetch, delete-confirm, and release-updater tasks for the live TUI.

use std::path::PathBuf;
use std::sync::Arc;

use tgtrunk_model::{BindingId, ChannelId, DeletePolicy, NodeId, RelPath, SyncMode};
use tgtrunk_secrets::KeyringSecretStore;
use tokio::sync::mpsc;

use crate::release_updater::{self, AvailableRelease};
use crate::{KEYRING_SERVICE, start_tdlib_transport};

use super::backend::{CliCoordinator, RuntimeMsg, UPDATE_REPO_NAME, UPDATE_REPO_OWNER};

pub fn spawn_preview_binding(
    coordinator: Arc<CliCoordinator>,
    local_root: PathBuf,
    channel_id: ChannelId,
    remote_prefix: Option<RelPath>,
    sync_mode: SyncMode,
    delete_policy: DeletePolicy,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        let res = coordinator
            .preview_binding(
                &local_root,
                channel_id,
                remote_prefix.as_ref(),
                sync_mode,
                delete_policy,
            )
            .await;
        match res {
            Ok(preview) => {
                let _ = tx.send(RuntimeMsg::PreviewReady(preview)).await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::Warning(format!("Preview failed: {err}")))
                    .await;
            }
        }
    });
}

pub fn spawn_sync_all(coordinator: Arc<CliCoordinator>, tx: mpsc::Sender<RuntimeMsg>) {
    tokio::spawn(async move {
        match coordinator.sync_all().await {
            Ok(outcomes) => {
                let failed = outcomes.iter().filter(|(_, r)| r.is_err()).count();
                let msg = if failed == 0 {
                    format!("Synced {} folder link(s)", outcomes.len())
                } else {
                    format!("Sync finished with {failed} error(s)")
                };
                let _ = tx.send(RuntimeMsg::TaskOk(msg)).await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::TaskErr(format!("Sync failed: {err}")))
                    .await;
            }
        }
    });
}

pub fn spawn_sync_binding(
    coordinator: Arc<CliCoordinator>,
    binding_id: BindingId,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        match coordinator.sync_binding(binding_id).await {
            Ok(s) => {
                let msg = format!(
                    "Synced: {} up, {} down, {} blocked",
                    s.uploaded, s.downloaded, s.blocked_deletes
                );
                let _ = tx.send(RuntimeMsg::TaskOk(msg)).await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::TaskErr(format!("Sync failed: {err}")))
                    .await;
            }
        }
    });
}

pub fn spawn_fetch_node(
    coordinator: Arc<CliCoordinator>,
    binding_id: BindingId,
    node_id: NodeId,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        match coordinator.fetch_node(binding_id, node_id).await {
            Ok(path) => {
                let _ = tx
                    .send(RuntimeMsg::TaskOk(format!("Downloaded {path}")))
                    .await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::TaskErr(format!("Download failed: {err}")))
                    .await;
            }
        }
    });
}

pub fn spawn_confirm_deletes(
    coordinator: Arc<CliCoordinator>,
    binding_id: BindingId,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        match coordinator.confirm_blocked_deletes(binding_id).await {
            Ok(s) => {
                let msg = format!(
                    "Confirmed deletes: {} local, {} remote",
                    s.deleted_local, s.deleted_remote
                );
                let _ = tx.send(RuntimeMsg::TaskOk(msg)).await;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::TaskErr(format!("Confirm failed: {err}")))
                    .await;
            }
        }
    });
}

pub fn spawn_update_check(current_version: String, tx: mpsc::Sender<RuntimeMsg>) {
    tokio::task::spawn_blocking(move || {
        let res = release_updater::check_latest_release(
            UPDATE_REPO_OWNER,
            UPDATE_REPO_NAME,
            &current_version,
        )
        .map_err(|e| e.to_string());
        let _ = tx.blocking_send(RuntimeMsg::UpdateChecked(res));
    });
}

pub fn spawn_apply_update(release: AvailableRelease, tx: mpsc::Sender<RuntimeMsg>) {
    tokio::task::spawn_blocking(move || {
        let result = (|| -> anyhow::Result<String> {
            let exe = std::env::current_exe()?;
            let install_dir = exe
                .parent()
                .ok_or_else(|| anyhow::anyhow!("executable has no parent directory"))?;
            let staged = release_updater::download_and_verify_bundle(&release, install_dir)?;
            let backup = release_updater::backup_dir_for(install_dir);
            release_updater::swap_install_dir_with_backup(install_dir, &staged, &backup)?;
            Ok(release.version)
        })();
        let _ = tx.blocking_send(RuntimeMsg::UpdateApplied(result.map_err(|e| e.to_string())));
    });
}

pub fn spawn_rollback_update(tx: mpsc::Sender<RuntimeMsg>) {
    tokio::task::spawn_blocking(move || {
        let result = (|| -> anyhow::Result<()> {
            let exe = std::env::current_exe()?;
            let install_dir = exe
                .parent()
                .ok_or_else(|| anyhow::anyhow!("executable has no parent directory"))?;
            let backup = release_updater::backup_dir_for(install_dir);
            release_updater::rollback_from_backup(install_dir, &backup)?;
            Ok(())
        })();
        let _ = tx.blocking_send(RuntimeMsg::UpdateRolledBack(
            result.map_err(|e| e.to_string()),
        ));
    });
}

pub fn spawn_restart_after_sign_out(data_dir: PathBuf, tx: mpsc::Sender<RuntimeMsg>) {
    tokio::spawn(async move {
        let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
        let restarted = start_tdlib_transport(&secrets, &data_dir)
            .await
            .map(Arc::new)
            .map_err(|e| e.to_string());
        let _ = tx.send(RuntimeMsg::SignedOut { restarted }).await;
    });
}
