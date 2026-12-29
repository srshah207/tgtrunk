//! GOAL: Full-screen macOS Onboarding renderer (Steps 1-2 flush grid + QR + Step 3 dispatch).
//! FLOW: `render` -> `shell::render_onboarding_shell` -> Step 1/2/3 -> Native cursor placement.
//! INVARIANT: Uses `mac_primitives::render_mac_input` (zero corner bleed) and `Colors::Normal` QR.

use std::time::Instant;

use qrcode::{EcLevel, QrCode};
use rat_widget::button::{Button, ButtonStyle};
use rat_widget::radio::Radio;
use rat_widget::text::HasScreenCursor;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Direction, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use throbber_widgets_tui::{BRAILLE_EIGHT, Throbber, WhichUse};
use tui_qrcode::{Colors as QrColors, QrCodeWidget, QuietZone};

use super::first_sync::Step3Overlay;
use super::first_sync_render;
use super::mac_primitives::render_mac_input;
use super::onboarding::{AuthSubStep, MAX_AUTH_ATTEMPTS, OnboardingState};
use super::onboarding_port::{AuthMethod, RenderClock};
use super::shell::render_onboarding_shell;
use super::theme::{ThemeTokens, os_paste_shortcut, os_reveal_shortcut};
use super::widgets::truncate_text;

pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    clock: RenderClock,
) {
    let step = ui.step.clamp(1, 3);
    let is_qr = step == 2 && ui.auth_step == AuthSubStep::QrPreview;
    let compact = area.width < 90 || area.height < 28;
    let hints = step_footer_hints(step, is_qr, ui);
    let (body, close_dot) = render_onboarding_shell(f, area, step, t, &hints);
    ui.close_dot_area = close_dot;

    if body.width < 20 || body.height < 8 {
        return;
    }

    match step {
        2 => {
            let content = centered_form_rect(
                body,
                if is_qr { 74 } else { 62 },
                if is_qr { 15 } else { 11 },
            );
            render_step2(f, content, ui, t, compact);
        }
        3 => {
            let pad_x = if body.width >= 90 { 2 } else { 1 };
            let pad_y = u16::from(body.height >= 26);
            let inner = Rect::new(
                body.x.saturating_add(pad_x),
                body.y.saturating_add(pad_y),
                body.width.saturating_sub(pad_x * 2),
                body.height.saturating_sub(pad_y * 2),
            );
            first_sync_render::render_step3(f, inner, area, ui, t, clock, compact);
        }
        _ => {
            let content = centered_form_rect(body, 62, 16);
            render_step1(f, content, ui, t, compact);
        }
    }

    // Place terminal's native blinking beam cursor on whichever TextInput owns focus.
    let cursor = match step {
        1 => ui
            .api_id
            .screen_cursor()
            .or_else(|| ui.api_hash.screen_cursor()),
        2 => match ui.auth_step {
            AuthSubStep::Phone => ui.phone.screen_cursor(),
            AuthSubStep::Code => ui.code.screen_cursor(),
            AuthSubStep::Password => ui.password.screen_cursor(),
            AuthSubStep::QrPreview => None,
        },
        _ if ui.overlay == Step3Overlay::None
            && ui.mappings.is_empty()
            && !ui.channel_choice.popup.is_active() =>
        {
            ui.folder_input.screen_cursor()
        }
        _ if ui.overlay == Step3Overlay::AddFolderSheet && !ui.channel_choice.popup.is_active() => {
            ui.folder_input.screen_cursor()
        }
        _ => None,
    };
    if let Some((cx, cy)) = cursor
        && !ui.busy
    {
        f.set_cursor_position((cx, cy));
    }
}

/// Centers ergonomic forms inside the full-bleed stage so inputs never stretch awkwardly.
fn centered_form_rect(body: Rect, max_w: u16, content_h: u16) -> Rect {
    let h_pad = if body.width > 80 { 4 } else { 1 };
    let w = body.width.saturating_sub(h_pad * 2).min(max_w);
    let x = body.x.saturating_add(body.width.saturating_sub(w) / 2);
    let top_pad = body.height.saturating_sub(content_h) / 3;
    Rect::new(
        x,
        body.y.saturating_add(top_pad),
        w,
        body.height.saturating_sub(top_pad),
    )
}

