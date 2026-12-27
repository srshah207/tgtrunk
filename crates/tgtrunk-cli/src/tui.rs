//! Interactive `ratatui` dashboard state, rendering, and terminal-safe event loop.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, IsTerminal};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use indicatif::HumanBytes;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Gauge, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use tgtrunk_engine::{EngineStatus, SyncSummary, TgTrunkEngine};
use tgtrunk_model::{
    Clock, FileSystem, LocalStore, MetadataStore, SyncEvent, SyncSide, TgTrunkError, Transport,
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

/// Maximum number of recent events kept in the dashboard ring buffer.
pub const MAX_EVENTS: usize = 200;
/// Maximum number of recent warnings kept in the dashboard ring buffer.
pub const MAX_WARNINGS: usize = 100;
const UI_POLL_INTERVAL: Duration = Duration::from_millis(50);
const STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const MIN_SPEED_SAMPLE_DURATION: Duration = Duration::from_millis(200);
const WATCH_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: Once = Once::new();

/// Active upload or download progress shown in the transfers pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTransfer {
    pub done: u64,
    pub total: u64,
    pub started_at: Instant,
}

/// Pure UI state updated from engine status snapshots and `SyncEvent`s.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    pub events: VecDeque<String>,
    pub warnings: VecDeque<String>,
    pub active_transfers: BTreeMap<String, ActiveTransfer>,
    pub paused: bool,
    pub index_unavailable: bool,
    pub blocked_deletes: usize,
    pub sync_in_flight: bool,
    pub scroll_offset: usize,
    pub status: Option<EngineStatus>,
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_status(status: EngineStatus) -> Self {
        let mut state = Self::new();
        state.set_status(status);
        state
    }

    pub fn set_status(&mut self, status: EngineStatus) {
        self.paused = status.paused;
        self.index_unavailable = status.index_unavailable;
        self.blocked_deletes = status.blocked_deletes;
        self.status = Some(status);
    }

    pub fn apply_event(&mut self, event: &SyncEvent) {
        match event {
            SyncEvent::Started => {
                // Badge switches to [SYNCING]; skip logging bare starts so idle watch polls stay quiet.
                self.sync_in_flight = true;
            }
            SyncEvent::Progress {
                rel_path,
                done,
                total,
            } => {
                let key = rel_path.as_str().to_owned();
                let entry = self
                    .active_transfers
                    .entry(key)
                    .or_insert_with(|| ActiveTransfer {
                        done: *done,
                        total: *total,
                        started_at: Instant::now(),
                    });
                entry.done = *done;
                entry.total = *total;
            }
            SyncEvent::Uploaded { rel_path, msg_id } => {
                self.active_transfers.remove(rel_path.as_str());
                self.push_event(format!("uploaded {rel_path} (#{msg_id})"));
            }
            SyncEvent::Downloaded { rel_path, msg_id } => {
                self.active_transfers.remove(rel_path.as_str());
                self.push_event(format!("downloaded {rel_path} (#{msg_id})"));
            }
            SyncEvent::Skipped { rel_path, reason } => {
                self.push_warning(format!("skipped {rel_path}: {reason}"));
            }
            SyncEvent::Conflict {
                rel_path,
                conflict_path,
            } => {
                self.push_warning(format!("conflict: {rel_path} -> kept {conflict_path}"));
            }
            SyncEvent::Deleted { rel_path, side } => {
                let side_label = match side {
                    SyncSide::Local => "local",
                    SyncSide::Remote => "remote",
                };
                self.push_event(format!("deleted {side_label}: {rel_path}"));
            }
            SyncEvent::DeleteGuardPaused {
                count,
                total_synced,
            } => {
                self.blocked_deletes = *count;
                if let Some(status) = &mut self.status {
                    status.blocked_deletes = *count;
                }
                self.push_warning(format!(
                    "delete guard paused {count} of {total_synced} synced files"
                ));
            }
            SyncEvent::IndexUnavailable { reason } => {
                self.index_unavailable = true;
                self.sync_in_flight = false;
                self.active_transfers.clear();
                if let Some(status) = &mut self.status {
                    status.index_unavailable = true;
                }
                self.push_warning(format!("index unavailable: {reason}"));
            }
            SyncEvent::CheckpointWritten {
                msg_id,
                checkpoint_msg_id,
            } => {
                self.sync_in_flight = false;
                if let Some(status) = &mut self.status {
                    status.checkpoint_msg_id = Some(*msg_id);
                }
                self.push_event(format!(
                    "checkpoint updated (#{msg_id}, replay after #{checkpoint_msg_id})"
                ));
            }
            SyncEvent::Error { message } => {
                self.sync_in_flight = false;
                self.active_transfers.clear();
                self.push_warning(format!("error: {message}"));
            }
            SyncEvent::Finished => {
                self.sync_in_flight = false;
                self.active_transfers.clear();
            }
        }
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if let Some(status) = &mut self.status {
            status.paused = self.paused;
        }
    }

    pub fn scroll_up(&mut self) {
        let max_offset = self.events.len().saturating_sub(1);
        self.scroll_offset = (self.scroll_offset + 1).min(max_offset);
    }

    pub fn scroll_down(&mut self) {
        self.scroll_offset = self.scroll_offset.saturating_sub(1);
    }

    pub fn finish_manual_sync(&mut self, result: Result<SyncSummary, TgTrunkError>) {
        self.sync_in_flight = false;
        self.active_transfers.clear();
        match result {
            Ok(summary) => {
                self.push_event(format!(
                    "sync done: +{} up, +{} down, {} del local, {} del remote, {} conflicts, {} skipped, {} blocked",
                    summary.uploaded,
                    summary.downloaded,
                    summary.deleted_local,
                    summary.deleted_remote,
                    summary.conflicts,
                    summary.skipped,
                    summary.blocked_deletes,
                ));
                if summary.blocked_deletes > 0 {
                    self.blocked_deletes = summary.blocked_deletes;
                    if let Some(status) = &mut self.status {
                        status.blocked_deletes = summary.blocked_deletes;
                    }
                }
            }
            Err(err) => {
                self.push_warning(format!("sync failed: {err}"));
            }
        }
    }

    pub fn record_notice(&mut self, message: impl Into<String>) {
        self.push_event(message.into());
    }

    pub fn record_warning(&mut self, message: impl Into<String>) {
        self.push_warning(message.into());
    }

    fn push_event(&mut self, line: String) {
        push_bounded(&mut self.events, line, MAX_EVENTS);
        let max_offset = self.events.len().saturating_sub(1);
        self.scroll_offset = self.scroll_offset.min(max_offset);
    }

    fn push_warning(&mut self, message: String) {
        push_bounded(&mut self.warnings, message.clone(), MAX_WARNINGS);
        self.push_event(format!("[WARN] {message}"));
    }
}

