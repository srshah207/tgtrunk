//! Floating-sheet renderer for Step 3 (`First Sync`) — Pattern 3 adaptive single-row → grouped list.

use rat_widget::button::{Button, ButtonStyle};
use rat_widget::checkbox::{Checkbox, CheckboxCheck, CheckboxStyle};
use rat_widget::choice::{Choice, ChoiceClose};
use rat_widget::popup::Placement;
use rat_widget::scrolled::Scroll;
use rat_widget::text_input::TextInputState;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use tgtrunk_model::DeletePolicy;
use tui_skeleton::{AnimationMode, SkeletonList};

use super::first_sync::{
    ChannelPick, MappingPreviewState, Step3Overlay, aggregate_preview, delete_pill,
    format_defaults_line, format_middle_path, format_preview_line, format_preview_totals,
    is_shared_channel, mode_pill, norm_local_key,
};
use super::first_sync_overlays;
use super::onboarding::OnboardingState;
use super::onboarding_port::{PreviewStatus, RenderClock, ViewLoadState};
use super::theme::ThemeTokens;
use super::widgets::truncate_text;

pub fn render_step3(
    f: &mut Frame<'_>,
    area: Rect,
    card_bounds: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    clock: RenderClock,
    compact: bool,
) {
    if ui.channels_load == ViewLoadState::Loading {
        let skel = SkeletonList::new(clock.elapsed_ms)
            .mode(AnimationMode::Sweep)
            .base(t.raised)
            .highlight(t.border_strong);
        f.render_widget(skel, area);
        return;
    }

    if ui.mappings.is_empty() {
        render_inline_single(f, area, card_bounds, ui, t, compact);
    } else {
        render_grouped_list(f, area, card_bounds, ui, t, compact);
    }

    // Active overlay sheets float cleanly above the Step 3 card (`Clear` + `Shadow` >= 90x28).
    match ui.overlay {
        Step3Overlay::None => {}
        Step3Overlay::AddFolderSheet => {
            first_sync_overlays::render_add_folder_sheet(f, card_bounds, ui, t);
        }
        Step3Overlay::SyncSettingsGlobal => {
            first_sync_overlays::render_sync_settings_sheet(f, card_bounds, ui, t, None);
        }
        Step3Overlay::SyncSettingsRow(idx) => {
            first_sync_overlays::render_sync_settings_sheet(f, card_bounds, ui, t, Some(idx));
        }
        Step3Overlay::CreateChannelSheet => {
            first_sync_overlays::render_create_channel_sheet(f, card_bounds, ui, t);
        }
        Step3Overlay::BrowseFolderModal => {
            first_sync_overlays::render_browse_modal(f, card_bounds, ui, t);
        }
    }
}

/// Wireframe `2A`: zero-modal single-row composer for 1-folder users.
fn render_inline_single(
    f: &mut Frame<'_>,
    area: Rect,
    card_bounds: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    compact: bool,
) {
    let stacked = card_bounds.width < 76;
    let map_h = if stacked { 8 } else { 4 };
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Length(u16::from(!compact)),
        C::Length(map_h),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Min(0),
    ])
    .split(area);

    f.render_widget(
        Paragraph::new(Line::styled(
            "Choose folders to sync with Telegram",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "Pick a local folder and a private channel. Add more anytime.",
            t.muted_style(),
        )),
        rows[1],
    );

    let ch_anchor = render_mapping_composer(f, rows[3], ui, t, stacked, card_bounds);

    // Inline error/busy line sits calmly right under the mapping row.
    if ui.busy {
        super::onboarding_render::render_busy_inline(f, rows[4], ui, t);
    } else if let PreviewStatus::Blocked(msg) = &ui.preview_status {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(&format!("⚠ {msg}"), usize::from(rows[4].width)),
                Style::default().fg(t.danger),
            )),
            rows[4],
        );
    } else if let Some(err) = &ui.auth_error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(err, usize::from(rows[4].width)),
                Style::default().fg(t.danger),
            )),
            rows[4],
        );
    }

    render_preview_bar(f, rows[5], ui, t);
    render_defaults_bar(f, rows[6], ui, t);

    let add_w = rows[8].width.min(24);
    f.render_stateful_widget(
        Button::new("+ Add another folder")
            .left_aligned()
            .styles(link_style(t)),
        Rect::new(rows[8].x, rows[8].y, add_w, 1),
        &mut ui.add_folder_btn,
    );

    render_divider(f, rows[10], t);
    render_autostart(f, rows[11], ui, t);
    render_footer_buttons(f, rows[13], ui, t, 1);

    if ui.overlay == Step3Overlay::None && ui.channel_choice.popup.is_active() {
        let popup = build_channel_choice(ui, t, card_bounds).into_widgets().1;
        f.render_stateful_widget(popup, ch_anchor, &mut ui.channel_choice);
    }
}

