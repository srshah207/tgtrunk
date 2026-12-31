//! GOAL: Apple-crafted full-height macOS Home Workspace renderer with live `HomeHitMap` registration.
//! FLOW: Sidebar (`#1B1B1E`) | Single `│` | Toolbar (`#1B1B1E`) + `Home` or `FileTable` (`#232326`) | Inspector.
//! INVARIANT: Zero outer margins, zero clipped right-edge pills, zero raw `[x]` toolbar brackets.

use std::collections::BTreeMap;

use indicatif::HumanBytes;
use rat_widget::table::Table;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use tgtrunk_model::{ChannelId, DeletePolicy};

use super::brand;
use super::file_table::{
    FILE_TABLE_COL_SPACING, FileSortColumn, FileTableAdapter, file_table_column_rects,
    file_table_header, file_table_widths,
};
use super::home_hitmap::HomeHitTarget;
use super::home_overview;
use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::modal_host::ModalKind;
use super::state::{AppState, ConnectionStatus, FileRow, FileStatusKind};
use super::text_fit::{display_width, truncate_end, truncate_filename};
use super::theme::ThemeTokens;
use super::transfers::DirectionBadge;
use super::widgets::pluralize;
use super::workspace::{WorkspaceOverlay, WorkspaceScope, WorkspaceState, leaf_folder_name};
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
    ws.hitmap.clear();
    f.render_widget(Block::default().style(Style::default().bg(t.surface)), area);
    let show_sidebar = ws.sidebar_open && area.width >= 72;
    let sidebar_w = if area.width >= 96 { 24 } else { 18 };
    let stage = if show_sidebar {
        let cols = Layout::horizontal([C::Length(sidebar_w), C::Length(1), C::Min(20)]).split(area);
        ws.hitmap.sidebar_area = cols[0];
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
    ws.hitmap.stage_area = stage;
    ws.last_stage_width = stage.width;

    let conn = state.connection_status();
    let is_offline = matches!(conn, ConnectionStatus::Offline { .. });
    // Anchor Toolbar, Hairlines, and StatusBar strictly so `area.height - 1` ALWAYS shows `TgTrunk`.
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Length(u16::from(is_offline)),
        C::Fill(1),
        C::Length(1),
        C::Length(1),
    ])
    .split(stage);
    render_toolbar(f, rows[0], state, ws, !show_sidebar, t);
    render_hrule(f, rows[1], t);
    if is_offline {
        f.render_widget(
            Paragraph::new(Line::styled(
                " ! Offline — queued; syncs when reconnected.  Retry",
                Style::default().fg(t.btn_fg).bg(t.warn),
            ))
            .style(Style::default().bg(t.warn)),
            rows[2],
        );
        ws.hitmap.push(rows[2], HomeHitTarget::OfflineRetry);
    }

    let filtered = ws.filtered_files(state);
    if filtered.is_empty() {
        ws.selected_row = 0;
        ws.table_state.select(None);
    } else {
        ws.selected_row = ws.selected_row.min(filtered.len() - 1);
        ws.table_state.select(Some(ws.selected_row));
    }
    let selected = filtered.get(ws.selected_row);

    // Auto-collapse right Inspector below 112 cols so main stage and Inspector never clip.
    let show_inspector_pane = ws.inspector_open && area.width >= 112 && stage.width >= 82;
    let body = if show_inspector_pane {
        let cols = Layout::horizontal([C::Min(36), C::Length(1), C::Length(34)]).split(rows[3]);
        for y in cols[1].top()..cols[1].bottom() {
            f.render_widget(
                Paragraph::new(Line::styled(
                    "│",
                    Style::default().fg(t.divider).bg(t.surface),
                )),
                Rect::new(cols[1].x, y, 1, 1),
            );
        }
        ws.hitmap.inspector_area = cols[2];
        render_inspector_pane(f, cols[2], state, selected, ws, t);
        cols[0]
    } else {
        rows[3]
    };

    if state.bindings.is_empty() && ws.scope != WorkspaceScope::LiveSync {
        render_empty_state(f, body, ws, t);
    } else if ws.scope == WorkspaceScope::Home {
        home_overview::render(f, body, state, &filtered, ws, t, now_unix);
    } else if ws.scope == WorkspaceScope::LiveSync {
        super::live_sync_render::render(f, body, state, ws, t);
    } else {
        render_file_stage(f, body, state, &filtered, ws, t, now_unix);
    }

    render_hrule(f, rows[4], t);
    render_footer(f, rows[5], state, &filtered, ws, t);

    match ws.overlay {
        WorkspaceOverlay::None => {}
        WorkspaceOverlay::Transfers => {
            let ch = workspace_overlays::render_transfers_popover(
                f,
                area,
                state,
                &mut ws.hitmap,
                ws.modals.is_close_hovered(ModalKind::TransfersPopover),
                t,
            );
            ws.modals.set_chrome(ModalKind::TransfersPopover, ch);
        }
        WorkspaceOverlay::ContextMenu => {
            let is_folder = ws.menu_target_binding.is_some() && ws.menu_target_row.is_none();
            let ch = workspace_overlays::render_context_menu(
                f,
                area,
                ws.menu_idx,
                ws.menu_anchor,
                is_folder,
                &mut ws.hitmap,
                ws.modals.is_close_hovered(ModalKind::ContextMenu),
                t,
            );
            ws.modals.set_chrome(ModalKind::ContextMenu, ch);
        }
        WorkspaceOverlay::Shortcuts => {
            let ch = workspace_overlays::render_shortcuts_hud(
                f,
                area,
                &mut ws.hitmap,
                ws.modals.is_close_hovered(ModalKind::ShortcutsHud),
                t,
            );
            ws.modals.set_chrome(ModalKind::ShortcutsHud, ch);
        }
        WorkspaceOverlay::InspectorSheet => {
            let ch = workspace_overlays::render_inspector_sheet(
                f,
                area,
                selected,
                ws.technical_expanded,
                &mut ws.hitmap,
                ws.modals.is_close_hovered(ModalKind::InspectorSheet),
                t,
            );
            ws.modals.set_chrome(ModalKind::InspectorSheet, ch);
        }
        WorkspaceOverlay::ConfirmRemove(bid) => {
            let ch = workspace_overlays::render_confirm_remove(
                f,
                area,
                bid,
                state,
                &mut ws.hitmap,
                ws.modals.is_close_hovered(ModalKind::ConfirmDialog(bid)),
                t,
            );
            ws.modals.set_chrome(ModalKind::ConfirmDialog(bid), ch);
        }
        WorkspaceOverlay::SyncSettings(bid) => {
            if let Some(sheet) = ws.sync_settings.as_mut() {
                let ch = super::sync_settings_sheet::render(
                    f,
                    area,
                    sheet,
                    &state.bindings,
                    ws.modals.is_close_hovered(ModalKind::SyncSettingsRow(bid)),
                    t,
                );
                ws.modals.set_chrome(ModalKind::SyncSettingsRow(bid), ch);
            }
        }
        WorkspaceOverlay::AddSync => {
            let top_kind = ws.modals.top().unwrap_or(ModalKind::AddSyncSheet);
            let ch = super::add_sync_render::render(
                f,
                area,
                state,
                &mut ws.add_sync,
                ws.modals.is_close_hovered(top_kind),
                t,
            );
            ws.modals.set_chrome(top_kind, ch);
        }
    }
    if ws.effects.is_running() {
        let now = std::time::Instant::now();
        let delta = tachyonfx::Duration::from_millis(
            u32::try_from(now.saturating_duration_since(ws.last_frame_at).as_millis())
                .unwrap_or(16),
        );
        ws.last_frame_at = now;
        ws.effects.process_effects(delta, f.buffer_mut(), area);
    } else {
        ws.last_frame_at = std::time::Instant::now();
    }
    ws.toasts.render(f, area, t);
}