fn render_step1(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    compact: bool,
) {
    let gap = u16::from(!compact);
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(gap),
        C::Length(1), // API ID label + [Paste]
        C::Length(3), // API ID box (full width)
        C::Length(gap),
        C::Length(1), // API Hash label + [Show] [Paste]
        C::Length(3), // API Hash box (exact same x & width)
        C::Length(gap),
        C::Length(1), // SIGN-IN METHOD
        C::Length(1), // Radio
        C::Length(1), // err or divider
        C::Length(1), // Continue →
        C::Min(0),
    ])
    .split(area);

    f.render_widget(
        Paragraph::new(Line::styled(
            "Connect TgTrunk to Telegram",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "Your credentials stay local on this device.",
            t.muted_style(),
        )),
        rows[1],
    );
    let link_lbl = "Open my.telegram.org ↗";
    let link_w = rows[2].width.min(link_lbl.chars().count() as u16);
    f.render_stateful_widget(
        Button::new(link_lbl)
            .left_aligned()
            .styles(link_button_style(t)),
        Rect::new(rows[2].x, rows[2].y, link_w, 1),
        &mut ui.open_browser,
    );

    // FLOW: [1/3] Flush label row with right-aligned [Paste] directly above full-width box.
    let id_badge = if ui.api_id_valid() {
        Span::styled("  ✓ Valid", Style::default().fg(t.ok))
    } else if !ui.api_id.text().trim().is_empty() {
        Span::styled("  positive number", Style::default().fg(t.danger))
    } else {
        Span::raw("")
    };
    let id_hdr = Layout::horizontal([C::Min(12), C::Length(9)]).split(rows[4]);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("API ID", Style::default().fg(t.sub)),
            id_badge,
        ])),
        id_hdr[0],
    );
    f.render_stateful_widget(
        Button::new(" Paste ").styles(secondary_button_style(t)),
        id_hdr[1],
        &mut ui.paste_api_id,
    );
    let id_invalid = ui.auth_error.is_some() && !ui.api_id_valid();
    render_mac_input(
        f,
        rows[5],
        &mut ui.api_id,
        false,
        id_invalid,
        "e.g. 12345678",
        t,
    );

    // FLOW: [2/3] Flush label row with right-aligned [Show] [Paste] directly above box.
    let h_len = ui.api_hash.text().trim().len();
    let hash_badge = if ui.api_hash_valid() {
        Span::styled(format!("  {h_len}/32 ✓"), Style::default().fg(t.ok))
    } else if h_len == 0 {
        Span::styled("  0/32", t.muted_style())
    } else if h_len > 32 {
        Span::styled(format!("  {h_len}/32"), Style::default().fg(t.danger))
    } else {
        Span::styled(format!("  {h_len}/32"), Style::default().fg(t.warn))
    };
    let h_hdr =
        Layout::horizontal([C::Min(12), C::Length(8), C::Length(1), C::Length(9)]).split(rows[7]);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("API Hash", Style::default().fg(t.sub)),
            hash_badge,
        ])),
        h_hdr[0],
    );
    f.render_stateful_widget(
        Button::new(if ui.reveal_api_hash {
            " Hide "
        } else {
            " Show "
        })
        .styles(secondary_button_style(t)),
        h_hdr[1],
        &mut ui.toggle_hash,
    );
    f.render_stateful_widget(
        Button::new(" Paste ").styles(secondary_button_style(t)),
        h_hdr[3],
        &mut ui.paste_api_hash,
    );
    let hash_invalid = ui.auth_error.is_some() && !ui.api_hash_valid();
    render_mac_input(
        f,
        rows[8],
        &mut ui.api_hash,
        !ui.reveal_api_hash,
        hash_invalid,
        "32-character hex key",
        t,
    );

    // FLOW: [3/3] Sign-in method + `#323236` hairline + flush-right primary CTA.
    f.render_widget(
        Paragraph::new(Line::styled(
            "SIGN-IN METHOD",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        rows[10],
    );
    let radio = Radio::new()
        .direction(Direction::Horizontal)
        .spacing(2)
        .item(AuthMethod::QrPreview, "QR Code (Fastest)")
        .item(AuthMethod::Phone, "Phone + Code")
        .style(Style::default().fg(t.muted).bg(t.surface))
        .select_style(
            Style::default()
                .fg(t.text)
                .bg(t.active_pill_bg)
                .add_modifier(Modifier::BOLD),
        )
        .focus_style(
            Style::default()
                .fg(t.text)
                .bg(t.active_pill_bg)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(radio, rows[11], &mut ui.auth_method);

    if let Some(err) = &ui.auth_error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(err, usize::from(rows[12].width)),
                Style::default().fg(t.danger),
            )),
            rows[12],
        );
    } else {
        f.render_widget(
            Paragraph::new(Line::styled(
                "─".repeat(usize::from(rows[12].width)),
                Style::default().fg(t.divider),
            )),
            rows[12],
        );
    }
    let cta_cols = Layout::horizontal([C::Min(4), C::Length(16)]).split(rows[13]);
    f.render_stateful_widget(
        Button::new("  Continue →  ").styles(primary_button_style(ui.can_continue_step1(), t)),
        cta_cols[1],
        &mut ui.continue_btn,
    );
}