/// Wireframes `2B` (`80×24` → 4 visible) and fluidly expands (`110×32` → 8+, `160×45` → 14+).
fn render_grouped_list(
    f: &mut Frame<'_>,
    area: Rect,
    _card_bounds: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    compact: bool,
) {
    let header_h = if compact { 1 } else { 2 };
    let footer_chrome_h = 7_u16; // showing + total + defaults + divider + autostart + err/busy + buttons
    let avail_for_list = area
        .height
        .saturating_sub(header_h + u16::from(!compact) + footer_chrome_h);
    let visible_slots = usize::from(avail_for_list / 2).max(1);
    ui.last_visible_slots = visible_slots;
    ui.clamp_scroll(visible_slots);
    let rows = Layout::vertical([
        C::Length(header_h),
        C::Length(u16::from(!compact)),
        C::Fill(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
    ])
    .split(area);

    if compact {
        let bar = Layout::horizontal([C::Min(18), C::Length(16), C::Length(1), C::Length(15)])
            .split(rows[0]);
        f.render_widget(
            Paragraph::new(Line::styled(
                format!("Synced folders ({})", ui.mappings.len()),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )),
            bar[0],
        );
        f.render_stateful_widget(
            Button::new("+ Add folder").styles(secondary_style(t)),
            bar[1],
            &mut ui.add_folder_btn,
        );
        f.render_stateful_widget(
            Button::new("+ New channel").styles(link_style(t)),
            bar[3],
            &mut ui.new_channel_btn,
        );
    } else {
        let head = Layout::vertical([C::Length(1), C::Length(1)]).split(rows[0]);
        f.render_widget(
            Paragraph::new(Line::styled(
                "Choose folders to sync with Telegram",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )),
            head[0],
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                "Each # channel is a private Telegram chat. Use /subfolders to share one.",
                t.muted_style(),
            )),
            head[1],
        );
        let bar = Layout::horizontal([C::Min(18), C::Length(16), C::Length(1), C::Length(15)])
            .split(rows[1]);
        f.render_widget(
            Paragraph::new(Line::styled(
                format!("Synced folders ({})", ui.mappings.len()),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )),
            bar[0],
        );
        f.render_stateful_widget(
            Button::new("+ Add folder").styles(secondary_style(t)),
            bar[1],
            &mut ui.add_folder_btn,
        );
        f.render_stateful_widget(
            Button::new("+ New channel").styles(link_style(t)),
            bar[3],
            &mut ui.new_channel_btn,
        );
    }

    // 2-line Apple grouped list viewport expanding dynamically to fill `list_area`.
    let list_area = rows[2];
    let viewport_h = (visible_slots as u16) * 2;
    ui.row_hits.list_area = list_area;
    ui.row_hits.rows.clear();
    let total = ui.mappings.len();
    let start = ui.list_scroll.min(total);
    let end = (start + visible_slots).min(total);
    let has_scroll = total > visible_slots;
    let content_w = list_area
        .width
        .saturating_sub(if has_scroll { 2 } else { 0 });

    for (slot, idx) in (start..end).enumerate() {
        let y = list_area.y.saturating_add((slot as u16) * 2);
        let row_rect = Rect::new(list_area.x, y, content_w, 2);
        let selected = idx == ui.selected_mapping;
        let bg = if selected {
            t.active_pill_bg
        } else {
            t.surface
        };
        let m = &ui.mappings[idx];
        let same_as_prev = idx > 0
            && norm_local_key(&ui.mappings[idx - 1].local_root) == norm_local_key(&m.local_root);
        let shared = is_shared_channel(m.channel_id, &ui.mappings);

        let left_label = if same_as_prev {
            "├─ same folder".to_owned()
        } else {
            format_middle_path(&m.local_root, 20)
        };
        let dest = match (&m.remote_prefix, shared) {
            (Some(p), true) => format!("# {} / {} (shared)", m.channel_title, p.as_str()),
            (Some(p), false) => format!("# {} / {}", m.channel_title, p.as_str()),
            (None, true) => format!("# {} (shared)", m.channel_title),
            (None, false) => format!("# {}", m.channel_title),
        };
        let settings_w = 10_u16;
        let remove_w = 3_u16;
        let main_w = content_w.saturating_sub(settings_w + remove_w + 1);
        let marker = if selected { "▸ " } else { "  " };
        let line1_text = format!(
            "{marker}{left_label:<18} → {}",
            truncate_text(&dest, usize::from(main_w.saturating_sub(23)))
        );
        let row1 = Rect::new(list_area.x, y, main_w, 1);
        let settings_rect = Rect::new(list_area.x + main_w, y, settings_w, 1);
        let remove_rect = Rect::new(list_area.x + main_w + settings_w + 1, y, remove_w, 1);
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(&line1_text, usize::from(main_w)),
                Style::default()
                    .fg(if selected { t.text } else { t.sub })
                    .bg(bg)
                    .add_modifier(if selected {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            )),
            row1,
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                "[Settings]",
                Style::default().fg(t.accent).bg(bg),
            )),
            settings_rect,
        );
        f.render_widget(
            Paragraph::new(Line::styled(" × ", Style::default().fg(t.muted).bg(bg))),
            remove_rect,
        );

        let del_color = if m.delete_policy == DeletePolicy::Mirror {
            t.warn
        } else {
            t.muted
        };
        let preview_part = match &m.preview {
            MappingPreviewState::Computing => "checking…".to_owned(),
            MappingPreviewState::Error(e) => truncate_text(e, 24),
            MappingPreviewState::Ready(p) => {
                format_preview_totals(p.uploads, p.upload_bytes, p.downloads, 0, false)
            }
        };
        let mut sub_spans = vec![
            Span::styled(
                format!("    {} · ", mode_pill(m.sync_mode)),
                Style::default().fg(t.muted).bg(bg),
            ),
            Span::styled(
                delete_pill(m.delete_policy),
                Style::default().fg(del_color).bg(bg),
            ),
            Span::styled(
                format!(" · {preview_part}"),
                Style::default().fg(t.muted).bg(bg),
            ),
        ];
        if let Some(p) = &m.remote_prefix {
            sub_spans.push(Span::styled(
                format!(" · /{}", p.as_str()),
                Style::default().fg(t.muted).bg(bg),
            ));
        }
        f.render_widget(
            Paragraph::new(Line::from(sub_spans)).style(Style::default().bg(bg)),
            Rect::new(list_area.x, y + 1, content_w, 1),
        );
        ui.row_hits
            .rows
            .push((idx, row_rect, settings_rect, remove_rect));
    }

    if has_scroll {
        let track_x = list_area.right().saturating_sub(1);
        let thumb_h = ((visible_slots * usize::from(viewport_h)) / total).max(1) as u16;
        let max_scroll = total.saturating_sub(visible_slots).max(1);
        let thumb_y = list_area.y
            + ((start * usize::from(viewport_h.saturating_sub(thumb_h))) / max_scroll) as u16;
        for dy in 0..viewport_h {
            let y = list_area.y + dy;
            let ch = if y >= thumb_y && y < thumb_y + thumb_h {
                "┃"
            } else {
                "│"
            };
            f.render_widget(
                Paragraph::new(Line::styled(ch, Style::default().fg(t.border_strong))),
                Rect::new(track_x, y, 1, 1),
            );
        }
    }

    let showing = if total == 0 {
        String::new()
    } else {
        format!("  Showing {}–{} of {total}", start + 1, end.max(start + 1))
    };
    f.render_widget(
        Paragraph::new(Line::styled(showing, t.muted_style())),
        rows[3],
    );

    let (u, b, d, s) = aggregate_preview(&ui.mappings);
    let total_line = format!("Total: {}", format_preview_totals(u, b, d, s, true));
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&total_line, usize::from(rows[4].width)),
            Style::default().fg(t.sub),
        )),
        rows[4],
    );
    render_defaults_bar(f, rows[5], ui, t);
    render_divider(f, rows[6], t);
    render_autostart(f, rows[7], ui, t);
    if ui.busy {
        super::onboarding_render::render_busy_inline(f, rows[8], ui, t);
    } else if let Some(err) = &ui.auth_error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(err, usize::from(rows[8].width)),
                Style::default().fg(t.danger),
            )),
            rows[8],
        );
    }
    render_footer_buttons(f, rows[9], ui, t, ui.mappings.len());
}