fn render_sidebar(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    f.render_widget(Block::default().style(Style::default().bg(t.chrome)), area);
    let skipped_n = state
        .file_rows
        .iter()
        .filter(|r| r.status == FileStatusKind::Skipped)
        .count();
    let max_y = area.bottom().saturating_sub(2);
    let mut y = area.y;

    // Row 0 traffic lights; red dot is clickable to quit.
    let traffic = Line::from(vec![
        Span::raw(" "),
        Span::styled("●", Style::default().fg(TRAFFIC_RED).bg(t.chrome)),
        Span::raw(" "),
        Span::styled("●", Style::default().fg(TRAFFIC_AMBER).bg(t.chrome)),
        Span::raw(" "),
        Span::styled("●", Style::default().fg(TRAFFIC_GREEN).bg(t.chrome)),
    ]);
    f.render_widget(
        Paragraph::new(traffic).style(Style::default().bg(t.chrome)),
        Rect::new(area.x, y, area.width, 1),
    );
    ws.hitmap
        .push(Rect::new(area.x, y, 3, 1), HomeHitTarget::QuitDot);
    y = y.saturating_add(2);

    let render_row = |f: &mut Frame<'_>,
                      ws: &mut WorkspaceState,
                      y: &mut u16,
                      label: &str,
                      badge: Option<(String, Vec<Span<'static>>)>,
                      scope: WorkspaceScope| {
        if *y >= max_y {
            return;
        }
        // Inset pill by 1 col left and right so active highlight floats inside sidebar.
        let pill = Rect::new(area.x + 1, *y, area.width.saturating_sub(2), 1);
        let target = HomeHitTarget::SidebarScope(scope);
        let active = ws.scope == scope;
        let hovered = ws.hitmap.is_hovered(target);
        let bg = if active {
            t.active_pill_bg
        } else if hovered {
            t.pressed_bg
        } else {
            t.chrome
        };
        let dot = if active { "● " } else { "  " };
        let dot_fg = if active { t.focus_ring } else { t.muted };
        let (cnt_str, cnt_spans) = badge.unwrap_or_default();
        let cnt_w = cnt_str.chars().count() as u16;
        let cols = Layout::horizontal([
            C::Min(4),
            C::Length(if cnt_str.is_empty() { 0 } else { cnt_w + 2 }),
        ])
        .split(pill);
        f.render_widget(Block::default().style(Style::default().bg(bg)), pill);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(dot, Style::default().fg(dot_fg).bg(bg)),
                Span::styled(
                    truncate_end(label, usize::from(cols[0].width.saturating_sub(3))),
                    Style::default()
                        .fg(if active { t.text } else { t.sub })
                        .bg(bg)
                        .add_modifier(if active {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ])),
            cols[0],
        );
        if !cnt_str.is_empty() {
            let mut spans = if cnt_spans.is_empty() {
                vec![Span::styled(cnt_str, Style::default().fg(t.muted).bg(bg))]
            } else {
                cnt_spans
                    .into_iter()
                    .map(|sp| sp.patch_style(Style::default().bg(bg)))
                    .collect()
            };
            spans.push(Span::styled(" ", Style::default().bg(bg)));
            f.render_widget(
                Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
                cols[1],
            );
        }
        ws.hitmap.push(pill, target);
        *y += 1;
    };
    let item_row = |f: &mut Frame<'_>,
                    ws: &mut WorkspaceState,
                    y: &mut u16,
                    label: &str,
                    count: Option<String>,
                    scope: WorkspaceScope| {
        render_row(f, ws, y, label, count.map(|s| (s, Vec::new())), scope);
    };

    item_row(f, ws, &mut y, "Home", None, WorkspaceScope::Home);
    item_row(
        f,
        ws,
        &mut y,
        "All Files",
        Some(state.file_rows.len().to_string()),
        WorkspaceScope::AllFiles,
    );
    item_row(
        f,
        ws,
        &mut y,
        "Recent",
        Some(state.file_rows.len().min(24).to_string()),
        WorkspaceScope::Recent,
    );
    let snap = super::transfers::compute_sync_progress(&state.bindings, &state.transfers);
    let live_badge = snap.pending_badge();
    render_row(
        f,
        ws,
        &mut y,
        "Live Sync",
        Some((live_badge.text(), direction_badge_spans(live_badge, t))),
        WorkspaceScope::LiveSync,
    );
    let skip_lbl = if skipped_n > 0 {
        format!("! {skipped_n}")
    } else {
        "0".to_owned()
    };
    item_row(
        f,
        ws,
        &mut y,
        "Skipped",
        Some(skip_lbl),
        WorkspaceScope::Skipped,
    );
    y = y.saturating_add(1);

    // FOLDERS section with right-aligned clickable `+`.
    render_section_hdr(
        f,
        area,
        max_y,
        &mut y,
        "FOLDERS",
        HomeHitTarget::SidebarAddFolder,
        ws,
        t,
    );
    for b in state.bindings.iter().skip(ws.sidebar_scroll) {
        let leaf = leaf_folder_name(b.binding.local_root.as_deref());
        let cnt = state.file_index.sidebar_count_label(b);
        item_row(
            f,
            ws,
            &mut y,
            &leaf,
            Some(cnt),
            WorkspaceScope::Folder(b.binding.binding_id),
        );
    }
    y = y.saturating_add(1);

    render_section_hdr(
        f,
        area,
        max_y,
        &mut y,
        "CHANNELS",
        HomeHitTarget::SidebarAddChannel,
        ws,
        t,
    );
    let mut channels: BTreeMap<ChannelId, (String, usize)> = BTreeMap::new();
    for b in &state.bindings {
        channels
            .entry(b.binding.channel_id)
            .and_modify(|e| e.1 += 1)
            .or_insert_with(|| (b.channel_title.clone(), 1));
    }
    for (cid, (title, n)) in channels {
        item_row(
            f,
            ws,
            &mut y,
            &format!("# {title}"),
            Some(n.to_string()),
            WorkspaceScope::Channel(cid),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_section_hdr(
    f: &mut Frame<'_>,
    area: Rect,
    max_y: u16,
    y: &mut u16,
    title: &str,
    plus_target: HomeHitTarget,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    if *y >= max_y {
        return;
    }
    let row = Rect::new(area.x + 1, *y, area.width.saturating_sub(2), 1);
    let cols = Layout::horizontal([C::Min(6), C::Length(3)]).split(row);
    f.render_widget(
        Paragraph::new(Line::styled(
            format!(" {title}"),
            Style::default()
                .fg(t.muted)
                .bg(t.chrome)
                .add_modifier(Modifier::BOLD),
        )),
        cols[0],
    );
    let plus_fg = if ws.hitmap.is_hovered(plus_target) {
        t.accent
    } else {
        t.muted
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            " + ",
            Style::default().fg(plus_fg).bg(t.chrome),
        ))
        .alignment(Alignment::Center),
        cols[1],
    );
    ws.hitmap.push(cols[1], plus_target);
    *y += 1;
}

fn render_toolbar(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &mut WorkspaceState,
    show_traffic_lights: bool,
    t: &ThemeTokens,
) {
    f.render_widget(Block::default().style(Style::default().bg(t.chrome)), area);
    // Reserve 1-col right margin inside toolbar so rightmost ` ⚙ ` pill NEVER clips.
    let inner = Rect::new(area.x, area.y, area.width.saturating_sub(1), 1);
    let snap = super::transfers::compute_sync_progress(&state.bindings, &state.transfers);
    let active_n = snap.active_count;
    let xfer_lbl = if active_n > 0 {
        let dir = snap.active_badge().text();
        match snap.overall_pct {
            Some(pct) => format!("{dir} · {pct}%"),
            None => dir,
        }
    } else {
        String::new()
    };
    let xfer_w = if active_n > 0 {
        MacButton::width(&xfer_lbl, ButtonVariant::Tinted)
    } else {
        0
    };
    let search_w = if inner.width >= 92 {
        30
    } else if inner.width >= 72 {
        20
    } else if inner.width >= 54 {
        11
    } else {
        0
    };
    let traffic_w = if show_traffic_lights { 7_u16 } else { 0 };
    if ws.scope == WorkspaceScope::LiveSync {
        let all_paused = state.all_paused();
        let can_pause =
            all_paused || snap.active_count > 0 || snap.queued_count > 0 || snap.pending_count > 0;
        let pause_lbl = if all_paused {
            "Resume All"
        } else {
            "Pause All"
        };
        let pause_variant = if all_paused {
            ButtonVariant::Tinted
        } else if can_pause {
            ButtonVariant::Secondary
        } else {
            ButtonVariant::Disabled
        };
        let clear_variant = if state.transfers.completed.is_empty() {
            ButtonVariant::Disabled
        } else {
            ButtonVariant::Secondary
        };
        let sync_w = MacButton::width("Sync All", ButtonVariant::Secondary);
        let pause_w = MacButton::width(pause_lbl, pause_variant);
        let clear_w = MacButton::width("Clear Done", clear_variant);
        let lcols = Layout::horizontal([
            C::Length(traffic_w),
            C::Length(3),
            C::Length(3),
            C::Min(6),
            C::Length(sync_w),
            C::Length(1),
            C::Length(pause_w),
            C::Length(1),
            C::Length(clear_w),
        ])
        .split(inner);
        MacButton::render_frame(
            f,
            lcols[1],
            "‹",
            ButtonVariant::Ghost,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        MacButton::render_frame(
            f,
            lcols[2],
            "›",
            ButtonVariant::Ghost,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        ws.hitmap.push(lcols[1], HomeHitTarget::NavBack);
        ws.hitmap.push(lcols[2], HomeHitTarget::NavForward);
        f.render_widget(
            Paragraph::new(Line::styled(
                "Live Sync",
                Style::default()
                    .fg(t.text)
                    .bg(t.chrome)
                    .add_modifier(Modifier::BOLD),
            )),
            lcols[3],
        );
        MacButton::render_frame(
            f,
            lcols[4],
            "Sync All",
            ButtonVariant::Secondary,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        MacButton::render_frame(
            f,
            lcols[6],
            pause_lbl,
            pause_variant,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        MacButton::render_frame(
            f,
            lcols[8],
            "Clear Done",
            clear_variant,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        ws.hitmap.push(lcols[4], HomeHitTarget::LiveSyncAllBtn);
        if can_pause {
            ws.hitmap.push(lcols[6], HomeHitTarget::LiveSyncPauseAllBtn);
        }
        if !state.transfers.completed.is_empty() {
            ws.hitmap
                .push(lcols[8], HomeHitTarget::LiveSyncClearDoneBtn);
        }
        return;
    }

    let add_w = MacButton::width("+ Sync", ButtonVariant::Primary);
    let cols = Layout::horizontal([
        C::Length(traffic_w),
        C::Length(3), // ‹
        C::Length(3), // ›
        C::Min(6),    // Title
        C::Length(search_w),
        C::Length(u16::from(search_w > 0)),
        C::Length(xfer_w),
        C::Length(u16::from(xfer_w > 0)),
        C::Length(add_w), //   + Sync
        C::Length(1),
        C::Length(3), //  ◨
        C::Length(1),
        C::Length(3), //  ⚙
    ])
    .split(inner);

    if show_traffic_lights {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled("●", Style::default().fg(TRAFFIC_RED).bg(t.chrome)),
                Span::raw(" "),
                Span::styled("●", Style::default().fg(TRAFFIC_AMBER).bg(t.chrome)),
                Span::raw(" "),
                Span::styled("●", Style::default().fg(TRAFFIC_GREEN).bg(t.chrome)),
            ])),
            cols[0],
        );
        ws.hitmap.push(
            Rect::new(cols[0].x, cols[0].y, 3, 1),
            HomeHitTarget::QuitDot,
        );
    }

    let back_state = if ws.hitmap.is_hovered(HomeHitTarget::NavBack) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    let fwd_state = if ws.hitmap.is_hovered(HomeHitTarget::NavForward) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        cols[1],
        "‹",
        ButtonVariant::Ghost,
        back_state,
        t.chrome,
        t,
    );
    MacButton::render_frame(
        f,
        cols[2],
        "›",
        ButtonVariant::Ghost,
        fwd_state,
        t.chrome,
        t,
    );
    ws.hitmap.push(cols[1], HomeHitTarget::NavBack);
    ws.hitmap.push(cols[2], HomeHitTarget::NavForward);

    let title = match ws.scope {
        WorkspaceScope::Home => "Home".to_owned(),
        WorkspaceScope::AllFiles => "All Files".to_owned(),
        WorkspaceScope::Recent => "Recent".to_owned(),
        WorkspaceScope::LiveSync => "Live Sync".to_owned(),
        WorkspaceScope::Skipped => "Skipped".to_owned(),
        WorkspaceScope::Folder(bid) => state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id == bid)
            .map_or_else(
                || "Folder".to_owned(),
                |b| leaf_folder_name(b.binding.local_root.as_deref()),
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
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&title, usize::from(cols[3].width)),
            Style::default()
                .fg(t.text)
                .bg(t.chrome)
                .add_modifier(Modifier::BOLD),
        )),
        cols[3],
    );

    if search_w > 0 {
        let lbl = if search_w >= 28 {
            " ⌕ Search files…   Ctrl+K "
        } else if search_w >= 18 {
            " ⌕ Search…   Ctrl+K"
        } else {
            " ⌕ Search…"
        };
        let fg = if ws.hitmap.is_hovered(HomeHitTarget::SearchPill) {
            t.text
        } else {
            t.muted
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(lbl, usize::from(cols[4].width)),
                Style::default().fg(fg).bg(t.input_bg),
            )),
            cols[4],
        );
        ws.hitmap.push(cols[4], HomeHitTarget::SearchPill);
    }

    if active_n > 0 {
        let xfer_state = if ws.hitmap.is_hovered(HomeHitTarget::TransfersBtn) {
            ButtonState::Hovered
        } else {
            ButtonState::Normal
        };
        MacButton::render_frame(
            f,
            cols[6],
            &xfer_lbl,
            ButtonVariant::Tinted,
            xfer_state,
            t.chrome,
            t,
        );
        ws.hitmap.push(cols[6], HomeHitTarget::TransfersBtn);
    }

    let add_state = if ws.hitmap.is_hovered(HomeHitTarget::AddSyncBtn) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        cols[8],
        "+ Sync",
        ButtonVariant::Primary,
        add_state,
        t.chrome,
        t,
    );
    ws.hitmap.push(cols[8], HomeHitTarget::AddSyncBtn);

    let insp_variant = if ws.inspector_open || ws.overlay == WorkspaceOverlay::InspectorSheet {
        ButtonVariant::Tinted
    } else {
        ButtonVariant::Ghost
    };
    let insp_state = if ws.hitmap.is_hovered(HomeHitTarget::InspectorBtn) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(f, cols[10], "◨", insp_variant, insp_state, t.chrome, t);
    ws.hitmap.push(cols[10], HomeHitTarget::InspectorBtn);

    let set_state = if ws.hitmap.is_hovered(HomeHitTarget::SettingsBtn) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        cols[12],
        "⚙",
        ButtonVariant::Ghost,
        set_state,
        t.chrome,
        t,
    );
    ws.hitmap.push(cols[12], HomeHitTarget::SettingsBtn);
}

