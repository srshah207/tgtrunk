//! GOAL: Drive-style `Home` Overview dashboard with 3 KPI cards, folder cards, and recent files.
//! FLOW: `workspace_render` -> KPIs | Folder Cards (`Open`/`Sync`/`Settings`) | Recent Files table.
//! INVARIANT: Every interactive card/pill pushes its exact rect into `ws.hitmap`; zero corner bleed.

use std::collections::BTreeSet;

use indicatif::HumanBytes;
use rat_widget::table::Table;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use tgtrunk_model::{ChannelId, DeletePolicy, SyncMode};

use super::file_table::{
    FILE_TABLE_COL_SPACING, FileTableAdapter, file_table_column_rects, file_table_header,
    file_table_widths,
};
use super::home_hitmap::HomeHitTarget;
use super::state::{AppState, ConnectionStatus, FileRow};
use super::theme::ThemeTokens;
use super::widgets::{pluralize, truncate_text};
use super::workspace::{WorkspaceState, leaf_folder_name};

pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    rows: &[FileRow],
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
    now_unix: i64,
) {
    if area.height < 6 || area.width < 28 {
        return;
    }
    let pad = if area.width >= 76 { 2 } else { 1 };
    let inner = Rect::new(
        area.x.saturating_add(pad),
        area.y.saturating_add(1),
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    let mut y = inner.y.saturating_sub(ws.overview_scroll.min(20) as u16);

    // FLOW: [1/3] 3 inset KPI summary cards (`SYNCED STORAGE`, `SYNCED FOLDERS`, `TELEGRAM CHANNELS`).
    let kpi_h = if area.height >= 24 && inner.width >= 78 {
        5
    } else if inner.width >= 58 {
        4
    } else {
        3
    };
    if y.saturating_add(kpi_h) > area.y && y < inner.bottom() {
        render_kpi_row(f, Rect::new(inner.x, y, inner.width, kpi_h), state, rows, t);
    }
    y = y.saturating_add(kpi_h + 1);

    // FLOW: [2/3] Synced folder cards with clickable Open / Sync / Settings pills.
    if y >= area.y && y < inner.bottom() {
        let hdr = Rect::new(inner.x, y, inner.width, 1);
        let cols = Layout::horizontal([C::Min(12), C::Length(16)]).split(hdr);
        f.render_widget(
            Paragraph::new(Line::styled(
                "YOUR SYNCED FOLDERS",
                Style::default()
                    .fg(t.muted)
                    .bg(t.surface)
                    .add_modifier(Modifier::BOLD),
            )),
            cols[0],
        );
        let add_btn = cols[1];
        let add_bg = if ws.hitmap.is_hovered(HomeHitTarget::OverviewAddFolder) {
            t.raised
        } else {
            t.keycap_bg
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                " + Add Folder ",
                Style::default()
                    .fg(t.text)
                    .bg(add_bg)
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
            add_btn,
        );
        ws.hitmap.push(add_btn, HomeHitTarget::OverviewAddFolder);
    }
    y = y.saturating_add(1);

    let card_h = 4_u16;
    for b in state.bindings.iter().take(6) {
        if y >= inner.bottom() {
            break;
        }
        let card_rect = Rect::new(inner.x, y, inner.width, card_h.min(inner.bottom() - y));
        if card_rect.height >= 3 && y >= area.y {
            render_folder_card(f, card_rect, b, ws, t);
        }
        y = y.saturating_add(card_h);
    }
    y = y.saturating_add(1);

    // FLOW: [3/3] Recent files table (top 8) reusing `FileTableAdapter`.
    if y >= area.y && y < inner.bottom().saturating_sub(2) {
        let hdr = Rect::new(inner.x, y, inner.width, 1);
        let cols = Layout::horizontal([C::Min(12), C::Length(14)]).split(hdr);
        f.render_widget(
            Paragraph::new(Line::styled(
                "RECENT FILES",
                Style::default()
                    .fg(t.muted)
                    .bg(t.surface)
                    .add_modifier(Modifier::BOLD),
            )),
            cols[0],
        );
        let view_bg = if ws.hitmap.is_hovered(HomeHitTarget::OverviewViewAll) {
            t.raised
        } else {
            t.surface
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                " View All → ",
                Style::default().fg(t.accent).bg(view_bg),
            ))
            .alignment(Alignment::Right),
            cols[1],
        );
        ws.hitmap.push(cols[1], HomeHitTarget::OverviewViewAll);
        y = y.saturating_add(1);

        let avail_h = inner.bottom().saturating_sub(y).min(9);
        if avail_h >= 2 {
            let tbl_rect = Rect::new(inner.x, y, inner.width, avail_h);
            let recent: Vec<FileRow> = rows.iter().take(8).cloned().collect();
            let sel_styles = t.file_row_styles(ws.file_list_focused, true, false);
            ws.table_state.focus.set(ws.file_list_focused);
            let hdr_row = file_table_header(
                tbl_rect.width,
                false,
                ws.sort_col,
                ws.sort_desc,
                hovered_sort_col(ws),
                t,
            );
            let open_path = ws
                .active_opening_path(std::time::Instant::now())
                .map(std::path::Path::to_path_buf);
            let adapter = FileTableAdapter {
                rows: &recent,
                stage_width: tbl_rect.width,
                channel_mode: false,
                focused: ws.file_list_focused,
                hovered_row: ws.hovered_row,
                pressed_row: ws.pressed_row,
                opening_path: open_path.as_deref(),
                now_unix,
                theme: t,
            };
            let tbl = Table::default()
                .data(adapter)
                .header(hdr_row)
                .widths(file_table_widths(tbl_rect.width, false))
                .column_spacing(FILE_TABLE_COL_SPACING)
                .style(Style::default().bg(t.surface).fg(t.text))
                .select_row_style(Some(sel_styles.base))
                .focus_style(Some(sel_styles.base));
            f.render_stateful_widget(tbl, tbl_rect, &mut ws.table_state);
            for (kind, rect) in file_table_column_rects(tbl_rect, false) {
                ws.hitmap.push(rect, HomeHitTarget::SortHeader(kind));
            }
            for (i, r) in ws.table_state.row_areas.iter().enumerate() {
                ws.hitmap.push(
                    *r,
                    HomeHitTarget::FileRow(ws.table_state.vscroll.offset() + i),
                );
            }
        }
    }
}

