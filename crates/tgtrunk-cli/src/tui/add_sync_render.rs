//! GOAL: Elevated Apple Sequoia `Add Sync Folder` sheet using `MacSheet`, `MacButton`, and `MacInput`.
//! FLOW: `workspace_render` -> `add_sync_render::render` -> Returns `ModalChromeHitbox` for `ModalHost`.
//! INVARIANT: Zero fake traffic lights, zero corner bleed, `#0A84FF` ring on frame 1, zero clip.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, FrameExt as _, Paragraph};
use tgtrunk_model::{DeletePolicy, SyncMode};

use super::add_sync_sheet::{
    AddSyncFocus, AddSyncHitMap, AddSyncHitTarget, AddSyncPreview, AddSyncSheetState,
    AddSyncSubOverlay,
};
use super::mac_controls::{ButtonState, ButtonVariant, MacButton, MacInput};
use super::mac_sheet::{self, ModalChromeHitbox};
use super::mapping_conflict::{channel_availability, map_backend_binding_error};
use super::os_path::HostOs;
use super::state::AppState;
use super::text_fit::{display_width, truncate_end};
use super::theme::ThemeTokens;

pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    state: &AppState,
    sheet: &mut AddSyncSheetState,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    sheet.hitmap.clear();
    let w = bounds.width.saturating_sub(4).clamp(46, 78);
    let h = bounds.height.saturating_sub(2).clamp(16, 22);
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let (inner, mut chrome) =
        mac_sheet::render_chrome(f, rect, bounds, t, "Add Sync Folder", close_hovered);
    sheet.hitmap.sheet = chrome.outer;
    sheet.hitmap.push(bounds, AddSyncHitTarget::Backdrop);

    // Filter row appears strictly when > 5 private channels exist (keeps 1-5 channels whisper-clean).
    let show_filter = sheet.channels.len() > 5;
    let (prev_txt, prev_fg) = preview_line(state, sheet, t);
    let has_two_line_msg = (sheet.error.is_some()
        || matches!(
            &sheet.preview,
            AddSyncPreview::Blocked(_) | AddSyncPreview::Error(_)
        )
        || matches!(
            &sheet.preview,
            AddSyncPreview::Ready(p) if p.will_namespace_existing_root.is_some()
        ))
        && display_width(&prev_txt) > usize::from(inner.width);
    let prev_h = if has_two_line_msg { 2_u16 } else { 1_u16 };
    let list_h = inner.height.saturating_sub(10 + prev_h).clamp(2, 6);
    let rows = Layout::vertical([
        C::Length(1),      // 0: FOLDER ON THIS DEVICE
        C::Length(3),      // 1: MacInput + [ Browse… ]
        C::Length(1),      // 2: TELEGRAM CHANNEL + [ + New Channel ]
        C::Length(list_h), // 3: Inset scrollable private channel list
        C::Length(1),      // 4: SYNC BEHAVIOR + [ Sync settings ▸ ]
        C::Length(prev_h), // 5: PREVIEW / plain-English conflict (wraps up to 2 lines)
        C::Length(1),      // 6: Divider
        C::Length(1),      // 7: [ Cancel ]   hint   [  Start Syncing →  ]
        C::Min(0),
    ])
    .split(inner);

    // FLOW: [1/4] Local folder input + native OS [ Browse… ] pill.
    f.render_widget(
        Paragraph::new(Line::styled(
            "FOLDER ON THIS DEVICE",
            Style::default()
                .fg(t.muted)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    let browse_lbl = if sheet.picking_folder {
        "Choosing…"
    } else {
        "Browse…"
    };
    let browse_w = MacButton::width(browse_lbl, ButtonVariant::Secondary);
    let f_cols = Layout::horizontal([C::Min(14), C::Length(1), C::Length(browse_w)]).split(rows[1]);
    MacInput::render_box(
        f,
        f_cols[0],
        &sheet.folder_path,
        "Choose a folder on this computer…",
        sheet.focus == AddSyncFocus::Folder,
        false,
        t.sheet_bg,
        t,
    );
    sheet.hitmap.push(f_cols[0], AddSyncHitTarget::FolderInput);
    let browse_rect = Rect::new(f_cols[2].x, f_cols[2].y.saturating_add(1), browse_w, 1);
    let browse_state = if sheet.hitmap.is_hovered(AddSyncHitTarget::Browse) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        browse_rect,
        browse_lbl,
        ButtonVariant::Secondary,
        browse_state,
        t.sheet_bg,
        t,
    );
    sheet.hitmap.push(browse_rect, AddSyncHitTarget::Browse);

    // FLOW: [2/4] Writable private Telegram channel list + Tinted [ + New Channel ].
    let new_w = MacButton::width("+ New Channel", ButtonVariant::Tinted);
    let ch_hdr = Layout::horizontal([C::Min(14), C::Length(new_w)]).split(rows[2]);
    f.render_widget(
        Paragraph::new(Line::styled(
            "TELEGRAM CHANNEL",
            Style::default()
                .fg(t.muted)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        ch_hdr[0],
    );
    let new_state = if sheet.hitmap.is_hovered(AddSyncHitTarget::NewChannelBtn) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        ch_hdr[1],
        "+ New Channel",
        ButtonVariant::Tinted,
        new_state,
        t.sheet_bg,
        t,
    );
    sheet
        .hitmap
        .push(ch_hdr[1], AddSyncHitTarget::NewChannelBtn);
    render_channel_list(f, rows[3], state, sheet, show_filter, t);

    // FLOW: [3/4] Non-clipping behavior summary + Tinted [ Sync settings ▸ ] pill.
    let set_w = MacButton::width("Sync settings ▸", ButtonVariant::Tinted).max(17);
    let beh = Layout::horizontal([C::Min(10), C::Length(1), C::Length(set_w)]).split(rows[4]);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&sheet.behavior_summary(), usize::from(beh[0].width)),
            Style::default().fg(t.muted).bg(t.sheet_bg),
        )),
        beh[0],
    );
    let set_state = if sheet.hitmap.is_hovered(AddSyncHitTarget::SyncSettingsBtn) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        beh[2],
        "Sync settings ▸",
        ButtonVariant::Tinted,
        set_state,
        t.sheet_bg,
        t,
    );
    sheet.hitmap.push(beh[2], AddSyncHitTarget::SyncSettingsBtn);

    let prev_lines = wrap_to_lines(&prev_txt, usize::from(rows[5].width), usize::from(prev_h));
    f.render_widget(
        Paragraph::new(
            prev_lines
                .into_iter()
                .map(|line| Line::styled(line, Style::default().fg(prev_fg).bg(t.sheet_bg)))
                .collect::<Vec<_>>(),
        ),
        rows[5],
    );

    // FLOW: [4/4] Divider + Secondary [ Cancel ] / disabled hint / Primary [  Start Syncing →  ].
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[6].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[6],
    );
    let enabled = sheet.can_submit();
    let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
    let cta_variant = if enabled {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Disabled
    };
    let cta_w = MacButton::width("Start Syncing →", cta_variant);
    let foot =
        Layout::horizontal([C::Length(cancel_w), C::Min(2), C::Length(cta_w)]).split(rows[7]);
    let cancel_state = if sheet.hitmap.is_hovered(AddSyncHitTarget::Cancel) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        foot[0],
        "Cancel",
        ButtonVariant::Secondary,
        cancel_state,
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = foot[0];
    sheet.hitmap.push(foot[0], AddSyncHitTarget::Cancel);

    if !enabled {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(
                    sheet.disabled_hint(),
                    usize::from(foot[1].width.saturating_sub(2)),
                ),
                Style::default().fg(t.disabled_fg).bg(t.sheet_bg),
            ))
            .alignment(Alignment::Center),
            foot[1],
        );
    }
    let cta_state = if !enabled {
        ButtonState::Normal
    } else if sheet.cta_pressed {
        ButtonState::Pressed
    } else if sheet.hitmap.is_hovered(AddSyncHitTarget::StartSyncingBtn) {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        foot[2],
        "Start Syncing →",
        cta_variant,
        cta_state,
        t.sheet_bg,
        t,
    );
    sheet
        .hitmap
        .push(foot[2], AddSyncHitTarget::StartSyncingBtn);
    sheet.hitmap.chrome = chrome;

    match sheet.sub_overlay {
        AddSyncSubOverlay::None => chrome,
        AddSyncSubOverlay::SyncSettings => {
            render_sync_settings_sub(f, bounds, sheet, close_hovered, t)
        }
        AddSyncSubOverlay::CreateChannel => {
            render_create_channel_sub(f, bounds, sheet, close_hovered, t)
        }
        AddSyncSubOverlay::BrowseFallback => {
            render_browse_fallback(f, bounds, sheet, t);
            chrome
        }
    }
}

