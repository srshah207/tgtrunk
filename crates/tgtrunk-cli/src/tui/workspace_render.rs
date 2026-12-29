//! GOAL: Full-height macOS Home Workspace renderer (sidebar, toolbar, `rat-ftable`, Inspector, empty/offline).
//! FLOW: `render` -> Sidebar | Toolbar + Optional Offline + FileTableAdapter/Empty | Optional Inspector | Overlays.
//! INVARIANT: Zero outer margins, zero color emoji, zero numeric IDs outside collapsed Technical Info.

use std::collections::BTreeMap;

use indicatif::HumanBytes;
use rat_widget::table::Table;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use tgtrunk_model::{ChannelId, DeletePolicy, SyncMode};

use super::brand;
use super::file_table::{
    FILE_TABLE_COL_SPACING, FileTableAdapter, file_table_header, file_table_widths,
};
use super::state::{AppState, ConnectionStatus, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::{pluralize, truncate_text};
use super::workspace::{WorkspaceOverlay, WorkspaceScope, WorkspaceState};
use super::workspace_overlays;

const TRAFFIC_RED: Color = Color::Rgb(0xFF, 0x5F, 0x56);
const TRAFFIC_AMBER: Color = Color::Rgb(0xFF, 0xBD, 0x2E);
const TRAFFIC_GREEN: Color = Color::Rgb(0x27, 0xC9, 0x3F);

pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
    now_unix: i64,
) {
    f.render_widget(Block::default().style(Style::default().bg(t.surface)), area);
    let show_sidebar = ws.sidebar_open && area.width >= 72;
    let sidebar_w = if area.width >= 96 { 24 } else { 18 };
    let stage = if show_sidebar {
        let cols = Layout::horizontal([C::Length(sidebar_w), C::Length(1), C::Min(20)]).split(area);
        render_sidebar(f, cols[0], state, ws, t);
        for y in cols[1].top()..cols[1].bottom() {
            f.render_widget(
                Paragraph::new(Line::styled(
                    "│",
                    Style::default().fg(t.divider).bg(t.surface),
                )),
                Rect::new(cols[1].x, y, 1, 1),
            );
        }
        cols[2]
    } else {
        area
    };

    // Toolbar | Rule | Optional Offline Banner | Main Body | Rule | Status Footer
    let conn = state.connection_status();
    let is_offline = matches!(conn, ConnectionStatus::Offline { .. });
    let offline_h = u16::from(is_offline);
    ws.last_stage_width = stage.width;
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Length(offline_h),
        C::Min(4),
        C::Length(1),
        C::Length(1),
    ])
    .split(stage);
    render_toolbar(f, rows[0], state, ws, !show_sidebar, t);
    render_hrule(f, rows[1], t);
    if is_offline {
        f.render_widget(
            Paragraph::new(Line::styled(
                " ⚠ Offline — queued; syncs when reconnected.  [Retry]",
                Style::default().fg(t.btn_fg).bg(t.warn),
            ))
            .style(Style::default().bg(t.warn)),
            rows[2],
        );
    }

    let filtered = ws.filtered_files(state);
    if !filtered.is_empty() {
        ws.selected_row = ws.selected_row.min(filtered.len() - 1);
        ws.table_state.select(Some(ws.selected_row));
    } else {
        ws.selected_row = 0;
        ws.table_state.select(None);
    }
    let selected = filtered.get(ws.selected_row);

    let show_inspector_pane = ws.inspector_open && stage.width >= 82;
    let body = if show_inspector_pane {
        let cols = Layout::horizontal([C::Min(30), C::Length(1), C::Length(29)]).split(rows[3]);
        for y in cols[1].top()..cols[1].bottom() {
            f.render_widget(
                Paragraph::new(Line::styled(
                    "│",
                    Style::default().fg(t.divider).bg(t.surface),
                )),
                Rect::new(cols[1].x, y, 1, 1),
            );
        }
        render_inspector_pane(f, cols[2], state, selected, ws.technical_expanded, t);
        cols[0]
    } else {
        rows[3]
    };

    if state.bindings.is_empty() {
        render_empty_state(f, body, t);
    } else {
        render_file_stage(f, body, &filtered, ws, t, now_unix);
    }

    render_hrule(f, rows[4], t);
    render_footer(f, rows[5], state, &filtered, t);

    // Floating overlays
    match ws.overlay {
        WorkspaceOverlay::None => {}
        WorkspaceOverlay::Transfers => {
            workspace_overlays::render_transfers_popover(f, area, state, t)
        }
        WorkspaceOverlay::ContextMenu => {
            workspace_overlays::render_context_menu(f, area, ws.menu_idx, t)
        }
        WorkspaceOverlay::Shortcuts => workspace_overlays::render_shortcuts_hud(f, area, t),
        WorkspaceOverlay::InspectorSheet => workspace_overlays::render_inspector_sheet(
            f,
            area,
            state,
            selected,
            ws.technical_expanded,
            t,
        ),
    }
    ws.toasts.render(f, area, t);
}

