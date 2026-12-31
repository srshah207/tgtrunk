//! `Action` execution, binding mutation helpers, and sign-out orchestration.

use std::sync::Arc;

use tgtrunk_model::{BindingId, DeletePolicy, RelPath, SyncBinding, SyncMode, WorkspaceStore};

use super::actions::Action;
use super::backend::{self, RuntimeMsg, clear_dir_contents};
use super::dispatch::{handle_key_event, submit_add_folder};
use super::runtime::{LiveContext, UiViews};
use super::state::{ActiveScreen, AppState, FolderGroupBy, SettingsCategory, UpdateViewState};
use super::{now_unix, sign_out_action};

pub async fn dispatch_action(
    action: Action,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) {
    match action {
        Action::Quit => ctx.app_cancel.cancel(),
        Action::Tick => ctx.schedule_reload(),
        Action::Navigate(screen) if state.screen != screen => {
            if state.screen == ActiveScreen::AddFolder {
                ctx.cancel_add_folder_pending();
            }
            state.previous_screen = state.screen;
            state.screen = screen;
            if screen == ActiveScreen::AddFolder {
                ctx.sync_channel_lists(views);
            }
        }
        Action::Resize(_, _) | Action::Mouse(_) | Action::Paste(_) | Action::Navigate(_) => {}
        Action::OpenSettings(cat) => {
            if state.screen == ActiveScreen::AddFolder {
                ctx.cancel_add_folder_pending();
            }
            if state.screen != ActiveScreen::Settings {
                state.previous_screen = state.screen;
                state.screen = ActiveScreen::Settings;
            }
            state.settings_category = cat;
            views.mac_settings_tab = match cat {
                SettingsCategory::Account => super::settings_macos::MacSettingsTab::Account,
                SettingsCategory::SyncDefaults => super::settings_macos::MacSettingsTab::SyncRules,
                SettingsCategory::Appearance => super::settings_macos::MacSettingsTab::Appearance,
                SettingsCategory::Storage => {
                    super::settings_macos::MacSettingsTab::StorageAndLimits
                }
                SettingsCategory::Technical => super::settings_macos::MacSettingsTab::TechnicalInfo,
                SettingsCategory::Updates => super::settings_macos::MacSettingsTab::General,
            };
            views.settings.selected_row = 0;
            if cat == SettingsCategory::Storage {
                ctx.schedule_cache_size_refresh();
            }
        }
        Action::Back => {
            if state.screen == ActiveScreen::AddFolder {
                ctx.cancel_add_folder_pending();
            }
            state.screen = match state.previous_screen {
                ActiveScreen::Onboarding | ActiveScreen::AddFolder => ActiveScreen::Files,
                other if other == state.screen => ActiveScreen::Files,
                other => other,
            };
        }
        Action::ToggleHelp => state.show_help = !state.show_help,
        Action::ToggleTechnicalInfo => state.show_technical_info = !state.show_technical_info,
        Action::ToggleFolderGroupBy => {
            state.folder_group_by = match state.folder_group_by {
                FolderGroupBy::ByFolder => FolderGroupBy::ByChannel,
                FolderGroupBy::ByChannel => FolderGroupBy::ByFolder,
            };
        }
        Action::Key(ev) => {
            if let Some(next) = handle_key_event(ev, state, views, ctx) {
                Box::pin(dispatch_action(next, state, views, ctx)).await;
            }
        }
        Action::SetStatus(s) => state.bindings = s,
        Action::ApplyBindingEvent(ev) => {
            state.apply_binding_event(&ev, now_unix());
            ctx.schedule_reload();
        }
        Action::SetAccountInfo(info) => state.account_info = info.map(|b| *b),
        Action::SetUpdateState(u) => state.update_state = *u,
        Action::UpdatePreferences(prefs) => {
            state.preferences = *prefs;
            if let Err(err) = ctx.ws.save_ui_preferences(&state.preferences) {
                warn_toast(state, views, format!("Couldn't save settings: {err}"));
            }
            if let Some(c) = &ctx.coordinator {
                let effective = if state.preferences.developer_mode {
                    tgtrunk_engine::clamp_parallel_transfers(state.preferences.parallel_transfers)
                } else {
                    tgtrunk_engine::DEFAULT_PARALLEL_TRANSFERS
                };
                c.set_max_parallel_transfers(effective);
            }
            ctx.refresh_theme(state);
        }
        Action::ResetAppearance => {
            state.reset_appearance_to_recommended();
            if let Err(err) = ctx.ws.save_ui_preferences(&state.preferences) {
                warn_toast(state, views, format!("Couldn't save appearance: {err}"));
            }
            ctx.refresh_theme(state);
        }
        Action::TogglePauseBinding(id) => mutate_binding(id, state, ctx, |b| {
            b.paused = !b.paused;
        }),
        Action::TogglePauseAllBindings => {
            let pause_target = !state.all_paused();
            let ids: Vec<BindingId> = state
                .bindings
                .iter()
                .map(|b| b.binding.binding_id)
                .collect();
            for id in ids {
                mutate_binding(id, state, ctx, |b| {
                    b.paused = pause_target;
                });
            }
            for item in &mut state.transfers.active {
                if pause_target {
                    if matches!(
                        item.phase,
                        super::transfers::TransferPhase::Uploading
                            | super::transfers::TransferPhase::Downloading
                            | super::transfers::TransferPhase::Hashing
                    ) {
                        item.phase = super::transfers::TransferPhase::Paused;
                    }
                } else if item.phase == super::transfers::TransferPhase::Paused {
                    item.phase = match item.direction {
                        super::transfers::TransferDirection::Upload => {
                            super::transfers::TransferPhase::Uploading
                        }
                        super::transfers::TransferDirection::Download => {
                            super::transfers::TransferPhase::Downloading
                        }
                    };
                }
            }
            if let Some(c) = &ctx.coordinator {
                if pause_target {
                    c.pause_all_transfers();
                } else {
                    c.resume_all_transfers();
                }
            } else {
                warn_toast(state, views, "Telegram not connected yet");
                return;
            }
            let msg = if pause_target {
                "Paused all sync folders (stopping active transfers)"
            } else {
                "Resumed all sync folders"
            };
            views.workspace.toasts.push(
                msg,
                super::toast::ToastTone::Ok,
                std::time::Instant::now(),
            );
            state.record_notice(msg, now_unix());
        }
        Action::ToggleBindingSyncMode(id) => mutate_binding(id, state, ctx, |b| {
            b.sync_mode = match b.sync_mode {
                SyncMode::Mirror => SyncMode::OnDemand,
                SyncMode::OnDemand => SyncMode::Mirror,
            };
        }),
        Action::ToggleBindingDeletePolicy(id) => mutate_binding(id, state, ctx, |b| {
            b.delete_policy = match b.delete_policy {
                DeletePolicy::KeepRemote => DeletePolicy::Mirror,
                DeletePolicy::Mirror => DeletePolicy::KeepRemote,
            };
        }),
        Action::ClearDismissedNodes(id) => {
            if let Some(coord) = &ctx.coordinator {
                match coord.clear_dismissed_nodes(id) {
                    Ok(n) => {
                        state
                            .record_notice(format!("Re-enabled {n} dismissed file(s)"), now_unix());
                    }
                    Err(e) => warn_toast(state, views, e.to_string()),
                }
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
            ctx.schedule_reload();
        }
        Action::RequestRemoveBinding(id) => {
            views
                .workspace
                .set_overlay(super::workspace::WorkspaceOverlay::ConfirmRemove(id));
        }
        Action::ConfirmRemoveBinding(id) => {
            let res = match &ctx.coordinator {
                Some(c) => c.remove_binding(id),
                None => ctx.ws.delete_binding(id),
            };
            match res {
                Ok(()) => state.record_notice("Removed folder link", now_unix()),
                Err(e) => warn_toast(state, views, e.to_string()),
            }
            ctx.schedule_reload();
        }
        Action::TriggerSyncAll => match &ctx.coordinator {
            Some(c) => {
                views.workspace.toasts.push(
                    "Syncing all folders…",
                    super::toast::ToastTone::Ok,
                    std::time::Instant::now(),
                );
                backend::spawn_sync_all_user(Arc::clone(c), ctx.msg_tx.clone());
            }
            None => warn_toast(state, views, "Telegram not connected yet"),
        },
        Action::TriggerSyncBinding(id) => {
            if let Some(c) = &ctx.coordinator {
                backend::spawn_sync_binding(Arc::clone(c), id, ctx.msg_tx.clone());
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
        }
        Action::FetchNode {
            binding_id,
            node_id,
        } => {
            if let Some(c) = &ctx.coordinator {
                backend::spawn_fetch_node(Arc::clone(c), binding_id, node_id, ctx.msg_tx.clone());
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
        }
        Action::ConfirmBlockedDeletes(id) => {
            if let Some(c) = &ctx.coordinator {
                backend::spawn_confirm_deletes(Arc::clone(c), id, ctx.msg_tx.clone());
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
        }
        Action::EvictBindingLocalFiles(id) => {
            if let Some(c) = &ctx.coordinator {
                let active = active_transfer_paths_for(id, state);
                backend::spawn_evict_binding(Arc::clone(c), id, active, ctx.msg_tx.clone());
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
        }
        Action::EvictSingleFile {
            binding_id,
            rel_path,
        } => {
            let is_synced = state.file_rows.iter().any(|r| {
                r.binding_id == binding_id
                    && r.rel_path == rel_path
                    && r.status == super::state::FileStatusKind::Synced
                    && r.msg_id.is_some()
            });
            if !is_synced {
                views.workspace.toasts.push(
                    "Can't free space yet — waiting for Telegram backup to finish",
                    super::toast::ToastTone::Warn,
                    std::time::Instant::now(),
                );
            } else if let Some(c) = &ctx.coordinator {
                let active = active_transfer_paths_for(binding_id, state);
                backend::spawn_evict_single_file(
                    Arc::clone(c),
                    binding_id,
                    rel_path,
                    active,
                    ctx.msg_tx.clone(),
                );
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
        }
        Action::EvictAllCloudOnly => {
            if let Some(c) = &ctx.coordinator {
                let ids: Vec<BindingId> = state
                    .bindings
                    .iter()
                    .filter(|b| b.binding.sync_mode == SyncMode::OnDemand)
                    .map(|b| b.binding.binding_id)
                    .collect();
                for id in ids {
                    let active = active_transfer_paths_for(id, state);
                    backend::spawn_evict_binding(Arc::clone(c), id, active, ctx.msg_tx.clone());
                }
            } else {
                warn_toast(state, views, "Telegram not connected yet");
            }
        }
        Action::SubmitAddFolder => submit_add_folder(state, views, ctx),
        Action::CheckUpdates => {
            state.update_state = UpdateViewState::Checking;
            backend::spawn_update_check(ctx.current_version.to_owned(), ctx.msg_tx.clone());
        }
        Action::StartUpdate => {
            if let UpdateViewState::Available(rel) = state.update_state.clone() {
                state.update_state = UpdateViewState::Updating;
                backend::spawn_apply_update(rel, ctx.msg_tx.clone());
            }
        }
        Action::RollbackUpdate => backend::spawn_rollback_update(ctx.msg_tx.clone()),
        Action::ClearCache => {
            if state.any_sync_in_flight() {
                state.record_warning(
                    "Wait for active transfers to finish or pause sync before clearing cache",
                    now_unix(),
                );
                return;
            }
            let files_dir = ctx.data_dir.join("tdlib").join("files");
            let tx = ctx.msg_tx.clone();
            tokio::task::spawn_blocking(move || {
                let res = clear_dir_contents(&files_dir).map_err(|e| e.to_string());
                let _ = tx.blocking_send(RuntimeMsg::CacheCleared(res));
            });
        }
        Action::OpenAddSyncSheet => {
            ctx.sync_channel_lists(views);
            sort_sheet_channels(state, views);
            views.workspace.open_add_sync_sheet(state);
            state.screen = ActiveScreen::Files;
        }
        Action::OpenSpotlight => {
            views.spotlight_open = true;
            views.spotlight_sel = 0;
            views
                .workspace
                .modals
                .push(super::modal_host::ModalKind::Spotlight);
        }
        Action::OpenQuickLook => super::dispatch::open_quick_look_selected(state, views),
        Action::OpenCreateChannel => {
            ctx.sync_channel_lists(views);
            sort_sheet_channels(state, views);
            views.workspace.open_create_channel_sheet(state);
            state.screen = ActiveScreen::Files;
        }
        Action::OpenSyncSettings(bid) => {
            let _ = views.workspace.open_sync_settings_sheet(bid, state);
        }
        Action::UpdateBinding(update) => {
            let update = *update;
            let leaf = state
                .bindings
                .iter()
                .find(|b| b.binding.binding_id == update.binding_id)
                .map_or_else(
                    || "folder".to_owned(),
                    |b| super::workspace::leaf_folder_name(b.binding.local_root.as_deref()),
                );
            if let Some(coord) = &ctx.coordinator {
                backend::spawn_update_binding(Arc::clone(coord), update, leaf, ctx.msg_tx.clone());
            } else {
                // Offline/unconnected fallback: update local SQLite and refresh immediately.
                if let Ok(Some(mut cur)) = ctx.ws.get_binding(update.binding_id) {
                    cur.sync_mode = update.sync_mode;
                    cur.delete_policy = update.delete_policy;
                    cur.remote_prefix = update.remote_prefix;
                    if let Err(err) = ctx.ws.update_binding(&cur) {
                        warn_toast(
                            state,
                            views,
                            format!("Couldn't update sync settings: {err}"),
                        );
                        ctx.schedule_reload();
                        views.workspace.sync_settings = None;
                        views
                            .workspace
                            .set_overlay(super::workspace::WorkspaceOverlay::None);
                        return;
                    }
                }
                views.workspace.toasts.push(
                    format!("Updated sync settings for \"{leaf}\""),
                    super::toast::ToastTone::Ok,
                    std::time::Instant::now(),
                );
                ctx.schedule_reload();
            }
            views.workspace.sync_settings = None;
            views
                .workspace
                .set_overlay(super::workspace::WorkspaceOverlay::None);
        }
        Action::OpenSkippedFiles => {
            state.screen = ActiveScreen::Files;
            views
                .workspace
                .push_scope(super::workspace::WorkspaceScope::Skipped);
        }
        Action::OpenLiveSync => {
            state.screen = ActiveScreen::Files;
            views
                .workspace
                .push_scope(super::workspace::WorkspaceScope::LiveSync);
        }
        Action::OpenLogFolder => {
            let log_dir = ctx.data_dir.clone();
            tokio::task::spawn_blocking(move || {
                let _ = crate::open_external(&crate::display_path(&log_dir));
            });
        }
        Action::CopyDiagnostics => {
            use rat_widget::text::clipboard::Clipboard;
            let clip = rat_widget::text::clipboard::global_clipboard();
            let diag = format!(
                "TgTrunk v{}\nTermProfile: {:?}\nBindings: {}\nOS: {}",
                env!("CARGO_PKG_VERSION"),
                ctx.theme.color_profile,
                state.bindings.len(),
                std::env::consts::OS,
            );
            let _ = clip.set_string(&diag);
            views.workspace.toasts.push(
                "Copied diagnostics to clipboard",
                super::toast::ToastTone::Ok,
                std::time::Instant::now(),
            );
        }
        Action::TransferTogglePause(idx) => {
            let target = state
                .transfers
                .in_progress_items()
                .get(idx)
                .map(|x| (x.id.clone(), x.binding_id));
            if let Some((id, bid)) = target {
                state.transfers.toggle_pause_item(&id);
                let now_paused = state
                    .transfers
                    .active
                    .iter()
                    .find(|x| x.id == id)
                    .is_some_and(|x| x.phase == super::transfers::TransferPhase::Paused);
                if let Some(c) = &ctx.coordinator
                    && let Some(rel) = transfer_rel_path(&id)
                {
                    if now_paused {
                        c.pause_transfer(bid, &rel);
                    } else {
                        c.resume_transfer(bid, &rel);
                    }
                }
                let msg = if now_paused {
                    "Paused transfer (stopped; resume restarts at 0%)"
                } else {
                    "Resumed transfer"
                };
                views.workspace.toasts.push(
                    msg,
                    super::toast::ToastTone::Ok,
                    std::time::Instant::now(),
                );
            }
        }
        Action::TransferCancelInProg(idx) => {
            let target = state
                .transfers
                .in_progress_items()
                .get(idx)
                .map(|x| (x.id.clone(), x.binding_id));
            if let Some((id, bid)) = target {
                if let Some(c) = &ctx.coordinator
                    && let Some(rel) = transfer_rel_path(&id)
                {
                    c.cancel_transfer(bid, &rel);
                }
                state.transfers.cancel_item(&id);
                views.workspace.toasts.push(
                    "Cancelled — click Sync All to upload later",
                    super::toast::ToastTone::Ok,
                    std::time::Instant::now(),
                );
            }
        }
        Action::TransferCancelQueued(idx) => {
            let target = state
                .transfers
                .queued_items()
                .get(idx)
                .map(|x| (x.id.clone(), x.binding_id));
            if let Some((id, bid)) = target {
                if let Some(c) = &ctx.coordinator
                    && let Some(rel) = transfer_rel_path(&id)
                {
                    c.cancel_transfer(bid, &rel);
                }
                state.transfers.cancel_item(&id);
                views.workspace.toasts.push(
                    "Cancelled — click Sync All to upload later",
                    super::toast::ToastTone::Ok,
                    std::time::Instant::now(),
                );
            }
        }
        Action::TransferRetry(idx) => {
            let id = state.transfers.issues.get(idx).map(|x| x.id.clone());
            if let Some(id) = id
                && let Some(bid) = state.transfers.retry_issue(&id)
            {
                if let Some(c) = &ctx.coordinator {
                    if let Some(rel) = transfer_rel_path(&id) {
                        c.clear_session_skip(bid, &rel);
                    }
                    backend::spawn_sync_binding(Arc::clone(c), bid, ctx.msg_tx.clone());
                } else {
                    warn_toast(state, views, "Telegram not connected yet");
                }
            }
        }
        Action::TransferClearDone => {
            state.transfers.clear_completed();
        }
        Action::PickFolderForSheet => {
            spawn_native_folder_pick(
                false,
                views.workspace.add_sync.resolved_folder_path(),
                views,
                ctx,
            );
        }
        Action::PickFolderForOnboarding => {
            let start = std::path::PathBuf::from(views.onboarding.folder_input.text().trim());
            spawn_native_folder_pick(true, start, views, ctx);
        }
        Action::PreviewAddSyncChanged => {
            super::dispatch::trigger_add_sync_preview(state, views, ctx);
        }
        Action::CreateChannelFromSheet(title) => {
            if let Some(tr) = &ctx.transport {
                backend::spawn_create_channel(
                    Arc::clone(tr),
                    title,
                    ActiveScreen::Files,
                    false,
                    ctx.msg_tx.clone(),
                );
            } else {
                views.workspace.add_sync.creating_channel = false;
                views.workspace.add_sync.error = Some("Telegram not connected yet".to_owned());
            }
        }
        Action::CommitAddSync => {
            super::dispatch::commit_add_sync_sheet(state, views, ctx);
        }
        Action::CopyPath(path) => {
            use rat_widget::text::clipboard::Clipboard;
            let clip = rat_widget::text::clipboard::global_clipboard();
            match clip.set_string(&path) {
                Ok(()) => {
                    views.workspace.toasts.push(
                        "Copied path to clipboard",
                        super::toast::ToastTone::Ok,
                        std::time::Instant::now(),
                    );
                }
                Err(e) => {
                    state.record_warning(format!("Copy failed: {e}"), now_unix());
                }
            }
        }
        Action::RevealExternal(target) => {
            let tx = ctx.msg_tx.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(err) = reveal_in_explorer(&target) {
                    let _ = tx
                        .blocking_send(RuntimeMsg::TaskErr(format!("Couldn't reveal file: {err}")));
                }
            });
        }
        Action::OpenExternal(target) => {
            let tx = ctx.msg_tx.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(err) = crate::open_external(&target) {
                    let _ =
                        tx.blocking_send(RuntimeMsg::TaskErr(format!("Couldn't open file: {err}")));
                }
            });
        }
        Action::SignOut => handle_sign_out(state, views, ctx).await,
        Action::Notice(msg) => state.record_notice(msg, now_unix()),
        Action::Warning(msg) => state.record_warning(msg, now_unix()),
    }
}

fn sort_sheet_channels(state: &AppState, views: &mut UiViews) {
    let bound_ids: std::collections::HashSet<tgtrunk_model::ChannelId> = state
        .bindings
        .iter()
        .map(|b| b.binding.channel_id)
        .collect();
    let mut summaries: Vec<tgtrunk_model::ChannelSummary> = views
        .workspace
        .add_sync
        .channels
        .iter()
        .map(|c| tgtrunk_model::ChannelSummary {
            id: c.channel_id,
            title: c.title.clone(),
        })
        .collect();
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    tgtrunk_transport_tdlib::sort_private_channels(&mut summaries, &bound_ids);
    let ordered = summaries
        .into_iter()
        .map(|c| super::add_folder::ChannelOption {
            channel_id: c.id,
            title: c.title,
        })
        .collect();
    views.workspace.add_sync.sync_channels(ordered);
}

fn spawn_native_folder_pick(
    target_onboarding: bool,
    start_dir: std::path::PathBuf,
    views: &mut UiViews,
    ctx: &LiveContext,
) {
    use super::folder_picker_port::{FolderPickerPort, NativeFolderPicker};
    views.workspace.add_sync.picking_folder = true;
    let tx = ctx.msg_tx.clone();
    tokio::task::spawn_blocking(move || {
        let start = start_dir.is_dir().then_some(start_dir.as_path());
        let result = NativeFolderPicker.pick_folder(start);
        let _ = tx.blocking_send(RuntimeMsg::FolderPicked {
            target_onboarding,
            result,
        });
    });
}

fn reveal_in_explorer(target: &str) -> std::io::Result<()> {
    let path = std::path::Path::new(target);
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-R", target])
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let dir = path.parent().unwrap_or(path);
        open::that_detached(dir).map_err(std::io::Error::other)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        // M4+: mobile file reveal handled by native container.
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "reveal unavailable on this OS",
        ))
    }
}

