//! Keyboard routing, onboarding step transitions, and `4B` Add folder submission.

use std::fs;
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use rat_widget::text::clipboard::{Clipboard, LocalClipboard};
use tgtrunk_model::{
    BindingId, ChannelId, ChannelRecord, RelPath, TgTrunkError, WorkspaceStore,
    strip_verbatim_prefix,
};
use tgtrunk_store::SqliteWorkspaceStore;

use super::actions::Action;
use super::add_folder::{self, AddFolderField, DryRunCounts};
use super::backend::{self, PreviewRequest, RuntimeMsg};
use super::onboarding::AuthSubStep;
use super::onboarding_port::{AuthMethod, OnboardingIntent};
use super::runtime::{LiveContext, PreviewInputKey, UiViews};
use super::state::{ActiveScreen, AppState};
use super::{activity, folders, now_unix};

pub fn handle_key_event(
    key: KeyEvent,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) -> Option<Action> {
    if key.code == KeyCode::Char('q') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Action::Quit);
    }
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        let on_files_with_row = state.screen == ActiveScreen::Files
            && views.workspace.modals.is_empty()
            && !views.spotlight_open
            && views.quick_look.is_none()
            && views.workspace.scope != super::workspace::WorkspaceScope::Home
            && !views.workspace.filtered_files(state).is_empty();
        if !on_files_with_row {
            return Some(Action::Quit);
        }
    }
    // Route 100% of events through central `ModalHost` first whenever any popup is open.
    if !views.workspace.modals.is_empty() {
        match views.workspace.modals.handle_key(key) {
            super::modal_host::ModalKeyDecision::Quit => return Some(Action::Quit),
            super::modal_host::ModalKeyDecision::Consumed => return None,
            super::modal_host::ModalKeyDecision::Popped(kind) => {
                handle_modal_popped(kind, views);
                return None;
            }
            super::modal_host::ModalKeyDecision::ForwardToTop(kind) => {
                return match kind {
                    super::modal_host::ModalKind::SyncSettingsRow(_) => {
                        let out = views.workspace.sync_settings.as_mut().and_then(|sheet| {
                            super::sync_settings_sheet::handle_key(key, sheet, &state.bindings)
                        });
                        match out {
                            Some(super::sync_settings_sheet::SyncSettingsIntent::Close) => {
                                views.workspace.sync_settings = None;
                                let _ = views.workspace.modals.pop();
                                views.workspace.sync_overlay_from_modals();
                                None
                            }
                            Some(super::sync_settings_sheet::SyncSettingsIntent::Save(upd)) => {
                                Some(Action::UpdateBinding(Box::new(upd)))
                            }
                            None => None,
                        }
                    }
                    super::modal_host::ModalKind::AddSyncSheet
                    | super::modal_host::ModalKind::SyncSettingsGlobal
                    | super::modal_host::ModalKind::CreateChannelSheet => {
                        let out =
                            super::add_sync_events::handle_key(key, &mut views.workspace.add_sync);
                        sync_add_sync_modals(&mut views.workspace, out.as_ref());
                        out.and_then(map_add_sync_intent)
                    }
                    super::modal_host::ModalKind::Spotlight => {
                        handle_spotlight_key(key, state, views)
                    }
                    super::modal_host::ModalKind::QuickLook => {
                        handle_quick_look_key(key, state, views)
                    }
                    _ => super::workspace::handle_key(key, state, &mut views.workspace),
                };
            }
            super::modal_host::ModalKeyDecision::NotHandled => {}
        }
    }
    if state.screen == ActiveScreen::Files
        && views.workspace.overlay == super::workspace::WorkspaceOverlay::AddSync
    {
        return super::add_sync_events::handle_key(key, &mut views.workspace.add_sync)
            .and_then(map_add_sync_intent);
    }
    if views.quick_look.is_some() {
        match key.code {
            KeyCode::Esc | KeyCode::Char(' ') => views.quick_look = None,
            KeyCode::Right | KeyCode::Left => {
                let rows = views.workspace.filtered_files(state);
                if !rows.is_empty()
                    && let Some((idx, _)) = views.quick_look
                {
                    let next = if key.code == KeyCode::Right {
                        (idx + 1) % rows.len()
                    } else {
                        (idx + rows.len() - 1) % rows.len()
                    };
                    views.workspace.selected_row = next;
                    views.quick_look =
                        Some((next, super::quick_look::load_preview_content(&rows[next])));
                }
            }
            _ => {}
        }
        return None;
    }
    if views.spotlight_open {
        match key.code {
            KeyCode::Esc => {
                views.spotlight_open = false;
                views.spotlight_query.clear();
            }
            KeyCode::Backspace => {
                views.spotlight_query.pop();
                views.spotlight_sel = 0;
            }
            KeyCode::Down => {
                let len = super::spotlight::search(state, &views.spotlight_query).len();
                if len > 0 {
                    views.spotlight_sel = (views.spotlight_sel + 1) % len;
                }
            }
            KeyCode::Up => {
                let len = super::spotlight::search(state, &views.spotlight_query).len();
                if len > 0 {
                    views.spotlight_sel = (views.spotlight_sel + len - 1) % len;
                }
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                views.spotlight_query.push(ch);
                views.spotlight_sel = 0;
            }
            KeyCode::Enter => {
                return execute_spotlight_hit(views.spotlight_sel, state, views);
            }
            _ => {}
        }
        return None;
    }
    if key.code == KeyCode::Char('k') && key.modifiers.contains(KeyModifiers::CONTROL) {
        views.spotlight_open = true;
        views.spotlight_sel = 0;
        views
            .workspace
            .modals
            .push(super::modal_host::ModalKind::Spotlight);
        return None;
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
        ActiveScreen::Onboarding => {
            let clip = LocalClipboard::new();
            handle_onboarding_event_live(&Event::Key(key), &clip, state, views, ctx)
        }
        ActiveScreen::Files
            if key.code == KeyCode::Char(' ')
                && views.workspace.scope != super::workspace::WorkspaceScope::Home =>
        {
            open_quick_look_selected(state, views);
            None
        }
        ActiveScreen::Files if key.code == KeyCode::Char('/') => {
            views.spotlight_open = true;
            views.spotlight_sel = 0;
            views
                .workspace
                .modals
                .push(super::modal_host::ModalKind::Spotlight);
            None
        }
        ActiveScreen::Files => super::workspace::handle_key(key, state, &mut views.workspace),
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
        ActiveScreen::Settings => {
            if let super::workspace::WorkspaceOverlay::ConfirmRemove(bid) = views.workspace.overlay
            {
                return match key.code {
                    KeyCode::Esc => {
                        views
                            .workspace
                            .set_overlay(super::workspace::WorkspaceOverlay::None);
                        None
                    }
                    KeyCode::Enter => {
                        views
                            .workspace
                            .set_overlay(super::workspace::WorkspaceOverlay::None);
                        Some(Action::ConfirmRemoveBinding(bid))
                    }
                    _ => None,
                };
            }
            super::settings_macos::handle_key(key, state, &mut views.mac_settings_tab)
        }
    }
}