fn render_sidebar(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &WorkspaceState,
    t: &ThemeTokens,
) {
    f.render_widget(Block::default().style(Style::default().bg(t.chrome)), area);
    let skipped_n = state
        .file_rows
        .iter()
        .filter(|r| r.status == FileStatusKind::Skipped)
        .count();
    let mut y = area.y;
    let put = |f: &mut Frame<'_>, y: &mut u16, line: Line<'_>, bg: Color| {
        if *y < area.bottom().saturating_sub(2) {
            f.render_widget(
                Paragraph::new(line).style(Style::default().bg(bg)),
                Rect::new(area.x, *y, area.width, 1),
            );
            *y += 1;
        }
    };
    let traffic = Line::from(vec![
        Span::raw(" "),
        Span::styled("●", Style::default().fg(TRAFFIC_RED)),
        Span::raw(" "),
        Span::styled("●", Style::default().fg(TRAFFIC_AMBER)),
        Span::raw(" "),
        Span::styled("●", Style::default().fg(TRAFFIC_GREEN)),
    ]);
    put(f, &mut y, traffic, t.chrome);
    y = y.saturating_add(1);

    let w = usize::from(area.width.saturating_sub(4));
    let smart_row = |label: &str, count: String, active: bool| {
        let bg = if active { t.active_pill_bg } else { t.chrome };
        let line = Line::from(vec![
            Span::styled(
                format!(
                    " {} ",
                    truncate_text(label, w.saturating_sub(count.len() + 1))
                ),
                Style::default()
                    .fg(if active { t.text } else { t.sub })
                    .bg(bg)
                    .add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(count, Style::default().fg(t.muted).bg(bg)),
        ]);
        (line, bg)
    };
    let (l1, b1) = smart_row(
        "All Files",
        state.file_rows.len().to_string(),
        ws.scope == WorkspaceScope::AllFiles,
    );
    put(f, &mut y, l1, b1);
    let (l2, b2) = smart_row(
        "Recent",
        state.file_rows.len().min(24).to_string(),
        ws.scope == WorkspaceScope::Recent,
    );
    put(f, &mut y, l2, b2);
    let skip_lbl = if skipped_n > 0 {
        format!("⚠ {skipped_n}")
    } else {
        "0".to_owned()
    };
    let (l3, b3) = smart_row("Skipped", skip_lbl, ws.scope == WorkspaceScope::Skipped);
    put(f, &mut y, l3, b3);
    y = y.saturating_add(1);

    put(
        f,
        &mut y,
        Line::styled(
            " FOLDERS",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        ),
        t.chrome,
    );
    for b in &state.bindings {
        let active = ws.scope == WorkspaceScope::Folder(b.binding.binding_id);
        let bg = if active { t.active_pill_bg } else { t.chrome };
        let name = crate::display_binding_root(b.binding.local_root.as_deref());
        let dot = if active { "● " } else { "  " };
        put(
            f,
            &mut y,
            Line::styled(
                format!(" {dot}{}", truncate_text(&name, w)),
                Style::default()
                    .fg(if active { t.text } else { t.sub })
                    .bg(bg),
            ),
            bg,
        );
    }
    y = y.saturating_add(1);

    put(
        f,
        &mut y,
        Line::styled(
            " CHANNELS",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        ),
        t.chrome,
    );
    let mut channels: BTreeMap<ChannelId, (String, usize)> = BTreeMap::new();
    for b in &state.bindings {
        channels
            .entry(b.binding.channel_id)
            .and_modify(|e| e.1 += 1)
            .or_insert_with(|| (b.channel_title.clone(), 1));
    }
    for (cid, (title, n)) in channels {
        let active = ws.scope == WorkspaceScope::Channel(cid);
        let bg = if active { t.active_pill_bg } else { t.chrome };
        let dot = if active { "● " } else { "  " };
        let txt = format!(
            " {dot}# {} ({n})",
            truncate_text(&title, w.saturating_sub(6))
        );
        put(
            f,
            &mut y,
            Line::styled(
                txt,
                Style::default()
                    .fg(if active { t.text } else { t.sub })
                    .bg(bg),
            ),
            bg,
        );
    }

    // Bottom brand + single unified connection pill stacked cleanly so 18/24-col sidebars never clip.
    let (status_lbl, s_color) = match state.connection_status() {
        ConnectionStatus::Connecting => ("Connecting…", t.muted),
        ConnectionStatus::Syncing { .. } => ("Syncing", t.accent),
        ConnectionStatus::Synced => ("Synced", t.ok),
        ConnectionStatus::Offline { .. } => ("Offline", t.warn),
    };
    let mut brand_spans = vec![Span::raw(" ")];
    brand_spans.extend(brand::lockup_spans(t));
    if area.height >= 2 {
        f.render_widget(
            Paragraph::new(Line::from(brand_spans)).style(Style::default().bg(t.chrome)),
            Rect::new(area.x, area.bottom().saturating_sub(2), area.width, 1),
        );
    }
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ● ", Style::default().fg(s_color).bg(t.chrome)),
            Span::styled(status_lbl, Style::default().fg(s_color).bg(t.chrome)),
        ]))
        .style(Style::default().bg(t.chrome)),
        Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1),
    );
}

