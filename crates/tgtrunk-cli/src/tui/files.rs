//! `2A` Files screen: locked 3-column table, deduped channels, peek, and technical drawer.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use crossterm::event::{Event, KeyCode, KeyEvent};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap};
use tui_input::Input;
use tui_input::backend::crossterm::EventHandler;

use super::actions::{Action, HitRegistry, HitTarget};
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, deduplicate_file_rows};
use super::theme::ThemeTokens;
use super::widgets::{format_relative_age, render_shell, truncate_text};

#[derive(Debug, Clone, Default)]
pub struct FilesViewState {
    pub search: Input,
    pub searching: bool,
    pub table_state: TableState,
    last_raw: Vec<FileRow>,
    dedup_cache: Vec<FileRow>,
}

impl FilesViewState {
    fn deduped(&mut self, raw: &[FileRow]) -> &[FileRow] {
        if self.last_raw.as_slice() != raw {
            self.last_raw = raw.to_vec();
            self.dedup_cache = deduplicate_file_rows(raw.to_vec());
        }
        &self.dedup_cache
    }
}

fn filtered_rows(state: &AppState, view: &mut FilesViewState) -> Vec<FileRow> {
    let q = view.search.value().trim().to_ascii_lowercase();
    view.deduped(&state.file_rows)
        .iter()
        .filter(|r| {
            q.is_empty()
                || r.name.to_ascii_lowercase().contains(&q)
                || r.rel_path.as_str().to_ascii_lowercase().contains(&q)
                || r.primary_channel_title.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

fn status_cell(status: FileStatusKind, t: &ThemeTokens) -> (String, Style) {
    match status {
        FileStatusKind::Transferring(p) => (format!("{p}%"), Style::default().fg(t.accent)),
        FileStatusKind::Synced => ("Synced".to_owned(), Style::default().fg(t.ok)),
        FileStatusKind::Pending(n) => (format!("{n} left"), Style::default().fg(t.warn)),
        FileStatusKind::Cloud => ("Cloud".to_owned(), t.muted_style()),
        FileStatusKind::Skipped => ("Skipped".to_owned(), Style::default().fg(t.warn)),
    }
}

fn wrapped_rows(text: &str, width: usize) -> u16 {
    let w = width.max(1);
    let (mut rows, mut col) = (1_u16, 0_usize);
    for word in text.split(' ') {
        let wl = word.chars().count();
        let sep = usize::from(col > 0);
        if col + sep + wl <= w {
            col += sep + wl;
        } else {
            if col > 0 {
                rows = rows.saturating_add(1);
            }
            rows = rows.saturating_add((wl.saturating_sub(1) / w) as u16);
            col = if wl == 0 { 0 } else { ((wl - 1) % w) + 1 };
        }
    }
    rows
}

fn top_rule(t: &ThemeTokens) -> Block<'static> {
    Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(t.hairline))
}

/// Renders the `2A` Files screen inside the shared navigation shell.
pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &mut FilesViewState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
    now_unix: i64,
) {
    hits.clear();
    let rows = filtered_rows(state, view);
    let sel_idx = state.selected_file.min(rows.len().saturating_sub(1));
    view.table_state
        .select((!rows.is_empty()).then_some(sel_idx));
    let selected = rows.get(sel_idx);
    let mut hints = vec![("/", "Search"), ("a", "Add"), ("i", "Info"), ("?", "Help")];
    if selected.is_some_and(|r| r.status == FileStatusKind::Cloud) {
        hints.push(("d", "Download"));
    }

    render_shell(frame, area, state, t, hits, &hints, |f, body, h| {
        let pad = t.panel_padding();
        let xfer_h = u16::from(!state.active_transfers.is_empty());
        let drawer_h = if state.show_technical_info {
            let inner_w = usize::from(body.width.saturating_sub(2 + pad.left + pad.right).max(1));
            let lines_h = selected.map_or(1_u16, |r| {
                drawer_lines(r, t)
                    .iter()
                    .map(|l| {
                        let s: String = l.spans.iter().map(|sp| sp.content.as_ref()).collect();
                        wrapped_rows(&s, inner_w)
                    })
                    .sum()
            });
            lines_h
                .saturating_add(2)
                .saturating_add(pad.top)
                .saturating_add(pad.bottom)
        } else {
            0
        };
        let parts = Layout::vertical([
            C::Length(1),
            C::Min(4),
            C::Length(3),
            C::Length(drawer_h),
            C::Length(xfer_h),
        ])
        .split(body);

        let q = view.search.value();
        let txt = if q.is_empty() {
            " Search [/]  Type to filter files".to_owned()
        } else {
            format!(" Search: {q}")
        };
        let st = if view.searching {
            Style::default().fg(t.text).bg(t.raised)
        } else {
            Style::default().fg(t.muted).bg(t.surface)
        };
        let clipped = truncate_text(&txt, usize::from(parts[0].width));
        f.render_widget(Paragraph::new(clipped).style(st), parts[0]);

        render_table(f, parts[1], &rows, &mut view.table_state, t, h);
        render_peek(f, parts[2], selected, t, now_unix);
        if state.show_technical_info {
            render_drawer(f, parts[3], selected, t);
        }
        if xfer_h > 0 {
            let msg = format!("{} active transfer(s)", state.active_transfers.len());
            f.render_widget(
                Paragraph::new(Line::styled(msg, Style::default().fg(t.accent))),
                parts[4],
            );
        }
    });
}