fn render_step2(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    compact: bool,
) {
    if ui.auth_step == AuthSubStep::QrPreview {
        render_step2_qr(f, area, ui, t, compact);
        return;
    }
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(2),
        C::Length(1), // label-row pills ([Show] [Paste]) flush above box
        C::Length(3), // full-width input box
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Min(0),
    ])
    .split(area);

    let (title, hint, placeholder, submit_lbl, has_toggle) = match ui.auth_step {
        AuthSubStep::Phone => (
            "Enter your phone number",
            "Format: +1 425 555 0199 (spaces removed automatically)".to_owned(),
            "+1 425 555 0199",
            "Send Code",
            false,
        ),
        AuthSubStep::Code => (
            "Enter your verification code",
            ui.otp_delivery_hint(),
            "5-digit code",
            "Verify",
            false,
        ),
        AuthSubStep::Password => (
            "Two-step verification",
            ui.password_hint.as_deref().map_or_else(
                || "Enter your Telegram cloud password".to_owned(),
                |h| format!("Hint: {h}"),
            ),
            "Cloud password",
            "Unlock →",
            true,
        ),
        AuthSubStep::QrPreview => unreachable!(),
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            title,
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )),
        rows[0],
    );
    let left = MAX_AUTH_ATTEMPTS.saturating_sub(ui.auth_attempts);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(hint, t.muted_style()),
            Span::styled(
                format!("  ({left}/{MAX_AUTH_ATTEMPTS} left)"),
                t.muted_style(),
            ),
        ]))
        .wrap(ratatui::widgets::Wrap { trim: true }),
        rows[1],
    );
    let err = ui.auth_error.is_some() && !ui.busy;
    if has_toggle {
        let lbl_cols = Layout::horizontal([C::Min(10), C::Length(8), C::Length(1), C::Length(9)])
            .split(rows[2]);
        f.render_widget(
            Paragraph::new(Line::styled("Password", Style::default().fg(t.sub))),
            lbl_cols[0],
        );
        f.render_stateful_widget(
            Button::new(if ui.reveal_password {
                " Hide "
            } else {
                " Show "
            })
            .styles(secondary_button_style(t)),
            lbl_cols[1],
            &mut ui.toggle_pw,
        );
        f.render_stateful_widget(
            Button::new(" Paste ").styles(secondary_button_style(t)),
            lbl_cols[3],
            &mut ui.paste_auth,
        );
        render_mac_input(
            f,
            rows[3],
            &mut ui.password,
            !ui.reveal_password,
            err,
            placeholder,
            t,
        );
    } else {
        let field_lbl = if ui.auth_step == AuthSubStep::Phone {
            "Phone number"
        } else {
            "Verification code"
        };
        let lbl_cols = Layout::horizontal([C::Min(10), C::Length(9)]).split(rows[2]);
        f.render_widget(
            Paragraph::new(Line::styled(field_lbl, Style::default().fg(t.sub))),
            lbl_cols[0],
        );
        f.render_stateful_widget(
            Button::new(" Paste ").styles(secondary_button_style(t)),
            lbl_cols[1],
            &mut ui.paste_auth,
        );
        let input = if ui.auth_step == AuthSubStep::Phone {
            &mut ui.phone
        } else {
            &mut ui.code
        };
        render_mac_input(f, rows[3], input, false, err, placeholder, t);
    }

    if ui.busy {
        render_busy(f, rows[4], ui, t);
    } else if ui.resend_in_flight {
        let throbber = Throbber::default()
            .label("Sending…")
            .style(Style::default().fg(t.accent))
            .throbber_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
            .throbber_set(BRAILLE_EIGHT)
            .use_type(WhichUse::Spin);
        f.render_stateful_widget(throbber, rows[4], &mut ui.throbber);
    } else if let Some(msg) = &ui.auth_error {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(msg, usize::from(rows[4].width)),
                Style::default().fg(t.danger),
            )),
            rows[4],
        );
    } else if let Some((msg, is_ok)) = &ui.resend_status {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(msg, usize::from(rows[4].width)),
                Style::default().fg(if *is_ok { t.ok } else { t.danger }),
            )),
            rows[4],
        );
    }

    let btns = Layout::horizontal([
        C::Length(10),
        C::Length(1),
        C::Length(22),
        C::Min(2),
        C::Length(14),
    ])
    .split(rows[6]);
    f.render_stateful_widget(
        Button::new("← Back").styles(secondary_button_style(t)),
        btns[0],
        &mut ui.back_btn,
    );
    match ui.auth_step {
        AuthSubStep::Phone => {
            f.render_stateful_widget(
                Button::new("Use QR (Preview)").styles(link_button_style(t)),
                btns[2],
                &mut ui.use_qr_btn,
            );
        }
        AuthSubStep::Code => {
            let now = Instant::now();
            match ui.resend_button_label(now) {
                Some(lbl) => {
                    let enabled = ui.can_resend_now(now);
                    let style = if enabled {
                        secondary_button_style(t)
                    } else {
                        disabled_button_style(t)
                    };
                    f.render_stateful_widget(
                        Button::new(lbl).styles(style),
                        btns[2],
                        &mut ui.resend_btn,
                    );
                }
                None => {
                    f.render_stateful_widget(
                        Button::new("Change Number").styles(link_button_style(t)),
                        btns[2],
                        &mut ui.change_number_btn,
                    );
                }
            }
        }
        AuthSubStep::Password | AuthSubStep::QrPreview => {}
    }
    let cta_lbl = if ui.busy { "Working…" } else { submit_lbl };
    f.render_stateful_widget(
        Button::new(cta_lbl).styles(primary_button_style(ui.can_submit_step2(), t)),
        btns[4],
        &mut ui.submit_auth_btn,
    );
}

