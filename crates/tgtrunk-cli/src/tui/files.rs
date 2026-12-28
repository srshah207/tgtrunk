//! `2A` Files screen: locked 3-column table, deduped channels, peek, and technical drawer.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use crossterm::event::{Event, KeyCode, KeyEvent};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table};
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
}

fn filtered_rows(state: &AppState, view: &FilesViewState) -> Vec<FileRow> {
    let q = view.search.value().trim().to_ascii_lowercase();
    deduplicate_file_rows(state.file_rows.clone())
        .into_iter()
        .filter(|r| {
            q.is_empty()
                || r.name.to_ascii_lowercase().contains(&q)
                || r.rel_path.as_str().to_ascii_lowercase().contains(&q)
                || r.primary_channel_title.to_ascii_lowercase().contains(&q)
        })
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

/// Renders the `2A` Files screen inside the shared navigation shell.
pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &FilesViewState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
    now_unix: i64,
) {
    hits.clear();
    let rows = filtered_rows(state, view);
    let sel_idx = state.selected_file.min(rows.len().saturating_sub(1));
    let selected = rows.get(sel_idx);
    let mut hints = vec![("/", "Search"), ("a", "Add"), ("i", "Info"), ("?", "Help")];
    if selected.is_some_and(|r| r.status == FileStatusKind::Cloud) {
        hints.push(("d", "Download"));
    }

    render_shell(frame, area, state, t, hits, &hints, |f, body, h| {
        let xfer_h = u16::from(!state.active_transfers.is_empty());
        let drawer_h = if state.show_technical_info { 6 } else { 0 };
        let parts = Layout::vertical([
            C::Length(1),
            C::Min(4),
            C::Length(2),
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

        render_table(f, parts[1], &rows, sel_idx, t, h);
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

fn top_rule(t: &ThemeTokens) -> Block<'static> {
    Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(t.hairline))
}

fn render_table(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[FileRow],
    sel_idx: usize,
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
        .enumerate()
        .map(|(idx, r)| {
            let y = area.y.saturating_add(1).saturating_add(idx as u16);
            if y < area.bottom() {
                hits.push(Rect::new(area.x, y, area.width, 1), HitTarget::FileRow(idx));
            }
            let bg = if idx == sel_idx { t.raised } else { t.base };
            let (lbl, st) = status_cell(r.status, t);
            Row::new([
                Cell::from(r.name.as_str()),
                Cell::from(r.channel_label()).style(Style::default().fg(t.sub)),
                Cell::from(Line::from(lbl).alignment(Alignment::Right)).style(st),
            ])
            .style(Style::default().bg(bg).fg(t.text))
        })
        .collect();

    let widths = [C::Percentage(48), C::Percentage(30), C::Percentage(22)];
    let table = Table::new(body, widths)
        .header(hdr)
        .column_spacing(1)
        .block(top_rule(t));
    frame.render_widget(table, area);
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
        let bottom = truncate_text(&format!("{root}{also}{dl}"), usize::from(area.width));
        let top_clip = truncate_text(&top, usize::from(area.width.saturating_sub(22)));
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

fn render_drawer(frame: &mut Frame<'_>, area: Rect, sel: Option<&FileRow>, t: &ThemeTokens) {
    let lines = if let Some(r) = sel {
        let msg = r
            .msg_id
            .map_or_else(|| "none".to_owned(), |id| id.0.to_string());
        let sha = r.sha256.as_ref().map_or("none", |h| h.as_str());
        let cp = r
            .checkpoint_msg_id
            .map_or_else(|| "none".to_owned(), |id| id.0.to_string());
        let local = if r.local_root.as_os_str().is_empty() {
            "not downloaded".to_owned()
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
    } else {
        vec![Line::styled("No file selected", t.muted_style())]
    };
    frame.render_widget(
        Paragraph::new(lines).block(t.panel_block().title(" Technical info ")),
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use termprofile::TermProfile;
    use tgtrunk_model::{
        BindingId, ChannelId, MessageId, NodeId, RelPath, Sha256Hex, UiPreferences,
    };

    use super::*;

    fn row(ch: &str, id: i64, root: &str, path: &str, status: FileStatusKind) -> FileRow {
        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
        FileRow {
            node_id: NodeId::new(),
            binding_id: BindingId::new(),
            rel_path: RelPath::parse(path).expect("path"),
            local_root: PathBuf::from(root),
            name,
            size: 524_288,
            modified_unix: 1_000,
            primary_channel_title: ch.to_owned(),
            channel_id: ChannelId::new(id),
            other_channels: Vec::new(),
            status,
            msg_id: Some(MessageId::new(42)),
            sha256: Some(Sha256Hex::parse(&"a".repeat(64)).expect("sha")),
            checkpoint_msg_id: Some(MessageId::new(50)),
            skip_reason: None,
        }
    }

    fn snap(state: &AppState, view: &FilesViewState, w: u16, h: u16) -> String {
        let t = ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let mut hits = HitRegistry::default();
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
        term.draw(|f| render(f, f.area(), state, view, &t, &mut hits, 1_120))
            .expect("draw");
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn files_screen_dedups_hides_ids_shows_cloud_download_and_toggles_drawer() {
        let mut state = AppState {
            screen: ActiveScreen::Files,
            online: true,
            ..AppState::new()
        };
        state.file_rows = vec![
            row(
                "Personal",
                -1006062023612,
                r"D:\Photos",
                "Trips/beach.jpg",
                FileStatusKind::Synced,
            ),
            row(
                "Family",
                -1009999888877,
                r"D:\Photos",
                "Trips/beach.jpg",
                FileStatusKind::Synced,
            ),
            row(
                "Work",
                -1006062023612,
                "",
                "Archive/plan.pdf",
                FileStatusKind::Cloud,
            ),
        ];
        let mut view = FilesViewState::default();
        for (w, h) in [(80, 24), (120, 36)] {
            let out = snap(&state, &view, w, h);
            for s in [
                "TgTrunk",
                "Personal +1",
                "Cloud",
                "Technical info",
                "Search",
            ] {
                assert!(out.contains(s), "{w}x{h} missing {s}");
            }
            assert!(
                !out.contains("-1006062023612")
                    && !out.contains('!')
                    && !out.contains("+ Add folder")
            );
        }
        state.selected_file = 1;
        assert!(snap(&state, &view, 80, 24).contains("[d] Download"));
        let key = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE);
        assert!(matches!(
            handle_key(key, &mut state, &mut view),
            Some(Action::ToggleTechnicalInfo)
        ));
        state.show_technical_info = true;
        let drawer = snap(&state, &view, 120, 36);
        assert!(
            drawer.contains("Technical info")
                && drawer.contains("-1006062023612")
                && drawer.contains("42")
        );
    }
}
