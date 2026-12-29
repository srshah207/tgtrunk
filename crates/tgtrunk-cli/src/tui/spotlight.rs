//! GOAL: Spotlight fuzzy overlay (`Ctrl+K` / `/`) searching files, folders, channels, and commands.
//! FLOW: Query string -> Scored matches across real `AppState` -> Floating split sheet with preview.
//! INVARIANT: Zero numeric channel IDs shown; empty query shows quick commands immediately.

use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use tgtrunk_model::ChannelId;

use super::mac_primitives::render_mac_sheet_frame;
use super::state::AppState;
use super::theme::ThemeTokens;
use super::widgets::truncate_text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpotlightHitKind {
    File(usize),
    Folder(usize),
    Channel(ChannelId),
    Command(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotlightHit {
    pub group: &'static str,
    pub label: String,
    pub detail: String,
    pub kind: SpotlightHitKind,
}

/// Filters real files, folders, channels, and commands using fast case-insensitive scoring.
pub fn search(state: &AppState, query: &str) -> Vec<SpotlightHit> {
    let q = query.trim().to_ascii_lowercase();
    let matches = |text: &str| {
        if q.is_empty() {
            return true;
        }
        let lower = text.to_ascii_lowercase();
        q.split_whitespace().all(|tok| lower.contains(tok))
    };
    let mut hits = Vec::new();
    for (i, r) in state.file_rows.iter().enumerate() {
        if matches(&r.name) || matches(&r.primary_channel_title) {
            hits.push(SpotlightHit {
                group: "FILES",
                label: r.name.clone(),
                detail: format!("# {}", r.primary_channel_title),
                kind: SpotlightHitKind::File(i),
            });
            if hits.len() >= 6 {
                break;
            }
        }
    }
    for (i, b) in state.bindings.iter().enumerate() {
        let root = crate::display_binding_root(b.binding.local_root.as_deref());
        if matches(&root) {
            hits.push(SpotlightHit {
                group: "FOLDERS",
                label: root,
                detail: format!("# {}", b.channel_title),
                kind: SpotlightHitKind::Folder(i),
            });
        }
    }
    let mut seen_ch: BTreeMap<ChannelId, String> = BTreeMap::new();
    for b in &state.bindings {
        seen_ch
            .entry(b.binding.channel_id)
            .or_insert_with(|| b.channel_title.clone());
    }
    for (cid, title) in seen_ch {
        if matches(&title) {
            hits.push(SpotlightHit {
                group: "CHANNELS",
                label: format!("# {title}"),
                detail: "Private chat".to_owned(),
                kind: SpotlightHitKind::Channel(cid),
            });
        }
    }
    for (cmd_id, label) in [
        ("add_folder", "+ Add Sync Folder…"),
        ("settings", "Open Settings"),
        ("sync_now", "Sync Now"),
    ] {
        if matches(label) {
            hits.push(SpotlightHit {
                group: "COMMANDS",
                label: label.to_owned(),
                detail: "Action".to_owned(),
                kind: SpotlightHitKind::Command(cmd_id),
            });
        }
    }
    hits
}

pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    query: &str,
    hits: &[SpotlightHit],
    selected: usize,
    t: &ThemeTokens,
) {
    let w = bounds.width.saturating_sub(6).clamp(44, 76);
    let h = bounds.height.saturating_sub(6).clamp(10, 18);
    let rect = centered(bounds, w, h);
    let inner = render_mac_sheet_frame(f, rect, bounds, t, "⌕  Spotlight");
    let rows = Layout::vertical([C::Length(1), C::Length(1), C::Min(4)]).split(inner);
    let q_shown = if query.is_empty() {
        "Search files, folders, channels, commands…"
    } else {
        query
    };
    let q_fg = if query.is_empty() {
        t.placeholder
    } else {
        t.text
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            format!("⌕  {q_shown}"),
            Style::default().fg(q_fg),
        )),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[1].width)),
            Style::default().fg(t.divider),
        )),
        rows[1],
    );

    let cols =
        Layout::horizontal([C::Percentage(58), C::Length(1), C::Percentage(42)]).split(rows[2]);
    let mut left = Vec::new();
    let mut prev_group = "";
    for (i, h) in hits
        .iter()
        .take(usize::from(rows[2].height.saturating_sub(1)))
        .enumerate()
    {
        if h.group != prev_group {
            left.push(Line::styled(
                h.group,
                Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
            ));
            prev_group = h.group;
        }
        let on = i == selected;
        let bg = if on { t.active_pill_bg } else { t.surface };
        left.push(Line::styled(
            truncate_text(
                &format!("{} {}", if on { "▸" } else { " " }, h.label),
                usize::from(cols[0].width),
            ),
            Style::default().fg(if on { t.text } else { t.sub }).bg(bg),
        ));
    }
    f.render_widget(Paragraph::new(left), cols[0]);
    for y in cols[1].top()..cols[1].bottom() {
        f.render_widget(
            Paragraph::new(Line::styled("│", Style::default().fg(t.divider))),
            Rect::new(cols[1].x, y, 1, 1),
        );
    }
    let right = if let Some(sel) = hits.get(selected) {
        vec![
            Line::styled(
                sel.label.clone(),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Line::styled(sel.detail.clone(), Style::default().fg(t.sub)),
            Line::raw(""),
            Line::styled("[Enter Open]  [Space Quick Look]", t.muted_style()),
        ]
    } else {
        vec![Line::styled("No matches", t.muted_style())]
    };
    f.render_widget(Paragraph::new(right), cols[2]);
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