fn render_step2_qr(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    _compact: bool,
) {
    // Always use 2-column layout so a 33x17 EcLevel::L QR fits completely even at 80x24.
    let cols = Layout::horizontal([C::Length(35), C::Length(2), C::Min(18)]).split(area);
    let qr_outer = cols[0];
    let info_box = cols[2];

    let white_bg = Style::default()
        .fg(Color::Rgb(0, 0, 0))
        .bg(Color::Rgb(255, 255, 255));
    let qr_drawn = QrCode::with_error_correction_level(ui.qr_link.as_bytes(), EcLevel::L)
        .ok()
        .is_some_and(|code| {
            // `Colors::Normal` with `.fg(Black).bg(White)` renders true black-on-white scannable modules.
            let qr = QrCodeWidget::new(code)
                .quiet_zone(QuietZone::Disabled)
                .colors(QrColors::Normal)
                .style(white_bg);
            let qr_inner = Rect::new(
                qr_outer.x.saturating_add(2),
                qr_outer.y.saturating_add(1),
                qr_outer.width.saturating_sub(4),
                qr_outer.height.saturating_sub(2),
            );
            let needed = qr.size(qr_inner);
            if needed.width > qr_inner.width || needed.height > qr_inner.height {
                return false;
            }
            let frame_w = needed.width.saturating_add(4);
            let frame_h = needed.height.saturating_add(2);
            let frame_rect = centered(qr_outer, frame_w, frame_h);
            f.render_widget(Block::default().style(white_bg), frame_rect);
            let draw_rect = Rect::new(
                frame_rect.x.saturating_add(2),
                frame_rect.y.saturating_add(1),
                needed.width,
                needed.height,
            );
            f.render_widget(qr, draw_rect);
            true
        });
    if !qr_drawn {
        f.render_widget(
            Paragraph::new("Widen terminal to show the full QR code, or use Copy Link.")
                .style(Style::default().fg(t.warn))
                .wrap(ratatui::widgets::Wrap { trim: true }),
            qr_outer,
        );
    }

    let info_rows = Layout::vertical([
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
        C::Length(1),
        C::Min(0),
    ])
    .split(info_box);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Scan to Sign In",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )),
        info_rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "(Preview — sample token)",
            Style::default().fg(t.warn),
        )),
        info_rows[1],
    );
    f.render_widget(
        Paragraph::new("1. Open Telegram on phone").style(Style::default().fg(t.sub)),
        info_rows[3],
    );
    f.render_widget(
        Paragraph::new("2. Settings → Devices").style(Style::default().fg(t.sub)),
        info_rows[4],
    );
    f.render_widget(
        Paragraph::new("3. Link Desktop Device").style(Style::default().fg(t.sub)),
        info_rows[5],
    );

    let throbber = Throbber::default()
        .label("Refreshing…")
        .style(Style::default().fg(t.accent))
        .throbber_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
        .throbber_set(BRAILLE_EIGHT)
        .use_type(WhichUse::Spin);
    f.render_stateful_widget(throbber, info_rows[7], &mut ui.throbber);

    if let Some(note) = &ui.notice {
        f.render_widget(
            Paragraph::new(Line::styled(note.as_str(), Style::default().fg(t.ok))),
            info_rows[8],
        );
    }
    let btn_w = info_box.width.min(18);
    f.render_stateful_widget(
        Button::new("Copy Link").styles(secondary_button_style(t)),
        Rect::new(info_rows[9].x, info_rows[9].y, btn_w, 1),
        &mut ui.copy_link_btn,
    );
    let pair =
        Layout::horizontal([C::Length(11), C::Length(1), C::Length(10)]).split(info_rows[10]);
    f.render_stateful_widget(
        Button::new("Use Phone").styles(link_button_style(t)),
        pair[0],
        &mut ui.use_phone_btn,
    );
    f.render_stateful_widget(
        Button::new("← Back").styles(secondary_button_style(t)),
        pair[2],
        &mut ui.back_btn,
    );
}

