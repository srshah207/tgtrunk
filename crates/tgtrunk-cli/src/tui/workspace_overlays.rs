//! GOAL: Floating macOS overlays for Home Workspace (Transfers, Context Menu, Shortcuts, Inspector Sheet).
//! FLOW: `workspace_render` dispatches active `WorkspaceOverlay` -> `mac_primitives::render_mac_sheet_frame`.
//! INVARIANT: Every overlay keeps `Clear` + `DIM` backdrop + rounded border + monochrome glyphs only.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::mac_primitives::render_mac_sheet_frame;
use super::state::{AppState, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::{render_progress_track, truncate_text};

pub fn render_transfers_popover(
    f: &mut Frame<'_>,
    bounds: Rect,
    state: &AppState,
    t: &ThemeTokens,
) {
    let w = bounds.width.saturating_sub(4).clamp(36, 52);
    let h = bounds.height.saturating_sub(4).clamp(10, 16);
    let rect = Rect::new(
        bounds.right().saturating_sub(w + 2),
        bounds.y.saturating_add(2),
        w,
        h,
    );
    let inner = render_mac_sheet_frame(f, rect, bounds, t, "Transfers   [Pause All] [Clear]");
    let mut lines = vec![Line::styled(
        format!("ACTIVE ({})", state.active_transfers.len()),
        Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
    )];
    for xfer in state.active_transfers.values().take(4) {
        let ratio = if xfer.total == 0 {
            0.0
        } else {
            xfer.done as f64 / xfer.total as f64
        };
        lines.push(Line::styled(
            format!(
                "↑ {}  →  # {}",
                truncate_text(xfer.rel_path.as_str(), 18),
                xfer.channel_title
            ),
            Style::default().fg(t.text),
        ));
        let mut bar = vec![Span::raw("  ")];
        bar.extend(render_progress_track(ratio, 18, t));
        bar.push(Span::styled(
            format!("  {}/{}", HumanBytes(xfer.done), HumanBytes(xfer.total)),
            t.muted_style(),
        ));
        lines.push(Line::from(bar));
    }
    if state.active_transfers.is_empty() {
        lines.push(Line::styled("  No active transfers", t.muted_style()));
    }
    let skipped = state
        .file_rows
        .iter()
        .filter(|r| r.status == FileStatusKind::Skipped)
        .count();
    if skipped > 0 {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            format!("SKIPPED ({skipped})"),
            Style::default().fg(t.warn).add_modifier(Modifier::BOLD),
        ));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

pub fn render_context_menu(f: &mut Frame<'_>, bounds: Rect, sel: usize, t: &ThemeTokens) {
    let items = [
        "Quick Look          Space",
        "Open Locally        Enter",
        "Reveal in File Explorer",
        "Sync Now            R",
        "Free Up Local Space",
        "Link to Another Channel…",
        "Copy Path           Ctrl+C",
        "Remove from Sync…   Del",
    ];
    let w = 34_u16.min(bounds.width.saturating_sub(4));
    let h = (items.len() as u16 + 4).min(bounds.height.saturating_sub(2));
    let rect = centered(bounds, w, h);
    let inner = render_mac_sheet_frame(f, rect, bounds, t, "Actions");
    let lines: Vec<Line<'_>> = items
        .iter()
        .enumerate()
        .map(|(i, lbl)| {
            let is_sel = i == sel;
            let danger = i == items.len() - 1;
            let fg = if danger {
                t.danger
            } else if is_sel {
                t.text
            } else {
                t.sub
            };
            let bg = if is_sel { t.active_pill_bg } else { t.surface };
            Line::styled(format!(" {lbl}"), Style::default().fg(fg).bg(bg))
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

pub fn render_shortcuts_hud(f: &mut Frame<'_>, bounds: Rect, t: &ThemeTokens) {
    let w = bounds.width.saturating_sub(6).clamp(40, 62);
    let h = 11_u16.min(bounds.height.saturating_sub(2));
    let rect = centered(bounds, w, h);
    let inner = render_mac_sheet_frame(f, rect, bounds, t, "Keyboard Shortcuts");
    let lines = vec![
        Line::styled(
            "Ctrl+K   Spotlight Search      Space   Quick Look",
            t.text_style(),
        ),
        Line::styled(
            "Ctrl+B   Toggle Sidebar        Ctrl+I  Inspector",
            t.text_style(),
        ),
        Line::styled(
            "Ctrl+T   Transfers Popover     Ctrl+,  Settings",
            t.text_style(),
        ),
        Line::styled(
            "m / .    Context Menu          R       Sync Now",
            t.text_style(),
        ),
        Line::styled(
            "a        Add Sync Folder       Esc     Close",
            t.muted_style(),
        ),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

pub fn render_inspector_sheet(
    f: &mut Frame<'_>,
    bounds: Rect,
    _state: &AppState,
    selected: Option<&FileRow>,
    tech_open: bool,
    t: &ThemeTokens,
) {
    let w = bounds.width.saturating_sub(6).clamp(36, 52);
    let h = 14_u16.min(bounds.height.saturating_sub(2));
    let rect = centered(bounds, w, h);
    let title = selected.map_or("Inspector", |r| r.name.as_str());
    let inner = render_mac_sheet_frame(f, rect, bounds, t, title);
    let mut lines = Vec::new();
    if let Some(r) = selected {
        lines.push(Line::styled(
            format!("Size: {}", HumanBytes(r.size)),
            t.text_style(),
        ));
        lines.push(Line::styled(
            format!("Channel: # {}", r.primary_channel_title),
            Style::default().fg(t.sub),
        ));
        if tech_open && let Some(sha) = &r.sha256 {
            lines.push(Line::styled(
                truncate_text(sha.as_str(), usize::from(inner.width)),
                t.muted_style(),
            ));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let [v] = Layout::vertical([C::Length(h)])
        .flex(Flex::Center)
        .areas(area);
    let [c] = Layout::horizontal([C::Length(w)])
        .flex(Flex::Center)
        .areas(v);
    c
}
