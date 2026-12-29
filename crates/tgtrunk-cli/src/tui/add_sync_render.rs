//! GOAL: Elevated Apple Sequoia `Add Sync Folder` modal renderer with visual channel picker.
//! FLOW: `workspace_render` -> `add_sync_render::render` -> Populates `sheet.hitmap` for 1:1 mouse clicks.
//! INVARIANT: Border cells ALWAYS keep `t.sheet_bg` (`#2C2C2E`); zero corner bleed, zero `#000000` void.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, FrameExt as _, Paragraph};
use tgtrunk_model::{BindingStatus, DeletePolicy, SyncMode};

use super::add_sync_sheet::{
    AddSyncFocus, AddSyncHitMap, AddSyncHitTarget, AddSyncPreview, AddSyncSheetState,
    AddSyncSubOverlay, format_channel_meta,
};
use super::mac_primitives::dim_backdrop;
use super::state::AppState;
use super::theme::ThemeTokens;
use super::widgets::truncate_text;
use termprofile::TermProfile;

pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    state: &AppState,
    sheet: &mut AddSyncSheetState,
    t: &ThemeTokens,
) {
    sheet.hitmap.clear();
    let w = bounds.width.saturating_sub(4).clamp(46, 78);
    let h = bounds.height.saturating_sub(2).clamp(18, 22);
    let rect = centered(bounds, w, h);
    sheet.hitmap.sheet = rect;
    sheet.hitmap.push(bounds, AddSyncHitTarget::Backdrop);

    let inner = draw_sequoia_sheet(
        f,
        rect,
        bounds,
        t,
        "Add Sync Folder",
        &mut sheet.hitmap,
        AddSyncHitTarget::Close,
    );
    let show_filter = sheet.channels.len() > 6;
    let list_h = inner.height.saturating_sub(11).clamp(4, 6);
    let rows = Layout::vertical([
        C::Length(1),      // 0: FOLDER ON THIS DEVICE
        C::Length(3),      // 1: Folder input + [ Browse… ]
        C::Length(1),      // 2: TELEGRAM CHANNEL + [ + New Channel ]
        C::Length(list_h), // 3: Inset scrollable channel box
        C::Length(1),      // 4: SYNC BEHAVIOR + [ Sync settings ▸ ]
        C::Length(1),      // 5: PREVIEW
        C::Length(1),      // 6: Divider
        C::Length(1),      // 7: [ Cancel ]   [  Start Syncing →  ]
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
    let f_cols = Layout::horizontal([C::Min(16), C::Length(1), C::Length(12)]).split(rows[1]);
    render_recessed_box(
        f,
        f_cols[0],
        &sheet.folder_path,
        "Choose a folder on this computer…",
        sheet.focus == AddSyncFocus::Folder,
        t,
    );
    sheet.hitmap.push(f_cols[0], AddSyncHitTarget::FolderInput);
    let browse_rect = Rect::new(f_cols[2].x, f_cols[2].y.saturating_add(1), 12, 1);
    let browse_lbl = if sheet.picking_folder {
        " Choosing… "
    } else {
        " Browse… "
    };
    let browse_bg = if sheet.hitmap.is_hovered(AddSyncHitTarget::Browse) {
        t.border_strong
    } else {
        t.raised
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            browse_lbl,
            Style::default()
                .fg(t.text)
                .bg(browse_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        browse_rect,
    );
    sheet.hitmap.push(browse_rect, AddSyncHitTarget::Browse);

    // FLOW: [2/4] Visual private Telegram channel list + [ + New Channel ].
    let ch_hdr = Layout::horizontal([C::Min(16), C::Length(17)]).split(rows[2]);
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
    let new_bg = if sheet.hitmap.is_hovered(AddSyncHitTarget::NewChannelBtn) {
        t.btn_bg
    } else {
        t.active_pill_bg
    };
    let new_fg = if sheet.hitmap.is_hovered(AddSyncHitTarget::NewChannelBtn) {
        t.btn_fg
    } else {
        t.accent_hover
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            " + New Channel ",
            Style::default()
                .fg(new_fg)
                .bg(new_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        ch_hdr[1],
    );
    sheet
        .hitmap
        .push(ch_hdr[1], AddSyncHitTarget::NewChannelBtn);

    render_channel_list(f, rows[3], state, sheet, show_filter, t);

    // FLOW: [3/4] Plain-English behavior summary + live read-only preview.
    let beh = Layout::horizontal([C::Min(16), C::Length(19)]).split(rows[4]);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&sheet.behavior_summary(), usize::from(beh[0].width)),
            Style::default().fg(t.muted).bg(t.sheet_bg),
        )),
        beh[0],
    );
    let set_bg = if sheet.hitmap.is_hovered(AddSyncHitTarget::SyncSettingsBtn) {
        t.hover_bg
    } else {
        t.sheet_bg
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            " Sync settings ▸ ",
            Style::default().fg(t.accent_hover).bg(set_bg),
        ))
        .alignment(Alignment::Right),
        beh[1],
    );
    sheet.hitmap.push(beh[1], AddSyncHitTarget::SyncSettingsBtn);

    let (prev_txt, prev_fg) = if sheet.picking_folder {
        ("Choosing folder in File Explorer…".to_owned(), t.accent)
    } else if let Some(err) = &sheet.error {
        (format!("⚠ {err}"), t.danger)
    } else {
        match &sheet.preview {
            AddSyncPreview::Idle => (
                "Preview: pick a folder and channel (nothing sent yet)".to_owned(),
                t.placeholder,
            ),
            AddSyncPreview::Computing => ("Checking folder contents…".to_owned(), t.accent),
            AddSyncPreview::Error(e) => (format!("⚠ {e}"), t.danger),
            AddSyncPreview::Ready(p) if p.uploads == 0 && p.downloads == 0 => (
                "Folder is empty — new files you add will sync automatically.".to_owned(),
                t.sub,
            ),
            AddSyncPreview::Ready(p) => {
                let sk = p.skipped_too_large.len() + p.skipped_os.len();
                (
                    format!(
                        "↑ {} to upload ({}) · ↓ {} to download · {} skipped (>2 GB)",
                        p.uploads,
                        HumanBytes(p.upload_bytes),
                        p.downloads,
                        sk
                    ),
                    t.sub,
                )
            }
        }
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(&prev_txt, usize::from(rows[5].width)),
            Style::default().fg(prev_fg).bg(t.sheet_bg),
        )),
        rows[5],
    );

    // FLOW: [4/4] Divider + unmistakable [ Cancel ] / [  Start Syncing →  ] footer.
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[6].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[6],
    );
    let enabled = sheet.can_submit();
    let cta_w = 21_u16;
    let foot = Layout::horizontal([C::Length(10), C::Min(4), C::Length(cta_w)]).split(rows[7]);
    let cancel_bg = if sheet.hitmap.is_hovered(AddSyncHitTarget::Cancel) {
        t.border_strong
    } else {
        t.raised
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            " Cancel ",
            Style::default().fg(t.text).bg(cancel_bg),
        ))
        .alignment(Alignment::Center),
        foot[0],
    );
    sheet.hitmap.push(foot[0], AddSyncHitTarget::Cancel);

    if !enabled {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(
                    &format!("{}  ", sheet.disabled_hint()),
                    usize::from(foot[1].width),
                ),
                Style::default().fg(t.disabled_fg).bg(t.sheet_bg),
            ))
            .alignment(Alignment::Right),
            foot[1],
        );
    }
    let cta_bg = if !enabled {
        t.disabled_bg
    } else if sheet.cta_pressed {
        Color::Rgb(0x00, 0x5B, 0xB5)
    } else if sheet.hitmap.is_hovered(AddSyncHitTarget::StartSyncingBtn) {
        t.focus_ring
    } else {
        t.btn_bg
    };
    let cta_fg = if enabled { t.btn_fg } else { t.disabled_fg };
    f.render_widget(
        Paragraph::new(Line::styled(
            "  Start Syncing →  ",
            Style::default()
                .fg(cta_fg)
                .bg(cta_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        foot[2],
    );
    sheet
        .hitmap
        .push(foot[2], AddSyncHitTarget::StartSyncingBtn);

    match sheet.sub_overlay {
        AddSyncSubOverlay::None => {}
        AddSyncSubOverlay::SyncSettings => render_sync_settings_sub(f, bounds, sheet, t),
        AddSyncSubOverlay::CreateChannel => render_create_channel_sub(f, bounds, sheet, t),
        AddSyncSubOverlay::BrowseFallback => render_browse_fallback(f, bounds, sheet, t),
    }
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
    // INVARIANT: Rounded border cells keep `t.sheet_bg` so zero dark squares bleed at corners.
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
        let btn_w = 34_u16.min(inner.width.saturating_sub(2));
        let btn = Rect::new(
            inner.x + (inner.width.saturating_sub(btn_w)) / 2,
            mid_y,
            btn_w,
            1,
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                " + Create Your First Private Channel ",
                Style::default()
                    .fg(t.btn_fg)
                    .bg(t.btn_bg)
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Center),
            btn,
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
                truncate_text(txt, usize::from(fr.width)),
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
            t.hover_bg
        } else {
            t.input_bg
        };
        let dot = if selected { " ● " } else { " ○ " };
        let dot_fg = if selected { t.focus_ring } else { t.muted };
        let (cnt, bytes) = channel_usage(&state.bindings, *ch_id);
        let meta = if selected {
            format!("{}  ✓ ", format_channel_meta(cnt, bytes))
        } else {
            format!("{} ", format_channel_meta(cnt, bytes))
        };
        let cols =
            Layout::horizontal([C::Min(10), C::Length(meta.chars().count() as u16)]).split(r);
        f.render_widget(Block::default().style(Style::default().bg(bg)), r);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(dot, Style::default().fg(dot_fg).bg(bg)),
                Span::styled(
                    truncate_text(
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
            t.hover_bg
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
    t: &ThemeTokens,
) {
    let rect = centered(bounds, bounds.width.saturating_sub(6).clamp(44, 70), 18);
    let inner = draw_sequoia_sheet(
        f,
        rect,
        bounds,
        t,
        "Sync settings",
        &mut sheet.hitmap,
        AddSyncHitTarget::SettingsCancel,
    );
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
                format!(" {} {label}", if sel { "⬤" } else { "◯" }),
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
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    opt(
        f,
        rows[1],
        sheet.sync_mode == SyncMode::Mirror,
        "Keep on this device & Telegram",
        AddSyncHitTarget::ModeMirror,
        &mut sheet.hitmap,
    );
    opt(
        f,
        rows[2],
        sheet.sync_mode == SyncMode::OnDemand,
        "Keep in Telegram only (save disk space)",
        AddSyncHitTarget::ModeOnDemand,
        &mut sheet.hitmap,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "WHEN YOU DELETE A FILE LOCALLY",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        rows[4],
    );
    opt(
        f,
        rows[5],
        sheet.delete_policy == DeletePolicy::KeepRemote,
        "Keep backup in Telegram (Recommended)",
        AddSyncHitTarget::DeleteKeep,
        &mut sheet.hitmap,
    );
    opt(
        f,
        rows[6],
        sheet.delete_policy == DeletePolicy::Mirror,
        "Delete from both places",
        AddSyncHitTarget::DeleteMirror,
        &mut sheet.hitmap,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "SUBFOLDER INSIDE CHANNEL (OPTIONAL)",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        rows[8],
    );
    render_recessed_box(
        f,
        rows[9],
        &sheet.subfolder,
        "Leave blank to use channel root",
        sheet.focus == AddSyncFocus::SubfolderInput,
        t,
    );
    let foot = Layout::horizontal([C::Length(10), C::Min(2), C::Length(10)]).split(rows[11]);
    f.render_widget(
        Paragraph::new(Line::styled(
            " Cancel ",
            Style::default().fg(t.text).bg(t.raised),
        ))
        .alignment(Alignment::Center),
        foot[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            " Done ",
            Style::default()
                .fg(t.btn_fg)
                .bg(t.btn_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        foot[2],
    );
    sheet.hitmap.push(foot[0], AddSyncHitTarget::SettingsCancel);
    sheet.hitmap.push(foot[2], AddSyncHitTarget::SettingsDone);
}

fn render_create_channel_sub(
    f: &mut Frame<'_>,
    bounds: Rect,
    sheet: &mut AddSyncSheetState,
    t: &ThemeTokens,
) {
    let rect = centered(bounds, bounds.width.saturating_sub(6).clamp(42, 62), 11);
    let inner = draw_sequoia_sheet(
        f,
        rect,
        bounds,
        t,
        "New Private Channel",
        &mut sheet.hitmap,
        AddSyncHitTarget::CreateCancel,
    );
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
    render_recessed_box(
        f,
        rows[1],
        &sheet.new_channel_title,
        "TgTrunk Vault",
        true,
        t,
    );
    sheet
        .hitmap
        .push(rows[1], AddSyncHitTarget::CreateTitleInput);
    if let Some(err) = &sheet.error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(err, usize::from(rows[2].width)),
                Style::default().fg(t.danger).bg(t.sheet_bg),
            )),
            rows[2],
        );
    }
    let foot = Layout::horizontal([C::Length(10), C::Min(2), C::Length(18)]).split(rows[4]);
    f.render_widget(
        Paragraph::new(Line::styled(
            " Cancel ",
            Style::default().fg(t.text).bg(t.raised),
        ))
        .alignment(Alignment::Center),
        foot[0],
    );
    let ok = !sheet.creating_channel && !sheet.new_channel_title.trim().is_empty();
    f.render_widget(
        Paragraph::new(Line::styled(
            " Create Channel ",
            Style::default()
                .fg(if ok { t.btn_fg } else { t.disabled_fg })
                .bg(if ok { t.btn_bg } else { t.disabled_bg })
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        foot[2],
    );
    sheet.hitmap.push(foot[0], AddSyncHitTarget::CreateCancel);
    sheet.hitmap.push(foot[2], AddSyncHitTarget::CreateSubmit);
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

fn render_recessed_box(
    f: &mut Frame<'_>,
    area: Rect,
    value: &str,
    placeholder: &str,
    focused: bool,
    t: &ThemeTokens,
) {
    let border = if focused { t.focus_ring } else { t.hairline };
    // INVARIANT: Rounded border cells use `t.sheet_bg` so zero `#1A1A1C` corner bleed occurs.
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border).bg(t.sheet_bg))
        .style(Style::default().bg(t.sheet_bg));
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(
        Block::default().style(Style::default().bg(t.input_bg)),
        inner,
    );
    let shown = if value.is_empty() { placeholder } else { value };
    let fg = if value.is_empty() {
        t.placeholder
    } else {
        t.text
    };
    let pad = u16::from(inner.width >= 4);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_text(shown, usize::from(inner.width.saturating_sub(pad * 2))),
            Style::default().fg(fg).bg(t.input_bg),
        )),
        Rect::new(
            inner.x.saturating_add(pad),
            inner.y,
            inner.width.saturating_sub(pad * 2),
            inner.height,
        ),
    );
}