fn render_kpi_row(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    rows: &[FileRow],
    t: &ThemeTokens,
) {
    let total_bytes: u64 = rows.iter().map(|r| r.size).sum();
    let unique_ch: BTreeSet<ChannelId> = state
        .bindings
        .iter()
        .map(|b| b.binding.channel_id)
        .collect();
    let primary_ch = state
        .bindings
        .first()
        .map_or("None yet".to_owned(), |b| format!("# {}", b.channel_title));
    let sync_note = match state.connection_status() {
        ConnectionStatus::Connecting => ("Connecting…", t.muted),
        ConnectionStatus::Syncing { .. } => ("Syncing changes", t.accent),
        ConnectionStatus::Synced => ("Automatic background sync", t.ok),
        ConnectionStatus::Offline { .. } => ("Queued offline", t.warn),
    };
    let cols = Layout::horizontal([C::Fill(1), C::Fill(1), C::Fill(1)])
        .spacing(2)
        .split(area);
    let wide = area.width >= 78;
    let cards = [
        (
            if wide { "SYNCED STORAGE" } else { "STORAGE" },
            HumanBytes(total_bytes).to_string(),
            format!(
                "{} · All up to date",
                pluralize(rows.len(), "file", "files")
            ),
            t.muted,
        ),
        (
            if wide { "SYNCED FOLDERS" } else { "FOLDERS" },
            format!(
                "{} Active",
                pluralize(state.bindings.len(), "Folder", "Folders")
            ),
            format!("● {}", sync_note.0),
            sync_note.1,
        ),
        (
            if wide {
                "TELEGRAM CHANNELS"
            } else {
                "CHANNELS"
            },
            pluralize(unique_ch.len(), "Private Channel", "Private Channels"),
            primary_ch,
            t.sub,
        ),
    ];
    for (i, (label, big, sub, sub_fg)) in cards.iter().enumerate() {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            // INVARIANT: Border cells keep parent `t.surface` bg so rounded corners never bleed.
            .border_style(Style::default().fg(t.hairline).bg(t.surface))
            .style(Style::default().bg(t.surface));
        let inner = block.inner(cols[i]);
        f.render_widget(block, cols[i]);
        f.render_widget(
            Block::default().style(Style::default().bg(t.pressed_bg)),
            inner,
        );
        let max_w = usize::from(inner.width.saturating_sub(2));
        let mut lines = vec![Line::styled(
            format!(" {}", truncate_text(label, max_w)),
            Style::default()
                .fg(t.muted)
                .bg(t.pressed_bg)
                .add_modifier(Modifier::BOLD),
        )];
        if inner.height >= 2 {
            lines.push(Line::styled(
                format!(" {}", truncate_text(big, max_w)),
                Style::default()
                    .fg(t.text)
                    .bg(t.pressed_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if inner.height >= 3 {
            lines.push(Line::styled(
                format!(" {}", truncate_text(sub, max_w)),
                Style::default().fg(*sub_fg).bg(t.pressed_bg),
            ));
        }
        f.render_widget(Paragraph::new(lines), inner);
    }
}

fn render_folder_card(
    f: &mut Frame<'_>,
    rect: Rect,
    b: &tgtrunk_model::BindingStatus,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    let bid = b.binding.binding_id;
    let hovered = ws.hitmap.is_hovered(HomeHitTarget::FolderCard(bid));
    let border_fg = if hovered { t.border_strong } else { t.hairline };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_fg).bg(t.surface))
        .style(Style::default().bg(t.surface));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    f.render_widget(
        Block::default().style(Style::default().bg(t.pressed_bg)),
        inner,
    );
    ws.hitmap.push(rect, HomeHitTarget::FolderCard(bid));

    let rows = Layout::vertical([C::Length(1), C::Length(1)]).split(inner);
    let top_cols = Layout::horizontal([C::Min(14), C::Length(28)]).split(rows[0]);
    let leaf = leaf_folder_name(b.binding.local_root.as_deref());
    let dest = b
        .binding
        .remote_prefix
        .as_ref()
        .map_or_else(|| "Root".to_owned(), |p| format!("/{p}"));
    let max_title = usize::from(top_cols[0].width.saturating_sub(2));
    let full_dest = format!("  →  # {} ({dest})", b.channel_title);
    let leaf_shown = truncate_text(&format!(" ▸ {leaf}"), max_title);
    let rem = max_title.saturating_sub(leaf_shown.chars().count());
    let dest_shown = truncate_text(&full_dest, rem);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                leaf_shown,
                Style::default()
                    .fg(t.text)
                    .bg(t.pressed_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(dest_shown, Style::default().fg(t.sub).bg(t.pressed_bg)),
        ])),
        top_cols[0],
    );

    let btn_cols = Layout::horizontal([C::Length(8), C::Length(8), C::Length(11)])
        .spacing(1)
        .split(top_cols[1]);
    let pill = |f: &mut Frame<'_>, r: Rect, label: &str, tgt: HomeHitTarget| {
        let bg = if hovered || matches!(tgt, HomeHitTarget::FolderSync(_)) {
            t.hover_bg
        } else {
            t.sheet_bg
        };
        f.render_widget(
            Paragraph::new(Line::styled(label, Style::default().fg(t.text).bg(bg)))
                .alignment(Alignment::Center),
            r,
        );
    };
    pill(f, btn_cols[0], " Open ", HomeHitTarget::FolderOpen(bid));
    pill(f, btn_cols[1], " Sync ", HomeHitTarget::FolderSync(bid));
    pill(
        f,
        btn_cols[2],
        " Settings ",
        HomeHitTarget::FolderSettings(bid),
    );
    ws.hitmap.push(btn_cols[0], HomeHitTarget::FolderOpen(bid));
    ws.hitmap.push(btn_cols[1], HomeHitTarget::FolderSync(bid));
    ws.hitmap
        .push(btn_cols[2], HomeHitTarget::FolderSettings(bid));

    if rows.len() > 1 {
        let path = crate::display_binding_root(b.binding.local_root.as_deref());
        let mode = if b.binding.sync_mode == SyncMode::Mirror {
            "Keep on both"
        } else {
            "Cloud only"
        };
        let del = if b.binding.delete_policy == DeletePolicy::Mirror {
            "Delete both"
        } else {
            "Keep in Telegram"
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(
                    &format!(
                        "   {path}  ·  {}  ·  {mode} · {del}",
                        pluralize(b.synced_count, "item", "items")
                    ),
                    usize::from(rows[1].width),
                ),
                Style::default().fg(t.muted).bg(t.pressed_bg),
            )),
            rows[1],
        );
    }
}

fn hovered_sort_col(ws: &WorkspaceState) -> Option<super::file_table::FileSortColumn> {
    match ws.hitmap.hovered {
        Some(HomeHitTarget::SortHeader(c)) => Some(c),
        _ => None,
    }
}