fn push_bounded(queue: &mut VecDeque<String>, value: String, capacity: usize) {
    while queue.len() >= capacity {
        queue.pop_front();
    }
    queue.push_back(value);
}

fn restore_terminal() {
    // Only touch terminal modes when this guard actually entered raw/alt-screen mode.
    if TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            restore_terminal();
            previous(panic_info);
        }));
    });
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<(Self, Terminal<CrosstermBackend<io::Stdout>>)> {
        install_panic_hook();
        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::Release);
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            restore_terminal();
            return Err(err);
        }
        match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => Ok((Self, terminal)),
            Err(err) => {
                restore_terminal();
                Err(err)
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Renders the full TgTrunk live dashboard into `frame`.
pub fn render_dashboard(frame: &mut Frame<'_>, state: &AppState) {
    let has_alert = state.index_unavailable || state.blocked_deletes > 0;
    let transfers_height = u16::try_from(state.active_transfers.len().clamp(1, 6))
        .unwrap_or(6)
        .saturating_add(2);
    let mut constraints = vec![Constraint::Length(5)];
    if has_alert {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(transfers_height));
    constraints.push(Constraint::Min(5));
    constraints.push(Constraint::Length(1));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(frame.area());

    let mut idx = 0;
    render_header(frame, chunks[idx], state);
    idx += 1;

    if has_alert {
        render_alert_banner(frame, chunks[idx], state);
        idx += 1;
    }

    render_transfers(frame, chunks[idx], state);
    idx += 1;

    render_events(frame, chunks[idx], state);
    idx += 1;

    render_footer(frame, chunks[idx]);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let (badge_label, badge_color) = status_badge(state);
    let channel = state
        .status
        .as_ref()
        .and_then(|s| s.channel_id)
        .map_or_else(|| "not configured".to_owned(), |id| id.to_string());
    let folder = state
        .status
        .as_ref()
        .and_then(|s| s.sync_root.as_ref())
        .map_or_else(
            || "not configured".to_owned(),
            |path| crate::display_path(path),
        );
    let checkpoint = state
        .status
        .as_ref()
        .and_then(|s| s.checkpoint_msg_id)
        .map_or_else(|| "none".to_owned(), |id| format!("#{id}"));
    let pending = state.status.as_ref().map_or(0, |s| s.pending_jobs);

    let lines = vec![
        Line::from(vec![
            Span::styled(
                "TgTrunk ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("[{badge_label}]"),
                Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(
                "  pending: {pending}  warnings: {}",
                state.warnings.len()
            )),
        ]),
        Line::from(format!("Channel: {channel}  Checkpoint: {checkpoint}")),
        Line::from(format!("Folder:  {folder}")),
    ];

    let widget = Paragraph::new(lines)
        .block(Block::bordered().title("Status"))
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn status_badge(state: &AppState) -> (&'static str, Color) {
    if state.index_unavailable {
        ("INDEX UNAVAILABLE", Color::Red)
    } else if state.blocked_deletes > 0 {
        ("DELETE GUARD", Color::Yellow)
    } else if state.paused {
        ("PAUSED", Color::Yellow)
    } else if state.sync_in_flight || !state.active_transfers.is_empty() {
        ("SYNCING", Color::Green)
    } else {
        ("IDLE", Color::Cyan)
    }
}

fn render_alert_banner(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let text = if state.index_unavailable {
        "Deletes paused: remote snapshot.loro is missing or unreadable."
    } else {
        "Deletes paused by delete guard: review files before confirming."
    };
    let banner = Paragraph::new(Line::from(Span::styled(
        text,
        Style::default()
            .fg(Color::Black)
            .bg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(banner, area);
}

fn render_transfers(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let block = Block::bordered().title(format!(
        "Active Transfers ({})",
        state.active_transfers.len()
    ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    if state.active_transfers.is_empty() {
        frame.render_widget(
            Paragraph::new("No active transfers").style(Style::default().fg(Color::DarkGray)),
            inner,
        );
        return;
    }

    let visible = usize::from(inner.height);
    let constraints: Vec<Constraint> = state
        .active_transfers
        .keys()
        .take(visible)
        .map(|_| Constraint::Length(1))
        .collect();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    for (row_area, (path, transfer)) in rows.iter().zip(state.active_transfers.iter()) {
        let ratio = if transfer.total == 0 {
            0.0
        } else {
            (transfer.done as f64 / transfer.total as f64).clamp(0.0, 1.0)
        };
        let label = format_transfer_label(path, transfer);
        let gauge = Gauge::default()
            .ratio(ratio)
            .label(label)
            .gauge_style(Style::default().fg(Color::Cyan).bg(Color::DarkGray));
        frame.render_widget(gauge, *row_area);
    }
}

fn format_transfer_label(path: &str, transfer: &ActiveTransfer) -> String {
    let elapsed = transfer.started_at.elapsed();
    let done = HumanBytes(transfer.done);
    let total = HumanBytes(transfer.total);
    if transfer.done > 0 && elapsed >= MIN_SPEED_SAMPLE_DURATION {
        let speed_bps = (transfer.done as f64 / elapsed.as_secs_f64()).max(0.0) as u64;
        format!("{path}  {done}/{total} ({}/s)", HumanBytes(speed_bps))
    } else {
        format!("{path}  {done}/{total}")
    }
}

fn render_events(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let title = if state.scroll_offset == 0 {
        format!("Events & Warnings ({})", state.events.len())
    } else {
        format!(
            "Events & Warnings ({}, scroll +{})",
            state.events.len(),
            state.scroll_offset
        )
    };
    let inner_height = usize::from(area.height.saturating_sub(2));
    let end = state.events.len().saturating_sub(state.scroll_offset);
    let start = end.saturating_sub(inner_height);

    let lines: Vec<Line<'_>> = state
        .events
        .iter()
        .skip(start)
        .take(end.saturating_sub(start))
        .map(|entry| {
            let style = if entry.starts_with("[WARN] error:") {
                Style::default().fg(Color::Red)
            } else if entry.starts_with("[WARN]") {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default()
            };
            Line::from(Span::styled(entry.as_str(), style))
        })
        .collect();

    let widget = Paragraph::new(lines)
        .block(Block::bordered().title(title))
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect) {
    let footer = Paragraph::new(Line::from(Span::styled(
        "[p] pause/resume  [s] sync now  [j/k] scroll  [q] quit",
        Style::default().fg(Color::DarkGray),
    )));
    frame.render_widget(footer, area);
}

/// Runs the interactive live dashboard until the user quits or `cancel` fires.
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

    let initial_status = engine
        .status()
        .context("failed to read local TgTrunk status")?;
    let is_configured = initial_status.channel_id.is_some() && initial_status.sync_root.is_some();
    let mut state = AppState::with_status(initial_status);
    if !is_configured {
        state.record_warning(
            "not configured; run `tgtrunk login`, `tgtrunk channel`, and `tgtrunk init <folder>`",
        );
    }

    let mut events_rx = engine.subscribe();
    let (manual_sync_tx, mut manual_sync_rx) = mpsc::channel(4);
    let mut manual_sync_active = false;

    let watch_task = if is_configured {
        let watch_engine = engine.clone();
        let watch_cancel = cancel.child_token();
        Some(tokio::spawn(async move {
            if let Err(err) = watch_engine.watch(watch_cancel).await {
                tracing::warn!(error = %err, "dashboard watch loop exited with error");
            }
        }))
    } else {
        None
    };

    let (_guard, mut terminal) = match TerminalGuard::enter() {
        Ok(pair) => pair,
        Err(err) => {
            cancel.cancel();
            if let Some(task) = watch_task {
                let _ = time::timeout(WATCH_SHUTDOWN_TIMEOUT, task).await;
            }
            return Err(err).context("failed to initialize terminal dashboard");
        }
    };

    let mut ui_tick = time::interval(UI_POLL_INTERVAL);
    ui_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut status_tick = time::interval(STATUS_REFRESH_INTERVAL);
    status_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    terminal.draw(|frame| render_dashboard(frame, &state))?;

    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            event_res = events_rx.recv() => {
                match event_res {
                    Ok(sync_event) => state.apply_event(&sync_event),
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        state.record_notice(format!("dropped {skipped} dashboard events under load"));
                    }
                    Err(broadcast::error::RecvError::Closed) => {}
                }
            }
            Some(sync_result) = manual_sync_rx.recv() => {
                manual_sync_active = false;
                state.finish_manual_sync(sync_result);
                if let Ok(status) = engine.status() {
                    state.set_status(status);
                }
            }
            _ = status_tick.tick() => {
                if let Ok(status) = engine.status() {
                    state.set_status(status);
                }
            }
            _ = ui_tick.tick() => {
                if handle_key_events(
                    &engine,
                    &mut state,
                    &cancel,
                    &manual_sync_tx,
                    &mut manual_sync_active,
                    is_configured,
                )? {
                    break;
                }
                terminal.draw(|frame| render_dashboard(frame, &state))?;
            }
        }
    }

    cancel.cancel();
    if let Some(task) = watch_task {
        let _ = time::timeout(WATCH_SHUTDOWN_TIMEOUT, task).await;
    }
    Ok(())
}

fn handle_key_events<T, M, L, F, C>(
    engine: &TgTrunkEngine<T, M, L, F, C>,
    state: &mut AppState,
    cancel: &CancellationToken,
    manual_sync_tx: &mpsc::Sender<Result<SyncSummary, TgTrunkError>>,
    manual_sync_active: &mut bool,
    is_configured: bool,
) -> anyhow::Result<bool>
where
    T: Transport + 'static,
    M: MetadataStore + 'static,
    L: LocalStore + 'static,
    F: FileSystem + 'static,
    C: Clock + 'static,
{
    while event::poll(Duration::ZERO).context("failed to poll terminal input")? {
        let Event::Key(key) = event::read().context("failed to read terminal event")? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            cancel.cancel();
            return Ok(true);
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                cancel.cancel();
                return Ok(true);
            }
            KeyCode::Char('p') => {
                let target_paused = !state.paused;
                match engine.set_paused(target_paused) {
                    Ok(()) => {
                        state.toggle_pause();
                        let label = if state.paused { "paused" } else { "resumed" };
                        state.record_notice(format!("sync {label}"));
                    }
                    Err(err) => {
                        state.record_warning(format!("failed to update pause state: {err}"))
                    }
                }
            }
            KeyCode::Char('s') => {
                if !is_configured {
                    state.record_warning("configure channel and folder before syncing");
                } else if state.paused {
                    state.record_notice("sync is paused; press [p] to resume");
                } else if *manual_sync_active {
                    state.record_notice("sync already in progress");
                } else {
                    *manual_sync_active = true;
                    state.sync_in_flight = true;
                    state.record_notice("manual sync triggered");
                    let sync_engine = engine.clone();
                    let tx = manual_sync_tx.clone();
                    tokio::spawn(async move {
                        let result = sync_engine.sync_once().await;
                        let _ = tx.send(result).await;
                    });
                }
            }
            KeyCode::Char('k') | KeyCode::Up => state.scroll_up(),
            KeyCode::Char('j') | KeyCode::Down => state.scroll_down(),
            _ => {}
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use tgtrunk_model::{ChannelId, MessageId, RelPath, SyncSide};

    use super::*;

    fn sample_status() -> EngineStatus {
        EngineStatus {
            channel_id: Some(ChannelId::new(-100_123)),
            sync_root: Some(std::path::PathBuf::from("sync-folder")),
            checkpoint_msg_id: Some(MessageId::new(10)),
            pending_jobs: 2,
            blocked_deletes: 0,
            paused: false,
            index_unavailable: false,
        }
    }

    #[test]
    fn progress_updates_and_clears_on_upload_and_download() {
        let mut state = AppState::new();
        let up_path = RelPath::parse("docs/report.pdf").expect("valid path");
        let down_path = RelPath::parse("photos/img.jpg").expect("valid path");

        state.apply_event(&SyncEvent::Progress {
            rel_path: up_path.clone(),
            done: 50,
            total: 200,
        });
        state.apply_event(&SyncEvent::Progress {
            rel_path: down_path.clone(),
            done: 120,
            total: 300,
        });
        assert_eq!(state.active_transfers.len(), 2);
        assert_eq!(state.active_transfers["docs/report.pdf"].done, 50);
        assert_eq!(state.active_transfers["docs/report.pdf"].total, 200);

        state.apply_event(&SyncEvent::Progress {
            rel_path: up_path.clone(),
            done: 150,
            total: 200,
        });
        assert_eq!(state.active_transfers["docs/report.pdf"].done, 150);

        state.apply_event(&SyncEvent::Uploaded {
            rel_path: up_path,
            msg_id: MessageId::new(42),
        });
        assert!(!state.active_transfers.contains_key("docs/report.pdf"));
        assert!(state.active_transfers.contains_key("photos/img.jpg"));

        state.apply_event(&SyncEvent::Downloaded {
            rel_path: down_path,
            msg_id: MessageId::new(43),
        });
        assert!(state.active_transfers.is_empty());
    }

    #[test]
    fn toggle_pause_flips_flag_and_mirrors_status() {
        let mut state = AppState::with_status(sample_status());
        assert!(!state.paused);
        state.toggle_pause();
        assert!(state.paused);
        assert_eq!(state.status.as_ref().map(|s| s.paused), Some(true));
        state.toggle_pause();
        assert!(!state.paused);
        assert_eq!(state.status.as_ref().map(|s| s.paused), Some(false));
    }

    #[test]
    fn safety_events_set_flags_and_record_warnings() {
        let mut state = AppState::with_status(sample_status());
        state.apply_event(&SyncEvent::DeleteGuardPaused {
            count: 3,
            total_synced: 4,
        });
        assert_eq!(state.blocked_deletes, 3);
        assert_eq!(state.warnings.len(), 1);
        assert!(state.warnings[0].contains("3"));

        state.apply_event(&SyncEvent::IndexUnavailable {
            reason: "snapshot missing".to_owned(),
        });
        assert!(state.index_unavailable);
        assert_eq!(state.warnings.len(), 2);
        assert!(state.warnings[1].contains("snapshot missing"));

        state.apply_event(&SyncEvent::Skipped {
            rel_path: RelPath::parse("huge.iso").expect("valid path"),
            reason: "exceeds 2 GB limit".to_owned(),
        });
        state.apply_event(&SyncEvent::Conflict {
            rel_path: RelPath::parse("notes.md").expect("valid path"),
            conflict_path: RelPath::parse("notes (conflict).md").expect("valid path"),
        });
        state.apply_event(&SyncEvent::Error {
            message: "network timeout".to_owned(),
        });
        state.apply_event(&SyncEvent::Deleted {
            rel_path: RelPath::parse("old.txt").expect("valid path"),
            side: SyncSide::Local,
        });
        state.apply_event(&SyncEvent::CheckpointWritten {
            msg_id: MessageId::new(99),
            checkpoint_msg_id: MessageId::new(88),
        });

        assert_eq!(state.warnings.len(), 5);
        assert_eq!(
            state.status.as_ref().and_then(|s| s.checkpoint_msg_id),
            Some(MessageId::new(99))
        );
        assert!(state.events.iter().any(|line| line.contains("old.txt")));
    }

    #[test]
    fn event_ring_buffer_evicts_oldest_entries_at_capacity() {
        let mut state = AppState::new();
        for idx in 0..(MAX_EVENTS + 25) {
            state.apply_event(&SyncEvent::Deleted {
                rel_path: RelPath::parse(&format!("file-{idx:03}.txt")).expect("valid path"),
                side: SyncSide::Remote,
            });
        }
        assert_eq!(state.events.len(), MAX_EVENTS);
        assert!(state.events[0].contains("file-025.txt"));
        assert!(state.events[MAX_EVENTS - 1].contains(&format!("file-{:03}.txt", MAX_EVENTS + 24)));
    }

    #[test]
    fn scroll_bounds_stay_within_available_lines() {
        let mut state = AppState::new();
        state.scroll_up();
        assert_eq!(state.scroll_offset, 0);

        for idx in 0..5 {
            state.apply_event(&SyncEvent::Deleted {
                rel_path: RelPath::parse(&format!("item-{idx}.txt")).expect("valid path"),
                side: SyncSide::Local,
            });
        }
        for _ in 0..10 {
            state.scroll_up();
        }
        assert_eq!(state.scroll_offset, 4);

        state.scroll_down();
        assert_eq!(state.scroll_offset, 3);
        for _ in 0..10 {
            state.scroll_down();
        }
        assert_eq!(state.scroll_offset, 0);
    }

    #[test]
    fn finished_error_index_unavailable_and_manual_sync_clear_in_flight_and_transfers() {
        let path = RelPath::parse("archive.zip").expect("valid path");

        let mut state = AppState::new();
        state.apply_event(&SyncEvent::Started);
        state.apply_event(&SyncEvent::Progress {
            rel_path: path.clone(),
            done: 10,
            total: 100,
        });
        assert!(state.sync_in_flight);
        assert_eq!(state.active_transfers.len(), 1);
        state.apply_event(&SyncEvent::Finished);
        assert!(!state.sync_in_flight);
        assert!(state.active_transfers.is_empty());

        state.apply_event(&SyncEvent::Started);
        state.apply_event(&SyncEvent::Progress {
            rel_path: path.clone(),
            done: 20,
            total: 100,
        });
        state.apply_event(&SyncEvent::Error {
            message: "lost connection".to_owned(),
        });
        assert!(!state.sync_in_flight);
        assert!(state.active_transfers.is_empty());

        state.apply_event(&SyncEvent::Started);
        state.apply_event(&SyncEvent::Progress {
            rel_path: path.clone(),
            done: 30,
            total: 100,
        });
        state.apply_event(&SyncEvent::IndexUnavailable {
            reason: "missing snapshot".to_owned(),
        });
        assert!(!state.sync_in_flight);
        assert!(state.active_transfers.is_empty());

        state.apply_event(&SyncEvent::Started);
        state.apply_event(&SyncEvent::Progress {
            rel_path: path,
            done: 40,
            total: 100,
        });
        state.finish_manual_sync(Ok(SyncSummary::default()));
        assert!(!state.sync_in_flight);
        assert!(state.active_transfers.is_empty());
    }

    #[test]
    fn started_sets_in_flight_without_logging_noise() {
        let mut state = AppState::new();
        state.apply_event(&SyncEvent::Started);
        assert!(state.sync_in_flight);
        assert!(
            state.events.is_empty(),
            "idle/background SyncEvent::Started must not spam event log: {:?}",
            state.events
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn render_dashboard_strips_windows_verbatim_prefix_from_folder() {
        use ratatui::backend::TestBackend;

        let mut status = sample_status();
        status.sync_root = Some(std::path::PathBuf::from(r"\\?\D:\Courses\Sync"));
        let state = AppState::with_status(status);
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render_dashboard(frame, &state))
            .expect("render dashboard");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains(r"D:\Courses\Sync"));
        assert!(!rendered.contains(r"\\?\D:\Courses\Sync"));
    }

    #[test]
    fn render_dashboard_smoke_test_with_test_backend() {
        use ratatui::backend::TestBackend;

        let mut state = AppState::with_status(sample_status());
        state.apply_event(&SyncEvent::Started);
        state.apply_event(&SyncEvent::Progress {
            rel_path: RelPath::parse("docs/notes.md").expect("valid path"),
            done: 512,
            total: 1024,
        });
        state.apply_event(&SyncEvent::DeleteGuardPaused {
            count: 2,
            total_synced: 3,
        });

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render_dashboard(frame, &state))
            .expect("render dashboard");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("TgTrunk"));
        assert!(rendered.contains("DELETE GUARD"));
        assert!(rendered.contains("docs/notes.md"));
        assert!(rendered.contains("[q] quit"));
    }
}
