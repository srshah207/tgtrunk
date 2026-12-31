//! GOAL: Floating macOS overlays for Home Workspace on unified `MacSheet` chrome and `MacButton`.
//! FLOW: `workspace_render` renders active `WorkspaceOverlay` -> returns `ModalChromeHitbox` for `ModalHost`.
//! INVARIANT: Zero fake traffic lights, zero patchy dark boxes, zero clipped buttons or SHA-256 leaks.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tgtrunk_model::BindingId;

use super::home_hitmap::{HomeHitMap, HomeHitTarget};
use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::mac_sheet::{self, ModalChromeHitbox};
use super::state::{AppState, FileRow, FileStatusKind};
use super::text_fit::{truncate_end, truncate_filename, truncate_middle};
use super::theme::ThemeTokens;
use super::widgets::render_progress_track;

/// Returns `(action_id, label)` entries tailored to file vs folder context menus and host OS.
pub fn context_menu_items(is_folder: bool) -> Vec<(usize, String)> {
    let reveal_lbl = format!(
        "{:<21} Ctrl+O",
        format!(
            "Reveal in {}",
            super::folder_picker_port::os_file_manager_name()
        )
    );
    if is_folder {
        vec![
            (1, "Open Folder           Enter".to_owned()),
            (3, "Sync Now              R".to_owned()),
            (5, "Free Up Local Space".to_owned()),
            (6, "Settings…".to_owned()),
            (7, "Remove from Sync…     Del".to_owned()),
        ]
    } else {
        vec![
            (0, "Quick Look            Space".to_owned()),
            (1, "Open Locally          Enter".to_owned()),
            (2, reveal_lbl),
            (3, "Sync Now              R".to_owned()),
            (4, "Copy Path             Ctrl+C".to_owned()),
            (5, "Free Up Local Space".to_owned()),
            (6, "Settings…".to_owned()),
            (7, "Remove from Sync…     Del".to_owned()),
        ]
    }
}

pub fn render_transfers_popover(
    f: &mut Frame<'_>,
    bounds: Rect,
    state: &AppState,
    hitmap: &mut HomeHitMap,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(4).clamp(36, 54);
    let h = bounds.height.saturating_sub(4).clamp(10, 16);
    let rect = Rect::new(
        bounds.right().saturating_sub(w + 2),
        bounds.y.saturating_add(2),
        w,
        h,
    );
    let (inner, chrome) = mac_sheet::render_chrome(f, rect, bounds, t, "Transfers", close_hovered);
    hitmap.modal_area = chrome.outer;
    let in_prog = state.transfers.in_progress_items();
    let mut lines = vec![Line::styled(
        format!("ACTIVE ({})", in_prog.len()),
        Style::default()
            .fg(t.muted)
            .bg(t.sheet_bg)
            .add_modifier(Modifier::BOLD),
    )];
    for xfer in in_prog.iter().take(4) {
        let glyph = match xfer.phase {
            super::transfers::TransferPhase::Paused => "⏸",
            super::transfers::TransferPhase::Hashing => "…",
            super::transfers::TransferPhase::Downloading => "↓",
            _ => "↑",
        };
        lines.push(Line::styled(
            truncate_end(
                &format!("{glyph} {}  →  # {}", xfer.file_name, xfer.channel_title),
                usize::from(inner.width),
            ),
            Style::default().fg(t.text).bg(t.sheet_bg),
        ));
        let mut bar = vec![Span::styled("  ", Style::default().bg(t.sheet_bg))];
        bar.extend(render_progress_track(xfer.ratio(), 18, t));
        bar.push(Span::styled(
            format!(
                "  {}/{}",
                HumanBytes(xfer.bytes_done),
                HumanBytes(xfer.bytes_total)
            ),
            Style::default().fg(t.muted).bg(t.sheet_bg),
        ));
        lines.push(Line::from(bar));
    }
    if in_prog.is_empty() {
        lines.push(Line::styled(
            "  No active transfers",
            Style::default().fg(t.muted).bg(t.sheet_bg),
        ));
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
            Style::default()
                .fg(t.warn)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    f.render_widget(Paragraph::new(lines), inner);
    chrome
}

#[allow(clippy::too_many_arguments)]
pub fn render_context_menu(
    f: &mut Frame<'_>,
    bounds: Rect,
    sel: usize,
    anchor: Option<(u16, u16)>,
    is_folder: bool,
    hitmap: &mut HomeHitMap,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    let items = context_menu_items(is_folder);
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = 38_u16.min(bounds.width.saturating_sub(4));
    let h = (items.len() as u16 + 4).min(bounds.height.saturating_sub(2));
    let rect = match anchor {
        Some((ax, ay)) => Rect::new(
            ax.min(bounds.right().saturating_sub(w + 1)),
            ay.min(bounds.bottom().saturating_sub(h + 1)),
            w,
            h,
        ),
        None => mac_sheet::centered_rect(bounds, w, h),
    };
    let (inner, chrome) = mac_sheet::render_chrome(f, rect, bounds, t, "Actions", close_hovered);
    hitmap.modal_area = chrome.outer;
    for (pos, (action_id, lbl)) in items.iter().enumerate() {
        let y = inner.y.saturating_add(pos as u16);
        if y >= inner.bottom() {
            break;
        }
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let is_sel = pos == sel || hitmap.is_hovered(HomeHitTarget::ContextMenuItem(*action_id));
        let danger = *action_id == 7;
        let bg = if is_sel { t.btn_bg } else { t.sheet_bg };
        let fg = if is_sel {
            t.btn_fg
        } else if danger {
            t.danger
        } else {
            t.text
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(&format!(" {lbl}"), usize::from(row_rect.width)),
                Style::default().fg(fg).bg(bg),
            ))
            .style(Style::default().bg(bg)),
            row_rect,
        );
        hitmap.push(row_rect, HomeHitTarget::ContextMenuItem(*action_id));
    }
    chrome
}