fn preview_line(
    state: &AppState,
    sheet: &AddSyncSheetState,
    t: &ThemeTokens,
) -> (String, ratatui::style::Color) {
    if sheet.picking_folder {
        ("Choosing folder in File Explorer…".to_owned(), t.accent)
    } else if let Some(err) = &sheet.error {
        (format_conflict_or_error(err, state, sheet), t.danger)
    } else {
        match &sheet.preview {
            AddSyncPreview::Idle => (
                "Preview: pick a folder and channel (nothing sent yet)".to_owned(),
                t.placeholder,
            ),
            AddSyncPreview::Computing => ("Checking folder contents…".to_owned(), t.accent),
            AddSyncPreview::Blocked(conflict) => (conflict.to_user_message(), t.danger),
            AddSyncPreview::Error(e) => (format_conflict_or_error(e, state, sheet), t.danger),
            AddSyncPreview::Ready(p) => {
                if let Some((ex_leaf, new_prefix)) = &p.will_namespace_existing_root {
                    (
                        format!(
                            "Preview: ↑ {} files ({}) · Organizes into /{ex_leaf} & /{new_prefix} (no re-upload)",
                            p.uploads,
                            HumanBytes(p.upload_bytes),
                        ),
                        t.sub,
                    )
                } else if p.uploads == 0 && p.downloads == 0 {
                    (
                        "Folder is empty — new files sync automatically.".to_owned(),
                        t.sub,
                    )
                } else if let Some(ch) = sheet.selected_channel_opt()
                    && let Some(prefix) = sheet.parsed_prefix()
                {
                    (
                        format!(
                            "Preview: ↑ {} files ({}) into # {} / {} · Nothing sent yet",
                            p.uploads,
                            HumanBytes(p.upload_bytes),
                            ch.title,
                            prefix
                        ),
                        t.sub,
                    )
                } else {
                    let sk = p.skipped_too_large.len() + p.skipped_os.len();
                    (
                        format!(
                            "↑ {} ({}) · ↓ {} · {} skipped (>2 GB)",
                            p.uploads,
                            HumanBytes(p.upload_bytes),
                            p.downloads,
                            sk
                        ),
                        t.sub,
                    )
                }
            }
        }
    }
}

