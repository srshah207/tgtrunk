//! GOAL: Spotlight fuzzy overlay (`Ctrl+K` / `/` / Search pill) searching files, folders, channels, and commands.
//! FLOW: Query -> Multi-token & fuzzy subsequence scoring across `AppState` -> Clickable split `MacSheet`.
//! INVARIANT: Zero numeric channel IDs; clicking a hit executes immediately, backdrop click closes.

use std::collections::BTreeMap;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Flex, Layout, Position, Rect};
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

#[derive(Debug, Default)]
pub struct SpotlightHits {
    pub sheet: Rect,
    pub rows: Vec<(Rect, usize)>,
    pub open_btn: Rect,
    pub quick_look_btn: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotlightMouseOutcome {
    None,
    Close,
    Select(usize),
    OpenSelected(usize),
    QuickLookSelected(usize),
}

/// Filters files (name + path), folders, channels, and commands using substring + subsequence scoring.
pub fn search(state: &AppState, query: &str) -> Vec<SpotlightHit> {
    let q = query.trim().to_ascii_lowercase();
    let score = |text: &str| -> Option<u32> {
        if q.is_empty() {
            return Some(1);
        }
        let lower = text.to_ascii_lowercase();
        if q.split_whitespace().all(|tok| lower.contains(tok)) {
            return Some(100);
        }
        fuzzy_subsequence_match(&lower, &q).then_some(50)
    };
    let mut hits = Vec::new();
    for (i, r) in state.file_rows.iter().enumerate() {
        let hay = format!("{} {} {}", r.name, r.rel_path, r.primary_channel_title);
        if score(&hay).is_some() {
            hits.push(SpotlightHit {
                group: "FILES",
                label: r.name.clone(),
                detail: format!("# {}", r.primary_channel_title),
                kind: SpotlightHitKind::File(i),
            });
            if hits.len() >= 8 {
                break;
            }
        }
    }
    for (i, b) in state.bindings.iter().enumerate() {
        let root = crate::display_binding_root(b.binding.local_root.as_deref());
        if score(&root).is_some() {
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
        if score(&title).is_some() {
            hits.push(SpotlightHit {
                group: "CHANNELS",
                label: format!("# {title}"),
                detail: "Private chat".to_owned(),
                kind: SpotlightHitKind::Channel(cid),
            });
        }
    }
    for (cmd_id, label) in [
        ("add_folder", "Add Sync Folder…"),
        ("create_channel", "Create Private Channel…"),
        ("settings", "Open Settings"),
        ("sync_now", "Sync Now"),
        ("toggle_inspector", "Toggle Inspector"),
    ] {
        if score(label).is_some() {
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

fn fuzzy_subsequence_match(haystack: &str, needle: &str) -> bool {
    let mut iter = haystack.chars();
    for ch in needle.chars().filter(|c| !c.is_whitespace()) {
        if !iter.any(|h| h == ch) {
            return false;
        }
    }
    true
}

pub fn handle_mouse(
    mouse: MouseEvent,
    hits_map: &SpotlightHits,
    selected: usize,
) -> SpotlightMouseOutcome {
    let pos = Position::new(mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Moved => {
            if let Some((_, idx)) = hits_map.rows.iter().find(|(r, _)| r.contains(pos)) {
                SpotlightMouseOutcome::Select(*idx)
            } else {
                SpotlightMouseOutcome::None
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if hits_map.open_btn.contains(pos) {
                SpotlightMouseOutcome::OpenSelected(selected)
            } else if hits_map.quick_look_btn.contains(pos) {
                SpotlightMouseOutcome::QuickLookSelected(selected)
            } else if let Some((_, idx)) = hits_map.rows.iter().find(|(r, _)| r.contains(pos)) {
                SpotlightMouseOutcome::OpenSelected(*idx)
            } else if !hits_map.sheet.contains(pos) {
                SpotlightMouseOutcome::Close
            } else {
                SpotlightMouseOutcome::None
            }
        }
        _ => SpotlightMouseOutcome::None,
    }
}

pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    query: &str,
    hits: &[SpotlightHit],
    selected: usize,
    hit_map: &mut SpotlightHits,
    t: &ThemeTokens,
) {
    hit_map.rows.clear();
    let w = bounds.width.saturating_sub(6).clamp(44, 78);
    let h = bounds.height.saturating_sub(6).clamp(10, 18);
    let rect = centered(bounds, w, h);
    hit_map.sheet = rect;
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
    let mut y = cols[0].y;
    let mut prev_group = "";
    for (i, h) in hits.iter().enumerate() {
        if y >= cols[0].bottom() {
            break;
        }
        if h.group != prev_group {
            f.render_widget(
                Paragraph::new(Line::styled(
                    h.group,
                    Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
                )),
                Rect::new(cols[0].x, y, cols[0].width, 1),
            );
            prev_group = h.group;
            y = y.saturating_add(1);
            if y >= cols[0].bottom() {
                break;
            }
        }
        let on = i == selected;
        let bg = if on { t.active_pill_bg } else { t.surface };
        let r = Rect::new(cols[0].x, y, cols[0].width, 1);
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(
                    &format!("{} {}", if on { "▸" } else { " " }, h.label),
                    usize::from(r.width),
                ),
                Style::default().fg(if on { t.text } else { t.sub }).bg(bg),
            ))
            .style(Style::default().bg(bg)),
            r,
        );
        hit_map.rows.push((r, i));
        y = y.saturating_add(1);
    }
    for dy in cols[1].top()..cols[1].bottom() {
        f.render_widget(
            Paragraph::new(Line::styled("│", Style::default().fg(t.divider))),
            Rect::new(cols[1].x, dy, 1, 1),
        );
    }
    if let Some(sel) = hits.get(selected) {
        f.render_widget(
            Paragraph::new(vec![
                Line::styled(
                    truncate_text(&sel.label, usize::from(cols[2].width)),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Line::styled(sel.detail.clone(), Style::default().fg(t.sub)),
            ]),
            cols[2],
        );
        let btn_y = cols[2]
            .y
            .saturating_add(3)
            .min(cols[2].bottom().saturating_sub(1));
        let btns = Layout::horizontal([C::Length(14), C::Length(18)])
            .spacing(1)
            .split(Rect::new(cols[2].x, btn_y, cols[2].width, 1));
        f.render_widget(
            Paragraph::new(Line::styled(
                " Enter Open ",
                Style::default().fg(t.btn_fg).bg(t.btn_bg),
            )),
            btns[0],
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                " Space Quick Look ",
                Style::default().fg(t.text).bg(t.keycap_bg),
            )),
            btns[1],
        );
        hit_map.open_btn = btns[0];
        hit_map.quick_look_btn = btns[1];
    } else {
        f.render_widget(
            Paragraph::new(Line::styled("No matches", t.muted_style())),
            cols[2],
        );
        hit_map.open_btn = Rect::default();
        hit_map.quick_look_btn = Rect::default();
    }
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
