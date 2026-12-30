//! GOAL: Drive-style `Home` Overview dashboard with 3 neutral KPI cards, folder cards, and recent files.
//! FLOW: `workspace_render` -> KPIs | Folder Cards (`Open`/`Sync`/`Settings`) | Recent Files table.
//! INVARIANT: All 3 sections share exact 2-col left/right margins; zero white buttons or corner bleed.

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
use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::state::{AppState, ConnectionStatus, FileRow};
use super::text_fit::{display_width, format_parenthesized_dest, truncate_end, truncate_middle};
use super::theme::ThemeTokens;
use super::widgets::pluralize;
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
    if area.height < 4 || area.width < 28 {
        return;
    }
    // Unified 2-col left/right inner margin across KPI cards, Folder cards, and Recent Files.
    let pad = if area.width >= 60 { 2 } else { 1 };
    let compact_v = area.height < 18;
    let top_pad = u16::from(!compact_v);
    let section_gap = u16::from(!compact_v);
    let inner = Rect::new(
        area.x.saturating_add(pad),
        area.y.saturating_add(top_pad),
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(top_pad),
    );
    let mut y = inner.y.saturating_sub(ws.overview_scroll.min(20) as u16);

    // FLOW: [1/3] 3 inset KPI summary cards (`card_bg #2A2A2D`).
    let kpi_h = if area.height >= 24 && inner.width >= 78 {
        5
    } else if inner.width >= 54 && area.height >= 14 {
        4
    } else {
        3
    };
    if y.saturating_add(kpi_h) > area.y && y < inner.bottom() {
        render_kpi_row(f, Rect::new(inner.x, y, inner.width, kpi_h), state, rows, t);
    }
    y = y.saturating_add(kpi_h + section_gap);

    // FLOW: [2/3] Synced folder cards with subtle `+ Add` link and uniform Secondary pills.
    if y >= area.y && y < inner.bottom() {
        let hdr = Rect::new(inner.x, y, inner.width, 1);
        let cols = Layout::horizontal([C::Min(12), C::Length(8)]).split(hdr);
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
        let add_fg = if ws.hitmap.is_hovered(HomeHitTarget::OverviewAddFolder) {
            t.text
        } else {
            t.accent_hover
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                " + Add",
                Style::default().fg(add_fg).bg(t.surface),
            ))
            .alignment(Alignment::Right),
            cols[1],
        );
        ws.hitmap.push(cols[1], HomeHitTarget::OverviewAddFolder);
    }
    y = y.saturating_add(1);

    let card_h = 4_u16;
    for b in state.bindings.iter().take(6) {
        if y >= inner.bottom() {
            break;
        }
        let card_rect = Rect::new(inner.x, y, inner.width, card_h.min(inner.bottom() - y));
        if card_rect.height >= 3 && y >= area.y {
            render_folder_card(f, card_rect, b, state, ws, t);
        }
        y = y.saturating_add(card_h);
    }
    y = y.saturating_add(section_gap);

    // FLOW: [3/3] Recent files table (top 8) sharing exact `inner.x` and `inner.width`.
    if y >= area.y && y < inner.bottom().saturating_sub(2) {
        let hdr = Rect::new(inner.x, y, inner.width, 1);
        let cols = Layout::horizontal([C::Min(12), C::Length(12)]).split(hdr);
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
        let view_fg = if ws.hitmap.is_hovered(HomeHitTarget::OverviewViewAll) {
            t.text
        } else {
            t.accent_hover
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                "View All →",
                Style::default().fg(view_fg).bg(t.surface),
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
                transfers: &state.transfers.active,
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
    let agg = state.file_index.aggregate_stats(&state.bindings);
    let total_bytes: u64 = if agg.total_bytes > 0 {
        agg.total_bytes
    } else {
        rows.iter().map(|r| r.size).sum()
    };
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
    let snap = super::transfers::compute_sync_progress(&state.bindings, &state.transfers);
    let synced_n = rows
        .iter()
        .filter(|r| r.status == super::state::FileStatusKind::Synced)
        .count();
    let queued_n = rows
        .iter()
        .filter(|r| matches!(r.status, super::state::FileStatusKind::Pending(_)))
        .count();
    let (storage_sub, storage_fg) = if snap.active_count > 0 && snap.overall_pct.is_some() {
        let pct = snap.overall_pct.unwrap_or(0);
        (
            format!(
                "{} · Syncing {} ({pct}%)",
                pluralize(rows.len(), "file", "files"),
                pluralize(snap.active_count, "file", "files"),
            ),
            t.accent_hover,
        )
    } else if queued_n > 0 || snap.pending_count > 0 {
        (
            format!(
                "{} · {synced_n} synced · {} queued",
                pluralize(rows.len(), "file", "files"),
                queued_n.max(snap.pending_count),
            ),
            t.accent_hover,
        )
    } else {
        (
            format!(
                "{} · All up to date",
                pluralize(rows.len(), "file", "files")
            ),
            t.muted,
        )
    };
    let cards = [
        (
            if wide { "SYNCED STORAGE" } else { "STORAGE" },
            HumanBytes(total_bytes).to_string(),
            storage_sub,
            storage_fg,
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
            Block::default().style(Style::default().bg(t.card_bg)),
            inner,
        );
        let max_w = usize::from(inner.width.saturating_sub(2));
        let mut lines = vec![Line::styled(
            format!(" {}", truncate_end(label, max_w)),
            Style::default()
                .fg(t.muted)
                .bg(t.card_bg)
                .add_modifier(Modifier::BOLD),
        )];
        if inner.height >= 2 {
            lines.push(Line::styled(
                format!(" {}", truncate_end(big, max_w)),
                Style::default()
                    .fg(t.text)
                    .bg(t.card_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if inner.height >= 3 {
            lines.push(Line::styled(
                format!(" {}", truncate_end(sub, max_w)),
                Style::default().fg(*sub_fg).bg(t.card_bg),
            ));
        }
        f.render_widget(Paragraph::new(lines), inner);
    }
}

fn render_folder_card(
    f: &mut Frame<'_>,
    rect: Rect,
    b: &tgtrunk_model::BindingStatus,
    state: &AppState,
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
        Block::default().style(Style::default().bg(t.card_bg)),
        inner,
    );
    ws.hitmap.push(rect, HomeHitTarget::FolderCard(bid));

    let rows = Layout::vertical([C::Length(1), C::Length(1)]).split(inner);
    let bstats = state.file_index.binding_stats(b);
    let show_free = b.binding.sync_mode == SyncMode::OnDemand && bstats.evictable_bytes > 0;
    let free_w = if show_free {
        MacButton::width("Free Space", ButtonVariant::Tinted)
    } else {
        0
    };
    let open_w = MacButton::width("Open", ButtonVariant::Secondary);
    let sync_w = MacButton::width("Sync", ButtonVariant::Secondary);
    let set_w = MacButton::width("Settings", ButtonVariant::Secondary);
    let btns_total = if show_free { free_w + 1 } else { 0 } + open_w + 1 + sync_w + 1 + set_w + 1;
    let top_cols = Layout::horizontal([C::Min(10), C::Length(btns_total)]).split(rows[0]);

    let leaf = leaf_folder_name(b.binding.local_root.as_deref());
    let dest = b
        .binding
        .remote_prefix
        .as_ref()
        .map_or_else(|| "Root".to_owned(), |p| format!("/{p}"));
    let max_title = usize::from(top_cols[0].width.saturating_sub(2));
    let leaf_shown = truncate_end(&format!(" ▸ {leaf}"), max_title);
    let rem = max_title.saturating_sub(display_width(&leaf_shown));
    let ch_prefix = format!("  →  # {} ", b.channel_title);
    let dest_shown = if rem > display_width(&ch_prefix) + 3 {
        let paren = format_parenthesized_dest(&dest, rem - display_width(&ch_prefix));
        format!("{ch_prefix}{paren}")
    } else {
        truncate_end(&format!("{ch_prefix}({dest})"), rem)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                leaf_shown,
                Style::default()
                    .fg(t.text)
                    .bg(t.card_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(dest_shown, Style::default().fg(t.sub).bg(t.card_bg)),
        ])),
        top_cols[0],
    );

    let btn_cols = Layout::horizontal([
        C::Length(free_w),
        C::Length(u16::from(show_free)),
        C::Length(open_w),
        C::Length(1),
        C::Length(sync_w),
        C::Length(1),
        C::Length(set_w),
        C::Length(1),
    ])
    .split(top_cols[1]);
    let btn_state = |tgt| {
        if ws.hitmap.is_hovered(tgt) {
            ButtonState::Hovered
        } else {
            ButtonState::Normal
        }
    };
    if show_free {
        MacButton::render_frame(
            f,
            btn_cols[0],
            "Free Space",
            ButtonVariant::Tinted,
            btn_state(HomeHitTarget::FolderFreeSpace(bid)),
            t.card_bg,
            t,
        );
    }
    MacButton::render_frame(
        f,
        btn_cols[2],
        "Open",
        ButtonVariant::Secondary,
        btn_state(HomeHitTarget::FolderOpen(bid)),
        t.card_bg,
        t,
    );
    MacButton::render_frame(
        f,
        btn_cols[4],
        "Sync",
        ButtonVariant::Secondary,
        btn_state(HomeHitTarget::FolderSync(bid)),
        t.card_bg,
        t,
    );
    MacButton::render_frame(
        f,
        btn_cols[6],
        "Settings",
        ButtonVariant::Secondary,
        btn_state(HomeHitTarget::FolderSettings(bid)),
        t.card_bg,
        t,
    );
    if show_free {
        ws.hitmap
            .push(btn_cols[0], HomeHitTarget::FolderFreeSpace(bid));
    }
    ws.hitmap.push(btn_cols[2], HomeHitTarget::FolderOpen(bid));
    ws.hitmap.push(btn_cols[4], HomeHitTarget::FolderSync(bid));
    ws.hitmap
        .push(btn_cols[6], HomeHitTarget::FolderSettings(bid));

    if rows.len() > 1 {
        let path = crate::display_binding_root(b.binding.local_root.as_deref());
        let mode = if b.binding.sync_mode == SyncMode::Mirror {
            "Keep on both"
        } else {
            "Cloud only"
        };
        let (del, del_fg) = if b.binding.delete_policy == DeletePolicy::Mirror {
            ("Delete both", t.warn)
        } else {
            ("Keep in Telegram", t.muted)
        };
        let bstats = state.file_index.binding_stats(b);
        let is_active = b.sync_in_flight
            || state
                .transfers
                .in_progress_items()
                .iter()
                .any(|x| x.binding_id == bid);
        let suffix = if !bstats.scanned {
            format!(" · Scanning… · {mode} · ")
        } else if bstats.pending_items > 0 {
            let tag = if is_active { "syncing" } else { "queued" };
            format!(
                " · {} ({} {tag}) · {mode} · ",
                pluralize(bstats.total_items, "item", "items"),
                bstats.pending_items
            )
        } else if b.sync_in_flight {
            format!(" · Syncing · {mode} · ")
        } else {
            format!(
                " · {} · {mode} · ",
                pluralize(bstats.total_items, "item", "items")
            )
        };
        let path_budget = usize::from(rows[1].width)
            .saturating_sub(3 + display_width(&suffix) + display_width(del));
        let path_shown = truncate_middle(&path, path_budget);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("   {path_shown}{suffix}"),
                    Style::default().fg(t.muted).bg(t.card_bg),
                ),
                Span::styled(del, Style::default().fg(del_fg).bg(t.card_bg)),
            ])),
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