pub(super) fn open_quick_look_selected(state: &AppState, views: &mut UiViews) {
    let rows = views.workspace.filtered_files(state);
    if let Some(row) = rows.get(views.workspace.selected_row) {
        views.quick_look = Some((
            views.workspace.selected_row,
            super::quick_look::load_preview_content(row),
        ));
        views
            .workspace
            .modals
            .push(super::modal_host::ModalKind::QuickLook);
    }
}

fn handle_quick_look_key(key: KeyEvent, state: &AppState, views: &mut UiViews) -> Option<Action> {
    match key.code {
        KeyCode::Esc | KeyCode::Char(' ') => {
            views.quick_look = None;
            let _ = views.workspace.modals.pop();
            views.workspace.sync_overlay_from_modals();
        }
        KeyCode::Right | KeyCode::Left => {
            let rows = views.workspace.filtered_files(state);
            if !rows.is_empty()
                && let Some((idx, _)) = views.quick_look
            {
                let next = if key.code == KeyCode::Right {
                    (idx + 1) % rows.len()
                } else {
                    (idx + rows.len() - 1) % rows.len()
                };
                views.workspace.selected_row = next;
                views.quick_look =
                    Some((next, super::quick_look::load_preview_content(&rows[next])));
            }
        }
        _ => {}
    }
    None
}

fn handle_spotlight_key(
    key: KeyEvent,
    state: &mut AppState,
    views: &mut UiViews,
) -> Option<Action> {
    match key.code {
        KeyCode::Esc => {
            views.spotlight_open = false;
            views.spotlight_query.clear();
            let _ = views.workspace.modals.pop();
            views.workspace.sync_overlay_from_modals();
        }
        KeyCode::Backspace => {
            views.spotlight_query.pop();
            views.spotlight_sel = 0;
        }
        KeyCode::Down => {
            let len = super::spotlight::search(state, &views.spotlight_query).len();
            if len > 0 {
                views.spotlight_sel = (views.spotlight_sel + 1) % len;
            }
        }
        KeyCode::Up => {
            let len = super::spotlight::search(state, &views.spotlight_query).len();
            if len > 0 {
                views.spotlight_sel = (views.spotlight_sel + len - 1) % len;
            }
        }
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            views.spotlight_query.push(ch);
            views.spotlight_sel = 0;
        }
        KeyCode::Enter => {
            return execute_spotlight_hit(views.spotlight_sel, state, views);
        }
        _ => {}
    }
    None
}

