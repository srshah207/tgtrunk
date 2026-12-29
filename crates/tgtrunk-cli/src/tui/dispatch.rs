//! Keyboard routing, onboarding step transitions, and `4B` Add folder submission.

use std::fs;
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tgtrunk_model::{
    BindingId, ChannelId, ChannelRecord, RelPath, TgTrunkError, WorkspaceStore,
    strip_verbatim_prefix,
};
use tgtrunk_store::SqliteWorkspaceStore;

use super::actions::Action;
use super::add_folder::{self, AddFolderField, DryRunCounts};
use super::backend::{self, PreviewRequest, RuntimeMsg};
use super::onboarding::{self, AuthSubStep};
use super::runtime::{LiveContext, PreviewInputKey, UiViews};
use super::state::{ActiveScreen, AppState};
use super::{activity, files, folders, now_unix, settings};

pub fn handle_key_event(
    key: KeyEvent,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) -> Option<Action> {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Action::Quit);
    }
    if state.show_help && matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
        return Some(Action::ToggleHelp);
    }
    let in_text_screen = matches!(
        state.screen,
        ActiveScreen::Onboarding | ActiveScreen::AddFolder
    ) || (state.screen == ActiveScreen::Files && views.files.searching);
    if !in_text_screen && key.modifiers.is_empty() {
        match key.code {
            KeyCode::Char('q') => return Some(Action::Quit),
            KeyCode::Char('?') => return Some(Action::ToggleHelp),
            KeyCode::Char('1') => return Some(Action::Navigate(ActiveScreen::Files)),
            KeyCode::Char('2') => return Some(Action::Navigate(ActiveScreen::Folders)),
            KeyCode::Char('3') => return Some(Action::Navigate(ActiveScreen::Activity)),
            KeyCode::Char('4') => return Some(Action::Navigate(ActiveScreen::Settings)),
            KeyCode::Char('s') if state.screen != ActiveScreen::Settings => {
                return Some(Action::TriggerSyncAll);
            }
            _ => {}
        }
    }
    match state.screen {
        ActiveScreen::Onboarding => handle_onboarding_key(key, state, views, ctx),
        ActiveScreen::Files => files::handle_key(key, state, &mut views.files),
        ActiveScreen::Folders => folders::handle_key(key, state, &mut views.folders),
        ActiveScreen::AddFolder => {
            let was_creating = views.add_folder.creating_channel
                && views.add_folder.focused == AddFolderField::TelegramChannel;
            let act = add_folder::handle_key(key, &mut views.add_folder, &ctx.theme);
            if was_creating && !views.add_folder.creating_channel {
                ctx.pending_add_after_channel = false;
            }
            if act.is_none() {
                trigger_preview_if_ready(views, ctx);
            }
            act
        }
        ActiveScreen::Activity => activity::handle_key(key, state, &mut views.activity),
        ActiveScreen::Settings => settings::handle_key(key, state, &mut views.settings),
    }
}