fn format_conflict_or_error(raw: &str, state: &AppState, sheet: &AddSyncSheetState) -> String {
    if let Some(ch) = sheet.selected_channel_opt()
        && let Some(conflict) = map_backend_binding_error(
            raw,
            ch.channel_id,
            &ch.title,
            &state.bindings,
            &sheet.channels,
            HostOs::current(),
        )
    {
        return conflict.to_user_message();
    }
    if raw.starts_with("! ") {
        raw.to_owned()
    } else {
        format!("! {raw}")
    }
}

fn wrap_to_lines(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    if max_lines <= 1 || width == 0 {
        return vec![truncate_end(text, width)];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        if display_width(&candidate) <= width {
            current = candidate;
        } else if lines.len() + 1 == max_lines {
            lines.push(truncate_end(&candidate, width));
            return lines;
        } else {
            if !current.is_empty() {
                lines.push(current);
            }
            current = truncate_end(word, width);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn render_channel_list(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    sheet: &mut AddSyncSheetState,
    show_filter: bool,
    t: &ThemeTokens,
) {
    let border_fg = if sheet.focus == AddSyncFocus::ChannelList {
        t.focus_ring
    } else {
        t.hairline
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_fg).bg(t.sheet_bg))
        .style(Style::default().bg(t.sheet_bg));
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(
        Block::default().style(Style::default().bg(t.input_bg)),
        inner,
    );
    sheet.hitmap.channel_list_area = inner;

    if sheet.channels.is_empty() {
        let mid_y = inner.y + inner.height / 2;
        f.render_widget(
            Paragraph::new(Line::styled(
                "No private channels yet",
                Style::default().fg(t.muted).bg(t.input_bg),
            ))
            .alignment(Alignment::Center),
            Rect::new(inner.x, mid_y.saturating_sub(1), inner.width, 1),
        );
        let lbl = "+ Create Your First Private Channel";
        let bw = MacButton::width(lbl, ButtonVariant::Primary).min(inner.width.saturating_sub(2));
        let btn = Rect::new(inner.x + (inner.width.saturating_sub(bw)) / 2, mid_y, bw, 1);
        MacButton::render_frame(
            f,
            btn,
            lbl,
            ButtonVariant::Primary,
            ButtonState::Normal,
            t.input_bg,
            t,
        );
        sheet
            .hitmap
            .push(btn, AddSyncHitTarget::CreateFirstChannelBtn);
        return;
    }

    let mut y = inner.y;
    if show_filter && y < inner.bottom() {
        let fr = Rect::new(inner.x, y, inner.width, 1);
        let txt = if sheet.channel_filter.is_empty() {
            " ⌕ Filter channels…"
        } else {
            &sheet.channel_filter
        };
        let fg = if sheet.channel_filter.is_empty() {
            t.placeholder
        } else {
            t.text
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(txt, usize::from(fr.width)),
                Style::default().fg(fg).bg(t.input_bg),
            )),
            fr,
        );
        sheet.hitmap.push(fr, AddSyncHitTarget::ChannelFilter);
        y += 1;
    }

    let max_items = usize::from(inner.bottom().saturating_sub(y).saturating_sub(1));
    let filtered: Vec<(usize, tgtrunk_model::ChannelId, String)> = sheet
        .filtered_channels()
        .into_iter()
        .map(|(i, c)| (i, c.channel_id, c.title.clone()))
        .collect();
    let start = sheet
        .channel_scroll
        .min(filtered.len().saturating_sub(max_items));
    for (idx, ch_id, ch_title) in filtered.iter().skip(start).take(max_items) {
        let r = Rect::new(inner.x, y, inner.width, 1);
        let selected = sheet.selected_channel == Some(*ch_id);
        let hovered = sheet.hitmap.is_hovered(AddSyncHitTarget::ChannelRow(*idx));
        let bg = if selected {
            t.active_pill_bg
        } else if hovered {
            t.pressed_bg
        } else {
            t.input_bg
        };
        let dot = if selected { " ● " } else { " ○ " };
        let dot_fg = if selected { t.focus_ring } else { t.muted };
        let avail = channel_availability(*ch_id, &state.bindings).format_label();
        let meta = if selected {
            format!("{avail}  ✓ ")
        } else {
            format!("{avail} ")
        };
        let cols =
            Layout::horizontal([C::Min(10), C::Length(display_width(&meta) as u16)]).split(r);
        f.render_widget(Block::default().style(Style::default().bg(bg)), r);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(dot, Style::default().fg(dot_fg).bg(bg)),
                Span::styled(
                    truncate_end(
                        &format!("# {ch_title}"),
                        usize::from(cols[0].width.saturating_sub(3)),
                    ),
                    Style::default()
                        .fg(t.text)
                        .bg(bg)
                        .add_modifier(if selected {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ])),
            cols[0],
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                meta,
                Style::default()
                    .fg(if selected { t.ok } else { t.placeholder })
                    .bg(bg),
            ))
            .alignment(Alignment::Right),
            cols[1],
        );
        sheet.hitmap.push(r, AddSyncHitTarget::ChannelRow(*idx));
        y += 1;
    }

    if y < inner.bottom() {
        let pr = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
        let bg = if sheet.hitmap.is_hovered(AddSyncHitTarget::CreateNewRow) {
            t.pressed_bg
        } else {
            t.input_bg
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                " + Create new private channel…",
                Style::default()
                    .fg(t.accent_hover)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(bg)),
            pr,
        );
        sheet.hitmap.push(pr, AddSyncHitTarget::CreateNewRow);
    }
}

