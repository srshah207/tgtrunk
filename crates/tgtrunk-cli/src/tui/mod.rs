//! Modular `ratatui` terminal shell, panic-safe terminal guard, and async event loop.

pub mod state;
pub mod theme;
pub mod widgets;

use std::future::poll_fn;
use std::io::{self, IsTerminal};
use std::pin::Pin;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyCode, KeyEventKind,
    KeyModifiers, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures_core::Stream;
use indicatif::HumanBytes;
use ratatui::backend::CrosstermBackend;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use tgtrunk_engine::{EngineStatus, SyncSummary, TgTrunkEngine};
use tgtrunk_model::{
    BindingEvent, BindingId, BindingStatus, ChannelId, Clock, DeletePolicy, FileSystem, LocalStore,
    MetadataStore, SyncBinding, SyncMode, TgTrunkError, Transport,
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use self::state::{AppState, HitRegistry, HitTarget};
use self::theme::{ThemeTokens, detect_term_profile};
use self::widgets::{StatusTone, render_progress_track, render_shell, render_status_dot};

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
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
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
        if let Err(err) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture) {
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

fn status_from_engine(binding_id: BindingId, status: EngineStatus) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id,
            channel_id: status.channel_id.unwrap_or(ChannelId::new(0)),
            local_root: status.sync_root.unwrap_or_default(),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: status.paused,
            created_at: 0,
        },
        channel_title: "Sync channel".to_owned(),
        checkpoint_msg_id: status.checkpoint_msg_id,
        pending_jobs: status.pending_jobs,
        blocked_deletes: status.blocked_deletes,
        index_unavailable: status.index_unavailable,
        active_transfers: 0,
        synced_count: 0,
        sync_in_flight: false,
    }
}

fn render_transitional_dashboard(
    frame: &mut Frame<'_>,
    state: &AppState,
    theme: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    let hints = [
        ("p", "Pause"),
        ("s", "Sync"),
        ("j/k", "Scroll"),
        ("q", "Quit"),
    ];
    render_shell(
        frame,
        frame.area(),
        state,
        theme,
        hits,
        &hints,
        |frame, body, _| {
            let st = state.bindings.first();
            let folder = st
                .filter(|s| !s.binding.local_root.as_os_str().is_empty())
                .map_or_else(
                    || "Not configured".to_owned(),
                    |s| crate::display_path(&s.binding.local_root),
                );
            let (badge, tone) = match st {
                Some(s) if s.index_unavailable => ("INDEX UNAVAILABLE", StatusTone::Danger),
                Some(s) if s.blocked_deletes > 0 => ("DELETE GUARD", StatusTone::Warn),
                _ if state.all_paused() => ("PAUSED", StatusTone::Warn),
                _ if state.any_sync_in_flight() => ("SYNCING", StatusTone::Accent),
                _ => ("IDLE", StatusTone::Ok),
            };
            let mut lines = vec![
                render_status_dot(badge, tone, theme),
                Line::from(Span::styled(
                    format!("Folder: {folder}"),
                    theme.muted_style(),
                )),
                Line::from(""),
            ];
            for item in state.active_transfers.values().take(4) {
                let ratio = (item.done as f64 / item.total.max(1) as f64).clamp(0.0, 1.0);
                let mut spans = vec![Span::styled(
                    format!("{} ", item.rel_path),
                    theme.text_style(),
                )];
                spans.extend(render_progress_track(ratio, 16, theme));
                spans.push(Span::styled(
                    format!(" {}/{}", HumanBytes(item.done), HumanBytes(item.total)),
                    theme.muted_style(),
                ));
                lines.push(Line::from(spans));
            }
            let rem = usize::from(body.height.saturating_sub(2)).saturating_sub(lines.len());
            let end = state.events.len().saturating_sub(state.scroll_offset);
            for entry in state.events.iter().skip(end.saturating_sub(rem)).take(rem) {
                let color = if entry.starts_with("[WARN] error:") {
                    theme.danger
                } else if entry.starts_with("[WARN]") {
                    theme.warn
                } else {
                    theme.text
                };
                lines.push(Line::from(Span::styled(
                    entry.as_str(),
                    Style::default().fg(color),
                )));
            }
            let block = theme.panel_block().title("Sync status");
            frame.render_widget(
                Paragraph::new(lines)
                    .block(block)
                    .wrap(Wrap { trim: false }),
                body,
            );
        },
    );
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
            ev = events_rx.recv() => match ev {
                Ok(event) => state.apply_binding_event(&BindingEvent { binding_id, channel_id, event }, now_unix()),
                Err(broadcast::error::RecvError::Lagged(n)) => state.record_notice(format!("dropped {n} dashboard events"), now_unix()),
                Err(broadcast::error::RecvError::Closed) => {}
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
            Some(Ok(ev)) = next_terminal_event(&mut event_stream) => match ev {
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
                    if let Some(HitTarget::NavItem(screen)) = hits.hit_test(m.column, m.row) {
                        state.previous_screen = state.screen;
                        state.screen = *screen;
                    }
                }
                Event::Paste(text) => state.search_query.push_str(text.trim()),
                Event::Resize(_, _) => {}
                _ => {}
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

fn sync_first_status(state: &mut AppState, binding_id: BindingId, status: EngineStatus) {
    if let Some(slot) = state.bindings.first_mut() {
        let mut updated = status_from_engine(binding_id, status);
        updated.sync_in_flight = slot.sync_in_flight;
        *slot = updated;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;
    use termprofile::TermProfile;
    use tgtrunk_model::{MessageId, RelPath, SyncEvent, UiPreferences};

    #[test]
    fn transitional_dashboard_renders_without_raw_ids_at_80x24() {
        let root = if cfg!(target_os = "windows") {
            r"\\?\D:\Courses\Sync"
        } else {
            "/tmp/courses-sync"
        };
        let (binding_id, channel_id, mut state) =
            (BindingId::new(), ChannelId::new(-100_123), AppState::new());
        state.online = true;
        let ev = |event| BindingEvent {
            binding_id,
            channel_id,
            event,
        };
        state.bindings.push(status_from_engine(
            binding_id,
            EngineStatus {
                channel_id: Some(channel_id),
                sync_root: Some(PathBuf::from(root)),
                checkpoint_msg_id: Some(MessageId::new(10)),
                pending_jobs: 0,
                blocked_deletes: 0,
                paused: false,
                index_unavailable: false,
            },
        ));
        state.apply_binding_event(
            &ev(SyncEvent::Progress {
                rel_path: RelPath::parse("docs/notes.md").expect("path"),
                done: 512,
                total: 1024,
            }),
            100,
        );
        state.apply_binding_event(
            &ev(SyncEvent::DeleteGuardPaused {
                count: 2,
                total_synced: 3,
            }),
            101,
        );
        let theme =
            ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let (mut hits, mut terminal) = (
            HitRegistry::default(),
            Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        );
        terminal
            .draw(|f| render_transitional_dashboard(f, &state, &theme, &mut hits))
            .expect("render");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            rendered.contains("TgTrunk")
                && rendered.contains("DELETE GUARD")
                && rendered.contains("docs/notes.md")
                && rendered.contains("[q] Quit")
                && !rendered.contains("-100123")
        );
        #[cfg(target_os = "windows")]
        assert!(rendered.contains(r"D:\Courses\Sync") && !rendered.contains(r"\\?\"));
    }
}