pub(super) fn execute_spotlight_hit(
    selected: usize,
    state: &mut AppState,
    views: &mut UiViews,
) -> Option<Action> {
    let hits = super::spotlight::search(state, &views.spotlight_query);
    let hit = hits.get(selected)?;
    views.spotlight_open = false;
    views.spotlight_query.clear();
    if views.workspace.modals.top() == Some(super::modal_host::ModalKind::Spotlight) {
        let _ = views.workspace.modals.pop();
        views.workspace.sync_overlay_from_modals();
    }
    match hit.kind {
        super::spotlight::SpotlightHitKind::File(i) => {
            let target = state.file_rows.get(i)?;
            let filtered = views.workspace.filtered_files(state);
            if let Some(pos) = filtered
                .iter()
                .position(|r| r.binding_id == target.binding_id && r.rel_path == target.rel_path)
            {
                views.workspace.selected_row = pos;
            } else {
                // Jump to All Files when the Spotlight hit lies outside the current folder filter.
                views
                    .workspace
                    .push_scope(super::workspace::WorkspaceScope::AllFiles);
                let all_pos = views.workspace.filtered_files(state).iter().position(|r| {
                    r.binding_id == target.binding_id && r.rel_path == target.rel_path
                });
                views.workspace.selected_row = all_pos.unwrap_or(0);
            }
            Some(super::home_events::open_or_fetch_row(target))
        }
        super::spotlight::SpotlightHitKind::Folder(i) => {
            if let Some(b) = state.bindings.get(i) {
                views
                    .workspace
                    .push_scope(super::workspace::WorkspaceScope::Folder(
                        b.binding.binding_id,
                    ));
            }
            Some(Action::Navigate(ActiveScreen::Files))
        }
        super::spotlight::SpotlightHitKind::Channel(cid) => {
            views
                .workspace
                .push_scope(super::workspace::WorkspaceScope::Channel(cid));
            Some(Action::Navigate(ActiveScreen::Files))
        }
        super::spotlight::SpotlightHitKind::Command("add_folder") => Some(Action::OpenAddSyncSheet),
        super::spotlight::SpotlightHitKind::Command("create_channel") => {
            Some(Action::OpenCreateChannel)
        }
        super::spotlight::SpotlightHitKind::Command("settings") => Some(Action::OpenSettings(
            super::state::SettingsCategory::Updates,
        )),
        super::spotlight::SpotlightHitKind::Command("sync_now") => Some(Action::TriggerSyncAll),
        super::spotlight::SpotlightHitKind::Command("toggle_inspector") => {
            views.workspace.inspector_open = !views.workspace.inspector_open;
            Some(Action::Navigate(ActiveScreen::Files))
        }
        super::spotlight::SpotlightHitKind::Command(_) => None,
    }
}

