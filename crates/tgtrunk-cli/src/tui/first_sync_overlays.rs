//! Focused Apple overlay sheets for Step 3 (`Sync settings`, `Add folder`, `New channel`, `Browse`).

use std::time::Instant;

use rat_widget::button::Button;
use rat_widget::text::HasScreenCursor;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, FrameExt as _, Paragraph, Wrap};
use tgtrunk_model::{DeletePolicy, SyncMode};

use super::first_sync::{
    CHANNEL_TITLE_MAX_CHARS, MappingPreviewState, folder_leaf, format_preview_line,
};
use super::first_sync_render::{
    build_channel_choice, primary_style, render_mapping_composer, secondary_style,
};
use super::mac_primitives::{render_mac_input, render_mac_sheet_frame};
use super::onboarding::OnboardingState;
use super::onboarding_port::PreviewStatus;
use super::theme::ThemeTokens;
use super::widgets::truncate_text;

/// Centered `72`-col Apple overlay sheet (`21` rows max for row settings, `17` for global defaults).
pub fn render_sync_settings_sheet(
    f: &mut Frame<'_>,
    bounds: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    row_idx: Option<usize>,
) {
    let sheet_w = bounds.width.saturating_sub(4).clamp(44, 74);
    let sheet_h = if row_idx.is_some() { 21 } else { 17 };
    let sheet = centered(
        bounds,
        sheet_w,
        sheet_h.min(bounds.height.saturating_sub(2)),
    );
    let title = row_idx_title(ui, row_idx);
    let inner = draw_sheet_frame(f, sheet, bounds, t, &title);

    let rows = if row_idx.is_some() {
        Layout::vertical([
            C::Length(1),
            C::Length(4),
            C::Length(1),
            C::Length(1),
            C::Length(4),
            C::Length(1),
            C::Length(1),
            C::Length(3),
            C::Length(1),
            C::Min(0),
        ])
        .split(inner)
    } else {
        Layout::vertical([
            C::Length(1),
            C::Length(4),
            C::Length(1),
            C::Length(1),
            C::Length(4),
            C::Length(1),
            C::Length(0),
            C::Length(0),
            C::Length(1),
            C::Min(0),
        ])
        .split(inner)
    };

    f.render_widget(
        Paragraph::new(Line::styled(
            "HOW FILES ARE STORED",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    render_option_pair(
        f,
        rows[1],
        ui.sync_mode_radio.value() == SyncMode::Mirror,
        super::policy_labels::storage_mode_label(SyncMode::Mirror),
        super::policy_labels::storage_mode_detail(SyncMode::Mirror),
        super::policy_labels::storage_mode_label(SyncMode::OnDemand),
        super::policy_labels::storage_mode_detail(SyncMode::OnDemand),
        ui.settings_focus == 0,
        ui.settings_focus == 1,
        t,
    );

    f.render_widget(
        Paragraph::new(Line::styled(
            "WHEN YOU DELETE A FILE LOCALLY",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        rows[3],
    );
    render_option_pair(
        f,
        rows[4],
        ui.delete_policy_radio.value() == DeletePolicy::KeepRemote,
        super::policy_labels::delete_policy_label(DeletePolicy::KeepRemote),
        super::policy_labels::delete_policy_detail(DeletePolicy::KeepRemote),
        super::policy_labels::delete_policy_label(DeletePolicy::Mirror),
        super::policy_labels::delete_policy_detail(DeletePolicy::Mirror),
        ui.settings_focus == 2,
        ui.settings_focus == 3,
        t,
    );

    if row_idx.is_some() {
        f.render_widget(
            Paragraph::new(Line::styled(
                "SUBFOLDER INSIDE CHANNEL (OPTIONAL)",
                Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
            )),
            rows[6],
        );
        render_mac_input(
            f,
            rows[7],
            &mut ui.subfolder_input,
            false,
            false,
            "Leave blank to use channel root",
            t,
        );
        if let Some((cx, cy)) = ui.subfolder_input.screen_cursor() {
            f.set_cursor_position((cx, cy));
        }
    }

    let preview = row_idx.and_then(|i| ui.mappings.get(i)).map_or_else(
        || "Applies to every new folder you add".to_owned(),
        |m| match &m.preview {
            MappingPreviewState::Ready(p) => format!("Preview: {}", format_preview_line(p)),
            MappingPreviewState::Error(e) => format!("! {e}"),
            MappingPreviewState::Computing => "Preview: checking files…".to_owned(),
        },
    );
    let bar =
        Layout::horizontal([C::Min(12), C::Length(8), C::Length(1), C::Length(8)]).split(rows[8]);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&preview, usize::from(bar[0].width)),
            t.muted_style(),
        )),
        bar[0],
    );
    f.render_stateful_widget(
        Button::new("Cancel").styles(secondary_style(t)),
        bar[1],
        &mut ui.back_btn,
    );
    f.render_stateful_widget(
        Button::new("Done").styles(primary_style(true, t)),
        bar[3],
        &mut ui.overlay_done_btn,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_option_pair(
    f: &mut Frame<'_>,
    area: Rect,
    first_selected: bool,
    t1: &str,
    s1: &str,
    t2: &str,
    s2: &str,
    f1: bool,
    f2: bool,
    t: &ThemeTokens,
) {
    let lines =
        Layout::vertical([C::Length(1), C::Length(1), C::Length(1), C::Length(1)]).split(area);
    let draw_opt = |f: &mut Frame<'_>,
                    r_top: Rect,
                    r_sub: Rect,
                    sel: bool,
                    foc: bool,
                    title: &str,
                    sub: &str| {
        let dot = if sel { "⬤" } else { "◯" };
        let bg = if foc { t.active_pill_bg } else { t.surface };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("  {dot} "),
                    Style::default()
                        .fg(if sel { t.accent } else { t.muted })
                        .bg(bg),
                ),
                Span::styled(
                    truncate_text(title, usize::from(r_top.width.saturating_sub(4))),
                    Style::default()
                        .fg(if sel || foc { t.text } else { t.sub })
                        .bg(bg)
                        .add_modifier(if sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ]))
            .style(Style::default().bg(bg)),
            r_top,
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(&format!("    {sub}"), usize::from(r_sub.width)),
                t.muted_style(),
            )),
            r_sub,
        );
    };
    draw_opt(f, lines[0], lines[1], first_selected, f1, t1, s1);
    draw_opt(f, lines[2], lines[3], !first_selected, f2, t2, s2);
}