/// Shared single-row composer (`Folder + Browse → # Channel ▾`) used by `2A` and `AddFolderSheet`.
pub(super) fn render_mapping_composer(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    stacked: bool,
    boundary: Rect,
) -> Rect {
    if stacked {
        let stack =
            Layout::vertical([C::Length(1), C::Length(3), C::Length(1), C::Length(3)]).split(area);
        f.render_widget(
            Paragraph::new(Line::styled(
                "Folder on this device",
                Style::default().fg(t.sub),
            )),
            stack[0],
        );
        let f_cols = Layout::horizontal([C::Min(10), C::Length(1), C::Length(8)]).split(stack[1]);
        render_folder_box(f, f_cols[0], &mut ui.folder_input, t);
        let browse_rect = Rect::new(
            f_cols[2].x,
            f_cols[2].y.saturating_add(1),
            f_cols[2].width,
            1,
        );
        f.render_stateful_widget(
            Button::new("Browse").styles(secondary_style(t)),
            browse_rect,
            &mut ui.browse_btn,
        );
        let c_lbl = Layout::horizontal([C::Min(14), C::Length(8)]).split(stack[2]);
        f.render_widget(
            Paragraph::new(Line::styled("Telegram channel", Style::default().fg(t.sub))),
            c_lbl[0],
        );
        f.render_stateful_widget(
            Button::new("+ New").styles(link_style(t)),
            c_lbl[1],
            &mut ui.new_channel_btn,
        );
        let widget = build_channel_choice(ui, t, boundary).into_widgets().0;
        f.render_stateful_widget(widget, stack[3], &mut ui.channel_choice);
        return stack[3];
    }

    let tb = Layout::vertical([C::Length(1), C::Length(3)]).split(area);
    let lbl_cols = Layout::horizontal([C::Percentage(52), C::Length(3), C::Min(18), C::Length(7)])
        .split(tb[0]);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Folder on this device",
            Style::default().fg(t.sub),
        )),
        lbl_cols[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled("Telegram channel", Style::default().fg(t.sub))),
        lbl_cols[2],
    );
    f.render_stateful_widget(
        Button::new("+ New").styles(link_style(t)),
        lbl_cols[3],
        &mut ui.new_channel_btn,
    );

    let in_cols = Layout::horizontal([C::Percentage(52), C::Length(3), C::Min(22)]).split(tb[1]);
    let f_cols = Layout::horizontal([C::Min(10), C::Length(1), C::Length(8)]).split(in_cols[0]);
    render_folder_box(f, f_cols[0], &mut ui.folder_input, t);
    let browse_rect = Rect::new(
        f_cols[2].x,
        f_cols[2].y.saturating_add(1),
        f_cols[2].width,
        1,
    );
    f.render_stateful_widget(
        Button::new("Browse").styles(secondary_style(t)),
        browse_rect,
        &mut ui.browse_btn,
    );
    f.render_widget(
        Paragraph::new(Line::styled("→", Style::default().fg(t.accent)))
            .alignment(Alignment::Center),
        Rect::new(
            in_cols[1].x,
            in_cols[1].y.saturating_add(1),
            in_cols[1].width,
            1,
        ),
    );
    let widget = build_channel_choice(ui, t, boundary).into_widgets().0;
    f.render_stateful_widget(widget, in_cols[2], &mut ui.channel_choice);
    in_cols[2]
}