pub(super) fn handle_mouse_event_live(
    mouse: crossterm::event::MouseEvent,
    hits: &super::state::HitRegistry,
    state: &mut AppState,
    views: &mut UiViews,
) -> Option<Action> {
    // Route 100% of pointer events through central `ModalHost` first (zero click-through).
    if !views.workspace.modals.is_empty() {
        match views.workspace.modals.handle_mouse(mouse) {
            super::modal_host::ModalMouseDecision::Consumed => return None,
            super::modal_host::ModalMouseDecision::Popped(kind) => {
                handle_modal_popped(kind, views);
                return None;
            }
            super::modal_host::ModalMouseDecision::ForwardToTop(kind) => {
                return match kind {
                    super::modal_host::ModalKind::SyncSettingsRow(_) => {
                        let out = views.workspace.sync_settings.as_mut().and_then(|sheet| {
                            super::sync_settings_sheet::handle_mouse(mouse, sheet, &state.bindings)
                        });
                        match out {
                            Some(super::sync_settings_sheet::SyncSettingsIntent::Close) => {
                                views.workspace.sync_settings = None;
                                let _ = views.workspace.modals.pop();
                                views.workspace.sync_overlay_from_modals();
                                None
                            }
                            Some(super::sync_settings_sheet::SyncSettingsIntent::Save(upd)) => {
                                Some(Action::UpdateBinding(Box::new(upd)))
                            }
                            None => None,
                        }
                    }
                    super::modal_host::ModalKind::QuickLook => {
                        let idx = views.quick_look.as_ref().map_or(0, |(i, _)| *i);
                        match super::quick_look::handle_mouse(mouse, &views.quick_look_hits) {
                            super::quick_look::QuickLookMouseOutcome::Close => {
                                views.quick_look = None;
                                let _ = views.workspace.modals.pop();
                                views.workspace.sync_overlay_from_modals();
                                None
                            }
                            super::quick_look::QuickLookMouseOutcome::Open => {
                                let rows = views.workspace.filtered_files(state);
                                views.quick_look = None;
                                let _ = views.workspace.modals.pop();
                                views.workspace.sync_overlay_from_modals();
                                rows.get(idx).map(super::home_events::open_or_fetch_row)
                            }
                            super::quick_look::QuickLookMouseOutcome::Reveal => {
                                let rows = views.workspace.filtered_files(state);
                                rows.get(idx).map(|r| {
                                    Action::RevealExternal(crate::display_path(
                                        &r.local_root.join(r.rel_path.as_str()),
                                    ))
                                })
                            }
                            super::quick_look::QuickLookMouseOutcome::None => None,
                        }
                    }
                    super::modal_host::ModalKind::Spotlight => {
                        match super::spotlight::handle_mouse(
                            mouse,
                            &views.spotlight_hits,
                            views.spotlight_sel,
                        ) {
                            super::spotlight::SpotlightMouseOutcome::Close => {
                                views.spotlight_open = false;
                                views.spotlight_query.clear();
                                let _ = views.workspace.modals.pop();
                                views.workspace.sync_overlay_from_modals();
                                None
                            }
                            super::spotlight::SpotlightMouseOutcome::Select(i) => {
                                views.spotlight_sel = i;
                                None
                            }
                            super::spotlight::SpotlightMouseOutcome::OpenSelected(i) => {
                                execute_spotlight_hit(i, state, views)
                            }
                            super::spotlight::SpotlightMouseOutcome::QuickLookSelected(i) => {
                                let sp_hits =
                                    super::spotlight::search(state, &views.spotlight_query);
                                if let Some(h) = sp_hits.get(i)
                                    && let super::spotlight::SpotlightHitKind::File(fi) = h.kind
                                {
                                    views.spotlight_open = false;
                                    views.spotlight_query.clear();
                                    let _ = views.workspace.modals.pop();
                                    views.workspace.selected_row = fi;
                                    open_quick_look_selected(state, views);
                                }
                                None
                            }
                            super::spotlight::SpotlightMouseOutcome::None => None,
                        }
                    }
                    super::modal_host::ModalKind::AddSyncSheet
                    | super::modal_host::ModalKind::SyncSettingsGlobal
                    | super::modal_host::ModalKind::CreateChannelSheet => {
                        let out = super::add_sync_events::handle_mouse(
                            mouse,
                            &mut views.workspace.add_sync,
                        );
                        sync_add_sync_modals(&mut views.workspace, out.as_ref());
                        out.and_then(map_add_sync_intent)
                    }
                    _ => super::workspace::handle_mouse(mouse, state, &mut views.workspace),
                };
            }
            super::modal_host::ModalMouseDecision::NotHandled => {}
        }
    }
    // Route legacy overlay fallback first so backdrop clicks never leak to underlying panes.
    if let Some((idx, _)) = &views.quick_look {
        let idx = *idx;
        return match super::quick_look::handle_mouse(mouse, &views.quick_look_hits) {
            super::quick_look::QuickLookMouseOutcome::Close => {
                views.quick_look = None;
                None
            }
            super::quick_look::QuickLookMouseOutcome::Open => {
                let rows = views.workspace.filtered_files(state);
                views.quick_look = None;
                rows.get(idx).map(super::home_events::open_or_fetch_row)
            }
            super::quick_look::QuickLookMouseOutcome::Reveal => {
                let rows = views.workspace.filtered_files(state);
                rows.get(idx).map(|r| {
                    Action::RevealExternal(crate::display_path(
                        &r.local_root.join(r.rel_path.as_str()),
                    ))
                })
            }
            super::quick_look::QuickLookMouseOutcome::None => None,
        };
    }
    if views.spotlight_open {
        return match super::spotlight::handle_mouse(
            mouse,
            &views.spotlight_hits,
            views.spotlight_sel,
        ) {
            super::spotlight::SpotlightMouseOutcome::Close => {
                views.spotlight_open = false;
                views.spotlight_query.clear();
                None
            }
            super::spotlight::SpotlightMouseOutcome::Select(i) => {
                views.spotlight_sel = i;
                None
            }
            super::spotlight::SpotlightMouseOutcome::OpenSelected(i) => {
                execute_spotlight_hit(i, state, views)
            }
            super::spotlight::SpotlightMouseOutcome::QuickLookSelected(i) => {
                let sp_hits = super::spotlight::search(state, &views.spotlight_query);
                if let Some(h) = sp_hits.get(i)
                    && let super::spotlight::SpotlightHitKind::File(fi) = h.kind
                {
                    views.spotlight_open = false;
                    views.spotlight_query.clear();
                    views.workspace.selected_row = fi;
                    open_quick_look_selected(state, views);
                }
                None
            }
            super::spotlight::SpotlightMouseOutcome::None => None,
        };
    }
    match state.screen {
        ActiveScreen::Files
            if views.workspace.overlay == super::workspace::WorkspaceOverlay::AddSync =>
        {
            super::add_sync_events::handle_mouse(mouse, &mut views.workspace.add_sync)
                .and_then(map_add_sync_intent)
        }
        ActiveScreen::Files => {
            if views.workspace.toasts.handle_mouse(mouse) {
                return None;
            }
            super::workspace::handle_mouse(mouse, state, &mut views.workspace)
        }
        ActiveScreen::Settings => {
            if matches!(
                views.workspace.overlay,
                super::workspace::WorkspaceOverlay::ConfirmRemove(_)
            ) {
                return super::workspace::handle_mouse(mouse, state, &mut views.workspace);
            }
            super::settings_macos::handle_mouse(
                mouse,
                state,
                &mut views.mac_settings_tab,
                &views.mac_settings_hits,
            )
        }
        _ => super::runtime::handle_pointer_click(mouse, hits),
    }
}