fn row_idx_title(ui: &OnboardingState, row_idx: Option<usize>) -> String {
    let Some(i) = row_idx else {
        return "Sync settings — Defaults for new folders".to_owned();
    };
    let Some(m) = ui.mappings.get(i) else {
        return "Sync settings".to_owned();
    };
    let shown = crate::display_path(&m.local_root);
    let leaf = folder_leaf(&shown).unwrap_or("Folder");
    format!("Sync settings — {leaf} → # {}", m.channel_title)
}

/// Overlay sheet for adding a 2nd+ folder↔channel mapping reusing the single-row composer.
pub fn render_add_folder_sheet(
    f: &mut Frame<'_>,
    bounds: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
) {
    let sheet_w = bounds.width.saturating_sub(2).clamp(46, 76);
    let stacked = sheet_w < 72;
    let sheet_h = if stacked { 17 } else { 13 };
    let sheet = centered(bounds, sheet_w, sheet_h.min(bounds.height));
    let inner = draw_sheet_frame(f, sheet, bounds, t, "Add sync folder");
    let rows = Layout::vertical([
        C::Length(if stacked { 8 } else { 4 }),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Min(0),
    ])
    .split(inner);

    let ch_anchor = render_mapping_composer(f, rows[0], ui, t, stacked, sheet);
    if let PreviewStatus::Blocked(msg) = &ui.preview_status {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(&format!("! {msg}"), usize::from(rows[1].width)),
                Style::default().fg(t.danger),
            )),
            rows[1],
        );
    } else if let Some(err) = &ui.auth_error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(err, usize::from(rows[1].width)),
                Style::default().fg(t.danger),
            )),
            rows[1],
        );
    }
    let hint = if ui.subfolder_input.text().trim().is_empty() {
        "Inherits your Sync settings defaults — edit per row anytime.".to_owned()
    } else {
        format!(
            "Placed in /{} so it stays separate inside the shared channel",
            ui.subfolder_input.text().trim()
        )
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&hint, usize::from(rows[2].width)),
            t.muted_style(),
        )),
        rows[2],
    );
    let bar = Layout::horizontal([C::Length(10), C::Min(2), C::Length(14)]).split(rows[4]);
    f.render_stateful_widget(
        Button::new("Cancel").styles(secondary_style(t)),
        bar[0],
        &mut ui.back_btn,
    );
    f.render_stateful_widget(
        Button::new("Add folder").styles(primary_style(ui.can_add_draft(), t)),
        bar[2],
        &mut ui.overlay_done_btn,
    );
    if ui.channel_choice.popup.is_active() {
        let popup = build_channel_choice(ui, t, sheet).into_widgets().1;
        f.render_stateful_widget(popup, ch_anchor, &mut ui.channel_choice);
    }
}

