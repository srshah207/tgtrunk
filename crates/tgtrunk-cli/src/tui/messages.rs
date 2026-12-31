//! Async `RuntimeMsg` reducers updating `AppState` and `UiViews` from background tasks.

use std::sync::Arc;
use std::time::Instant;

use super::onboarding_port::{CodeDeliveryKind, WaitCodeMeta};
use tgtrunk_transport_tdlib::AuthorizationState;

use super::add_folder::{ChannelOption, DryRunCounts};
use super::backend::{self, RuntimeMsg};
use super::dispatch::{ensure_channel_row, submit_add_folder, trigger_preview_if_ready};
use super::now_unix;
use super::onboarding::AuthSubStep;
use super::runtime::{LiveContext, UiViews, apply_cached_snapshot};
use super::state::{ActiveScreen, AppState, UpdateViewState};
use super::toast::ToastTone;

pub fn apply_runtime_msg(
    msg: RuntimeMsg,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) {
    match msg {
        RuntimeMsg::TransportReady(tr) => ctx.transport = Some(tr),
        RuntimeMsg::AuthState(st) => apply_auth_state(st, state, views, ctx),
        RuntimeMsg::AuthError(err) => {
            views.onboarding.clear_busy();
            views.onboarding.auth_attempts = views.onboarding.auth_attempts.saturating_add(1);
            views.onboarding.auth_error = Some(err.clone());
            state.record_warning(err, now_unix());
        }
        RuntimeMsg::ChannelsLoaded(list) => {
            views.onboarding.clear_busy();
            views.onboarding.channels_load = super::onboarding_port::ViewLoadState::Ready;
            ctx.channels = list
                .into_iter()
                .map(|c| ChannelOption {
                    channel_id: c.id,
                    title: c.title,
                })
                .collect();
            ctx.sync_channel_lists(views);
        }
        RuntimeMsg::ChannelCreated {
            channel,
            target_screen,
            submit_after_create,
        } => {
            views.onboarding.clear_busy();
            let idx = ctx.channels.len();
            ctx.channels.push(ChannelOption {
                channel_id: channel.id,
                title: channel.title.clone(),
            });
            if let Err(err) = ensure_channel_row(&ctx.ws, channel.id, &channel.title, now_unix()) {
                let msg = format!("Couldn't save channel metadata: {err}");
                views
                    .workspace
                    .toasts
                    .push(msg.clone(), ToastTone::Warn, Instant::now());
                state.record_warning(msg, now_unix());
            }
            ctx.sync_channel_lists(views);
            // Auto-select newly created channel inside elevated Add Sync Folder sheet.
            views.workspace.add_sync.creating_channel = false;
            views.workspace.add_sync.selected_channel = Some(channel.id);
            views.workspace.add_sync.error = None;
            if views.workspace.add_sync.sub_overlay
                == super::add_sync_sheet::AddSyncSubOverlay::CreateChannel
            {
                views.workspace.add_sync.sub_overlay =
                    super::add_sync_sheet::AddSyncSubOverlay::None;
                views.workspace.add_sync.focus = super::add_sync_sheet::AddSyncFocus::ChannelList;
                if views.workspace.modals.top()
                    == Some(super::modal_host::ModalKind::CreateChannelSheet)
                {
                    let _ = views.workspace.modals.pop();
                    views.workspace.sync_overlay_from_modals();
                }
            }
            views.onboarding.overlay = if views.onboarding.overlay
                == super::first_sync::Step3Overlay::CreateChannelSheet
            {
                views.onboarding.prev_overlay
            } else {
                views.onboarding.overlay
            };
            views.add_folder.creating_channel = false;
            views.add_folder.selected_channel = idx;
            views.onboarding.set_selected_channel(idx);
            let should_submit = submit_after_create
                && ctx.pending_add_after_channel
                && state.screen == ActiveScreen::AddFolder;
            ctx.pending_add_after_channel = false;
            if should_submit {
                submit_add_folder(state, views, ctx);
            } else {
                state.screen = target_screen;
            }
        }
        RuntimeMsg::CoordinatorReady {
            coordinator,
            watch_cancel,
        } => {
            ctx.coordinator = Some(coordinator);
            ctx.watch_cancel = Some(watch_cancel);
            state.set_online(true);
            ctx.schedule_reload();
            if state.screen == ActiveScreen::AddFolder {
                trigger_preview_if_ready(views, ctx);
            }
        }
        RuntimeMsg::BindingEvent(ev) => {
            let needs_reload = !matches!(
                ev.event,
                tgtrunk_model::SyncEvent::Progress { .. }
                    | tgtrunk_model::SyncEvent::Preparing { .. }
                    | tgtrunk_model::SyncEvent::WaitingForSlot { .. }
                    | tgtrunk_model::SyncEvent::QueueSeeded { .. }
            );
            state.apply_binding_event(&ev, now_unix());
            // High-frequency byte ticks update in memory; skip redundant disk scans per tick.
            if needs_reload {
                ctx.schedule_reload();
            }
        }
        RuntimeMsg::SnapshotLoaded(snap) => {
            ctx.reload_in_flight = false;
            if let Some(snap) = snap {
                apply_cached_snapshot(*snap, state, views);
            }
            if ctx.reload_pending {
                ctx.schedule_reload();
            }
        }
        RuntimeMsg::LocalFolderScanned {
            binding_id,
            entries,
        } => {
            state.file_index.set_local_scan(binding_id, entries);
            state.refresh_file_index_rows();
            state.sync_pending_local_transfers();
        }
        RuntimeMsg::CacheSizeUpdated(bytes) => views.settings.tech.tdlib_cache_bytes = bytes,
        RuntimeMsg::AccountLoaded(info) => state.account_info = info,
        RuntimeMsg::TitlesRefreshed => ctx.schedule_reload(),
        RuntimeMsg::PreviewReady {
            generation,
            preview,
        } => {
            if generation != ctx.preview_generation {
                return;
            }
            views.onboarding.preview_status =
                super::onboarding_port::PreviewStatus::Ready(preview.clone());
            views.workspace.add_sync.preview =
                super::add_sync_sheet::AddSyncPreview::Ready(preview.clone());
            views.add_folder.preview = DryRunCounts {
                upload: preview.uploads,
                download: preview.downloads,
                skipped_over_limit: preview.skipped_too_large.len() + preview.skipped_os.len(),
                cloud: preview.cloud_only,
            };
        }
        RuntimeMsg::FolderPicked {
            target_onboarding,
            result,
        } => {
            use super::folder_picker_port::FolderPickResult;
            views.workspace.add_sync.picking_folder = false;
            match result {
                FolderPickResult::Selected(path) => {
                    let display = crate::display_path(&path);
                    if target_onboarding {
                        views.onboarding.folder_input.set_text(display);
                        views.onboarding.overlay = super::first_sync::Step3Overlay::None;
                    } else {
                        views.workspace.add_sync.folder_path = display;
                        views.workspace.add_sync.subfolder_manually_edited = false;
                        views.workspace.add_sync.error = None;
                        super::dispatch::trigger_add_sync_preview(state, views, ctx);
                    }
                }
                FolderPickResult::UnavailableFallbackToTui => {
                    if target_onboarding {
                        views.onboarding.open_folder_picker(&ctx.theme);
                    } else {
                        views.workspace.add_sync.open_fallback_explorer(&ctx.theme);
                    }
                }
                FolderPickResult::Cancelled => {}
            }
        }
        RuntimeMsg::TaskOk(m) | RuntimeMsg::Notice(m) => {
            views
                .workspace
                .toasts
                .push(m.clone(), ToastTone::Ok, Instant::now());
            #[cfg(not(test))]
            {
                use super::notifier::NotifierPort as _;
                let _ = super::notifier::NativeNotifier.notify(
                    "TgTrunk",
                    &m,
                    state.preferences.desktop_notify_mode,
                );
            }
            state.record_notice(m, now_unix());
            ctx.schedule_reload();
        }
        RuntimeMsg::TaskErr(m) => {
            views.workspace.opening_file = None;
            views.workspace.add_sync.creating_channel = false;
            views
                .workspace
                .toasts
                .push(m.clone(), ToastTone::Error, Instant::now());
            #[cfg(not(test))]
            {
                use super::notifier::NotifierPort as _;
                let _ = super::notifier::NativeNotifier.notify(
                    "TgTrunk — Attention needed",
                    &m,
                    state.preferences.desktop_notify_mode,
                );
            }
            state.record_warning(m, now_unix());
            ctx.schedule_reload();
        }
        RuntimeMsg::Warning(m) => {
            views.workspace.add_sync.creating_channel = false;
            if m.starts_with("Could not create channel") {
                views.workspace.add_sync.error = Some(m.clone());
            } else if m.starts_with("Preview failed") {
                if let Some(ch) = views.workspace.add_sync.selected_channel_opt()
                    && let Some(conflict) = super::mapping_conflict::map_backend_binding_error(
                        &m,
                        ch.channel_id,
                        &ch.title,
                        &state.bindings,
                        &views.workspace.add_sync.channels,
                        super::os_path::HostOs::current(),
                    )
                {
                    views.workspace.add_sync.preview =
                        super::add_sync_sheet::AddSyncPreview::Blocked(conflict);
                    views.workspace.add_sync.error = None;
                } else {
                    views.workspace.add_sync.preview =
                        super::add_sync_sheet::AddSyncPreview::Error(m.clone());
                    views.workspace.add_sync.error = Some(m.clone());
                }
            }
            views
                .workspace
                .toasts
                .push(m.clone(), ToastTone::Warn, Instant::now());
            state.record_warning(m, now_unix());
            ctx.schedule_reload();
        }
        RuntimeMsg::UpdateChecked(Ok(Some(r))) => {
            state.update_state = UpdateViewState::Available(r);
        }
        RuntimeMsg::UpdateChecked(Ok(None)) => state.update_state = UpdateViewState::Idle,
        RuntimeMsg::UpdateChecked(Err(e)) => state.update_state = UpdateViewState::Error(e),
        RuntimeMsg::UpdateApplied(Ok(v)) => {
            state.update_state = UpdateViewState::AfterUpdate {
                version: v,
                notes: "Restart TgTrunk to run the updated version".to_owned(),
                previous_version: Some(ctx.current_version.to_owned()),
            };
        }
        RuntimeMsg::UpdateApplied(Err(e)) => {
            state.update_state = UpdateViewState::Error(format!("Update failed: {e}"));
        }
        RuntimeMsg::UpdateRolledBack(Ok(())) => {
            state.update_state = UpdateViewState::Idle;
            state.record_notice("Previous version restored; restart TgTrunk", now_unix());
        }
        RuntimeMsg::UpdateRolledBack(Err(e)) => {
            state.update_state = UpdateViewState::Error(format!("Rollback failed: {e}"));
        }
        RuntimeMsg::CacheCleared(Ok(bytes)) => {
            ctx.schedule_cache_size_refresh();
            state.record_notice(
                format!("Cleared {} of cache", indicatif::HumanBytes(bytes)),
                now_unix(),
            );
        }
        RuntimeMsg::CacheCleared(Err(e)) => {
            state.record_warning(format!("Cache clear failed: {e}"), now_unix());
        }
        RuntimeMsg::SignedOut { restarted } => {
            ctx.signing_out = false;
            match restarted {
                Ok(tr) => ctx.transport = Some(tr),
                Err(e) => state
                    .record_warning(format!("Reconnect after sign out failed: {e}"), now_unix()),
            }
        }
    }
}