fn handle_onboarding_key(
    key: KeyEvent,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) -> Option<Action> {
    let (prev_step, prev_auth) = (views.onboarding.step, views.onboarding.auth_step);
    let phone_val = views.onboarding.phone.value().trim().to_owned();
    let code_val = views.onboarding.code.value().trim().to_owned();
    let pw_val = views.onboarding.password.value().to_owned();
    let (creating, new_title) = (
        views.onboarding.creating_channel,
        views.onboarding.new_channel_title.value().trim().to_owned(),
    );
    let act = onboarding::handle_key(key, &mut views.onboarding);

    if prev_step == 1 && views.onboarding.step == 2 {
        let id = views.onboarding.api_id.value().trim().to_owned();
        let hash = views.onboarding.api_hash.value().trim().to_owned();
        match backend::save_api_credentials(&id, &hash) {
            Ok(()) => {
                views.onboarding.auth_error = Some("Connecting to Telegram…".to_owned());
                backend::spawn_tdlib_connect(
                    ctx.data_dir.clone(),
                    ctx.msg_tx.clone(),
                    ctx.app_cancel.child_token(),
                );
            }
            Err(err) => {
                views.onboarding.step = 1;
                views.onboarding.auth_error = Some(err);
            }
        }
        state.onboarding_step = views.onboarding.step;
        return None;
    }
    if prev_step == 2 && key.code == KeyCode::Enter {
        // Hold step/sub-step until TDLib emits AuthorizationState updates.
        views.onboarding.step = 2;
        views.onboarding.auth_step = prev_auth;
        state.onboarding_step = 2;
        let field_val = match prev_auth {
            AuthSubStep::Phone => phone_val,
            AuthSubStep::Code => code_val,
            AuthSubStep::Password => pw_val,
        };
        if let Err(msg) = validate_step2_submit(ctx.transport.is_some(), prev_auth, &field_val) {
            views.onboarding.auth_error = Some(msg);
            return None;
        }
        let tr = ctx.transport.clone()?;
        views.onboarding.auth_error = None;
        let tx = ctx.msg_tx.clone();
        tokio::spawn(async move {
            let res = match prev_auth {
                AuthSubStep::Phone => tr.submit_phone(&field_val).await,
                AuthSubStep::Code => tr.submit_code(&field_val).await,
                AuthSubStep::Password => tr.submit_password(&field_val).await,
            };
            if let Err(err) = res {
                let _ = tx.send(RuntimeMsg::AuthError(err.to_string())).await;
            }
        });
        return None;
    }
    if prev_step == 3 && matches!(act, Some(Action::Navigate(ActiveScreen::AddFolder))) {
        if creating && !new_title.is_empty() {
            if let Some(tr) = &ctx.transport {
                backend::spawn_create_channel(
                    Arc::clone(tr),
                    new_title,
                    ActiveScreen::AddFolder,
                    false,
                    ctx.msg_tx.clone(),
                );
                return None;
            }
        } else if let Some(ch) = views
            .onboarding
            .channels
            .get(views.onboarding.selected_channel)
        {
            let _ = ensure_channel_row(&ctx.ws, ch.channel_id, &ch.title, now_unix());
            ctx.sync_channel_lists(views);
            views.add_folder.selected_channel = views.onboarding.selected_channel;
        }
    }
    state.onboarding_step = views.onboarding.step;
    act
}

pub(super) fn validate_step2_submit(
    has_transport: bool,
    auth_step: AuthSubStep,
    value: &str,
) -> Result<(), String> {
    if !has_transport {
        return Err("Still connecting to Telegram — wait a moment.".to_owned());
    }
    let label = match auth_step {
        AuthSubStep::Phone => "phone number",
        AuthSubStep::Code => "login code",
        AuthSubStep::Password => "two-step password",
    };
    if value.trim().is_empty() {
        return Err(format!("Enter your {label} first."));
    }
    Ok(())
}

pub(super) fn ensure_channel_row(
    ws: &SqliteWorkspaceStore,
    channel_id: ChannelId,
    title: &str,
    now: i64,
) -> Result<(), TgTrunkError> {
    match ws.get_channel(channel_id)? {
        None => ws.upsert_channel(&ChannelRecord {
            channel_id,
            title: title.to_owned(),
            checkpoint_msg_id: None,
            last_loro_vv: None,
            last_snapshot_edit_date: 0,
            last_seen_at: Some(now),
        }),
        Some(existing) if !title.trim().is_empty() && existing.title != title => {
            ws.update_channel_title(channel_id, title, now)
        }
        Some(_) => Ok(()),
    }
}

pub(super) fn trigger_preview_if_ready(views: &mut UiViews, ctx: &mut LiveContext) {
    if !views.add_folder.can_submit() || views.add_folder.creating_channel {
        return;
    }
    let Some(coord) = &ctx.coordinator else {
        return;
    };
    let root = views.add_folder.resolved_folder_path();
    let Some(ch) = views
        .add_folder
        .channels
        .get(views.add_folder.selected_channel)
    else {
        return;
    };
    let sub = views.add_folder.subfolder_input.value().trim();
    let prefix = if sub.is_empty() {
        None
    } else {
        let Ok(p) = RelPath::parse(sub) else {
            return;
        };
        Some(p)
    };
    if !root.is_dir() {
        if let Some(c) = ctx.preview_cancel.take() {
            c.cancel();
        }
        ctx.last_preview_key = None;
        ctx.preview_generation = ctx.preview_generation.wrapping_add(1);
        views.add_folder.preview = DryRunCounts::default();
        return;
    }
    let key = PreviewInputKey {
        local_root: root.clone(),
        channel_id: ch.channel_id,
        remote_prefix: prefix.clone(),
        sync_mode: views.add_folder.sync_mode,
        delete_policy: views.add_folder.delete_policy,
    };
    if ctx.last_preview_key.as_ref() == Some(&key) {
        return;
    }
    if let Some(c) = ctx.preview_cancel.take() {
        c.cancel();
    }
    ctx.preview_generation = ctx.preview_generation.wrapping_add(1);
    let generation = ctx.preview_generation;
    ctx.last_preview_key = Some(key);
    let cancel = ctx.app_cancel.child_token();
    ctx.preview_cancel = Some(cancel.clone());
    backend::spawn_preview_binding(
        Arc::clone(coord),
        PreviewRequest {
            generation,
            local_root: root,
            channel_id: ch.channel_id,
            remote_prefix: prefix,
            sync_mode: views.add_folder.sync_mode,
            delete_policy: views.add_folder.delete_policy,
        },
        cancel,
        ctx.msg_tx.clone(),
    );
}

