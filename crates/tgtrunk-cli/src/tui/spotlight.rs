//! GOAL: Spotlight fuzzy overlay (`Ctrl+K` / `/` / Search pill) on unified `MacSheet` chrome.
//! FLOW: Query -> Multi-token/fuzzy scoring -> Uniform `#2C2C2E` list | Responsive right preview.
//! INVARIANT: Zero fake traffic lights, zero patchy dark boxes, zero clipped `Space Quick Look`.

use std::collections::BTreeMap;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tgtrunk_model::ChannelId;

use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::mac_sheet::{self, ModalChromeHitbox};
use super::state::AppState;
use super::text_fit::{truncate_end, truncate_filename, truncate_middle};
use super::theme::ThemeTokens;
use super::widgets::format_relative_age;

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
    pub size_bytes: Option<u64>,
    pub modified_unix: Option<i64>,
    pub kind: SpotlightHitKind,
}

#[derive(Debug, Default)]
pub struct SpotlightHits {
    pub sheet: Rect,
    pub chrome: ModalChromeHitbox,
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

/// Filters files, folders, channels, and commands (in-crate fuzzy matcher; zero offline failures).
pub fn search(state: &AppState, query: &str) -> Vec<SpotlightHit> {
    let q = query.trim().to_ascii_lowercase();
    let matches_q = |text: &str| -> bool {
        if q.is_empty() {
            return true;
        }
        let lower = text.to_ascii_lowercase();
        q.split_whitespace().all(|tok| lower.contains(tok)) || fuzzy_subsequence_match(&lower, &q)
    };
    let mut hits = Vec::new();
    for (i, r) in state.file_rows.iter().enumerate() {
        let hay = format!("{} {} {}", r.name, r.rel_path, r.primary_channel_title);
        if matches_q(&hay) {
            hits.push(SpotlightHit {
                group: "FILES",
                label: r.name.clone(),
                detail: format!("# {}", r.primary_channel_title),
                size_bytes: Some(r.size),
                modified_unix: Some(r.modified_unix),
                kind: SpotlightHitKind::File(i),
            });
            if hits.len() >= 8 {
                break;
            }
        }
    }
    for (i, b) in state.bindings.iter().enumerate() {
        let root = crate::display_binding_root(b.binding.local_root.as_deref());
        if matches_q(&root) {
            hits.push(SpotlightHit {
                group: "FOLDERS",
                label: root,
                detail: format!("# {}", b.channel_title),
                size_bytes: None,
                modified_unix: None,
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
        if matches_q(&title) {
            hits.push(SpotlightHit {
                group: "CHANNELS",
                label: format!("# {title}"),
                detail: "Private channel".to_owned(),
                size_bytes: None,
                modified_unix: None,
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
        if matches_q(label) {
            hits.push(SpotlightHit {
                group: "COMMANDS",
                label: label.to_owned(),
                detail: "Action".to_owned(),
                size_bytes: None,
                modified_unix: None,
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
            } else if hits_map.chrome.close_x.contains(pos) || !hits_map.sheet.contains(pos) {
                SpotlightMouseOutcome::Close
            } else {
                SpotlightMouseOutcome::None
            }
        }
        _ => SpotlightMouseOutcome::None,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    query: &str,
    hits: &[SpotlightHit],
    selected: usize,
    hit_map: &mut SpotlightHits,
    close_hovered: bool,
    now_unix: i64,
    t: &ThemeTokens,
) {
    hit_map.rows.clear();
    let w = bounds.width.saturating_sub(4).clamp(44, 82);
    let h = bounds.height.saturating_sub(4).clamp(11, 18);
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let (inner, chrome) =
        mac_sheet::render_chrome(f, rect, bounds, t, "⌕ Spotlight", close_hovered);
    hit_map.sheet = chrome.outer;
    hit_map.chrome = chrome;
    let rows = Layout::vertical([C::Length(1), C::Length(1), C::Min(3)]).split(inner);

    // Search input with visible solid cursor immediately on open.
    let q_line = if query.is_empty() {
        Line::from(vec![
            Span::styled("⌕  ", Style::default().fg(t.focus_ring).bg(t.sheet_bg)),
            Span::styled("▏", Style::default().fg(t.focus_ring).bg(t.sheet_bg)),
            Span::styled(
                truncate_end(
                    "Search files, folders, channels, commands…",
                    usize::from(rows[0].width.saturating_sub(4)),
                ),
                Style::default().fg(t.placeholder).bg(t.sheet_bg),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled("⌕  ", Style::default().fg(t.focus_ring).bg(t.sheet_bg)),
            Span::styled(
                truncate_end(query, usize::from(rows[0].width.saturating_sub(4))),
                Style::default().fg(t.text).bg(t.sheet_bg),
            ),
            Span::styled("▏", Style::default().fg(t.focus_ring).bg(t.sheet_bg)),
        ])
    };
    f.render_widget(
        Paragraph::new(q_line).style(Style::default().bg(t.sheet_bg)),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[1].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[1],
    );

    let cols =
        Layout::horizontal([C::Percentage(54), C::Length(1), C::Percentage(46)]).split(rows[2]);
    let mut y = cols[0].y;
    let mut prev_group = "";
    for (i, h) in hits.iter().enumerate() {
        if y >= cols[0].bottom() {
            break;
        }
        if h.group != prev_group {
            f.render_widget(
                Paragraph::new(Line::styled(
                    truncate_end(h.group, usize::from(cols[0].width)),
                    Style::default()
                        .fg(t.muted)
                        .bg(t.sheet_bg)
                        .add_modifier(Modifier::BOLD),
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
        let bg = if on { t.btn_bg } else { t.sheet_bg };
        let fg = if on { t.btn_fg } else { t.text };
        let r = Rect::new(cols[0].x, y, cols[0].width, 1);
        let label_shown = match h.kind {
            SpotlightHitKind::File(_) => {
                truncate_filename(&h.label, usize::from(r.width.saturating_sub(2)))
            }
            SpotlightHitKind::Folder(_) => {
                truncate_middle(&h.label, usize::from(r.width.saturating_sub(2)))
            }
            _ => truncate_end(&h.label, usize::from(r.width.saturating_sub(2))),
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                format!(" {label_shown}"),
                Style::default().fg(fg).bg(bg).add_modifier(if on {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ))
            .style(Style::default().bg(bg)),
            r,
        );
        hit_map.rows.push((r, i));
        y = y.saturating_add(1);
    }
    for dy in cols[1].top()..cols[1].bottom() {
        f.render_widget(
            Paragraph::new(Line::styled(
                "│",
                Style::default().fg(t.divider).bg(t.sheet_bg),
            )),
            Rect::new(cols[1].x, dy, 1, 1),
        );
    }
    let right = Rect::new(
        cols[2].x.saturating_add(1),
        cols[2].y,
        cols[2].width.saturating_sub(2),
        cols[2].height,
    );
    if let Some(sel) = hits.get(selected) {
        let rw = usize::from(right.width);
        let title_shown = match sel.kind {
            SpotlightHitKind::File(_) => truncate_filename(&sel.label, rw),
            SpotlightHitKind::Folder(_) => truncate_middle(&sel.label, rw),
            _ => truncate_end(&sel.label, rw),
        };
        let mut meta = vec![
            Line::styled(
                title_shown,
                Style::default()
                    .fg(t.text)
                    .bg(t.sheet_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                truncate_end(&sel.detail, rw),
                Style::default().fg(t.sub).bg(t.sheet_bg),
            ),
        ];
        if let Some(sz) = sel.size_bytes {
            meta.push(Line::styled(
                format!("Size: {}", HumanBytes(sz)),
                Style::default().fg(t.muted).bg(t.sheet_bg),
            ));
        }
        if let Some(ts) = sel.modified_unix {
            meta.push(Line::styled(
                format!("Modified: {}", format_relative_age(now_unix, ts)),
                Style::default().fg(t.muted).bg(t.sheet_bg),
            ));
        }
        f.render_widget(Paragraph::new(meta), right);

        // Responsive action buttons: stack vertically when horizontal pair would clip `Space Quick Look`.
        let open_w = MacButton::width("Enter Open", ButtonVariant::Primary);
        let ql_w = MacButton::width("Space Quick Look", ButtonVariant::Secondary);
        let btn_y = right
            .bottom()
            .saturating_sub(if open_w + 2 + ql_w <= right.width {
                1
            } else {
                3
            });
        if open_w + 2 + ql_w <= right.width {
            let btns = Layout::horizontal([C::Length(open_w), C::Length(ql_w)])
                .spacing(2)
                .split(Rect::new(right.x, btn_y, right.width, 1));
            hit_map.open_btn = btns[0];
            hit_map.quick_look_btn = btns[1];
        } else {
            hit_map.open_btn = Rect::new(right.x, btn_y, open_w.min(right.width), 1);
            hit_map.quick_look_btn = Rect::new(
                right.x,
                btn_y
                    .saturating_add(2)
                    .min(right.bottom().saturating_sub(1)),
                ql_w.min(right.width),
                1,
            );
        }
        MacButton::render_frame(
            f,
            hit_map.open_btn,
            "Enter Open",
            ButtonVariant::Primary,
            ButtonState::Normal,
            t.sheet_bg,
            t,
        );
        MacButton::render_frame(
            f,
            hit_map.quick_look_btn,
            "Space Quick Look",
            ButtonVariant::Secondary,
            ButtonState::Normal,
            t.sheet_bg,
            t,
        );
    } else {
        f.render_widget(
            Paragraph::new(Line::styled(
                "No matches",
                Style::default().fg(t.muted).bg(t.sheet_bg),
            )),
            right,
        );
        hit_map.open_btn = Rect::default();
        hit_map.quick_look_btn = Rect::default();
    }
}