pub(super) fn render_busy_inline(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
) {
    render_busy(f, area, ui, t);
}

fn render_busy(f: &mut Frame<'_>, area: Rect, ui: &mut OnboardingState, t: &ThemeTokens) {
    let throbber = Throbber::default()
        .label(ui.busy_label.as_str())
        .style(Style::default().fg(t.accent))
        .throbber_style(Style::default().fg(t.accent).add_modifier(Modifier::BOLD))
        .throbber_set(BRAILLE_EIGHT)
        .use_type(WhichUse::Spin);
    f.render_stateful_widget(throbber, area, &mut ui.throbber);
}

fn step_footer_hints(
    step: u8,
    is_qr: bool,
    ui: &OnboardingState,
) -> Vec<(&'static str, &'static str)> {
    match step {
        2 if is_qr => vec![("Esc", "Back"), ("Tab", "Next"), ("Enter", "Select")],
        2 => vec![
            ("Esc", "Back"),
            (os_paste_shortcut(), "Paste"),
            ("Enter", "Submit"),
        ],
        3 if matches!(
            ui.overlay,
            Step3Overlay::SyncSettingsGlobal | Step3Overlay::SyncSettingsRow(_)
        ) =>
        {
            vec![
                ("↑↓", "Choose option"),
                ("Space", "Select"),
                ("Esc", "Cancel"),
                ("Enter", "Save"),
            ]
        }
        3 if ui.overlay == Step3Overlay::None && !ui.mappings.is_empty() => vec![
            ("↑↓", "Select"),
            ("Enter", "Settings"),
            ("A", "Add"),
            ("Del", "Remove"),
            ("Ctrl+↵", "Start"),
        ],
        3 => vec![
            ("Tab", "Next"),
            ("Ctrl+N", "New channel"),
            ("Alt+S", "Settings"),
            ("Enter", "Start syncing"),
        ],
        _ => vec![
            ("Tab", "Next"),
            (os_reveal_shortcut(), "Show"),
            ("Enter", "Continue"),
        ],
    }
}