pub(super) fn handle_onboarding_event_live(
    event: &Event,
    clip: &dyn Clipboard,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) -> Option<Action> {
    let intent = views.onboarding.handle_event(event, clip)?;
    apply_onboarding_intent(intent, state, views, ctx)
}

fn apply_onboarding_intent(
    intent: OnboardingIntent,
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) -> Option<Action> {
    match intent {
        OnboardingIntent::Quit => Some(Action::Quit),
        OnboardingIntent::OpenExternal(url) => Some(Action::OpenExternal(url)),
        OnboardingIntent::CopyText(_) | OnboardingIntent::CancelBusy => None,
        OnboardingIntent::SwitchAuthMethod(method) => {
            let prev_step = views.onboarding.auth_step;
            views.onboarding.auth_step = match method {
                AuthMethod::Phone => AuthSubStep::Phone,
                AuthMethod::QrPreview => AuthSubStep::QrPreview,
            };
            if method == AuthMethod::QrPreview
                && let Some(tr) = ctx.transport.clone()
            {
                views.onboarding.set_busy("Requesting QR code…");
                let tx = ctx.msg_tx.clone();
                tokio::spawn(async move {
                    if let Err(err) = tr.request_qr_code_auth().await {
                        let _ = tx.send(RuntimeMsg::AuthError(err.to_string())).await;
                    }
                });
            } else if method == AuthMethod::Phone
                && prev_step == AuthSubStep::QrPreview
                && let Some(tr) = ctx.transport.take()
            {
                // GOTCHA: TDLib rejects switching directly from QR state back to phone input; close and re-init cleanly.
                views.onboarding.set_busy("Switching to phone sign-in…");
                let data_dir = ctx.data_dir.clone();
                let tx = ctx.msg_tx.clone();
                let cancel = ctx.app_cancel.child_token();
                tokio::spawn(async move {
                    let _ = tr.close().await;
                    backend::spawn_tdlib_connect(data_dir, tx, cancel);
                });
            }
            None
        }
        OnboardingIntent::ConnectApi {
            api_id,
            api_hash,
            method,
        } => {
            match backend::save_api_credentials(&api_id, &api_hash) {
                Ok(()) => {
                    views.onboarding.step = 2;
                    views.onboarding.auth_step = match method {
                        AuthMethod::Phone => AuthSubStep::Phone,
                        AuthMethod::QrPreview => AuthSubStep::QrPreview,
                    };
                    views.onboarding.set_busy("Connecting to Telegram…");
                    backend::spawn_tdlib_connect(
                        ctx.data_dir.clone(),
                        ctx.msg_tx.clone(),
                        ctx.app_cancel.child_token(),
                    );
                }
                Err(err) => {
                    views.onboarding.step = 1;
                    views.onboarding.clear_busy();
                    views.onboarding.auth_error = Some(err);
                }
            }
            state.onboarding_step = views.onboarding.step;
            None
        }
        OnboardingIntent::SubmitPhone(val) => submit_step2(AuthSubStep::Phone, val, views, ctx),
        OnboardingIntent::SubmitCode(val) => submit_step2(AuthSubStep::Code, val, views, ctx),
        OnboardingIntent::SubmitPassword(val) => {
            submit_step2(AuthSubStep::Password, val, views, ctx)
        }
        OnboardingIntent::ResendCode => {
            let Some(tr) = ctx.transport.clone() else {
                views
                    .onboarding
                    .mark_resend_err("Still connecting to Telegram — wait a moment");
                return None;
            };
            let tx = ctx.msg_tx.clone();
            tokio::spawn(async move {
                match tr.resend_code().await {
                    Ok(()) => {
                        let _ = tx
                            .send(RuntimeMsg::Notice("New code requested".to_owned()))
                            .await;
                    }
                    Err(err) => {
                        let _ = tx.send(RuntimeMsg::AuthError(err.to_string())).await;
                    }
                }
            });
            None
        }
        OnboardingIntent::OpenFolderPicker => Some(Action::PickFolderForOnboarding),
        OnboardingIntent::CreateChannel { title } => {
            if let Some(tr) = &ctx.transport {
                views.onboarding.set_busy("Creating private channel…");
                backend::spawn_create_channel(
                    Arc::clone(tr),
                    title,
                    ActiveScreen::Onboarding,
                    false,
                    ctx.msg_tx.clone(),
                );
            } else {
                views.onboarding.auth_error = Some("Telegram not connected yet".to_owned());
            }
            None
        }
        OnboardingIntent::PreviewChanged(draft) => {
            if !draft.local_root.is_dir() {
                views.onboarding.preview_status = super::onboarding_port::PreviewStatus::Incomplete;
                return None;
            }
            let Some(coord) = &ctx.coordinator else {
                views.onboarding.preview_status = super::onboarding_port::PreviewStatus::Incomplete;
                return None;
            };
            if let Some(c) = ctx.preview_cancel.take() {
                c.cancel();
            }
            ctx.preview_generation = ctx.preview_generation.wrapping_add(1);
            let generation = ctx.preview_generation;
            let cancel = ctx.app_cancel.child_token();
            ctx.preview_cancel = Some(cancel.clone());
            views.onboarding.preview_status = super::onboarding_port::PreviewStatus::Computing;
            backend::spawn_preview_binding(
                Arc::clone(coord),
                PreviewRequest {
                    generation,
                    local_root: draft.local_root,
                    channel_id: draft.channel_id,
                    remote_prefix: draft.remote_prefix,
                    sync_mode: draft.sync_mode,
                    delete_policy: draft.delete_policy,
                },
                cancel,
                ctx.msg_tx.clone(),
            );
            None
        }
        OnboardingIntent::Finish {
            mappings,
            start_at_login,
        } => {
            // Persist `start_at_login` immediately into SQLite `ui_preferences` (migration 0004).
            if state.preferences.start_at_login != start_at_login {
                state.preferences.start_at_login = start_at_login;
                if let Err(err) = ctx.ws.save_ui_preferences(&state.preferences) {
                    let msg = format!("Couldn't save start-at-login preference: {err}");
                    views.workspace.toasts.push(
                        msg.clone(),
                        super::toast::ToastTone::Warn,
                        std::time::Instant::now(),
                    );
                    state.record_warning(msg, now_unix());
                }
            }
            if mappings.is_empty() {
                return Some(Action::Navigate(ActiveScreen::Files));
            }
            if let Some(coord) = ctx.coordinator.clone() {
                let mount_root = crate::default_mount_root();
                let (valid_reqs, errors) =
                    partition_onboarding_mappings(mappings, mount_root.as_deref());
                let added_any = !valid_reqs.is_empty();
                if added_any {
                    backend::spawn_add_bindings_with_promotion(
                        coord,
                        valid_reqs,
                        ctx.msg_tx.clone(),
                    );
                    // Reload even on partial failures so already-accepted bindings never stay hidden.
                    ctx.schedule_reload();
                }
                if let Some(first_err) = errors.into_iter().next() {
                    views.onboarding.auth_error = Some(first_err);
                    return None;
                }
                views.onboarding.auth_error = None;
                state.screen = ActiveScreen::Files;
                None
            } else {
                // Pre-fill AddFolder if the coordinator is still starting up.
                let first = &mappings[0];
                if let Err(err) =
                    ensure_channel_row(&ctx.ws, first.channel_id, &first.channel_title, now_unix())
                {
                    let msg = format!("Couldn't save channel metadata: {err}");
                    views.workspace.toasts.push(
                        msg.clone(),
                        super::toast::ToastTone::Warn,
                        std::time::Instant::now(),
                    );
                    state.record_warning(msg, now_unix());
                }
                ctx.sync_channel_lists(views);
                views.add_folder.folder_input =
                    tui_input::Input::new(crate::display_path(&first.local_root));
                if let Some(pos) = views
                    .add_folder
                    .channels
                    .iter()
                    .position(|c| c.channel_id == first.channel_id)
                {
                    views.add_folder.selected_channel = pos;
                }
                views.add_folder.sync_mode = first.sync_mode;
                views.add_folder.delete_policy = first.delete_policy;
                Some(Action::Navigate(ActiveScreen::AddFolder))
            }
        }
    }
}