fn render_toolbar(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &WorkspaceState,
    show_traffic_lights: bool,
    t: &ThemeTokens,
) {
    f.render_widget(Block::default().style(Style::default().bg(t.chrome)), area);
    let cols = Layout::horizontal([C::Min(14), C::Length(34)]).split(area);
    let title = match ws.scope {
        WorkspaceScope::AllFiles => "All Files".to_owned(),
        WorkspaceScope::Recent => "Recent".to_owned(),
        WorkspaceScope::Skipped => "Skipped".to_owned(),
        WorkspaceScope::Folder(bid) => state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id == bid)
            .map_or_else(
                || "Folder".to_owned(),
                |b| crate::display_binding_root(b.binding.local_root.as_deref()),
            ),
        WorkspaceScope::Channel(cid) => state
            .bindings
            .iter()
            .find(|b| b.binding.channel_id == cid)
            .map_or_else(
                || "Channel".to_owned(),
                |b| format!("# {}", b.channel_title),
            ),
    };
    let mut left = Vec::new();
    if show_traffic_lights {
        left.extend([
            Span::raw(" "),
            Span::styled("●", Style::default().fg(TRAFFIC_RED)),
            Span::raw(" "),
            Span::styled("●", Style::default().fg(TRAFFIC_AMBER)),
            Span::raw(" "),
            Span::styled("●", Style::default().fg(TRAFFIC_GREEN)),
            Span::raw("  "),
        ]);
    }
    left.push(Span::styled(" ‹ ›  ", t.muted_style()));
    left.push(Span::styled(
        title,
        Style::default()
            .fg(t.text)
            .bg(t.chrome)
            .add_modifier(Modifier::BOLD),
    ));
    f.render_widget(
        Paragraph::new(Line::from(left)).style(Style::default().bg(t.chrome)),
        cols[0],
    );
    let n = state.active_transfers.len();
    let xfer = if n > 0 {
        format!("[↑ {n}] ")
    } else {
        "[↑] ".to_owned()
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            format!("{xfer}[+ Sync]  [⌕]  [◨]  [⚙] "),
            Style::default().fg(t.sub).bg(t.chrome),
        ))
        .alignment(Alignment::Right),
        cols[1],
    );
}