/// Overlay sheet for creating a private Telegram channel with `1..=128` counter and cooldown.
pub fn render_create_channel_sheet(
    f: &mut Frame<'_>,
    bounds: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
) {
    let sheet = centered(
        bounds,
        bounds.width.saturating_sub(4).clamp(44, 66),
        13_u16.min(bounds.height),
    );
    let inner = draw_sheet_frame(f, sheet, bounds, t, "New private channel");
    let rows = Layout::vertical([
        C::Length(2),
        C::Length(1),
        C::Length(3),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Min(0),
    ])
    .split(inner);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Creates a separate private Telegram chat with its own history — only you can see it.",
            t.muted_style(),
        ))
        .wrap(Wrap { trim: true }),
        rows[0],
    );
    let len = ui.new_channel_title.text().trim().chars().count();
    let count_color = if len == 0 || len > CHANNEL_TITLE_MAX_CHARS {
        t.danger
    } else {
        t.muted
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Channel name  ", Style::default().fg(t.sub)),
            Span::styled(
                format!("{len}/{CHANNEL_TITLE_MAX_CHARS}"),
                Style::default().fg(count_color),
            ),
        ])),
        rows[1],
    );
    render_mac_input(
        f,
        rows[2],
        &mut ui.new_channel_title,
        false,
        ui.auth_error.is_some(),
        "TgTrunk Vault",
        t,
    );
    let cooldown = ui.channel_cooldown_remaining_secs(Instant::now());
    if cooldown > 0 {
        f.render_widget(
            Paragraph::new(Line::styled(
                format!("Telegram asked us to wait {cooldown}s before creating another channel."),
                Style::default().fg(t.warn),
            )),
            rows[3],
        );
    } else if ui.busy {
        super::onboarding_render::render_busy_inline(f, rows[3], ui, t);
    } else if let Some(err) = &ui.auth_error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(err, usize::from(rows[3].width)),
                Style::default().fg(t.danger),
            )),
            rows[3],
        );
    }
    let btns = Layout::horizontal([C::Length(10), C::Min(2), C::Length(16)]).split(rows[5]);
    f.render_stateful_widget(
        Button::new("Cancel").styles(secondary_style(t)),
        btns[0],
        &mut ui.back_btn,
    );
    let ok = !ui.busy && cooldown == 0 && len > 0 && len <= CHANNEL_TITLE_MAX_CHARS;
    f.render_stateful_widget(
        Button::new("Create Channel").styles(primary_style(ok, t)),
        btns[2],
        &mut ui.overlay_done_btn,
    );
    if let Some((cx, cy)) = ui.new_channel_title.screen_cursor()
        && !ui.busy
    {
        f.set_cursor_position((cx, cy));
    }
}

/// Embedded directory-only picker reusing `ratatui-explorer`.
pub fn render_browse_modal(f: &mut Frame<'_>, bounds: Rect, ui: &OnboardingState, t: &ThemeTokens) {
    let Some(exp) = &ui.explorer else {
        return;
    };
    let pop = Rect::new(
        bounds.x.saturating_add(1),
        bounds.y.saturating_add(1),
        bounds.width.saturating_sub(2).max(20),
        bounds.height.saturating_sub(2).max(8),
    );
    f.render_widget(Clear, pop);
    let cols = Layout::vertical([C::Min(6), C::Length(1)]).split(pop);
    f.render_widget_ref(exp.widget(), cols[0]);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Enter Pick folder · Esc Close",
            t.muted_style(),
        ))
        .style(Style::default().bg(t.chrome)),
        cols[1],
    );
}

fn draw_sheet_frame(
    f: &mut Frame<'_>,
    sheet: Rect,
    bounds: Rect,
    t: &ThemeTokens,
    title: &str,
) -> Rect {
    render_mac_sheet_frame(f, sheet, bounds, t, title)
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