pub(super) fn build_channel_choice<'a>(
    ui: &OnboardingState,
    t: &ThemeTokens,
    boundary: Rect,
) -> Choice<'a, ChannelPick> {
    let mut items: Vec<(ChannelPick, Line<'a>)> = ui
        .channels
        .iter()
        .enumerate()
        .map(|(i, c)| {
            (
                ChannelPick::Existing(i),
                Line::styled(format!("# {}", c.title), Style::default().fg(t.text)),
            )
        })
        .collect();
    items.push((
        ChannelPick::CreateNew,
        Line::styled(
            "+ Create new private channel…",
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        ),
    ));
    let focused = ui.channel_choice.focus.get();
    let border = if focused { t.focus_ring } else { t.hairline };
    Choice::new()
        .items(items)
        .unknown_item(Line::styled("No private channels yet", t.muted_style()))
        .behave_close(ChoiceClose::SingleClick)
        .popup_placement(Placement::BelowOrAbove)
        .popup_boundary(boundary)
        .popup_scroll(Scroll::new().style(Style::default().fg(t.muted)))
        .style(Style::default().fg(t.text).bg(t.input_bg))
        .button_style(Style::default().fg(t.muted).bg(t.input_bg))
        .focus_style(Style::default().fg(t.text).bg(t.input_bg))
        .select_style(
            Style::default()
                .fg(t.text)
                .bg(t.active_pill_bg)
                .add_modifier(Modifier::BOLD),
        )
        .hover_style(Style::default().fg(t.text).bg(t.hover_bg))
        .popup_style(Style::default().fg(t.text).bg(t.surface))
        .block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .style(Style::default().bg(t.input_bg)),
        )
        .popup_block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(t.border_strong))
                .style(Style::default().bg(t.surface)),
        )
}

