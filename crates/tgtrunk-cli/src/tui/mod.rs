//! Modular `ratatui` terminal shell, panic-safe terminal guard, and async event loop.

pub mod actions;
pub mod activity;
pub mod add_folder;
mod add_folder_render;
pub mod files;
pub mod folders;
pub mod onboarding;
pub mod settings;
mod settings_panels;
pub mod state;
#[cfg(test)]
mod test_helpers;
#[cfg(test)]
mod test_screens_late;
#[cfg(test)]
mod test_settings;
pub mod theme;
mod transitional;
pub mod widgets;

use std::future::poll_fn;
use std::io::{self, IsTerminal};
use std::pin::Pin;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures_core::Stream;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tgtrunk_engine::{SyncSummary, TgTrunkEngine};
use tgtrunk_model::{
    BindingEvent, BindingId, ChannelId, Clock, FileSystem, LocalStore, MetadataStore, TgTrunkError,
    Transport,
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use self::state::{AppState, HitRegistry, HitTarget};
use self::theme::{ThemeTokens, detect_term_profile};
use self::transitional::{render_transitional_dashboard, status_from_engine, sync_first_status};

const STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const WATCH_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: Once = Once::new();

fn now_unix() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(i64::MAX)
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

/// Transitional single-binding dashboard kept until Task 11 wires `MultiBindingCoordinator`.
pub async fn run_tui<T, M, L, F, C>(
    engine: TgTrunkEngine<T, M, L, F, C>,
    cancel: CancellationToken,
) -> anyhow::Result<()>
where
    T: Transport + 'static,
    M: MetadataStore + 'static,
    L: LocalStore + 'static,
    F: FileSystem + 'static,
    C: Clock + 'static,
{
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("interactive dashboard requires a TTY; use `tgtrunk sync`, `watch`, or `status`");
    }
    let initial = engine
        .status()
        .context("failed to read local TgTrunk status")?;
    let is_configured = initial.channel_id.is_some() && initial.sync_root.is_some();
    let (binding_id, channel_id) = (
        BindingId::new(),
        initial.channel_id.unwrap_or(ChannelId::new(0)),
    );
    let mut state = AppState {
        online: is_configured,
        ..AppState::new()
    };
    state.bindings.push(status_from_engine(binding_id, initial));
    if !is_configured {
        state.record_warning(
            "not configured; run `tgtrunk login`, `tgtrunk channel`, and `tgtrunk init <folder>`",
            now_unix(),
        );
    }
    let theme = ThemeTokens::from_preferences(&state.preferences, detect_term_profile());
    let mut events_rx = engine.subscribe();
    let mut events_open = true;
    let (sync_tx, mut sync_rx) = mpsc::channel::<Result<SyncSummary, TgTrunkError>>(4);
    let mut sync_active = false;
    let mut hits = HitRegistry::default();
    let (_guard, mut terminal) =
        TerminalGuard::enter().context("failed to initialize terminal dashboard")?;
    let watch_task = is_configured.then(|| {
        let (eng, tok) = (engine.clone(), cancel.child_token());
        tokio::spawn(async move {
            if let Err(err) = eng.watch(tok).await {
                tracing::warn!(error = %err, "dashboard watch loop exited");
            }
        })
    });
    let mut status_tick = time::interval(STATUS_REFRESH_INTERVAL);
    status_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut event_stream = EventStream::new();
    // Paint first frame immediately before awaiting background network updates.
    terminal.draw(|f| render_transitional_dashboard(f, &state, &theme, &mut hits))?;
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            ev = events_rx.recv(), if events_open => match ev {
                Ok(event) => state.apply_binding_event(&BindingEvent { binding_id, channel_id, event }, now_unix()),
                Err(broadcast::error::RecvError::Lagged(n)) => state.record_notice(format!("dropped {n} dashboard events"), now_unix()),
                Err(broadcast::error::RecvError::Closed) => events_open = false,
            },
            Some(res) = sync_rx.recv() => {
                sync_active = false;
                state.clear_binding_activity(binding_id);
                match res {
                    Ok(s) => state.record_notice(format!("sync done: +{} up, +{} down, {} blocked", s.uploaded, s.downloaded, s.blocked_deletes), now_unix()),
                    Err(err) => state.record_warning(format!("sync failed: {err}"), now_unix()),
                }
                if let Ok(st) = engine.status() { sync_first_status(&mut state, binding_id, st); }
            }
            _ = status_tick.tick() => { if let Ok(st) = engine.status() { sync_first_status(&mut state, binding_id, st); } }
            event_res = next_terminal_event(&mut event_stream) => match event_res {
                Some(Ok(ev)) => match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                        KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => { cancel.cancel(); break; }
                        KeyCode::Char('q') | KeyCode::Esc => { cancel.cancel(); break; }
                        KeyCode::Char('p') => {
                            let target = !state.all_paused();
                            match engine.set_paused(target) {
                                Ok(()) => { if let Some(s) = state.bindings.first_mut() { s.binding.paused = target; } state.record_notice(if target { "sync paused" } else { "sync resumed" }, now_unix()); }
                                Err(err) => state.record_warning(format!("failed to update pause state: {err}"), now_unix()),
                            }
                        }
                        KeyCode::Char('s') if !is_configured => state.record_warning("configure channel and folder before syncing", now_unix()),
                        KeyCode::Char('s') if state.all_paused() => state.record_notice("sync is paused; press [p] to resume", now_unix()),
                        KeyCode::Char('s') if !sync_active => {
                            sync_active = true;
                            if let Some(s) = state.bindings.first_mut() { s.sync_in_flight = true; }
                            let (eng, tx) = (engine.clone(), sync_tx.clone());
                            tokio::spawn(async move { let _ = tx.send(eng.sync_once().await).await; });
                        }
                        KeyCode::Char('k') | KeyCode::Up => state.scroll_up(),
                        KeyCode::Char('j') | KeyCode::Down => state.scroll_down(),
                        _ => {}
                    },
                    Event::Mouse(m) if matches!(m.kind, MouseEventKind::Down(_)) => {
                        if let Some(HitTarget::NavItem(screen)) = hits.hit_test(m.column, m.row)
                            && state.screen != *screen
                        {
                            state.previous_screen = state.screen;
                            state.screen = *screen;
                        }
                    }
                    Event::Paste(text) => state.search_query.push_str(text.trim()),
                    Event::Resize(_, _) => {}
                    _ => {}
                },
                Some(Err(err)) => {
                    state.record_warning(format!("terminal input error: {err}"), now_unix());
                }
                None => break,
            },
        }
        terminal.draw(|f| render_transitional_dashboard(f, &state, &theme, &mut hits))?;
    }
    cancel.cancel();
    if let Some(t) = watch_task {
        let _ = time::timeout(WATCH_SHUTDOWN_TIMEOUT, t).await;
    }
    Ok(())
}
