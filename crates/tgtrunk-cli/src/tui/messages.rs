//! Async `RuntimeMsg` reducers updating `AppState` and `UiViews` from background tasks.

use std::sync::Arc;

use tgtrunk_model::{ChannelRecord, WorkspaceStore};
use tgtrunk_transport_tdlib::AuthorizationState;

use super::add_folder::{ChannelOption, DryRunCounts};
use super::backend::{self, RuntimeMsg};
use super::dispatch::submit_add_folder;
use super::now_unix;
use super::onboarding::AuthSubStep;
use super::runtime::{LiveContext, UiViews};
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
        } => {
            let idx = ctx.channels.len();
            ctx.channels.push(ChannelOption {
                channel_id: channel.id,
                title: channel.title.clone(),
            });
            let _ = ctx.ws.upsert_channel(&ChannelRecord {
                channel_id: channel.id,
                title: channel.title,
                checkpoint_msg_id: None,
                last_loro_vv: None,
                last_snapshot_edit_date: 0,
                last_seen_at: Some(now_unix()),
            });
            ctx.sync_channel_lists(views);
            views.onboarding.creating_channel = false;
            views.add_folder.creating_channel = false;
            views.add_folder.selected_channel = idx;
            views.onboarding.selected_channel = idx;
            if ctx.pending_add_after_channel {
                ctx.pending_add_after_channel = false;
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
            ctx.reload_cached(state, views);
        }
        RuntimeMsg::BindingEvent(ev) => {
            state.apply_binding_event(&ev, now_unix());
            ctx.reload_cached(state, views);
        }
        RuntimeMsg::AccountLoaded(info) => state.account_info = info,
        RuntimeMsg::TitlesRefreshed => ctx.reload_cached(state, views),
        RuntimeMsg::PreviewReady(p) => {
            views.add_folder.preview = DryRunCounts {
                upload: p.uploads,
                download: p.downloads,
                skipped_over_limit: p.skipped_too_large.len() + p.skipped_os.len(),
                cloud: p.cloud_only,
            };
        }
        RuntimeMsg::TaskOk(m) | RuntimeMsg::Notice(m) => {
            state.record_notice(m, now_unix());
            ctx.reload_cached(state, views);
        }
        RuntimeMsg::TaskErr(m) | RuntimeMsg::Warning(m) => {
            state.record_warning(m, now_unix());
            ctx.reload_cached(state, views);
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
            ctx.reload_cached(state, views);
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