fn render_sync_settings_sub(
    f: &mut Frame<'_>,
    bounds: Rect,
    sheet: &mut AddSyncSheetState,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    let rect = mac_sheet::centered_rect(bounds, bounds.width.saturating_sub(6).clamp(44, 70), 18);
    let (inner, mut chrome) =
        mac_sheet::render_chrome(f, rect, bounds, t, "Sync settings", close_hovered);
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(3),
        C::Min(0),
        C::Length(1),
    ])
    .split(inner);
    let opt = |f: &mut Frame<'_>,
               r: Rect,
               sel: bool,
               label: &str,
               tgt: AddSyncHitTarget,
               hm: &mut AddSyncHitMap| {
        let bg = if sel { t.active_pill_bg } else { t.sheet_bg };
        f.render_widget(
            Paragraph::new(Line::styled(
                format!(
                    " {} {}",
                    if sel { "⬤" } else { "◯" },
                    truncate_end(label, usize::from(r.width.saturating_sub(3)))
                ),
                Style::default().fg(t.text).bg(bg),
            ))
            .style(Style::default().bg(bg)),
            r,
        );
        hm.push(r, tgt);
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            "HOW FILES ARE STORED",
            Style::default()
                .fg(t.muted)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    opt(
        f,
        rows[1],
        sheet.sync_mode == SyncMode::Mirror,
        super::policy_labels::storage_mode_label(SyncMode::Mirror),
        AddSyncHitTarget::ModeMirror,
        &mut sheet.hitmap,
    );
    opt(
        f,
        rows[2],
        sheet.sync_mode == SyncMode::OnDemand,
        super::policy_labels::storage_mode_label(SyncMode::OnDemand),
        AddSyncHitTarget::ModeOnDemand,
        &mut sheet.hitmap,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "WHEN YOU DELETE A FILE LOCALLY",
            Style::default()
                .fg(t.muted)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        rows[4],
    );
    opt(
        f,
        rows[5],
        sheet.delete_policy == DeletePolicy::KeepRemote,
        super::policy_labels::delete_policy_label(DeletePolicy::KeepRemote),
        AddSyncHitTarget::DeleteKeep,
        &mut sheet.hitmap,
    );
    opt(
        f,
        rows[6],
        sheet.delete_policy == DeletePolicy::Mirror,
        super::policy_labels::delete_policy_label(DeletePolicy::Mirror),
        AddSyncHitTarget::DeleteMirror,
        &mut sheet.hitmap,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "SUBFOLDER INSIDE CHANNEL (OPTIONAL)",
            Style::default()
                .fg(t.muted)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        rows[8],
    );
    MacInput::render_box(
        f,
        rows[9],
        &sheet.subfolder,
        "Leave blank to use channel root",
        sheet.focus == AddSyncFocus::SubfolderInput,
        false,
        t.sheet_bg,
        t,
    );
    let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
    let done_w = MacButton::width("Done", ButtonVariant::Primary);
    let foot =
        Layout::horizontal([C::Length(cancel_w), C::Min(2), C::Length(done_w)]).split(rows[11]);
    MacButton::render_frame(
        f,
        foot[0],
        "Cancel",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        foot[2],
        "Done",
        ButtonVariant::Primary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = foot[0];
    sheet.hitmap.sheet = chrome.outer;
    sheet.hitmap.chrome = chrome;
    sheet.hitmap.push(foot[0], AddSyncHitTarget::SettingsCancel);
    sheet.hitmap.push(foot[2], AddSyncHitTarget::SettingsDone);
    if sheet.confirm_delete_both {
        sheet.hitmap.clear();
        let (cc, cancel_r, accept_r) =
            super::sync_settings_sheet::render_delete_both_confirm(f, bounds, close_hovered, t);
        sheet.hitmap.sheet = cc.outer;
        sheet.hitmap.chrome = cc;
        sheet.hitmap.push(bounds, AddSyncHitTarget::Backdrop);
        sheet
            .hitmap
            .push(cancel_r, AddSyncHitTarget::ConfirmDeleteCancel);
        sheet
            .hitmap
            .push(accept_r, AddSyncHitTarget::ConfirmDeleteAccept);
        return cc;
    }
    chrome
}

fn render_create_channel_sub(
    f: &mut Frame<'_>,
    bounds: Rect,
    sheet: &mut AddSyncSheetState,
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    let rect = mac_sheet::centered_rect(bounds, bounds.width.saturating_sub(6).clamp(42, 62), 11);
    let (inner, mut chrome) =
        mac_sheet::render_chrome(f, rect, bounds, t, "New Private Channel", close_hovered);
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(3),
        C::Length(1),
        C::Min(0),
        C::Length(1),
    ])
    .split(inner);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Only you can see this private Telegram chat.",
            Style::default().fg(t.muted).bg(t.sheet_bg),
        )),
        rows[0],
    );
    MacInput::render_box(
        f,
        rows[1],
        &sheet.new_channel_title,
        "TgTrunk Vault",
        true,
        false,
        t.sheet_bg,
        t,
    );
    sheet
        .hitmap
        .push(rows[1], AddSyncHitTarget::CreateTitleInput);
    if let Some(err) = &sheet.error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(err, usize::from(rows[2].width)),
                Style::default().fg(t.danger).bg(t.sheet_bg),
            )),
            rows[2],
        );
    }
    let ok = !sheet.creating_channel && !sheet.new_channel_title.trim().is_empty();
    let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
    let v = if ok {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Disabled
    };
    let create_w = MacButton::width("Create Channel", v);
    let foot =
        Layout::horizontal([C::Length(cancel_w), C::Min(2), C::Length(create_w)]).split(rows[4]);
    MacButton::render_frame(
        f,
        foot[0],
        "Cancel",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        foot[2],
        "Create Channel",
        v,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = foot[0];
    sheet.hitmap.sheet = chrome.outer;
    sheet.hitmap.chrome = chrome;
    sheet.hitmap.push(foot[0], AddSyncHitTarget::CreateCancel);
    sheet.hitmap.push(foot[2], AddSyncHitTarget::CreateSubmit);
    chrome
}

fn render_browse_fallback(
    f: &mut Frame<'_>,
    bounds: Rect,
    sheet: &AddSyncSheetState,
    t: &ThemeTokens,
) {
    let Some(exp) = &sheet.explorer else {
        return;
    };
    let pop = Rect::new(
        bounds.x + 2,
        bounds.y + 1,
        bounds.width.saturating_sub(4).max(20),
        bounds.height.saturating_sub(2).max(8),
    );
    f.render_widget(Clear, pop);
    let cols = Layout::vertical([C::Min(6), C::Length(1)]).split(pop);
    f.render_widget_ref(exp.widget(), cols[0]);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Enter Pick folder · Esc Close",
            Style::default().fg(t.muted).bg(t.chrome),
        )),
        cols[1],
    );
}