fn render_preview_bar(f: &mut Frame<'_>, area: Rect, ui: &OnboardingState, t: &ThemeTokens) {
    let (msg, color) = match &ui.preview_status {
        PreviewStatus::Incomplete if ui.channels.is_empty() => (
            "No private channels yet — click [+ New] to create one (only you can see it)."
                .to_owned(),
            t.muted,
        ),
        PreviewStatus::Incomplete => (
            "Preview: pick a folder and private channel — nothing is sent yet".to_owned(),
            t.muted,
        ),
        PreviewStatus::Computing => ("Preview: checking files…".to_owned(), t.accent),
        PreviewStatus::Blocked(_) => (
            "Preview: fix the warning above before syncing".to_owned(),
            t.warn,
        ),
        PreviewStatus::Ready(p) => (format!("Preview: {}", format_preview_line(p)), t.sub),
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&msg, usize::from(area.width)),
            Style::default().fg(color),
        )),
        area,
    );
}

fn render_defaults_bar(f: &mut Frame<'_>, area: Rect, ui: &mut OnboardingState, t: &ThemeTokens) {
    let cols = Layout::horizontal([C::Min(18), C::Length(17)]).split(area);
    let label = format_defaults_line(ui.default_sync_mode, ui.default_delete_policy);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&label, usize::from(cols[0].width)),
            t.muted_style(),
        )),
        cols[0],
    );
    f.render_stateful_widget(
        Button::new("Sync settings ▸").styles(link_style(t)),
        cols[1],
        &mut ui.customize_btn,
    );
}

