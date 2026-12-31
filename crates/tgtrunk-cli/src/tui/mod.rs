//! Modular `ratatui` terminal shell, panic-safe terminal guard, and live N:M event loop.

pub mod actions;
mod actions_exec;
pub mod activity;
pub mod add_folder;
mod add_folder_render;
mod add_sync_events;
mod add_sync_render;
pub mod add_sync_sheet;
mod backend;
mod backend_tasks;
pub mod brand;
mod clipboard;
mod dispatch;
pub mod file_index;
pub mod file_table;
pub mod files;
pub mod first_sync;
mod first_sync_overlays;
mod first_sync_render;
pub mod folder_picker_port;
pub mod folders;
pub mod hit_list;
pub mod home_events;
pub mod home_hitmap;
pub mod home_overview;
pub mod live_sync_render;
pub mod mac_card;
pub mod mac_controls;
pub mod mac_primitives;
pub mod mac_sheet;
pub mod mapping_conflict;
mod messages;
pub mod modal_host;
pub mod notifier;
pub mod onboarding;
mod onboarding_port;
mod onboarding_render;
pub mod os_path;
pub mod policy_labels;
pub mod preview;
pub mod quick_look;
mod runtime;
pub mod settings;
pub mod settings_macos;
mod settings_macos_tabs;
mod settings_panels;
pub mod shell;
pub mod spotlight;
pub mod state;
pub mod sync_settings_sheet;
#[cfg(test)]
mod test_default_tui_and_live_sync;
#[cfg(test)]
mod test_file_index;
#[cfg(test)]
mod test_final_master;
#[cfg(test)]
mod test_first_sync;
#[cfg(test)]
mod test_home_mouse;
#[cfg(test)]
mod test_onboarding;
#[cfg(test)]
mod test_os_path_overlap;
#[cfg(test)]
mod test_phase1_polish;
#[cfg(test)]
mod test_review_fixes;
#[cfg(test)]
mod test_runtime;
#[cfg(test)]
mod test_safe_eviction;
#[cfg(test)]
mod test_screens_late;
#[cfg(test)]
mod test_sequoia_add_sync;
#[cfg(test)]
mod test_sequoia_rewrite;
#[cfg(test)]
mod test_settings;
#[cfg(test)]
mod test_settings_macos;
#[cfg(test)]
mod test_workspace;
pub mod text_fit;
pub mod theme;
pub mod toast;
pub mod transfers;
#[cfg(test)]
mod tui_fixtures;
pub mod widgets;
pub mod workspace;
mod workspace_overlays;
mod workspace_render;

use std::future::poll_fn;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures_core::Stream;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tgtrunk_model::{DeviceId, TgTrunkError, Transport, UiPreferences, WorkspaceStore};
use tgtrunk_store::SqliteWorkspaceStore;
use tokio::sync::mpsc;
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::release_updater;

use self::actions::Action;
use self::actions_exec::dispatch_action;
use self::backend::RuntimeMsg;
use self::dispatch::{handle_key_event, handle_onboarding_event_live};
use self::messages::apply_runtime_msg;
use self::onboarding::{AuthSubStep, OnboardingState};
use self::onboarding_port::RenderClock;
pub use self::preview::run_tui_preview_onboarding;
use self::runtime::{LiveContext, UiViews, render_screen};
use self::settings::TechnicalPaths;
use self::state::{ActiveScreen, AppState, HitRegistry, UpdateViewState};
use self::theme::{ThemeTokens, detect_term_profile};

const STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const SPINNER_TICK_INTERVAL: Duration = Duration::from_millis(80);
const RUNTIME_MSG_CAPACITY: usize = 128;

/// Chooses the initial screen and onboarding step so signed-in users skip API login.
pub const fn launch_screen_for(has_credentials: bool, binding_count: usize) -> (ActiveScreen, u8) {
    if !has_credentials {
        (ActiveScreen::Onboarding, 1)
    } else if binding_count == 0 {
        (ActiveScreen::Onboarding, 3)
    } else {
        (ActiveScreen::Files, 1)
    }
}
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: Once = Once::new();

pub(crate) fn now_unix() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(i64::MAX)
}

/// Detects whether the app launched into a different version than previously recorded.
pub fn detect_post_update_state(prefs: &UiPreferences, current_version: &str) -> UpdateViewState {
    match prefs.last_seen_version.as_deref() {
        Some(prev) if !prev.trim().is_empty() && prev != current_version => {
            UpdateViewState::AfterUpdate {
                version: current_version.to_owned(),
                notes: String::new(),
                previous_version: Some(prev.to_owned()),
            }
        }
        _ => UpdateViewState::Idle,
    }
}