pub(super) fn submit_add_folder(state: &mut AppState, views: &mut UiViews, ctx: &mut LiveContext) {
    let root = views.add_folder.resolved_folder_path();
    if !root.is_dir() {
        views.add_folder.error = Some("Folder does not exist".to_owned());
        return;
    }
    let root = strip_verbatim_prefix(fs::canonicalize(&root).unwrap_or(root));
    let sub = views.add_folder.subfolder_input.value().trim();
    let prefix = if sub.is_empty() {
        None
    } else {
        match RelPath::parse(sub) {
            Ok(p) => Some(p),
            Err(e) => {
                views.add_folder.error = Some(format!("Invalid subfolder: {e}"));
                return;
            }
        }
    };
    if views.add_folder.creating_channel {
        let title = views.add_folder.new_channel_title.value().trim().to_owned();
        if title.is_empty() {
            views.add_folder.error = Some("Enter a channel title".to_owned());
            return;
        }
        match &ctx.transport {
            Some(tr) => {
                ctx.pending_add_after_channel = true;
                backend::spawn_create_channel(
                    Arc::clone(tr),
                    title,
                    ActiveScreen::AddFolder,
                    true,
                    ctx.msg_tx.clone(),
                );
            }
            None => views.add_folder.error = Some("Telegram not connected yet".to_owned()),
        }
        return;
    }
    let Some(ch) = views
        .add_folder
        .channels
        .get(views.add_folder.selected_channel)
        .cloned()
    else {
        views.add_folder.error = Some("Select a Telegram channel".to_owned());
        return;
    };
    let (mode, policy) = (views.add_folder.sync_mode, views.add_folder.delete_policy);
    if let Some(coord) = ctx.coordinator.clone() {
        match coord.add_binding(&root, ch.channel_id, &ch.title, prefix, mode, policy) {
            Ok(b) => {
                views.add_folder.error = None;
                views.add_folder.preview = DryRunCounts::default();
                ctx.cancel_add_folder_pending();
                ctx.schedule_reload();
                state.screen = ActiveScreen::Files;
                backend::spawn_sync_binding(coord, b.binding_id, ctx.msg_tx.clone());
            }
            Err(err) => views.add_folder.error = Some(err.to_string()),
        }
    } else if let Some(tr) = ctx.transport.clone() {
        let binding = tgtrunk_model::SyncBinding {
            binding_id: BindingId::new(),
            channel_id: ch.channel_id,
            local_root: Some(root),
            remote_prefix: prefix,
            sync_mode: mode,
            delete_policy: policy,
            paused: false,
            created_at: now_unix(),
        };
        let _ = ensure_channel_row(&ctx.ws, ch.channel_id, &ch.title, now_unix());
        if let Err(err) = ctx.ws.create_binding(&binding) {
            views.add_folder.error = Some(err.to_string());
            return;
        }
        views.add_folder.error = None;
        ctx.cancel_add_folder_pending();
        ctx.schedule_reload();
        state.screen = ActiveScreen::Files;
        backend::spawn_coordinator_bootstrap(
            tr,
            Arc::clone(&ctx.ws),
            Some(binding.binding_id),
            ctx.app_cancel.clone(),
            ctx.msg_tx.clone(),
        );
    } else {
        views.add_folder.error = Some("Telegram not connected yet".to_owned());
    }
}
