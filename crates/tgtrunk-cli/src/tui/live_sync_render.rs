//! GOAL: Dedicated full-screen `Live Sync` page with `LineGauge`, MB/s, ETA, and real queue controls.
//! FLOW: `workspace_render` (when `WorkspaceScope::LiveSync`) -> KPIs | In Progress | Queued | Done | Issues.
//! INVARIANT: Uses `MacCard`, `MacButton`, and `ratatui::widgets::LineGauge`; zero `U+26A0` or raw IDs.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{LineGauge, Paragraph};

use super::home_hitmap::HomeHitTarget;
use super::mac_card::MacCard;
use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::state::{AppState, ConnectionStatus};
use super::text_fit::truncate_end;
use super::theme::ThemeTokens;
use super::transfers::{
    ActiveTransfer, TransferDirection, TransferPhase, compute_sync_progress, format_eta,
    format_speed,
};
use super::widgets::pluralize;
use super::workspace::WorkspaceState;

pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    if area.height < 6 || area.width < 32 {
        return;
    }
    let pad = if area.width >= 60 { 2 } else { 1 };
    let inner = Rect::new(
        area.x.saturating_add(pad),
        area.y.saturating_add(u16::from(area.height >= 18)),
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(u16::from(area.height >= 18)),
    );
    let mut y = inner.y.saturating_sub(ws.live_sync_scroll.min(40) as u16);

    // 3 KPI summary cards matching Home Overview geometry.
    let kpi_h = if inner.width >= 54 && area.height >= 14 {
        5
    } else {
        4
    };
    if y.saturating_add(kpi_h) > area.y && y < inner.bottom() {
        render_kpi_row(f, Rect::new(inner.x, y, inner.width, kpi_h), state, t);
    }
    y = y.saturating_add(kpi_h + 1);

    let in_progress = state.transfers.in_progress_items();
    let queued = state.transfers.queued_items();
    let completed = &state.transfers.completed;
    let issues = &state.transfers.issues;
    let snap = compute_sync_progress(&state.bindings, &state.transfers);

    // Zero-Contradiction Guard: NEVER render "All folders are up to date" while pending > 0.
    if in_progress.is_empty() && queued.is_empty() && issues.is_empty() && completed.is_empty() {
        let fallback_area = Rect::new(inner.x, y, inner.width, inner.bottom().saturating_sub(y));
        if snap.pending_count > 0 || snap.any_in_flight {
            render_preparing_fallback(f, fallback_area, snap.pending_count, ws, t);
        } else {
            render_idle_state(f, fallback_area, ws, t);
        }
        return;
    }

    if !in_progress.is_empty() && y < inner.bottom().saturating_sub(4) {
        let n = in_progress.len() as u16;
        let card_h = (n * 3)
            .saturating_add(n.saturating_sub(1))
            .saturating_add(3)
            .min(inner.bottom().saturating_sub(y));
        let title = format!("IN PROGRESS ({})", in_progress.len());
        let body = MacCard::render(
            f,
            Rect::new(inner.x, y, inner.width, card_h),
            Some(&title),
            t,
        );
        let mut ry = body.y;
        for (idx, item) in in_progress.iter().enumerate() {
            let needed = if idx > 0 { 4 } else { 3 };
            if ry.saturating_add(needed) > body.bottom() {
                break;
            }
            if idx > 0 {
                MacCard::row_divider(f, Rect::new(body.x, ry, body.width, 1), t);
                ry += 1;
            }
            render_progress_item(f, Rect::new(body.x, ry, body.width, 3), idx, item, ws, t);
            ry += 3;
        }
        y = y.saturating_add(card_h + 1);
    }

    if !queued.is_empty() && y < inner.bottom().saturating_sub(3) {
        let visible = queued.len().min(5);
        let card_h = (visible as u16)
            .saturating_add(3)
            .min(inner.bottom().saturating_sub(y));
        let title = format!("QUEUED ({})", queued.len());
        let body = MacCard::render(
            f,
            Rect::new(inner.x, y, inner.width, card_h),
            Some(&title),
            t,
        );
        for (i, item) in queued.iter().take(visible).enumerate() {
            let ry = body.y + i as u16;
            if ry >= body.bottom() {
                break;
            }
            let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
            let cols = Layout::horizontal([C::Min(10), C::Length(1), C::Length(cancel_w)])
                .split(Rect::new(body.x, ry, body.width, 1));
            let state_lbl = if item.phase == TransferPhase::Hashing {
                "Preparing…"
            } else {
                "Queued"
            };
            let (dir_glyph, dir_fg) = if item.direction == TransferDirection::Upload {
                ("↑", t.accent_hover)
            } else {
                ("↓", t.ok)
            };
            let rest = format!(
                " {}   {} · {state_lbl}",
                item.file_name,
                HumanBytes(item.bytes_total)
            );
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    ratatui::text::Span::styled(
                        format!("  {dir_glyph}"),
                        Style::default().fg(dir_fg).bg(t.card_bg),
                    ),
                    ratatui::text::Span::styled(
                        truncate_end(&rest, usize::from(cols[0].width.saturating_sub(3))),
                        Style::default().fg(t.sub).bg(t.card_bg),
                    ),
                ])),
                cols[0],
            );
            MacButton::render_frame(
                f,
                cols[2],
                "Cancel",
                ButtonVariant::Secondary,
                ButtonState::Normal,
                t.card_bg,
                t,
            );
            ws.hitmap
                .push(cols[2], HomeHitTarget::TransferQueuedCancel(i));
        }
        y = y.saturating_add(card_h + 1);
    }

    if !completed.is_empty() && y < inner.bottom().saturating_sub(3) {
        let visible = completed.len().min(4);
        let card_h = (visible as u16)
            .saturating_add(3)
            .min(inner.bottom().saturating_sub(y));
        let title = format!("RECENTLY COMPLETED ({})", completed.len());
        let body = MacCard::render(
            f,
            Rect::new(inner.x, y, inner.width, card_h),
            Some(&title),
            t,
        );
        for (i, item) in completed.iter().take(visible).enumerate() {
            let ry = body.y + i as u16;
            if ry >= body.bottom() {
                break;
            }
            let open_w = MacButton::width("Open", ButtonVariant::Secondary);
            let cols = Layout::horizontal([C::Min(10), C::Length(1), C::Length(open_w)])
                .split(Rect::new(body.x, ry, body.width, 1));
            let line = format!(
                "✓ {}   {} · Done",
                item.file_name,
                HumanBytes(item.bytes_total)
            );
            f.render_widget(
                Paragraph::new(Line::styled(
                    truncate_end(&line, usize::from(cols[0].width)),
                    Style::default().fg(t.ok).bg(t.card_bg),
                )),
                cols[0],
            );
            MacButton::render_frame(
                f,
                cols[2],
                "Open",
                ButtonVariant::Secondary,
                ButtonState::Normal,
                t.card_bg,
                t,
            );
            ws.hitmap.push(cols[2], HomeHitTarget::TransferOpenDone(i));
        }
        y = y.saturating_add(card_h + 1);
    }

    if !issues.is_empty() && y < inner.bottom().saturating_sub(3) {
        let visible = issues.len().min(4);
        let card_h = (visible as u16)
            .saturating_add(3)
            .min(inner.bottom().saturating_sub(y));
        let title = format!("SKIPPED & ERRORS ({})", issues.len());
        let body = MacCard::render(
            f,
            Rect::new(inner.x, y, inner.width, card_h),
            Some(&title),
            t,
        );
        for (i, item) in issues.iter().take(visible).enumerate() {
            let ry = body.y + i as u16;
            if ry >= body.bottom() {
                break;
            }
            let retry_w = if item.phase == TransferPhase::Failed {
                MacButton::width("Retry", ButtonVariant::Secondary)
            } else {
                0
            };
            let cols = Layout::horizontal([C::Min(10), C::Length(1), C::Length(retry_w)])
                .split(Rect::new(body.x, ry, body.width, 1));
            let reason = item
                .error_reason
                .as_deref()
                .unwrap_or("Exceeds 2 GB Telegram limit");
            let fg = if item.phase == TransferPhase::Failed {
                t.danger
            } else {
                t.warn
            };
            f.render_widget(
                Paragraph::new(Line::styled(
                    truncate_end(
                        &format!("! {} · {reason}", item.file_name),
                        usize::from(cols[0].width),
                    ),
                    Style::default().fg(fg).bg(t.card_bg),
                )),
                cols[0],
            );
            if retry_w > 0 {
                MacButton::render_frame(
                    f,
                    cols[2],
                    "Retry",
                    ButtonVariant::Secondary,
                    ButtonState::Normal,
                    t.card_bg,
                    t,
                );
                ws.hitmap.push(cols[2], HomeHitTarget::TransferRetry(i));
            }
        }
    }
}