/// Records `current_version` as seen, returning `true` if `prefs` changed.
pub fn mark_version_seen(prefs: &mut UiPreferences, current_version: &str) -> bool {
    if prefs.last_seen_version.as_deref() == Some(current_version) {
        return false;
    }
    prefs.last_seen_version = Some(current_version.to_owned());
    true
}

/// Logs out the Telegram session while leaving keychain API credentials and `local.db` intact.
pub async fn sign_out_action<T: Transport + ?Sized>(
    transport: &T,
    state: &mut AppState,
    onboarding: &mut OnboardingState,
    now: i64,
) -> Result<(), TgTrunkError> {
    transport.log_out().await?;
    state.account_info = None;
    state.set_online(false);
    state.previous_screen = state.screen;
    state.screen = ActiveScreen::Onboarding;
    state.onboarding_step = 2;
    onboarding.step = 2;
    onboarding.auth_step = AuthSubStep::Phone;
    onboarding.auth_attempts = 0;
    onboarding.auth_error = None;
    onboarding.code.clear();
    onboarding.password.clear();
    state.record_notice("Signed out; API keys and folders kept safe", now);
    Ok(())
}

fn restore_terminal() {
    // Only reset terminal modes if this guard enabled raw/alt-screen/mouse capture.
    if TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<(Self, Terminal<CrosstermBackend<io::Stdout>>)> {
        PANIC_HOOK_INSTALLED.call_once(|| {
            let prev = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore_terminal();
                prev(info);
            }));
        });
        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::Release);
        let mut stdout = io::stdout();
        if let Err(err) = execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        ) {
            restore_terminal();
            return Err(err);
        }
        let mut terminal =
            Terminal::new(CrosstermBackend::new(stdout)).inspect_err(|_| restore_terminal())?;
        // Hard-clear alternate screen so prior shell output or scrollback never leaks into frame 0.
        terminal.clear().inspect_err(|_| restore_terminal())?;
        Ok((Self, terminal))
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

async fn next_terminal_event(stream: &mut EventStream) -> Option<io::Result<Event>> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

fn backup_exists() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(release_updater::backup_dir_for))
        .is_some_and(|dir| dir.join(".tgtrunk-backup").is_file())
}

