//! Background sync, fetch, delete-confirm, and release-updater tasks for the live TUI.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tgtrunk_model::{
    BindingId, ChannelId, DeletePolicy, EvictionSummary, NodeId, RelPath, SyncMode,
};
use tgtrunk_secrets::KeyringSecretStore;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::release_updater::{self, AvailableRelease};
use crate::{KEYRING_SERVICE, start_tdlib_transport};

use super::backend::{
    CliCoordinator, RuntimeMsg, UPDATE_REPO_NAME, UPDATE_REPO_OWNER, spawn_auth_state_forwarder,
};

const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(300);

pub struct PreviewRequest {
    pub generation: u64,
    pub local_root: PathBuf,
    pub channel_id: ChannelId,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
}

pub fn spawn_preview_binding(
    coordinator: Arc<CliCoordinator>,
    req: PreviewRequest,
    cancel: CancellationToken,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(PREVIEW_DEBOUNCE) => {}
        }
        let res = coordinator
            .preview_binding(
                &req.local_root,
                req.channel_id,
                req.remote_prefix.as_ref(),
                req.sync_mode,
                req.delete_policy,
            )
            .await;
        if cancel.is_cancelled() {
            return;
        }
        match res {
            Ok(preview) => {
                let _ = tx
                    .send(RuntimeMsg::PreviewReady {
                        generation: req.generation,
                        preview,
                    })
                    .await;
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
    spawn_sync_all_inner(coordinator, tx, false);
}

pub fn spawn_sync_all_user(coordinator: Arc<CliCoordinator>, tx: mpsc::Sender<RuntimeMsg>) {
    spawn_sync_all_inner(coordinator, tx, true);
}

fn spawn_sync_all_inner(
    coordinator: Arc<CliCoordinator>,
    tx: mpsc::Sender<RuntimeMsg>,
    clear_skips: bool,
) {
    tokio::spawn(async move {
        let res = if clear_skips {
            coordinator.sync_all_user_requested().await
        } else {
            coordinator.sync_all().await
        };
        match res {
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

pub struct AddBindingRequest {
    pub local_root: PathBuf,
    pub channel_id: ChannelId,
    pub channel_title: String,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub leaf_label: String,
}

/// Atomically promotes any legacy Root binding before inserting and syncing a new N:M binding.
pub fn spawn_add_binding_with_promotion(
    coordinator: Arc<CliCoordinator>,
    req: AddBindingRequest,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    spawn_add_bindings_with_promotion(coordinator, vec![req], tx);
}

/// Promotes and inserts multiple bindings sequentially so sibling roots never race.
pub fn spawn_add_bindings_with_promotion(
    coordinator: Arc<CliCoordinator>,
    reqs: Vec<AddBindingRequest>,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        for req in reqs {
            match coordinator
                .add_binding_with_promotion(
                    &req.local_root,
                    req.channel_id,
                    &req.channel_title,
                    req.remote_prefix,
                    req.sync_mode,
                    req.delete_policy,
                )
                .await
            {
                Ok(binding) => {
                    let scan_root = req.local_root.clone();
                    let entries = tokio::task::spawn_blocking(move || {
                        super::file_index::scan_local_folder_meta(&scan_root)
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx
                        .send(RuntimeMsg::LocalFolderScanned {
                            binding_id: binding.binding_id,
                            entries,
                        })
                        .await;
                    let _ = tx
                        .send(RuntimeMsg::Notice(format!(
                            "Now syncing \"{}\" → # {}",
                            req.leaf_label, req.channel_title
                        )))
                        .await;
                    spawn_sync_binding(Arc::clone(&coordinator), binding.binding_id, tx.clone());
                }
                Err(err) => {
                    let _ = tx
                        .send(RuntimeMsg::TaskErr(format!("Couldn't add folder: {err}")))
                        .await;
                }
            }
        }
    });
}

/// Formats the user notice after updating binding rules, including reclaimed disk space if any.
pub fn format_update_binding_notice(
    folder_leaf: &str,
    eviction: Option<&EvictionSummary>,
) -> String {
    match eviction {
        Some(ev) => {
            let stats = super::actions::format_eviction_toast(
                ev.evicted_files,
                ev.freed_bytes,
                ev.kept_unsynced_files,
            );
            format!("Updated \"{folder_leaf}\" · {stats}")
        }
        None => format!("Updated sync settings for \"{folder_leaf}\""),
    }
}

/// Atomically updates an existing binding's mode, delete policy, and subfolder without restart.
pub fn spawn_update_binding(
    coordinator: Arc<CliCoordinator>,
    update: tgtrunk_model::BindingUpdate,
    folder_leaf: String,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::spawn(async move {
        let bid = update.binding_id;
        match coordinator.update_binding_with_summary(update).await {
            Ok(outcome) => {
                let notice = format_update_binding_notice(&folder_leaf, outcome.eviction.as_ref());
                let _ = tx.send(RuntimeMsg::Notice(notice)).await;
                if outcome.switched_to_mirror || outcome.prefix_changed {
                    spawn_sync_binding(coordinator, bid, tx);
                }
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeMsg::TaskErr(format!(
                        "Couldn't update sync settings: {err}"
                    )))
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

pub fn spawn_evict_binding(
    coordinator: Arc<CliCoordinator>,
    binding_id: BindingId,
    active_paths: std::collections::HashSet<RelPath>,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::task::spawn_blocking(move || {
        match coordinator.evict_binding_local_files(binding_id, &active_paths) {
            Ok(s) => {
                let msg = super::actions::format_eviction_toast(
                    s.evicted_files,
                    s.freed_bytes,
                    s.kept_unsynced_files,
                );
                let _ = tx.blocking_send(RuntimeMsg::TaskOk(msg));
            }
            Err(err) => {
                let _ = tx.blocking_send(RuntimeMsg::TaskErr(format!("Free space failed: {err}")));
            }
        }
    });
}

pub fn spawn_evict_single_file(
    coordinator: Arc<CliCoordinator>,
    binding_id: BindingId,
    rel_path: RelPath,
    active_paths: std::collections::HashSet<RelPath>,
    tx: mpsc::Sender<RuntimeMsg>,
) {
    tokio::task::spawn_blocking(move || {
        match coordinator.evict_single_file(binding_id, &rel_path, &active_paths) {
            Ok(s) => {
                let msg = super::actions::format_eviction_toast(
                    s.evicted_files,
                    s.freed_bytes,
                    s.kept_unsynced_files,
                );
                let _ = tx.blocking_send(RuntimeMsg::TaskOk(msg));
            }
            Err(err) => {
                let _ = tx.blocking_send(RuntimeMsg::TaskErr(format!("Free space failed: {err}")));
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
    tokio::spawn(async move {
        let result = async {
            let exe = std::env::current_exe()?;
            let install_dir = exe
                .parent()
                .ok_or_else(|| anyhow::anyhow!("executable has no parent directory"))?
                .to_path_buf();
            let staged = tokio::task::spawn_blocking({
                let dir = install_dir.clone();
                move || {
                    release_updater::download_and_verify_bundle(&release, &dir)
                        .map(|s| (s, release.version))
                }
            })
            .await??;
            let data_dir = crate::app_data_dir()?;
            let was_running = crate::daemon_client::stop_external_daemon_any_version(
                &data_dir,
                crate::daemon_client::DAEMON_STOP_TIMEOUT,
            )
            .await?;
            let backup = release_updater::backup_dir_for(&install_dir);
            tokio::task::spawn_blocking({
                let dir = install_dir.clone();
                move || release_updater::swap_install_dir_with_backup(&dir, &staged.0, &backup)
            })
            .await??;
            if was_running {
                let _ = crate::daemon_client::spawn_detached_daemon(&install_dir);
            }
            Ok::<String, anyhow::Error>(staged.1)
        }
        .await;
        let _ = tx
            .send(RuntimeMsg::UpdateApplied(result.map_err(|e| e.to_string())))
            .await;
    });
}

pub fn spawn_rollback_update(tx: mpsc::Sender<RuntimeMsg>) {
    tokio::spawn(async move {
        let result = async {
            let exe = std::env::current_exe()?;
            let install_dir = exe
                .parent()
                .ok_or_else(|| anyhow::anyhow!("executable has no parent directory"))?
                .to_path_buf();
            let data_dir = crate::app_data_dir()?;
            let was_running = crate::daemon_client::stop_external_daemon_any_version(
                &data_dir,
                crate::daemon_client::DAEMON_STOP_TIMEOUT,
            )
            .await?;
            let backup = release_updater::backup_dir_for(&install_dir);
            tokio::task::spawn_blocking({
                let dir = install_dir.clone();
                move || release_updater::rollback_from_backup(&dir, &backup)
            })
            .await??;
            if was_running {
                let _ = crate::daemon_client::spawn_detached_daemon(&install_dir);
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        let _ = tx
            .send(RuntimeMsg::UpdateRolledBack(
                result.map_err(|e| e.to_string()),
            ))
            .await;
    });
}

pub fn spawn_restart_after_sign_out(
    data_dir: PathBuf,
    tx: mpsc::Sender<RuntimeMsg>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let secrets = KeyringSecretStore::new(KEYRING_SERVICE);
        let restarted = start_tdlib_transport(&secrets, &data_dir)
            .await
            .map(Arc::new)
            .map_err(|e| e.to_string());
        if let Ok(tr) = &restarted {
            let auth_rx = tr.subscribe_auth_states();
            let initial = tr.authorization_state();
            let _ = tx
                .send(RuntimeMsg::SignedOut {
                    restarted: Ok(Arc::clone(tr)),
                })
                .await;
            spawn_auth_state_forwarder(Arc::clone(tr), auth_rx, initial, tx, cancel);
        } else {
            let _ = tx.send(RuntimeMsg::SignedOut { restarted }).await;
        }
    });
}

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(ft) if ft.is_dir() => dir_size_bytes(&entry.path()),
            Ok(ft) if ft.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

pub fn clear_dir_contents(dir: &Path) -> io::Result<u64> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut removed = 0_u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            removed += clear_dir_contents(&path)?;
            let _ = fs::remove_dir(&path);
        } else if ft.is_file() {
            removed += entry.metadata().map_or(0, |m| m.len());
            fs::remove_file(&path)?;
        }
    }
    Ok(removed)
}