fn active_transfer_paths_for(
    binding_id: BindingId,
    state: &AppState,
) -> std::collections::HashSet<tgtrunk_model::RelPath> {
    state
        .transfers
        .active
        .iter()
        .filter(|t| t.binding_id == binding_id)
        .filter_map(|t| {
            t.id.split_once(':')
                .and_then(|(_, rel)| tgtrunk_model::RelPath::parse(rel).ok())
        })
        .collect()
}

fn warn_toast(state: &mut AppState, views: &mut UiViews, msg: impl Into<String>) {
    let text = msg.into();
    views.workspace.toasts.push(
        text.clone(),
        super::toast::ToastTone::Warn,
        std::time::Instant::now(),
    );
    state.record_warning(text, now_unix());
}

fn mutate_binding(
    id: BindingId,
    state: &mut AppState,
    ctx: &mut LiveContext,
    f: impl FnOnce(&mut SyncBinding),
) {
    let Some(cur) = state.bindings.iter().find(|b| b.binding.binding_id == id) else {
        return;
    };
    let mut updated = cur.binding.clone();
    f(&mut updated);
    let res = match &ctx.coordinator {
        Some(c) if updated.paused != cur.binding.paused => c.set_paused(id, updated.paused),
        Some(c) => c
            .update_binding_rules(id, updated.sync_mode, updated.delete_policy)
            .map(|_| ()),
        None => ctx.ws.update_binding(&updated),
    };
    if let Err(err) = res {
        state.record_warning(err.to_string(), now_unix());
    }
    ctx.schedule_reload();
}

async fn handle_sign_out(state: &mut AppState, views: &mut UiViews, ctx: &mut LiveContext) {
    let Some(tr) = ctx.transport.clone() else {
        state.record_warning("Not signed in", now_unix());
        return;
    };
    if let Some(wc) = ctx.watch_cancel.take() {
        wc.cancel();
    }
    ctx.signing_out = true;
    match sign_out_action(tr.as_ref(), state, &mut views.onboarding, now_unix()).await {
        Ok(()) => {
            ctx.coordinator = None;
            ctx.transport = None;
            backend::spawn_restart_after_sign_out(
                ctx.data_dir.clone(),
                ctx.msg_tx.clone(),
                ctx.app_cancel.child_token(),
            );
        }
        Err(err) => {
            ctx.signing_out = false;
            state.record_warning(format!("Sign out failed: {err}"), now_unix());
        }
    }
}

fn transfer_rel_path(id: &str) -> Option<RelPath> {
    let (_, raw) = id.split_once(':')?;
    RelPath::parse(raw).ok()
}