fn render_table(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[FileRow],
    table_state: &mut TableState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    let hdr = Row::new([
        Cell::from("Name"),
        Cell::from("Channel"),
        Cell::from(Line::from("Status").alignment(Alignment::Right)),
    ])
    .style(Style::default().fg(t.muted).add_modifier(Modifier::BOLD));

    let body: Vec<Row<'_>> = rows
        .iter()
        .map(|r| {
            let (lbl, st) = status_cell(r.status, t);
            Row::new([
                Cell::from(r.name.as_str()),
                Cell::from(r.channel_label()).style(Style::default().fg(t.sub)),
                Cell::from(Line::from(lbl).alignment(Alignment::Right)).style(st),
            ])
            .style(Style::default().bg(t.base).fg(t.text))
        })
        .collect();

    let widths = [C::Percentage(48), C::Percentage(30), C::Percentage(22)];
    let table = Table::new(body, widths)
        .header(hdr)
        .column_spacing(1)
        .row_highlight_style(Style::default().bg(t.raised).fg(t.text))
        .block(top_rule(t));
    frame.render_stateful_widget(table, area, table_state);

    let offset = table_state.offset();
    for idx in offset..rows.len() {
        // Offset by 2 rows for `Borders::TOP` + table header row.
        let y = area
            .y
            .saturating_add(2)
            .saturating_add((idx - offset) as u16);
        if y >= area.bottom() {
            break;
        }
        hits.push(Rect::new(area.x, y, area.width, 1), HitTarget::FileRow(idx));
    }
}

fn render_peek(
    frame: &mut Frame<'_>,
    area: Rect,
    sel: Option<&FileRow>,
    t: &ThemeTokens,
    now: i64,
) {
    let lines = if let Some(r) = sel {
        let top = format!(
            "{} · {} · {}",
            r.name,
            HumanBytes(r.size),
            format_relative_age(now, r.modified_unix)
        );
        let root = if r.local_root.as_os_str().is_empty() {
            "Cloud only".to_owned()
        } else {
            crate::display_path(&r.local_root)
        };
        let also = if r.other_channels.is_empty() {
            String::new()
        } else {
            format!(" · Also in {}", r.other_channels.join(", "))
        };
        let dl = if r.status == FileStatusKind::Cloud {
            " · [d] Download"
        } else {
            ""
        };
        let top_clip = truncate_text(&top, usize::from(area.width.saturating_sub(22)));
        let bottom = truncate_text(&format!("{root}{also}{dl}"), usize::from(area.width));
        vec![
            Line::from(vec![
                Span::styled(top_clip, Style::default().fg(t.text)),
                Span::styled("  [i] Technical info", Style::default().fg(t.accent)),
            ]),
            Line::styled(bottom, t.muted_style()),
        ]
    } else {
        vec![Line::styled(
            "No files match · press [a] to add a folder",
            t.muted_style(),
        )]
    };
    frame.render_widget(Paragraph::new(lines).block(top_rule(t)), area);
}

fn drawer_lines(r: &FileRow, t: &ThemeTokens) -> Vec<Line<'static>> {
    let msg = r
        .msg_id
        .map_or_else(|| "none".to_owned(), |id| id.0.to_string());
    let sha = r.sha256.as_ref().map_or("none", |h| h.as_str());
    let cp = r
        .checkpoint_msg_id
        .map_or_else(|| "none".to_owned(), |id| id.0.to_string());
    let local = if r.local_root.as_os_str().is_empty() {
        format!("not downloaded ({})", r.rel_path.as_str())
    } else {
        crate::display_path(&r.local_root.join(r.rel_path.as_str()))
    };
    let reason = r.skip_reason.as_deref().unwrap_or("none");
    vec![
        Line::styled(
            format!(
                "Channel ID: {}   msg_id: {msg}   Checkpoint: {cp}",
                r.channel_id.0
            ),
            Style::default().fg(t.sub),
        ),
        Line::styled(format!("SHA-256: {sha}"), t.muted_style()),
        Line::styled(format!("Local path: {local}"), t.muted_style()),
        Line::styled(format!("Skip reason: {reason}"), t.muted_style()),
    ]
}

fn render_drawer(frame: &mut Frame<'_>, area: Rect, sel: Option<&FileRow>, t: &ThemeTokens) {
    let lines = sel.map_or_else(
        || vec![Line::styled("No file selected", t.muted_style())],
        |r| drawer_lines(r, t),
    );
    let block = t.panel_block().title(" Technical info ");
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

/// Handles keyboard navigation, search, technical info toggle, and cloud downloads on `2A`.
pub fn handle_key(
    key: KeyEvent,
    state: &mut AppState,
    view: &mut FilesViewState,
) -> Option<Action> {
    if view.searching {
        return match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                view.searching = false;
                None
            }
            _ => {
                view.search.handle_event(&Event::Key(key));
                state.selected_file = 0;
                None
            }
        };
    }
    match key.code {
        KeyCode::Char('/') => {
            view.searching = true;
            None
        }
        KeyCode::Char('i') => Some(Action::ToggleTechnicalInfo),
        KeyCode::Char('a') => Some(Action::Navigate(ActiveScreen::AddFolder)),
        KeyCode::Char('?') => Some(Action::ToggleHelp),
        KeyCode::Up | KeyCode::Char('k') => {
            state.selected_file = state.selected_file.saturating_sub(1);
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let max_idx = filtered_rows(state, view).len().saturating_sub(1);
            state.selected_file = (state.selected_file + 1).min(max_idx);
            None
        }
        KeyCode::Char('d') => {
            let rows = filtered_rows(state, view);
            let r = rows.get(state.selected_file.min(rows.len().saturating_sub(1)))?;
            (r.status == FileStatusKind::Cloud).then_some(Action::FetchNode {
                binding_id: r.binding_id,
                node_id: r.node_id,
            })
        }
        _ => None,
    }
}
