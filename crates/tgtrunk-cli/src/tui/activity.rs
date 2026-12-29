//! `5A` Activity screen: pause-guard banner, live transfer track, and normalized timeline.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use tgtrunk_model::{BindingId, BindingStatus};
use tui_confirm_dialog::{ButtonLabel, ConfirmDialog, ConfirmDialogState, Listener};

use super::actions::{Action, HitRegistry};
use super::state::{ActiveScreen, AppState, TimelineTone};
use super::theme::ThemeTokens;
use super::widgets::{
    StatusTone, format_relative_age, render_progress_track, render_shell, render_status_dot,
    truncate_text, wrapped_row_count,
};

#[derive(Debug)]
pub struct ActivityViewState {
    pub selected_timeline: usize,
    pub confirm_deletes: ConfirmDialogState,
    confirm_rx: Receiver<Listener>,
    pub pending_confirm_binding: Option<BindingId>,
    pub paused_delete_files: HashMap<BindingId, Vec<String>>,
}

impl Default for ActivityViewState {
    fn default() -> Self {
        Self::new()
    }
}

impl ActivityViewState {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut confirm = ConfirmDialogState::new(1, "Review paused deletes", "");
        confirm
            .with_yes_button(ButtonLabel::new("(y) Confirm delete", 'y'))
            .with_no_button(ButtonLabel::new("(n) Keep files", 'n'))
            .with_listener(Some(tx));
        Self {
            selected_timeline: 0,
            confirm_deletes: confirm,
            confirm_rx: rx,
            pending_confirm_binding: None,
            paused_delete_files: HashMap::new(),
        }
    }
}

fn first_paused_delete_binding(state: &AppState) -> Option<&BindingStatus> {
    state.bindings.iter().find(|b| b.blocked_deletes > 0)
}

fn active_binding_id(state: &AppState) -> Option<BindingId> {
    first_paused_delete_binding(state)
        .or_else(|| state.bindings.first())
        .map(|b| b.binding.binding_id)
}

fn paused_banner_text(b: &BindingStatus) -> String {
    let noun = if b.blocked_deletes == 1 {
        "delete"
    } else {
        "deletes"
    };
    let root = crate::display_binding_root(b.binding.local_root.as_deref());
    format!(
        "{} {noun} paused · {root} ↔ {}   [r] Review",
        b.blocked_deletes, b.channel_title
    )
}