fn render_file_stage(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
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
    let hovered_col = match ws.hitmap.hovered {
        Some(HomeHitTarget::SortHeader(c)) => Some(c),
        _ => None,
    };
    let header = file_table_header(
        area.width,
        channel_mode,
        ws.sort_col,
        ws.sort_desc,
        hovered_col,
        t,
    );
    let open_path = ws
        .active_opening_path(std::time::Instant::now())
        .map(std::path::Path::to_path_buf);
    let adapter = FileTableAdapter {
        rows,
        transfers: &state.transfers.active,
        stage_width: area.width,
        channel_mode,
        focused,
        hovered_row: ws.hovered_row,
        pressed_row: ws.pressed_row,
        opening_path: open_path.as_deref(),
        now_unix,
        theme: t,
    };
    // GOTCHA: pass matching `focus_style` so `rat-ftable` never calls `revert_style`.
    let tbl = Table::default()
        .data(adapter)
        .header(header)
        .widths(widths)
        .column_spacing(FILE_TABLE_COL_SPACING)
        .style(Style::default().bg(t.surface).fg(t.text))
        .select_row_style(Some(sel_styles.base))
        .focus_style(Some(sel_styles.base));
    f.render_stateful_widget(tbl, area, &mut ws.table_state);
    for (kind, rect) in file_table_column_rects(area, channel_mode) {
        let kind: FileSortColumn = kind;
        ws.hitmap.push(rect, HomeHitTarget::SortHeader(kind));
    }
    for (i, r) in ws.table_state.row_areas.iter().enumerate() {
        ws.hitmap.push(
            *r,
            HomeHitTarget::FileRow(ws.table_state.vscroll.offset() + i),
        );
    }
}

