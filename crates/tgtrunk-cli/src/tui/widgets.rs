//! Shared calm monochrome chrome helpers reused across modular TUI screens.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use super::state::{ActiveScreen, AppState, ConnectionStatus, HitRegistry, HitTarget};
use super::theme::ThemeTokens;

const LEFT_RAIL_WIDTH: u16 = 16;

/// Semantic dot tint for status indicators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Remaining variants consumed by screens in Tasks 9-10.
pub enum StatusTone {
    Ok,
    Warn,
    Danger,
    Accent,
    Muted,
}

/// Renders the 4-band full-bleed window shell (titlebar, hairline, surface body, keycap bar).
/// Returns the exact edge-to-edge `body` rect (`area.height - 3` rows, `area.width` cols).
pub fn render_fullscreen_window_shell(
    frame: &mut Frame<'_>,
    area: Rect,
    theme: &ThemeTokens,
    left_header: Line<'_>,
    right_header: Line<'_>,
    footer_hints: &[(&str, &str)],
) -> Rect {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    // Band 1: Full-width chrome titlebar with 1-col breathing room on each edge.
    let bar_style = Style::default().bg(theme.chrome).fg(theme.text);
    frame.render_widget(Block::default().style(bar_style), rows[0]);
    let padded_title = Rect::new(
        rows[0].x.saturating_add(1),
        rows[0].y,
        rows[0].width.saturating_sub(2),
        1,
    );
    let hdr_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(22), Constraint::Min(10)])
        .split(padded_title);
    frame.render_widget(Paragraph::new(left_header), hdr_cols[0]);
    frame.render_widget(
        Paragraph::new(right_header).alignment(ratatui::layout::Alignment::Right),
        hdr_cols[1],
    );

    // Band 2: Full-width divider rule cleanly separating titlebar from surface body.
    frame.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[1].width)),
            Style::default().fg(theme.divider).bg(theme.surface),
        )),
        rows[1],
    );

    // Band 3: Full-bleed surface canvas painted edge-to-edge.
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.surface).fg(theme.text)),
        rows[2],
    );

    // Band 4: Full-width bottom keycap bar pinned to the terminal's last row.
    frame.render_widget(Block::default().style(bar_style), rows[3]);
    let mut spans = Vec::with_capacity(footer_hints.len() * 4);
    for (idx, (key, lbl)) in footer_hints.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(
            format!(" {key} "),
            Style::default()
                .bg(theme.keycap_bg)
                .fg(theme.text)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" {lbl}"), theme.muted_style()));
    }
    let align = if rows[3].width < 70 {
        ratatui::layout::Alignment::Left
    } else {
        ratatui::layout::Alignment::Center
    };
    frame.render_widget(Paragraph::new(Line::from(spans)).alignment(align), rows[3]);
    rows[2]
}

/// Renders the shared top bar, left navigation rail, screen body, and keycap footer.
/// Callers must call `hits.clear()` once at frame start so nested helpers keep all targets.
pub fn render_shell(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    theme: &ThemeTokens,
    hits: &mut HitRegistry,
    hints: &[(&str, &str)],
    draw_body: impl FnOnce(&mut Frame<'_>, Rect, &mut HitRegistry),
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.base)),
        area,
    );

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(area);

    render_top_bar(frame, rows[0], state, theme);

    let rail_width = LEFT_RAIL_WIDTH.min(rows[1].width / 3).max(10);
    let body_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(rail_width), Constraint::Min(10)])
        .split(rows[1]);

    render_left_rail(frame, body_cols[0], state, theme, hits);
    draw_body(frame, body_cols[1], hits);
    render_keycap_footer(frame, rows[2], hints, theme);
}

pub fn render_top_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ThemeTokens) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(18)])
        .split(area);
    let bar_bg = Style::default().bg(theme.chrome).fg(theme.text);
    frame.render_widget(Block::default().style(bar_bg), area);

    let mut title_spans = vec![Span::raw(" ")];
    title_spans.extend(super::brand::lockup_spans(theme));
    frame.render_widget(Paragraph::new(Line::from(title_spans)), cols[0]);

    let (label, tone) = top_status_indicator(state);
    let dot = render_status_dot(label, tone, theme);
    frame.render_widget(
        Paragraph::new(dot).alignment(ratatui::layout::Alignment::Right),
        cols[1],
    );
}

fn top_status_indicator(state: &AppState) -> (&'static str, StatusTone) {
    if state.attention_count() > 0 {
        ("Attention", StatusTone::Warn)
    } else if state.all_paused() {
        ("Paused", StatusTone::Warn)
    } else {
        match state.connection_status() {
            ConnectionStatus::Connecting => ("Connecting…", StatusTone::Muted),
            ConnectionStatus::Syncing { .. } => ("Syncing", StatusTone::Accent),
            ConnectionStatus::Synced => ("Synced", StatusTone::Ok),
            ConnectionStatus::Offline { .. } => ("Offline", StatusTone::Warn),
        }
    }
}