fn render_banner(f: &mut Frame<'_>, area: Rect, b: &BindingStatus, t: &ThemeTokens) {
    let text = paused_banner_text(b);
    let block = Block::bordered()
        .border_type(t.border_type)
        .border_style(Style::default().fg(t.warn))
        .style(Style::default().bg(t.raised).fg(t.text))
        .padding(t.panel_padding());
    f.render_widget(
        Paragraph::new(Line::styled(text, Style::default().fg(t.warn)))
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_now_section(f: &mut Frame<'_>, area: Rect, state: &AppState, t: &ThemeTokens) {
    let pad = t.panel_padding();
    let inner_w = usize::from(area.width.saturating_sub(2 + pad.left + pad.right)).max(12);
    let lines = if let Some(item) = state.active_transfers.values().next() {
        let ratio = if item.total == 0 {
            0.0
        } else {
            (item.done as f64 / item.total as f64).clamp(0.0, 1.0)
        };
        let pct = (ratio * 100.0).round() as u64;
        let secs = item.started_at.elapsed().as_secs_f64().max(0.001);
        let speed = HumanBytes((item.done as f64 / secs) as u64);
        let name = truncate_text(item.rel_path.as_str(), inner_w.min(20));
        let tail = format!(" {pct:>3}% · {speed}/s");
        let track_w = inner_w
            .saturating_sub(name.chars().count() + tail.chars().count() + 2)
            .max(4);
        let mut spans = vec![
            Span::styled(name, Style::default().fg(t.text)),
            Span::raw("  "),
        ];
        spans.extend(render_progress_track(ratio, track_w, t));
        spans.push(Span::styled(tail, Style::default().fg(t.sub)));
        vec![Line::from(spans)]
    } else {
        vec![Line::styled(
            "Idle · nothing syncing right now",
            t.muted_style(),
        )]
    };
    f.render_widget(
        Paragraph::new(lines).block(t.panel_block().title(" Now ")),
        area,
    );
}

fn render_today_section(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &ActivityViewState,
    t: &ThemeTokens,
    now_unix: i64,
) {
    let pad = t.panel_padding();
    let inner_w = usize::from(area.width.saturating_sub(2 + pad.left + pad.right)).max(16);
    let msg_w = inner_w.saturating_sub(14).max(8);
    let lines: Vec<Line<'_>> = if state.timeline.is_empty() {
        vec![Line::styled("No activity yet today", t.muted_style())]
    } else {
        state
            .timeline
            .iter()
            .rev()
            .enumerate()
            .map(|(i, entry)| {
                let tone = match entry.tone {
                    TimelineTone::Neutral => StatusTone::Muted,
                    TimelineTone::Ok => StatusTone::Ok,
                    TimelineTone::Warn => StatusTone::Warn,
                    TimelineTone::Danger => StatusTone::Danger,
                };
                let age = format_relative_age(now_unix, entry.timestamp_unix);
                let msg = truncate_text(&entry.message, msg_w);
                let mut dot = render_status_dot("", tone, t).spans;
                let row_bg = if i == view.selected_timeline {
                    t.raised
                } else {
                    t.surface
                };
                dot.push(Span::styled(
                    format!("{msg:<msg_w$} {age:>8}"),
                    Style::default().fg(t.text).bg(row_bg).add_modifier(
                        if i == view.selected_timeline {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        },
                    ),
                ));
                Line::from(dot)
            })
            .collect()
    };
    let inner_h = usize::from(area.height.saturating_sub(2 + pad.top + pad.bottom)).max(1);
    let scroll_y = if lines.len() <= inner_h {
        0
    } else {
        let sel = view.selected_timeline.min(lines.len().saturating_sub(1));
        sel.saturating_sub(inner_h.saturating_sub(1))
            .min(lines.len().saturating_sub(inner_h))
    };
    f.render_widget(
        Paragraph::new(lines)
            .block(t.panel_block().title(" Today "))
            .scroll((u16::try_from(scroll_y).unwrap_or(u16::MAX), 0)),
        area,
    );
}

/// Renders the `5A` Activity screen with banner, `Now` track, `Today` timeline, and review dialog.
pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &mut ActivityViewState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
    now_unix: i64,
) {
    hits.clear();
    let hints = [("p", "Pause folder"), ("Enter", "Details")];
    render_shell(f, area, state, t, hits, &hints, |f, body, _| {
        let pad = t.panel_padding();
        let banner_h = first_paused_delete_binding(state).map_or(0, |b| {
            let txt = paused_banner_text(b);
            let w = body.width.saturating_sub(2 + pad.left + pad.right).max(12);
            wrapped_row_count(&[Line::raw(txt)], w)
                .saturating_add(2 + pad.top + pad.bottom)
                .min(body.height / 2)
        });
        let now_h = 3_u16.saturating_add(pad.top + pad.bottom);
        let chunks =
            Layout::vertical([C::Length(banner_h), C::Length(now_h), C::Min(4)]).split(body);
        if let Some(b) = first_paused_delete_binding(state)
            && chunks[0].height > 0
        {
            render_banner(f, chunks[0], b, t);
        }
        render_now_section(f, chunks[1], state, t);
        render_today_section(f, chunks[2], state, view, t, now_unix);

        if view.confirm_deletes.is_opened() {
            let w = body.width.saturating_sub(4).clamp(36, 64);
            let h = body.height.saturating_sub(2).clamp(8, 12);
            let pop = Rect::new(
                body.x + (body.width.saturating_sub(w)) / 2,
                body.y + (body.height.saturating_sub(h)) / 2,
                w,
                h,
            );
            f.render_widget(Clear, pop);
            let dialog = ConfirmDialog::default()
                .borders(ratatui::widgets::Borders::ALL)
                .border_type(t.border_type)
                .border_style(Style::default().fg(t.warn))
                .bg(t.surface)
                .text_style(Style::default().fg(t.text));
            f.render_stateful_widget(dialog, pop, &mut view.confirm_deletes);
        }
    });
}

/// Handles keyboard input for `5A` Activity and the paused-deletes confirmation dialog.
pub fn handle_key(key: KeyEvent, state: &AppState, view: &mut ActivityViewState) -> Option<Action> {
    if view.confirm_deletes.is_opened() {
        view.confirm_deletes.handle(&key);
        return match view.confirm_rx.try_recv() {
            Ok((_, Some(true))) => view
                .pending_confirm_binding
                .take()
                .map(Action::ConfirmBlockedDeletes),
            Ok((_, Some(false) | None)) => {
                view.pending_confirm_binding = None;
                None
            }
            Err(_) => None,
        };
    }
    let has_mod = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('r') if !has_mod => {
            let b = first_paused_delete_binding(state)?;
            let bid = b.binding.binding_id;
            let root = crate::display_binding_root(b.binding.local_root.as_deref());
            let files = view
                .paused_delete_files
                .get(&bid)
                .map(|list| list.iter().take(5).cloned().collect::<Vec<_>>().join(", "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Listed in pending deletes".to_owned());
            let body = format!("{root} ↔ {}\n{files}", b.channel_title);
            view.confirm_deletes.with_text(body);
            view.pending_confirm_binding = Some(bid);
            view.confirm_deletes.open();
            None
        }
        KeyCode::Char('p') if !has_mod => active_binding_id(state).map(Action::TogglePauseBinding),
        KeyCode::Up | KeyCode::Char('k') if !has_mod => {
            view.selected_timeline = view.selected_timeline.saturating_sub(1);
            None
        }
        KeyCode::Down | KeyCode::Char('j') if !has_mod => {
            let max = state.timeline.len().saturating_sub(1);
            view.selected_timeline = (view.selected_timeline + 1).min(max);
            None
        }
        KeyCode::Enter => Some(Action::Navigate(ActiveScreen::Files)),
        _ => None,
    }
}
