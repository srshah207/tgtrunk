//! GOAL: Floating macOS overlays for Home Workspace (Transfers, Context Menu, Shortcuts, Inspector, Confirm).
//! FLOW: `workspace_render` dispatches active `WorkspaceOverlay` -> `mac_primitives::render_mac_sheet_frame`.
//! INVARIANT: Every overlay pushes `Backdrop` first and target hit rects last so clicks dismiss or act cleanly.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tgtrunk_model::BindingId;

use super::home_hitmap::{HomeHitMap, HomeHitTarget};
use super::mac_primitives::render_mac_sheet_frame;
use super::state::{AppState, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::{render_progress_track, truncate_text};

pub const CONTEXT_MENU_ITEMS: [&str; 7] = [
    "Quick Look            Space",
    "Open Locally          Enter",
    "Reveal in Explorer    Ctrl+O",
    "Sync Now              R",
    "Copy Path             Ctrl+C",
    "Settings…",
    "Remove from Sync…     Del",
];

pub fn render_transfers_popover(
    f: &mut Frame<'_>,
    bounds: Rect,
    state: &AppState,
    hitmap: &mut HomeHitMap,
    t: &ThemeTokens,
) {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(4).clamp(36, 52);
    let h = bounds.height.saturating_sub(4).clamp(10, 16);
    let rect = Rect::new(
        bounds.right().saturating_sub(w + 2),
        bounds.y.saturating_add(2),
        w,
        h,
    );
    hitmap.modal_area = rect;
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

pub fn render_context_menu(
    f: &mut Frame<'_>,
    bounds: Rect,
    sel: usize,
    anchor: Option<(u16, u16)>,
    hitmap: &mut HomeHitMap,
    t: &ThemeTokens,
) {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = 34_u16.min(bounds.width.saturating_sub(4));
    let h = (CONTEXT_MENU_ITEMS.len() as u16 + 3).min(bounds.height.saturating_sub(2));
    let rect = match anchor {
        Some((ax, ay)) => Rect::new(
            ax.min(bounds.right().saturating_sub(w + 1)),
            ay.min(bounds.bottom().saturating_sub(h + 1)),
            w,
            h,
        ),
        None => centered(bounds, w, h),
    };
    hitmap.modal_area = rect;
    let inner = render_mac_sheet_frame(f, rect, bounds, t, "Actions");
    for (i, lbl) in CONTEXT_MENU_ITEMS.iter().enumerate() {
        let y = inner.y.saturating_add(i as u16);
        if y >= inner.bottom() {
            break;
        }
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let is_sel = i == sel || hitmap.is_hovered(HomeHitTarget::ContextMenuItem(i));
        let danger = i == CONTEXT_MENU_ITEMS.len() - 1;
        let fg = if danger {
            t.danger
        } else if is_sel {
            t.text
        } else {
            t.sub
        };
        let bg = if is_sel { t.active_pill_bg } else { t.surface };
        f.render_widget(
            Paragraph::new(Line::styled(
                format!(" {lbl}"),
                Style::default().fg(fg).bg(bg),
            ))
            .style(Style::default().bg(bg)),
            row_rect,
        );
        hitmap.push(row_rect, HomeHitTarget::ContextMenuItem(i));
    }
}

pub fn render_shortcuts_hud(
    f: &mut Frame<'_>,
    bounds: Rect,
    hitmap: &mut HomeHitMap,
    t: &ThemeTokens,
) {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(6).clamp(40, 62);
    let h = 11_u16.min(bounds.height.saturating_sub(2));
    let rect = centered(bounds, w, h);
    hitmap.modal_area = rect;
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
    selected: Option<&FileRow>,
    tech_open: bool,
    hitmap: &mut HomeHitMap,
    t: &ThemeTokens,
) {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(6).clamp(36, 52);
    let h = 14_u16.min(bounds.height.saturating_sub(2));
    let rect = centered(bounds, w, h);
    hitmap.modal_area = rect;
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

pub fn render_confirm_remove(
    f: &mut Frame<'_>,
    bounds: Rect,
    binding_id: BindingId,
    state: &AppState,
    hitmap: &mut HomeHitMap,
    t: &ThemeTokens,
) {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(6).clamp(40, 56);
    let h = 9_u16.min(bounds.height.saturating_sub(2));
    let rect = centered(bounds, w, h);
    hitmap.modal_area = rect;
    let inner = render_mac_sheet_frame(f, rect, bounds, t, "Remove Folder from Sync?");
    let label = state
        .bindings
        .iter()
        .find(|b| b.binding.binding_id == binding_id)
        .map_or("this folder".to_owned(), |b| {
            crate::display_binding_root(b.binding.local_root.as_deref())
        });
    let rows = Layout::vertical([C::Min(2), C::Length(1)]).split(inner);
    f.render_widget(
        Paragraph::new(vec![
            Line::styled(
                truncate_text(
                    &format!("Stop syncing {label}?"),
                    usize::from(rows[0].width),
                ),
                t.text_style(),
            ),
            Line::styled("Files stay safe on disk and in Telegram.", t.muted_style()),
        ]),
        rows[0],
    );
    let btns = Layout::horizontal([C::Fill(1), C::Length(10), C::Length(12)])
        .spacing(1)
        .split(rows[1]);
    f.render_widget(
        Paragraph::new(Line::styled(
            " Cancel ",
            Style::default()
                .fg(t.text)
                .bg(t.btn_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        btns[1],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            " Remove ",
            Style::default().fg(t.danger).bg(t.keycap_bg),
        ))
        .alignment(Alignment::Center),
        btns[2],
    );
    hitmap.push(btns[1], HomeHitTarget::ConfirmRemoveCancel);
    hitmap.push(btns[2], HomeHitTarget::ConfirmRemoveConfirm(binding_id));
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