fn draw_sequoia_sheet(
    f: &mut Frame<'_>,
    sheet: Rect,
    bounds: Rect,
    t: &ThemeTokens,
    title: &str,
    hm: &mut super::add_sync_sheet::AddSyncHitMap,
    close_tgt: AddSyncHitTarget,
) -> Rect {
    dim_backdrop(f, bounds, sheet);
    let show_shadow = bounds.width >= 90
        && bounds.height >= 28
        && !matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty);
    f.render_widget(Clear, sheet);
    if show_shadow {
        f.render_stateful_widget(
            rat_widget::shadow::Shadow::new()
                .direction(rat_widget::shadow::ShadowDirection::BottomRight)
                .style(Style::default().bg(t.shadow_bg)),
            sheet,
            &mut (),
        );
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.hairline).bg(t.sheet_bg))
        .style(Style::default().bg(t.sheet_bg).fg(t.text))
        .padding(ratatui::widgets::Padding::horizontal(1));
    let inner = block.inner(sheet);
    f.render_widget(block, sheet);
    let chrome = Layout::vertical([C::Length(1), C::Length(1), C::Min(2)]).split(inner);
    let hdr = Layout::horizontal([C::Min(10), C::Length(7)]).split(chrome[0]);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("● ● ●  ", Style::default().fg(t.muted).bg(t.sheet_bg)),
            Span::styled(
                title,
                Style::default()
                    .fg(t.text)
                    .bg(t.sheet_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]))
        .style(Style::default().bg(t.sheet_bg)),
        hdr[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "Esc ×",
            Style::default().fg(t.muted).bg(t.sheet_bg),
        ))
        .alignment(Alignment::Right),
        hdr[1],
    );
    hm.push(hdr[1], close_tgt);
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(chrome[1].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        chrome[1],
    );
    chrome[2]
}

fn channel_usage(bindings: &[BindingStatus], cid: tgtrunk_model::ChannelId) -> (usize, u64) {
    let mut n = 0_usize;
    let mut bytes = 0_u64;
    for b in bindings {
        if b.binding.channel_id == cid {
            n += 1;
            bytes = bytes.saturating_add(b.synced_count as u64);
        }
    }
    let _ = bytes;
    (n, 0)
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