fn apply_auth_state(
    st: AuthorizationState,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) {
    match st {
        AuthorizationState::WaitPhoneNumber => {
            state.screen = ActiveScreen::Onboarding;
            state.onboarding_step = 2;
            views.onboarding.step = 2;
            views.onboarding.auth_error = None;
            if views.onboarding.selected_auth_method()
                == super::onboarding_port::AuthMethod::QrPreview
                && let Some(tr) = ctx.transport.clone()
            {
                views.onboarding.auth_step = AuthSubStep::QrPreview;
                views.onboarding.set_busy("Requesting QR code…");
                let tx = ctx.msg_tx.clone();
                tokio::spawn(async move {
                    if let Err(err) = tr.request_qr_code_auth().await {
                        let _ = tx.send(RuntimeMsg::AuthError(err.to_string())).await;
                    }
                });
            } else {
                views.onboarding.auth_step = AuthSubStep::Phone;
                views.onboarding.clear_busy();
            }
        }
        AuthorizationState::WaitCode(info) => {
            let delivery = map_code_type(&info.code_info.r#type);
            let next_delivery = info.code_info.next_type.as_ref().map(map_code_type);
            let timeout_secs = u32::try_from(info.code_info.timeout.max(0)).unwrap_or(0);
            tracing::info!(
                ?delivery,
                ?next_delivery,
                timeout_secs,
                "telegram wait_code delivery metadata received"
            );
            state.screen = ActiveScreen::Onboarding;
            (views.onboarding.step, views.onboarding.auth_step) = (2, AuthSubStep::Code);
            views.onboarding.set_wait_code_meta(WaitCodeMeta {
                delivery,
                next_delivery,
                timeout_secs,
                masked_target: mask_phone(&info.code_info.phone_number),
            });
            views.onboarding.clear_busy();
            views.onboarding.auth_error = None;
            state.onboarding_step = 2;
        }
        AuthorizationState::WaitPassword(info) => {
            state.screen = ActiveScreen::Onboarding;
            (views.onboarding.step, views.onboarding.auth_step) = (2, AuthSubStep::Password);
            views.onboarding.password_hint =
                (!info.password_hint.trim().is_empty()).then_some(info.password_hint);
            views.onboarding.clear_busy();
            views.onboarding.auth_error = None;
            state.onboarding_step = 2;
        }
        AuthorizationState::WaitOtherDeviceConfirmation(info) => {
            state.screen = ActiveScreen::Onboarding;
            (views.onboarding.step, views.onboarding.auth_step) = (2, AuthSubStep::QrPreview);
            views.onboarding.qr_link = info.link;
            views.onboarding.clear_busy();
            views.onboarding.auth_error = None;
            state.onboarding_step = 2;
        }
        AuthorizationState::Ready => {
            views.onboarding.clear_busy();
            state.set_online(true);
            if let Some(tr) = &ctx.transport {
                if !state.bindings.is_empty() && ctx.coordinator.is_none() {
                    backend::spawn_coordinator_bootstrap(
                        Arc::clone(tr),
                        Arc::clone(&ctx.ws),
                        None,
                        ctx.app_cancel.clone(),
                        ctx.msg_tx.clone(),
                    );
                    if state.screen == ActiveScreen::Onboarding {
                        state.screen = ActiveScreen::Files;
                    }
                } else if state.bindings.is_empty() {
                    views.onboarding.step = 3;
                    views.onboarding.channels_load = super::onboarding_port::ViewLoadState::Loading;
                    state.onboarding_step = 3;
                    backend::spawn_load_channels(Arc::clone(tr), ctx.msg_tx.clone());
                }
            }
        }
        AuthorizationState::Closed if !ctx.signing_out => state.set_online(false),
        _ => {}
    }
}

fn map_code_type(kind: &tgtrunk_transport_tdlib::AuthenticationCodeType) -> CodeDeliveryKind {
    use tgtrunk_transport_tdlib::AuthenticationCodeType as T;
    match kind {
        T::TelegramMessage(_) => CodeDeliveryKind::TelegramMessage,
        T::Sms(_) | T::SmsWord(_) | T::SmsPhrase(_) => CodeDeliveryKind::Sms,
        T::Call(_) | T::FlashCall(_) | T::MissedCall(_) => CodeDeliveryKind::Call,
        _ => CodeDeliveryKind::Unknown,
    }
}

fn mask_phone(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 4 {
        return None;
    }
    Some(format!("••• {}", &digits[digits.len() - 4..]))
}