fn render_inspector_pane(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: Option<&FileRow>,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    let inner = Rect::new(
        area.x.saturating_add(2),
        area.y,
        area.width.saturating_sub(4),
        area.height,
    );
    let close_rect = Rect::new(area.right().saturating_sub(4), area.y, 3, 1);
    let mut lines = Vec::new();
    let max_w = usize::from(inner.width);
    if let Some(r) = selected {
        lines.push(Line::styled(
            truncate_filename(&r.name, max_w.saturating_sub(4)),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            truncate_end(
                &format!("{} · {}", HumanBytes(r.size), r.primary_channel_title),
                max_w,
            ),
            t.muted_style(),
        ));
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "INFORMATION",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            truncate_end(&format!("Size       {}", HumanBytes(r.size)), max_w),
            Style::default().fg(t.sub),
        ));
        let local_copy = if r.status == FileStatusKind::Cloud {
            super::policy_labels::storage_mode_pill(tgtrunk_model::SyncMode::OnDemand)
        } else {
            "On this device"
        };
        lines.push(Line::styled(
            truncate_end(&format!("Local Copy {local_copy}"), max_w),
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
            let mode = super::policy_labels::storage_mode_pill(b.binding.sync_mode);
            let del = super::policy_labels::delete_policy_pill(b.binding.delete_policy);
            let del_fg = if b.binding.delete_policy == DeletePolicy::Mirror {
                t.warn
            } else {
                t.muted
            };
            lines.push(Line::styled(
                truncate_end(&format!("✓ # {}", b.channel_title), max_w),
                Style::default().fg(t.text),
            ));
            let del_line = if display_width(&format!("  {mode} · {del}")) <= max_w {
                Line::from(vec![
                    Span::styled(format!("  {mode} · "), t.muted_style()),
                    Span::styled(del, Style::default().fg(del_fg)),
                ])
            } else {
                Line::styled(del, Style::default().fg(del_fg))
            };
            lines.push(del_line);
        }
        lines.push(Line::raw(""));
        let tech_y = inner.y.saturating_add(lines.len() as u16);
        ws.hitmap.push(
            Rect::new(inner.x, tech_y, inner.width, 1),
            HomeHitTarget::InspectorTechToggle,
        );
        if ws.technical_expanded {
            lines.push(Line::styled("▾ Technical Info", Style::default().fg(t.sub)));
            if let Some(sha) = &r.sha256 {
                lines.push(Line::styled(
                    truncate_end(sha.as_str(), max_w),
                    t.muted_style(),
                ));
            }
        } else {
            lines.push(Line::styled("▸ Technical Info", t.muted_style()));
        }
    } else {
        lines.push(Line::styled("Select a file to inspect", t.muted_style()));
    }
    f.render_widget(Paragraph::new(lines), inner);
    MacButton::render_frame(
        f,
        close_rect,
        "×",
        ButtonVariant::Ghost,
        if ws.hitmap.is_hovered(HomeHitTarget::InspectorClose) {
            ButtonState::Hovered
        } else {
            ButtonState::Normal
        },
        t.surface,
        t,
    );
    ws.hitmap.push(close_rect, HomeHitTarget::InspectorClose);
}

