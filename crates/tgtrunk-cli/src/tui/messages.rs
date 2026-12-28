//! Async `RuntimeMsg` reducers updating `AppState` and `UiViews` from background tasks.

use std::sync::Arc;

use tgtrunk_transport_tdlib::AuthorizationState;

use super::add_folder::{ChannelOption, DryRunCounts};
use super::backend::{self, RuntimeMsg};
use super::dispatch::{ensure_channel_row, submit_add_folder, trigger_preview_if_ready};
use super::now_unix;
use super::onboarding::AuthSubStep;
use super::runtime::{LiveContext, UiViews, apply_cached_snapshot};
use super::state::{ActiveScreen, AppState, UpdateViewState};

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
            views.onboarding.auth_attempts = views.onboarding.auth_attempts.saturating_add(1);
            views.onboarding.auth_error = Some(err.clone());
            state.record_warning(err, now_unix());
        }
        RuntimeMsg::ChannelsLoaded(list) => {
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
            let idx = ctx.channels.len();
            ctx.channels.push(ChannelOption {
                channel_id: channel.id,
                title: channel.title.clone(),
            });
            let _ = ensure_channel_row(&ctx.ws, channel.id, &channel.title, now_unix());
            ctx.sync_channel_lists(views);
            views.onboarding.creating_channel = false;
            views.add_folder.creating_channel = false;
            views.add_folder.selected_channel = idx;
            views.onboarding.selected_channel = idx;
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
            state.online = true;
            ctx.schedule_reload();
            if state.screen == ActiveScreen::AddFolder {
                trigger_preview_if_ready(views, ctx);
            }
        }
        RuntimeMsg::BindingEvent(ev) => {
            state.apply_binding_event(&ev, now_unix());
            ctx.schedule_reload();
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
            views.add_folder.preview = DryRunCounts {
                upload: preview.uploads,
                download: preview.downloads,
                skipped_over_limit: preview.skipped_too_large.len() + preview.skipped_os.len(),
                cloud: preview.cloud_only,
            };
        }
        RuntimeMsg::TaskOk(m) | RuntimeMsg::Notice(m) => {
            state.record_notice(m, now_unix());
            ctx.schedule_reload();
        }
        RuntimeMsg::TaskErr(m) | RuntimeMsg::Warning(m) => {
            state.record_warning(m, now_unix());
            ctx.schedule_reload();
        }
        RuntimeMsg::UpdateChecked(Ok(Some(r))) => {
            state.update_state = UpdateViewState::Available(r)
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
            (views.onboarding.step, views.onboarding.auth_step) = (2, AuthSubStep::Phone);
            views.onboarding.auth_error = None;
            state.onboarding_step = 2;
        }
        AuthorizationState::WaitCode(_) => {
            (views.onboarding.step, views.onboarding.auth_step) = (2, AuthSubStep::Code);
            views.onboarding.auth_error = None;
            state.onboarding_step = 2;
        }
        AuthorizationState::WaitPassword(_) => {
            (views.onboarding.step, views.onboarding.auth_step) = (2, AuthSubStep::Password);
            views.onboarding.auth_error = None;
            state.onboarding_step = 2;
        }
        AuthorizationState::Ready => {
            state.online = true;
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
                    state.onboarding_step = 3;
                    backend::spawn_load_channels(Arc::clone(tr), ctx.msg_tx.clone());
                }
            }
        }
        AuthorizationState::Closed if !ctx.signing_out => state.online = false,
        _ => {}
    }
}