fn render_kpi_row(f: &mut Frame<'_>, area: Rect, state: &AppState, t: &ThemeTokens) {
    let cols = Layout::horizontal([C::Fill(1), C::Fill(1), C::Fill(1)])
        .spacing(2)
        .split(area);
    let snap = compute_sync_progress(&state.bindings, &state.transfers);
    let conn_lbl = match state.connection_status() {
        ConnectionStatus::Offline { .. } => ("● Offline", t.warn),
        ConnectionStatus::Connecting => ("● Connecting…", t.muted),
        _ => ("● Connected", t.ok),
    };
    let (speed_sub, speed_fg) = if snap.has_uploading && snap.has_downloading {
        ("↑↓ Syncing both ways", t.accent_hover)
    } else if snap.has_uploading {
        ("↑ Uploading to Telegram", t.accent_hover)
    } else if snap.has_downloading {
        ("↓ Downloading from Telegram", t.ok)
    } else if snap.has_hashing {
        ("Preparing files…", t.muted)
    } else if snap.pending_count > 0 || snap.any_in_flight {
        ("Queued for sync", t.muted)
    } else {
        ("Idle", t.muted)
    };
    let cards = [
        (
            "TRANSFER SPEED",
            format_speed(snap.speed_bps),
            speed_sub.to_owned(),
            speed_fg,
        ),
        (
            "ACTIVE QUEUE",
            format!(
                "{} active · {} queued",
                snap.active_count, snap.queued_count
            ),
            format!(
                "{} of {}",
                HumanBytes(snap.bytes_done),
                HumanBytes(snap.bytes_total)
            ),
            t.muted,
        ),
        (
            "SESSION STATUS",
            conn_lbl.0.to_owned(),
            format!(
                "{} · {}",
                pluralize(state.bindings.len(), "folder", "folders"),
                pluralize(state.transfers.issues.len(), "error", "errors")
            ),
            conn_lbl.1,
        ),
    ];
    for (i, (label, big, sub, sub_fg)) in cards.iter().enumerate() {
        let body = MacCard::render(f, cols[i], None, t);
        let max_w = usize::from(body.width);
        let mut lines = vec![Line::styled(
            truncate_end(label, max_w),
            Style::default()
                .fg(t.muted)
                .bg(t.card_bg)
                .add_modifier(Modifier::BOLD),
        )];
        if body.height >= 2 {
            lines.push(Line::styled(
                truncate_end(big, max_w),
                Style::default()
                    .fg(t.text)
                    .bg(t.card_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if body.height >= 3 {
            lines.push(Line::styled(
                truncate_end(sub, max_w),
                Style::default().fg(*sub_fg).bg(t.card_bg),
            ));
        }
        f.render_widget(Paragraph::new(lines), body);
    }
}

fn render_progress_item(
    f: &mut Frame<'_>,
    area: Rect,
    idx: usize,
    item: &ActiveTransfer,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    let rows = Layout::vertical([C::Length(1), C::Length(1), C::Length(1)]).split(area);
    let pause_lbl = if item.phase == TransferPhase::Paused {
        "Resume"
    } else {
        "Pause"
    };
    let pw = MacButton::width(pause_lbl, ButtonVariant::Secondary);
    let cw = MacButton::width("Cancel", ButtonVariant::Secondary);
    let top = Layout::horizontal([
        C::Min(10),
        C::Length(1),
        C::Length(pw),
        C::Length(1),
        C::Length(cw),
    ])
    .split(rows[0]);
    let (glyph, bar_color, route) = if item.direction == TransferDirection::Upload {
        (
            if item.phase == TransferPhase::Paused {
                "⏸"
            } else {
                "↑"
            },
            Color::Rgb(0x00, 0x71, 0xE3),
            format!("{} → # {}", item.folder_name, item.channel_title),
        )
    } else {
        (
            if item.phase == TransferPhase::Paused {
                "⏸"
            } else {
                "↓"
            },
            t.ok,
            format!("# {} → {}", item.channel_title, item.folder_name),
        )
    };
    let glyph_fg = if item.phase == TransferPhase::Paused {
        t.warn
    } else if item.direction == TransferDirection::Upload {
        t.accent_hover
    } else {
        t.ok
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            ratatui::text::Span::styled(
                format!("{glyph} "),
                Style::default()
                    .fg(glyph_fg)
                    .bg(t.card_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            ratatui::text::Span::styled(
                truncate_end(&item.file_name, usize::from(top[0].width.saturating_sub(2))),
                Style::default()
                    .fg(t.text)
                    .bg(t.card_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ])),
        top[0],
    );
    MacButton::render_frame(
        f,
        top[2],
        pause_lbl,
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.card_bg,
        t,
    );
    MacButton::render_frame(
        f,
        top[4],
        "Cancel",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.card_bg,
        t,
    );
    ws.hitmap
        .push(top[2], HomeHitTarget::TransferInProgPause(idx));
    ws.hitmap
        .push(top[4], HomeHitTarget::TransferInProgCancel(idx));

    let gauge_row = Layout::horizontal([C::Length(2), C::Min(8), C::Length(6)]).split(rows[1]);
    let gauge = LineGauge::default()
        .ratio(item.ratio())
        .filled_style(Style::default().fg(bar_color).bg(t.card_bg))
        .unfilled_style(Style::default().fg(t.divider).bg(t.card_bg))
        .label("");
    f.render_widget(gauge, gauge_row[1]);
    f.render_widget(
        Paragraph::new(Line::styled(
            format!("{:>3}%", item.pct()),
            Style::default()
                .fg(t.text)
                .bg(t.card_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Right),
        gauge_row[2],
    );

    let meta = if item.bytes_total > 0 && item.bytes_done >= item.bytes_total {
        let waiting_lbl = if item.direction == TransferDirection::Upload {
            "Finalizing on Telegram…"
        } else {
            "Verifying file…"
        };
        format!(
            "  {} / {} · {waiting_lbl} · {route}",
            HumanBytes(item.bytes_done),
            HumanBytes(item.bytes_total),
        )
    } else {
        format!(
            "  {} / {} · {} · {} · {route}",
            HumanBytes(item.bytes_done),
            HumanBytes(item.bytes_total),
            format_speed(item.speed_bps),
            format_eta(item.eta_secs),
        )
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&meta, usize::from(rows[2].width)),
            Style::default().fg(t.muted).bg(t.card_bg),
        )),
        rows[2],
    );
}

fn render_preparing_fallback(
    f: &mut Frame<'_>,
    area: Rect,
    pending_count: usize,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) {
    if area.height < 4 {
        return;
    }
    let mid = area.y + area.height / 2;
    let spinner = throbber_widgets_tui::Throbber::default()
        .throbber_style(Style::default().fg(t.accent_hover).bg(t.surface));
    let msg = if pending_count > 0 {
        format!(
            "Scanning and preparing {}…",
            pluralize(pending_count, "pending file", "pending files")
        )
    } else {
        "Scanning and preparing files…".to_owned()
    };
    let line_w = (msg.chars().count() as u16)
        .saturating_add(2)
        .min(area.width);
    let sx = area.x + area.width.saturating_sub(line_w) / 2;
    f.render_stateful_widget(
        spinner,
        Rect::new(sx, mid.saturating_sub(1), 2, 1),
        &mut ws.throbber,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&msg, usize::from(area.width.saturating_sub(2))),
            Style::default()
                .fg(t.text)
                .bg(t.surface)
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(
            sx.saturating_add(2),
            mid.saturating_sub(1),
            line_w.saturating_sub(2),
            1,
        ),
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "Byte progress and speed appear as soon as transfers start.",
            Style::default().fg(t.muted).bg(t.surface),
        ))
        .alignment(Alignment::Center),
        Rect::new(area.x, mid, area.width, 1),
    );
}

fn render_idle_state(f: &mut Frame<'_>, area: Rect, ws: &mut WorkspaceState, t: &ThemeTokens) {
    if area.height < 4 {
        return;
    }
    let mid = area.y + area.height / 2;
    f.render_widget(
        Paragraph::new(vec![
            Line::styled(
                "✓ All folders are up to date",
                Style::default()
                    .fg(t.ok)
                    .bg(t.surface)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                "Background sync watches every mapped folder automatically.",
                Style::default().fg(t.muted).bg(t.surface),
            ),
        ])
        .alignment(Alignment::Center),
        Rect::new(area.x, mid.saturating_sub(2), area.width, 2),
    );
    let bw = MacButton::width("Sync All Now", ButtonVariant::Primary);
    let btn = Rect::new(area.x + area.width.saturating_sub(bw) / 2, mid + 1, bw, 1);
    MacButton::render_frame(
        f,
        btn,
        "Sync All Now",
        ButtonVariant::Primary,
        ButtonState::Normal,
        t.surface,
        t,
    );
    ws.hitmap.push(btn, HomeHitTarget::LiveSyncAllBtn);
}