/// Runs the live N:M dashboard, booting immediately from cached `local.db` before connecting `TDLib`.
pub async fn run_tui_live(
    data_dir: &Path,
    has_credentials: bool,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("interactive dashboard requires a TTY; use `tgtrunk sync`, `watch`, or `status`");
    }
    let db_path = crate::local_db_path(data_dir);
    let ws = Arc::new(
        SqliteWorkspaceStore::open(&db_path)
            .with_context(|| format!("failed to open '{}'", db_path.display()))?,
    );
    let device_id = match ws.load_device_id().context("failed to load device ID")? {
        Some(id) => id,
        None => {
            let id = DeviceId::new();
            let _ = ws.save_device_id(id);
            id
        }
    };
    let current_version = env!("CARGO_PKG_VERSION");
    let mut prefs = ws.load_ui_preferences().unwrap_or_default();
    let mut update_state = detect_post_update_state(&prefs, current_version);
    if let UpdateViewState::AfterUpdate {
        previous_version, ..
    } = &mut update_state
        && !backup_exists()
    {
        *previous_version = None;
    }
    if mark_version_seen(&mut prefs, current_version)
        && let Err(err) = ws.save_ui_preferences(&prefs)
    {
        tracing::warn!(error = %err, "failed to persist seen app version");
    }
    let (msg_tx, mut msg_rx) = mpsc::channel::<RuntimeMsg>(RUNTIME_MSG_CAPACITY);
    let mut state = AppState {
        preferences: prefs,
        update_state,
        ..AppState::new()
    };
    let tech = TechnicalPaths {
        data_dir: data_dir.to_path_buf(),
        db_path,
        log_path: data_dir.join("tgtrunk.log"),
        device_id: Some(device_id),
        tdlib_cache_bytes: 0,
    };
    let mut views = UiViews::new(&state, tech);
    views.onboarding.autostart.checked = state.preferences.start_at_login;
    let theme = ThemeTokens::from_preferences(&state.preferences, detect_term_profile());
    let mut ctx = LiveContext {
        data_dir: data_dir.to_path_buf(),
        ws,
        transport: None,
        coordinator: None,
        watch_cancel: None,
        app_cancel: cancel.clone(),
        msg_tx: msg_tx.clone(),
        channels: Vec::new(),
        theme,
        signing_out: false,
        pending_add_after_channel: false,
        preview_generation: 0,
        last_preview_key: None,
        preview_cancel: None,
        reload_in_flight: false,
        reload_pending: false,
        current_version,
    };
    ctx.reload_cached_sync(&mut state, &mut views);
    ctx.schedule_cache_size_refresh();
    ctx.schedule_reload();
    let (screen, step) = launch_screen_for(has_credentials, state.bindings.len());
    state.screen = screen;
    state.onboarding_step = step;
    views.onboarding.step = step;
    clipboard::install_global_clipboard();
    let clip = rat_widget::text::clipboard::global_clipboard();
    let (_guard, mut terminal) =
        TerminalGuard::enter().context("failed to initialize terminal dashboard")?;
    rat_event::util::set_double_click_timeout(400);
    let mut hits = HitRegistry::default();
    let mut status_tick = time::interval(STATUS_REFRESH_INTERVAL);
    status_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut spinner_tick = time::interval(SPINNER_TICK_INTERVAL);
    spinner_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let started_at = Instant::now();
    let mut event_stream = EventStream::new();
    let clock = || RenderClock {
        elapsed_ms: u64::try_from(started_at.elapsed().as_millis()).unwrap_or(0),
    };
    // Paint cached DB immediately before awaiting TDLib startup or GitHub release checks.
    terminal.draw(|f| {
        render_screen(
            f,
            &state,
            &mut views,
            &ctx.theme,
            &mut hits,
            now_unix(),
            clock(),
        );
    })?;
    if has_credentials {
        if step == 3 {
            views.onboarding.set_busy("Loading channels…");
        }
        backend::spawn_tdlib_connect(data_dir.to_path_buf(), msg_tx.clone(), cancel.child_token());
    }
    backend::spawn_update_check(current_version.to_owned(), msg_tx);
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            Some(msg) = msg_rx.recv() => apply_runtime_msg(msg, &mut state, &mut views, &mut ctx),
            _ = status_tick.tick() => {
                views.workspace.prune_opening_feedback(Instant::now());
                views.workspace.toasts.prune_expired(Instant::now());
                dispatch_action(Action::Tick, &mut state, &mut views, &mut ctx).await;
            }
            _ = spinner_tick.tick(), if views.onboarding.is_animating() || views.workspace.is_animating(Instant::now()) || state.transfers.has_active() || state.bindings.iter().any(|b| b.sync_in_flight) => {
                views.onboarding.tick_throbber();
                views.workspace.tick_animations(Instant::now());
            }
            event_res = next_terminal_event(&mut event_stream) => match event_res {
                Some(Ok(ev)) => {
                    if let Event::Key(k) = &ev
                        && k.kind == KeyEventKind::Press
                        && k.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        if k.code == KeyCode::Char('q') {
                            break;
                        }
                        if k.code == KeyCode::Char('c') && state.screen != ActiveScreen::Files {
                            break;
                        }
                        // Universal repaint escape hatch if an external tool disturbed the screen.
                        if k.code == KeyCode::Char('l') {
                            let _ = terminal.clear();
                            continue;
                        }
                    }
                    if state.screen == ActiveScreen::Onboarding {
                        if let Some(act) = handle_onboarding_event_live(&ev, clip.as_ref(), &mut state, &mut views, &mut ctx) {
                            dispatch_action(act, &mut state, &mut views, &mut ctx).await;
                        }
                    } else {
                        match ev {
                            Event::Key(k) if k.kind == KeyEventKind::Press => {
                                if let Some(act) = handle_key_event(k, &mut state, &mut views, &mut ctx) {
                                    dispatch_action(act, &mut state, &mut views, &mut ctx).await;
                                }
                            }
                            Event::Mouse(m) => {
                                let prev_hover = (
                                    views.workspace.hitmap.hovered,
                                    views.workspace.hovered_row,
                                    views.spotlight_sel,
                                );
                                if let Some(act) = dispatch::handle_mouse_event_live(
                                    m,
                                    &hits,
                                    &mut state,
                                    &mut views,
                                ) {
                                    dispatch_action(act, &mut state, &mut views, &mut ctx).await;
                                } else if matches!(m.kind, crossterm::event::MouseEventKind::Moved)
                                    && prev_hover
                                        == (
                                            views.workspace.hitmap.hovered,
                                            views.workspace.hovered_row,
                                            views.spotlight_sel,
                                        )
                                {
                                    // Coalesce idle pointer motion that did not change hover state.
                                    continue;
                                }
                            }
                            Event::Paste(text) => state.search_query.push_str(text.trim()),
                            _ => {}
                        }
                    }
                }
                Some(Err(err)) => state.record_warning(format!("Terminal input error: {err}"), now_unix()),
                None => break,
            },
        }
        if cancel.is_cancelled() {
            break;
        }
        terminal.draw(|f| {
            render_screen(
                f,
                &state,
                &mut views,
                &ctx.theme,
                &mut hits,
                now_unix(),
                clock(),
            );
        })?;
    }
    if let Some(wc) = ctx.watch_cancel.take() {
        wc.cancel();
    }
    cancel.cancel();
    Ok(())
}