pub(super) fn primary_button_style(enabled: bool, t: &ThemeTokens) -> ButtonStyle {
    if !enabled {
        return disabled_button_style(t);
    }
    ButtonStyle {
        style: Style::default()
            .bg(t.btn_bg)
            .fg(t.btn_fg)
            .add_modifier(Modifier::BOLD),
        focus: Some(
            Style::default()
                .bg(t.focus_ring)
                .fg(t.btn_fg)
                .add_modifier(Modifier::BOLD),
        ),
        hover: Some(
            Style::default()
                .bg(t.focus_ring)
                .fg(t.btn_fg)
                .add_modifier(Modifier::BOLD),
        ),
        armed: Some(
            Style::default()
                .bg(t.pressed_bg)
                .fg(t.accent)
                .add_modifier(Modifier::BOLD),
        ),
        ..Default::default()
    }
}

pub(super) fn secondary_button_style(t: &ThemeTokens) -> ButtonStyle {
    ButtonStyle {
        style: Style::default().bg(t.raised).fg(t.text),
        focus: Some(
            Style::default()
                .bg(t.hover_bg)
                .fg(t.text)
                .add_modifier(Modifier::BOLD),
        ),
        hover: Some(Style::default().bg(t.hover_bg).fg(t.text)),
        armed: Some(Style::default().bg(t.pressed_bg).fg(t.text)),
        ..Default::default()
    }
}

pub(super) fn link_button_style(t: &ThemeTokens) -> ButtonStyle {
    ButtonStyle {
        style: Style::default()
            .bg(t.surface)
            .fg(t.accent)
            .add_modifier(Modifier::UNDERLINED),
        focus: Some(
            Style::default()
                .bg(t.surface)
                .fg(t.accent_hover)
                .add_modifier(Modifier::UNDERLINED | Modifier::BOLD),
        ),
        hover: Some(
            Style::default()
                .bg(t.surface)
                .fg(t.accent_hover)
                .add_modifier(Modifier::UNDERLINED),
        ),
        armed: Some(
            Style::default()
                .bg(t.surface)
                .fg(t.text)
                .add_modifier(Modifier::UNDERLINED),
        ),
        ..Default::default()
    }
}

fn disabled_button_style(t: &ThemeTokens) -> ButtonStyle {
    ButtonStyle {
        style: Style::default().bg(t.disabled_bg).fg(t.disabled_fg),
        focus: Some(Style::default().bg(t.disabled_bg).fg(t.disabled_fg)),
        hover: Some(Style::default().bg(t.disabled_bg).fg(t.disabled_fg)),
        armed: Some(Style::default().bg(t.disabled_bg).fg(t.disabled_fg)),
        ..Default::default()
    }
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
