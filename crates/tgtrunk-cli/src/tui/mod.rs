//! Modular `ratatui` terminal shell, panic-safe terminal guard, and live N:M event loop.

pub mod actions;
mod actions_exec;
pub mod activity;
pub mod add_folder;
mod add_folder_render;
mod backend;
mod backend_tasks;
mod dispatch;
pub mod files;
pub mod folders;
mod messages;
pub mod onboarding;
mod runtime;
pub mod settings;
mod settings_panels;
pub mod state;
#[cfg(test)]
mod test_helpers;
#[cfg(test)]
mod test_review_fixes;
#[cfg(test)]
mod test_runtime;
#[cfg(test)]
mod test_screens_late;
#[cfg(test)]
mod test_settings;
pub mod theme;
pub mod widgets;

use std::future::poll_fn;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyEventKind,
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
use self::dispatch::handle_key_event;
use self::messages::apply_runtime_msg;
use self::onboarding::{AuthSubStep, OnboardingState};
use self::runtime::{LiveContext, UiViews, handle_mouse_event, render_screen};
use self::settings::TechnicalPaths;
use self::state::{ActiveScreen, AppState, HitRegistry, UpdateViewState};
use self::theme::{ThemeTokens, detect_term_profile};

const STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const RUNTIME_MSG_CAPACITY: usize = 128;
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
    state.online = false;
    state.previous_screen = state.screen;
    state.screen = ActiveScreen::Onboarding;
    state.onboarding_step = 2;
    onboarding.step = 2;
    onboarding.auth_step = AuthSubStep::Phone;
    onboarding.auth_attempts = 0;
    onboarding.auth_error = None;
    onboarding.code.reset();
    onboarding.password.reset();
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
        Terminal::new(CrosstermBackend::new(stdout))
            .map(|t| (Self, t))
            .inspect_err(|_| restore_terminal())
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

/// Runs the live N:M dashboard, booting immediately from cached `local.db` before connecting TDLib.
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
    if mark_version_seen(&mut prefs, current_version) {
        let _ = ws.save_ui_preferences(&prefs);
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
    state.screen = if has_credentials && !state.bindings.is_empty() {
        ActiveScreen::Files
    } else {
        ActiveScreen::Onboarding
    };
    let (_guard, mut terminal) =
        TerminalGuard::enter().context("failed to initialize terminal dashboard")?;
    let mut hits = HitRegistry::default();
    let mut status_tick = time::interval(STATUS_REFRESH_INTERVAL);
    status_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut event_stream = EventStream::new();
    // Paint cached DB immediately before awaiting TDLib startup or GitHub release checks.
    terminal.draw(|f| render_screen(f, &state, &mut views, &ctx.theme, &mut hits, now_unix()))?;
    if has_credentials {
        backend::spawn_tdlib_connect(data_dir.to_path_buf(), msg_tx.clone(), cancel.child_token());
    }
    backend::spawn_update_check(current_version.to_owned(), msg_tx);
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            Some(msg) = msg_rx.recv() => apply_runtime_msg(msg, &mut state, &mut views, &mut ctx),
            _ = status_tick.tick() => dispatch_action(Action::Tick, &mut state, &mut views, &mut ctx).await,
            event_res = next_terminal_event(&mut event_stream) => match event_res {
                Some(Ok(Event::Key(k))) if k.kind == KeyEventKind::Press => {
                    if let Some(act) = handle_key_event(k, &mut state, &mut views, &mut ctx) {
                        dispatch_action(act, &mut state, &mut views, &mut ctx).await;
                    }
                }
                Some(Ok(Event::Mouse(m))) => {
                    if let Some(act) = handle_mouse_event(m, &hits) {
                        dispatch_action(act, &mut state, &mut views, &mut ctx).await;
                    }
                }
                Some(Ok(Event::Paste(text))) => state.search_query.push_str(text.trim()),
                Some(Ok(Event::Resize(_, _))) => {}
                Some(Err(err)) => state.record_warning(format!("Terminal input error: {err}"), now_unix()),
                None => break,
                _ => {}
            },
        }
        if cancel.is_cancelled() {
            break;
        }
        terminal
            .draw(|f| render_screen(f, &state, &mut views, &ctx.theme, &mut hits, now_unix()))?;
    }
    if let Some(wc) = ctx.watch_cancel.take() {
        wc.cancel();
    }
    cancel.cancel();
    Ok(())
}