/// Renders the shared 4-item navigation rail without duplicate action buttons.
pub fn render_left_rail(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    theme: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.chrome)),
        area,
    );
    let attention = state.attention_count();
    let activity_label = if attention > 0 {
        format!("Activity [{attention}]")
    } else {
        "Activity".to_owned()
    };
    let items = [
        (ActiveScreen::Files, "Files".to_owned()),
        (ActiveScreen::Folders, "Folders".to_owned()),
        (ActiveScreen::Activity, activity_label),
        (ActiveScreen::Settings, "Settings".to_owned()),
    ];

    for (idx, (screen, label)) in items.iter().enumerate() {
        let Ok(row_offset) = u16::try_from(idx) else {
            break;
        };
        let y = area.y.saturating_add(row_offset);
        if y >= area.bottom() {
            break;
        }
        let row_rect = Rect::new(area.x, y, area.width, 1);
        let active = state.screen == *screen;
        let bg = if active { theme.raised } else { theme.chrome };
        let fg = if active { theme.text } else { theme.sub };
        let marker = if active { "▎" } else { " " };
        let line = Line::from(vec![
            Span::styled(marker, Style::default().fg(theme.accent).bg(bg)),
            Span::raw(" "),
            Span::styled(
                truncate_text(label, usize::from(area.width.saturating_sub(3))),
                Style::default().fg(fg).bg(bg).add_modifier(if active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(bg)),
            row_rect,
        );
        hits.push(row_rect, HitTarget::NavItem(*screen));
    }
}

/// Formats a concise `● Label` status indicator using a single semantic dot color.
pub fn render_status_dot<'a>(
    label: impl Into<String>,
    tone: StatusTone,
    theme: &ThemeTokens,
) -> Line<'a> {
    let dot_color = match tone {
        StatusTone::Ok => theme.ok,
        StatusTone::Warn => theme.warn,
        StatusTone::Danger => theme.danger,
        StatusTone::Accent => theme.accent,
        StatusTone::Muted => theme.muted,
    };
    Line::from(vec![
        Span::styled("●", Style::default().fg(dot_color)),
        Span::raw(" "),
        Span::styled(label.into(), Style::default().fg(theme.text)),
    ])
}

/// Renders uniform `[k] Label` keycap hints along the footer chrome bar.
pub fn render_keycap_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    hints: &[(&str, &str)],
    theme: &ThemeTokens,
) {
    let mut spans = Vec::with_capacity(hints.len() * 4 + 1);
    spans.push(Span::raw(" "));
    for (idx, (key, label)) in hints.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            format!("[{key}]"),
            Style::default()
                .fg(theme.text)
                .bg(theme.raised)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" {label}"), theme.muted_style()));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(theme.chrome)),
        area,
    );
}

/// Renders a thin 1-line progress track (`━` filled, `─` remaining).
pub fn render_progress_track<'a>(ratio: f64, width: usize, theme: &ThemeTokens) -> Vec<Span<'a>> {
    if width == 0 {
        return Vec::new();
    }
    let clamped = ratio.clamp(0.0, 1.0);
    let filled = (clamped * width as f64).round() as usize;
    let filled = filled.min(width);
    let empty = width.saturating_sub(filled);
    vec![
        Span::styled("━".repeat(filled), Style::default().fg(theme.accent)),
        Span::styled("─".repeat(empty), Style::default().fg(theme.border_strong)),
    ]
}

/// Formats a count with singular or plural noun (`1 folder`, `2 folders`, `0 items`).
pub fn pluralize(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural}")
    }
}

/// Truncates text cleanly on Unicode scalar boundaries, appending `…` when shortened.
pub fn truncate_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Formats a Unix timestamp delta as a compact relative age (`just now`, `2m ago`, `3h ago`, `4d ago`).
#[allow(dead_code)] // Consumed by Files and Activity screens in Tasks 9-10.
pub fn format_relative_age(now_unix: i64, event_unix: i64) -> String {
    let elapsed = now_unix.saturating_sub(event_unix).max(0);
    if elapsed < 60 {
        "just now".to_owned()
    } else if elapsed < 3600 {
        format!("{}m ago", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("{}h ago", elapsed / 3600)
    } else {
        format!("{}d ago", elapsed / 86_400)
    }
}

/// Counts rendered terminal rows for `Wrap { trim: false }` at `width` columns.
pub fn wrapped_row_count(lines: &[Line<'_>], width: u16) -> u16 {
    let w = usize::from(width.max(1));
    lines
        .iter()
        .map(|l| {
            let s: String = l.spans.iter().map(|sp| sp.content.as_ref()).collect();
            let (mut rows, mut col) = (1_u16, 0_usize);
            for word in s.split(' ') {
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
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use termprofile::TermProfile;
    use tgtrunk_model::UiPreferences;

    use super::*;

    #[test]
    fn truncate_text_and_relative_age_format_cleanly() {
        assert_eq!(truncate_text("abcdef", 4), "abc…");
        assert_eq!(truncate_text("abc", 4), "abc");
        assert_eq!(truncate_text("abc", 0), "");
        assert_eq!(format_relative_age(100, 90), "just now");
        assert_eq!(format_relative_age(300, 120), "3m ago");
        assert_eq!(format_relative_age(10_800, 0), "3h ago");
        assert_eq!(format_relative_age(172_800, 0), "2d ago");
    }

    #[test]
    fn render_shell_draws_rail_status_dot_and_keycap_footer_at_80x24() {
        let state = AppState::new();
        let theme =
            ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let mut hits = HitRegistry::default();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
        terminal
            .draw(|frame| {
                render_shell(
                    frame,
                    frame.area(),
                    &state,
                    &theme,
                    &mut hits,
                    &[("q", "Quit")],
                    |frame, area, _| {
                        frame.render_widget(Paragraph::new("Body"), area);
                    },
                );
            })
            .expect("render shell");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(rendered.contains("TgTrunk"));
        assert!(rendered.contains("Files"));
        assert!(rendered.contains("Folders"));
        assert!(rendered.contains("Activity"));
        assert!(rendered.contains("Settings"));
        assert!(rendered.contains("●"));
        assert!(rendered.contains("[q] Quit"));
        assert!(!rendered.contains('!'));
        assert_eq!(
            hits.hit_test(2, 2),
            Some(&HitTarget::NavItem(ActiveScreen::Folders))
        );
    }
}