fn submit_step2(
    auth_step: AuthSubStep,
    field_val: String,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) -> Option<Action> {
    if let Err(msg) = validate_step2_submit(ctx.transport.is_some(), auth_step, &field_val) {
        views.onboarding.clear_busy();
        views.onboarding.auth_error = Some(msg);
        return None;
    }
    let tr = ctx.transport.clone()?;
    views.onboarding.set_busy("Verifying…");
    let tx = ctx.msg_tx.clone();
    tokio::spawn(async move {
        let res = match auth_step {
            AuthSubStep::Phone => tr.submit_phone(&field_val).await,
            AuthSubStep::Code => tr.submit_code(&field_val).await,
            AuthSubStep::Password => tr.submit_password(&field_val).await,
            AuthSubStep::QrPreview => Ok(()),
        };
        if let Err(err) = res {
            let _ = tx.send(RuntimeMsg::AuthError(err.to_string())).await;
        }
    });
    None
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
        AuthSubStep::QrPreview => "QR confirmation",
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
    let mount_root = crate::default_mount_root();
    let os = super::os_path::HostOs::current();
    if let Some(conflict) = super::mapping_conflict::check_binding_conflict(
        &root,
        ch.channel_id,
        &ch.title,
        prefix.as_ref(),
        &state.bindings,
        &views.add_folder.channels,
        mount_root.as_deref(),
        os,
    ) {
        views.add_folder.error = Some(conflict.to_user_message());
        return;
    }
    if let Some(coord) = ctx.coordinator.clone() {
        let leaf = super::workspace::leaf_folder_name(Some(&root));
        views.add_folder.error = None;
        views.add_folder.preview = DryRunCounts::default();
        ctx.cancel_add_folder_pending();
        ctx.schedule_reload();
        state.screen = ActiveScreen::Files;
        backend::spawn_add_binding_with_promotion(
            coord,
            backend::AddBindingRequest {
                local_root: root,
                channel_id: ch.channel_id,
                channel_title: ch.title,
                remote_prefix: prefix,
                sync_mode: mode,
                delete_policy: policy,
                leaf_label: leaf,
            },
            ctx.msg_tx.clone(),
        );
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
        if let Err(err) = ensure_channel_row(&ctx.ws, ch.channel_id, &ch.title, now_unix()) {
            views.add_folder.error = Some(format!("Couldn't save channel metadata: {err}"));
            return;
        }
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

fn handle_modal_popped(kind: super::modal_host::ModalKind, views: &mut UiViews) {
    match kind {
        super::modal_host::ModalKind::Spotlight => {
            views.spotlight_open = false;
            views.spotlight_query.clear();
        }
        super::modal_host::ModalKind::QuickLook => {
            views.quick_look = None;
        }
        super::modal_host::ModalKind::SyncSettingsGlobal
            if views.workspace.add_sync.confirm_delete_both =>
        {
            views.workspace.add_sync.confirm_delete_both = false;
            views.workspace.modals.push(kind);
        }
        super::modal_host::ModalKind::SyncSettingsGlobal
        | super::modal_host::ModalKind::CreateChannelSheet => {
            views.workspace.add_sync.sub_overlay = super::add_sync_sheet::AddSyncSubOverlay::None;
        }
        super::modal_host::ModalKind::SyncSettingsRow(_)
            if views
                .workspace
                .sync_settings
                .as_ref()
                .is_some_and(|s| s.confirm_delete_both) =>
        {
            if let Some(sheet) = views.workspace.sync_settings.as_mut() {
                sheet.confirm_delete_both = false;
            }
            views.workspace.modals.push(kind);
        }
        super::modal_host::ModalKind::SyncSettingsRow(_) => {
            views.workspace.sync_settings = None;
        }
        _ => {}
    }
    views.workspace.sync_overlay_from_modals();
}

fn sync_add_sync_modals(
    ws: &mut super::workspace::WorkspaceState,
    intent: Option<&super::add_sync_events::AddSyncIntent>,
) {
    if matches!(intent, Some(super::add_sync_events::AddSyncIntent::Close)) {
        ws.modals.clear();
        ws.sync_overlay_from_modals();
        return;
    }
    ws.modals.clear();
    ws.modals.push(super::modal_host::ModalKind::AddSyncSheet);
    match ws.add_sync.sub_overlay {
        super::add_sync_sheet::AddSyncSubOverlay::SyncSettings => {
            ws.modals
                .push(super::modal_host::ModalKind::SyncSettingsGlobal);
        }
        super::add_sync_sheet::AddSyncSubOverlay::CreateChannel => {
            ws.modals
                .push(super::modal_host::ModalKind::CreateChannelSheet);
        }
        super::add_sync_sheet::AddSyncSubOverlay::None
        | super::add_sync_sheet::AddSyncSubOverlay::BrowseFallback => {}
    }
    ws.sync_overlay_from_modals();
}

fn map_add_sync_intent(intent: super::add_sync_events::AddSyncIntent) -> Option<Action> {
    use super::add_sync_events::AddSyncIntent;
    match intent {
        AddSyncIntent::Close => None,
        AddSyncIntent::PickFolder => Some(Action::PickFolderForSheet),
        AddSyncIntent::PreviewChanged => Some(Action::PreviewAddSyncChanged),
        AddSyncIntent::CreateChannel(title) => Some(Action::CreateChannelFromSheet(title)),
        AddSyncIntent::Commit => Some(Action::CommitAddSync),
    }
}

pub(super) fn trigger_add_sync_preview(
    state: &AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) {
    let sheet = &mut views.workspace.add_sync;
    sheet.error = None;
    let root = sheet.resolved_folder_path();
    let Some(ch) = sheet.selected_channel_opt().cloned() else {
        sheet.preview = super::add_sync_sheet::AddSyncPreview::Idle;
        return;
    };
    let os = super::os_path::HostOs::current();
    // Auto-default every binding to `/<Leaf>` (disambiguated `-2`, `-3`) unless manually edited.
    if !sheet.subfolder_manually_edited
        && let Some(suggested) = super::mapping_conflict::resolve_default_subfolder(
            &sheet.folder_path,
            ch.channel_id,
            &state.bindings,
            os,
        )
    {
        suggested.as_str().clone_into(&mut sheet.subfolder);
    }
    let prefix = sheet.parsed_prefix();
    let mount_root = crate::default_mount_root();
    if let Some(conflict) = super::mapping_conflict::check_binding_conflict(
        &root,
        ch.channel_id,
        &ch.title,
        prefix.as_ref(),
        &state.bindings,
        &sheet.channels,
        mount_root.as_deref(),
        os,
    ) {
        if let Some(c) = ctx.preview_cancel.take() {
            c.cancel();
        }
        sheet.preview = super::add_sync_sheet::AddSyncPreview::Blocked(conflict);
        return;
    }
    if !root.is_dir() {
        sheet.preview = super::add_sync_sheet::AddSyncPreview::Idle;
        return;
    }
    let Some(coord) = &ctx.coordinator else {
        sheet.preview = super::add_sync_sheet::AddSyncPreview::Idle;
        return;
    };
    if let Some(c) = ctx.preview_cancel.take() {
        c.cancel();
    }
    ctx.preview_generation = ctx.preview_generation.wrapping_add(1);
    let generation = ctx.preview_generation;
    let cancel = ctx.app_cancel.child_token();
    ctx.preview_cancel = Some(cancel.clone());
    sheet.preview = super::add_sync_sheet::AddSyncPreview::Computing;
    backend::spawn_preview_binding(
        Arc::clone(coord),
        PreviewRequest {
            generation,
            local_root: root,
            channel_id: ch.channel_id,
            remote_prefix: prefix,
            sync_mode: sheet.sync_mode,
            delete_policy: sheet.delete_policy,
        },
        cancel,
        ctx.msg_tx.clone(),
    );
}

pub(super) fn commit_add_sync_sheet(
    state: &mut AppState,
    views: &mut UiViews,
    ctx: &mut LiveContext,
) {
    let os = super::os_path::HostOs::current();
    let sheet = &mut views.workspace.add_sync;
    let raw_root = sheet.resolved_folder_path();
    if !raw_root.is_dir() {
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_string_lossy().to_string());
        let path_display =
            super::os_path::shorten_home_for_os(&raw_root.to_string_lossy(), home.as_deref(), os);
        sheet.preview = super::add_sync_sheet::AddSyncPreview::Blocked(
            super::mapping_conflict::MappingConflict::FolderNotAccessible { path_display },
        );
        sheet.error = None;
        return;
    }
    let Some(ch) = sheet.selected_channel_opt().cloned() else {
        sheet.error = Some("Pick a private Telegram channel first".to_owned());
        return;
    };
    let root = super::os_path::normalize_existing_for_os(&raw_root, os);
    let prefix = sheet.parsed_prefix();
    let mount_root = crate::default_mount_root();
    if let Some(conflict) = super::mapping_conflict::check_binding_conflict(
        &root,
        ch.channel_id,
        &ch.title,
        prefix.as_ref(),
        &state.bindings,
        &sheet.channels,
        mount_root.as_deref(),
        os,
    ) {
        sheet.preview = super::add_sync_sheet::AddSyncPreview::Blocked(conflict);
        sheet.error = None;
        return;
    }
    let (mode, policy) = (sheet.sync_mode, sheet.delete_policy);
    let leaf = super::workspace::leaf_folder_name(Some(&root));
    let Some(coord) = ctx.coordinator.clone() else {
        sheet.error = Some("Telegram not connected yet".to_owned());
        return;
    };
    sheet.error = None;
    sheet.folder_path.clear();
    sheet.subfolder.clear();
    sheet.subfolder_manually_edited = false;
    sheet.preview = super::add_sync_sheet::AddSyncPreview::Idle;
    views
        .workspace
        .set_overlay(super::workspace::WorkspaceOverlay::None);
    state.screen = ActiveScreen::Files;
    backend::spawn_add_binding_with_promotion(
        coord,
        backend::AddBindingRequest {
            local_root: root,
            channel_id: ch.channel_id,
            channel_title: ch.title,
            remote_prefix: prefix,
            sync_mode: mode,
            delete_policy: policy,
            leaf_label: leaf,
        },
        ctx.msg_tx.clone(),
    );
}

/// Splits onboarding folder drafts into validated binding requests and plain-English errors.
pub(super) fn partition_onboarding_mappings(
    mappings: Vec<super::onboarding_port::FirstSyncDraft>,
    mount_root: Option<&std::path::Path>,
) -> (Vec<backend::AddBindingRequest>, Vec<String>) {
    let os = super::os_path::HostOs::current();
    let mut valid = Vec::new();
    let mut errors = Vec::new();
    for draft in mappings {
        if !draft.local_root.is_dir() {
            errors.push(format!(
                "Folder does not exist: {}",
                draft.local_root.display()
            ));
            continue;
        }
        let root =
            strip_verbatim_prefix(fs::canonicalize(&draft.local_root).unwrap_or(draft.local_root));
        if let Some(conflict) = super::mapping_conflict::check_binding_conflict(
            &root,
            draft.channel_id,
            &draft.channel_title,
            draft.remote_prefix.as_ref(),
            &[],
            &[],
            mount_root,
            os,
        ) {
            errors.push(conflict.to_user_message());
            continue;
        }
        let leaf_label = super::workspace::leaf_folder_name(Some(&root));
        valid.push(backend::AddBindingRequest {
            local_root: root,
            channel_id: draft.channel_id,
            channel_title: draft.channel_title,
            remote_prefix: draft.remote_prefix,
            sync_mode: draft.sync_mode,
            delete_policy: draft.delete_policy,
            leaf_label,
        });
    }
    (valid, errors)
}