fn render_file_stage(
    f: &mut Frame<'_>,
    area: Rect,
    rows: &[FileRow],
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
    now_unix: i64,
) {
    let channel_mode = matches!(ws.scope, WorkspaceScope::Channel(_));
    let focused = ws.file_list_focused && ws.overlay == WorkspaceOverlay::None;
    ws.table_state.focus.set(focused);
    let sel_styles = t.file_row_styles(focused, true, false);
    let widths = file_table_widths(area.width, channel_mode);
    let header = file_table_header(area.width, channel_mode, t);
    let adapter = FileTableAdapter {
        rows,
        stage_width: area.width,
        channel_mode,
        focused,
        hovered_row: ws.hovered_row,
        now_unix,
        theme: t,
    };
    // GOTCHA: pass matching `focus_style` so `rat-ftable` never calls `revert_style` and flips
    // `#0066CC`/`#FFFFFF` into unreadable white-on-white.
    let tbl = Table::default()
        .data(adapter)
        .header(header)
        .widths(widths)
        .column_spacing(FILE_TABLE_COL_SPACING)
        .style(Style::default().bg(t.surface).fg(t.text))
        .select_row_style(Some(sel_styles.base))
        .focus_style(Some(sel_styles.base));
    f.render_stateful_widget(tbl, area, &mut ws.table_state);
}

fn render_inspector_pane(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: Option<&FileRow>,
    tech_open: bool,
    t: &ThemeTokens,
) {
    let mut lines = Vec::new();
    if let Some(r) = selected {
        lines.push(Line::styled(
            r.name.clone(),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            format!("{} · {}", HumanBytes(r.size), r.primary_channel_title),
            t.muted_style(),
        ));
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "INFORMATION",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            format!("Size       {}", HumanBytes(r.size)),
            Style::default().fg(t.sub),
        ));
        let local_copy = if r.status == FileStatusKind::Cloud {
            "Cloud only"
        } else {
            "On this device"
        };
        lines.push(Line::styled(
            format!("Local Copy {local_copy}"),
            Style::default().fg(t.sub),
        ));
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "TELEGRAM CHANNELS",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        ));
        if let Some(b) = state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id == r.binding_id)
        {
            let mode = if b.binding.sync_mode == SyncMode::Mirror {
                "Keep on both"
            } else {
                "Cloud only"
            };
            let del = if b.binding.delete_policy == DeletePolicy::Mirror {
                "Delete both"
            } else {
                "Keep"
            };
            lines.push(Line::styled(
                format!("[✓] # {}", b.channel_title),
                Style::default().fg(t.text),
            ));
            lines.push(Line::styled(format!("    {mode} · {del}"), t.muted_style()));
        }
        lines.push(Line::styled(
            "+ Link another channel…",
            Style::default().fg(t.accent),
        ));
        lines.push(Line::raw(""));
        if tech_open {
            lines.push(Line::styled("▾ Technical Info", Style::default().fg(t.sub)));
            if let Some(sha) = &r.sha256 {
                lines.push(Line::styled(
                    truncate_text(sha.as_str(), usize::from(area.width)),
                    t.muted_style(),
                ));
            }
        } else {
            lines.push(Line::styled("▸ Technical Info", t.muted_style()));
        }
    } else {
        lines.push(Line::styled("Select a file to inspect", t.muted_style()));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn render_empty_state(f: &mut Frame<'_>, area: Rect, t: &ThemeTokens) {
    let mid_y = area.y + area.height / 2;
    let lines = vec![
        Line::styled(
            "☁  No folders synced yet",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            "Pick a folder and a private Telegram channel to begin.",
            t.muted_style(),
        ),
        Line::raw(""),
        Line::styled(
            "  + Add Your First Folder  ",
            Style::default()
                .bg(t.btn_bg)
                .fg(t.btn_fg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center),
        Rect::new(
            area.x,
            mid_y.saturating_sub(2),
            area.width,
            5.min(area.height),
        ),
    );
}

fn render_footer(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    rows: &[FileRow],
    t: &ThemeTokens,
) {
    let bytes: u64 = rows.iter().map(|r| r.size).sum();
    let msg = format!(
        " {} · {} · {}",
        pluralize(state.bindings.len(), "folder", "folders"),
        pluralize(rows.len(), "item", "items"),
        HumanBytes(bytes)
    );
    f.render_widget(
        Paragraph::new(Line::styled(msg, t.muted_style())).style(Style::default().bg(t.chrome)),
        area,
    );
}

fn render_hrule(f: &mut Frame<'_>, area: Rect, t: &ThemeTokens) {
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(area.width)),
            Style::default().fg(t.divider).bg(t.surface),
        )),
        area,
    );
}