fn render_divider(f: &mut Frame<'_>, area: Rect, t: &ThemeTokens) {
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(area.width)),
            Style::default().fg(t.divider),
        )),
        area,
    );
}

fn render_autostart(f: &mut Frame<'_>, area: Rect, ui: &mut OnboardingState, t: &ThemeTokens) {
    let cb_style = CheckboxStyle {
        style: Style::default().fg(t.sub).bg(t.surface),
        focus: Some(
            Style::default()
                .fg(t.text)
                .bg(t.raised)
                .add_modifier(Modifier::BOLD),
        ),
        true_str: Some(Span::styled(
            "[✓]",
            Style::default().fg(t.ok).add_modifier(Modifier::BOLD),
        )),
        false_str: Some(Span::styled("[ ]", Style::default().fg(t.muted))),
        behave_check: Some(CheckboxCheck::SingleClick),
        ..Default::default()
    };
    f.render_stateful_widget(
        Checkbox::new()
            .text("Start background sync when I sign in")
            .behave_check(CheckboxCheck::SingleClick)
            .styles(cb_style),
        area,
        &mut ui.autostart,
    );
}

fn render_footer_buttons(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    count: usize,
) {
    let cta_lbl = if count > 1 {
        format!("Start Syncing ({count}) →")
    } else {
        "Start Syncing →".to_owned()
    };
    let cta_w = if count > 1 { 23 } else { 19 };
    let btns = Layout::horizontal([
        C::Length(10),
        C::Length(1),
        C::Length(14),
        C::Min(1),
        C::Length(cta_w),
    ])
    .split(area);
    f.render_stateful_widget(
        Button::new("← Back").styles(secondary_style(t)),
        btns[0],
        &mut ui.back_btn,
    );
    f.render_stateful_widget(
        Button::new("Skip for now").styles(link_style(t)),
        btns[2],
        &mut ui.skip_btn,
    );
    f.render_stateful_widget(
        Button::new(cta_lbl).styles(primary_style(ui.can_finish_step3(), t)),
        btns[4],
        &mut ui.finish_btn,
    );
}

pub(super) fn render_folder_box(
    f: &mut Frame<'_>,
    area: Rect,
    state: &mut TextInputState,
    t: &ThemeTokens,
) {
    if state.focus.get() || state.text().trim().is_empty() {
        render_input_box(f, area, state, false, t);
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.hairline).bg(t.surface))
        .style(Style::default().bg(t.surface));
    let inner = block.inner(area);
    let inner_w = usize::from(inner.width.saturating_sub(2)).max(4);
    let shown = format_middle_path(&std::path::PathBuf::from(state.text().trim()), inner_w);
    state.area = area;
    state.inner = inner;
    f.render_widget(block, area);
    f.render_widget(
        Block::default().style(Style::default().bg(t.input_bg)),
        inner,
    );
    let pad = u16::from(inner.width >= 4);
    f.render_widget(
        Paragraph::new(Line::styled(
            shown,
            Style::default().fg(t.text).bg(t.input_bg),
        )),
        Rect::new(
            inner.x.saturating_add(pad),
            inner.y,
            inner.width.saturating_sub(pad * 2),
            inner.height,
        ),
    );
}

pub(super) fn render_input_box(
    f: &mut Frame<'_>,
    area: Rect,
    state: &mut TextInputState,
    invalid: bool,
    t: &ThemeTokens,
) {
    super::mac_primitives::render_mac_input(
        f,
        area,
        state,
        false,
        invalid,
        crate::default_folder_placeholder(),
        t,
    );
}

pub(super) fn primary_style(enabled: bool, t: &ThemeTokens) -> ButtonStyle {
    super::onboarding_render::primary_button_style(enabled, t)
}

pub(super) fn secondary_style(t: &ThemeTokens) -> ButtonStyle {
    super::onboarding_render::secondary_button_style(t)
}

pub(super) fn link_style(t: &ThemeTokens) -> ButtonStyle {
    super::onboarding_render::link_button_style(t)
}