fn render_empty_state(f: &mut Frame<'_>, area: Rect, ws: &mut WorkspaceState, t: &ThemeTokens) {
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
    ];
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center),
        Rect::new(
            area.x,
            mid_y.saturating_sub(2),
            area.width,
            3.min(area.height),
        ),
    );
    let btn_w = 25_u16.min(area.width);
    let btn = Rect::new(
        area.x + (area.width.saturating_sub(btn_w)) / 2,
        mid_y.saturating_add(1),
        btn_w,
        1,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "  + Add Your First Folder  ",
            Style::default()
                .bg(t.btn_bg)
                .fg(t.btn_fg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        btn,
    );
    ws.hitmap.push(btn, HomeHitTarget::OverviewAddFolder);
}

fn render_footer(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    rows: &[FileRow],
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    let bytes: u64 = rows.iter().map(|r| r.size).sum();
    let snap = super::transfers::compute_sync_progress(&state.bindings, &state.transfers);
    let (status_lbl, s_color) = match state.connection_status() {
        ConnectionStatus::Connecting => ("Connecting…".to_owned(), t.muted),
        ConnectionStatus::Syncing { .. } => {
            let dir_suffix = if snap.has_downloading {
                if snap.active_uploads > 0 {
                    format!(" · ↑ {}  ↓ {}", snap.active_uploads, snap.active_downloads)
                } else {
                    format!(" · ↓ {}", snap.active_downloads)
                }
            } else {
                String::new()
            };
            let lbl = match (snap.overall_pct, snap.pending_count) {
                (Some(pct), p) if p > 0 => format!("Syncing {pct}%{dir_suffix} · {p} left"),
                (Some(pct), _) => format!("Syncing {pct}%{dir_suffix}"),
                (None, p) if p > 0 => format!("Syncing{dir_suffix} · {p} left"),
                _ => format!("Syncing{dir_suffix}"),
            };
            (lbl, t.accent)
        }
        ConnectionStatus::Synced => ("Synced".to_owned(), t.ok),
        ConnectionStatus::Offline { .. } => ("Offline".to_owned(), t.warn),
    };
    let right_msg = format!(
        "{} · {} · {} ",
        pluralize(state.bindings.len(), "folder", "folders"),
        pluralize(rows.len(), "item", "items"),
        HumanBytes(bytes)
    );
    let rw = display_width(&right_msg) as u16;
    let pill_bg = if ws.hitmap.is_hovered(HomeHitTarget::StatusSyncPill) {
        t.btn_secondary_bg
    } else {
        t.chrome
    };
    f.render_widget(Block::default().style(Style::default().bg(t.chrome)), area);
    let cols = Layout::horizontal([C::Min(14), C::Length(rw.min(area.width))]).split(area);
    let mut left_spans = vec![Span::styled(" ", Style::default().bg(pill_bg))];
    left_spans.extend(brand::lockup_spans(t));
    left_spans.push(Span::styled(
        "  ● ",
        Style::default().fg(s_color).bg(pill_bg),
    ));
    left_spans.push(Span::styled(
        status_lbl,
        Style::default().fg(s_color).bg(pill_bg),
    ));
    f.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(pill_bg)),
        cols[0],
    );
    ws.hitmap.push(cols[0], HomeHitTarget::StatusSyncPill);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&right_msg, usize::from(cols[1].width)),
            t.muted_style(),
        ))
        .alignment(Alignment::Right)
        .style(Style::default().bg(t.chrome)),
        cols[1],
    );
}

fn direction_badge_spans(badge: DirectionBadge, t: &ThemeTokens) -> Vec<Span<'static>> {
    match badge {
        DirectionBadge::Neutral(n) => {
            vec![Span::styled(n.to_string(), Style::default().fg(t.muted))]
        }
        DirectionBadge::Upload(u) => vec![Span::styled(
            format!("↑ {u}"),
            Style::default().fg(t.accent_hover),
        )],
        DirectionBadge::Download(d) => {
            vec![Span::styled(format!("↓ {d}"), Style::default().fg(t.ok))]
        }
        DirectionBadge::Both { uploads, downloads } => vec![
            Span::styled(format!("↑{uploads}"), Style::default().fg(t.accent_hover)),
            Span::raw(" "),
            Span::styled(format!("↓{downloads}"), Style::default().fg(t.ok)),
        ],
    }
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