pub fn render_shortcuts_hud(
    f: &mut Frame<'_>,
    bounds: Rect,
    hitmap: &mut HomeHitMap,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(6).clamp(40, 62);
    let h = 11_u16.min(bounds.height.saturating_sub(2));
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let (inner, chrome) =
        mac_sheet::render_chrome(f, rect, bounds, t, "Keyboard Shortcuts", close_hovered);
    hitmap.modal_area = chrome.outer;
    let lines = vec![
        Line::styled(
            "Ctrl+K   Spotlight Search      Space   Quick Look",
            Style::default().fg(t.text).bg(t.sheet_bg),
        ),
        Line::styled(
            "Ctrl+B   Toggle Sidebar        Ctrl+I  Inspector",
            Style::default().fg(t.text).bg(t.sheet_bg),
        ),
        Line::styled(
            "Ctrl+T   Live Sync View        Ctrl+,  Settings",
            Style::default().fg(t.text).bg(t.sheet_bg),
        ),
        Line::styled(
            "m / .    Context Menu          R       Sync Now",
            Style::default().fg(t.text).bg(t.sheet_bg),
        ),
        Line::styled(
            "Ctrl+C   Copy Path (file)      Ctrl+Q  Quit",
            Style::default().fg(t.text).bg(t.sheet_bg),
        ),
        Line::styled(
            "a        Add Sync Folder       Esc     Close",
            Style::default().fg(t.muted).bg(t.sheet_bg),
        ),
    ];
    f.render_widget(Paragraph::new(lines), inner);
    chrome
}

pub fn render_inspector_sheet(
    f: &mut Frame<'_>,
    bounds: Rect,
    selected: Option<&FileRow>,
    tech_open: bool,
    hitmap: &mut HomeHitMap,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(6).clamp(36, 54);
    let h = 14_u16.min(bounds.height.saturating_sub(2));
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let title = selected.map_or_else(
        || "Inspector".to_owned(),
        |r| truncate_filename(&r.name, usize::from(w.saturating_sub(14))),
    );
    let (inner, chrome) = mac_sheet::render_chrome(f, rect, bounds, t, &title, close_hovered);
    hitmap.modal_area = chrome.outer;
    let mut lines = Vec::new();
    if let Some(r) = selected {
        lines.push(Line::styled(
            format!("Size: {}", HumanBytes(r.size)),
            Style::default().fg(t.text).bg(t.sheet_bg),
        ));
        lines.push(Line::styled(
            truncate_end(
                &format!("Channel: # {}", r.primary_channel_title),
                usize::from(inner.width),
            ),
            Style::default().fg(t.sub).bg(t.sheet_bg),
        ));
        if tech_open && let Some(sha) = &r.sha256 {
            lines.push(Line::styled(
                truncate_end(sha.as_str(), usize::from(inner.width)),
                Style::default().fg(t.muted).bg(t.sheet_bg),
            ));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
    chrome
}

pub fn render_confirm_remove(
    f: &mut Frame<'_>,
    bounds: Rect,
    binding_id: BindingId,
    state: &AppState,
    hitmap: &mut HomeHitMap,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    hitmap.push(bounds, HomeHitTarget::Backdrop);
    let w = bounds.width.saturating_sub(6).clamp(40, 56);
    let h = 9_u16.min(bounds.height.saturating_sub(2));
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let (inner, mut chrome) = mac_sheet::render_chrome(
        f,
        rect,
        bounds,
        t,
        "Remove Folder from Sync?",
        close_hovered,
    );
    hitmap.modal_area = chrome.outer;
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
                format!(
                    "Stop syncing {}?",
                    truncate_middle(&label, usize::from(rows[0].width).saturating_sub(14))
                ),
                Style::default().fg(t.text).bg(t.sheet_bg),
            ),
            Line::styled(
                "Files stay safe on disk and in Telegram.",
                Style::default().fg(t.muted).bg(t.sheet_bg),
            ),
        ]),
        rows[0],
    );
    let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
    let remove_w = MacButton::width("Remove", ButtonVariant::Destructive);
    let btns = Layout::horizontal([C::Fill(1), C::Length(cancel_w), C::Length(remove_w)])
        .spacing(1)
        .split(rows[1]);
    MacButton::render_frame(
        f,
        btns[1],
        "Cancel",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        btns[2],
        "Remove",
        ButtonVariant::Destructive,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = btns[1];
    hitmap.push(btns[1], HomeHitTarget::ConfirmRemoveCancel);
    hitmap.push(btns[2], HomeHitTarget::ConfirmRemoveConfirm(binding_id));
    chrome
}
