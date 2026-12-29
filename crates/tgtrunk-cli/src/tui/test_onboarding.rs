//! Headless TDD tests for the `rat-widget 4.1.0` Onboarding screen.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use rat_event::{HandleEvent, Regular};
use rat_focus::HasFocus;
use rat_widget::button::{Button, ButtonState};
use rat_widget::event::ButtonOutcome;
use rat_widget::text::clipboard::{Clipboard, LocalClipboard};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;
use termprofile::TermProfile;
use tgtrunk_model::{ChannelId, UiPreferences};

use super::launch_screen_for;
use super::onboarding::{self, AuthSubStep, OnboardingChannel, OnboardingState};
use super::onboarding_port::{
    AuthMethod, CodeDeliveryKind, OnboardingIntent, RenderClock, ViewLoadState, WaitCodeMeta,
};
use super::state::ActiveScreen;
use super::theme::{ThemeTokens, resolve_term_profile_for_os};

fn theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

fn render_frame(
    w: u16,
    h: u16,
    ui: &mut OnboardingState,
    clock: RenderClock,
) -> ratatui::buffer::Buffer {
    let t = theme();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| onboarding::render(f, f.area(), ui, &t, clock))
        .expect("draw");
    term.backend().buffer().clone()
}

fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn rat_widget_button_cancels_when_pointer_drags_off_before_release() {
    let mut state = ButtonState::default();
    let area = Rect::new(10, 5, 14, 1);
    let mut term = Terminal::new(TestBackend::new(40, 12)).expect("term");
    term.draw(|f| {
        f.render_stateful_widget(Button::new("Continue"), area, &mut state);
    })
    .expect("draw");

    let down = state.handle(
        &mouse(MouseEventKind::Down(MouseButton::Left), 12, 5),
        Regular,
    );
    assert_eq!(down, ButtonOutcome::Changed);
    let drag = state.handle(
        &mouse(MouseEventKind::Drag(MouseButton::Left), 2, 1),
        Regular,
    );
    let _ = drag;
    let up_outside = state.handle(&mouse(MouseEventKind::Up(MouseButton::Left), 2, 1), Regular);
    assert_ne!(up_outside, ButtonOutcome::Pressed);

    // Releasing inside fires Pressed.
    let _ = state.handle(
        &mouse(MouseEventKind::Down(MouseButton::Left), 12, 5),
        Regular,
    );
    let up_inside = state.handle(
        &mouse(MouseEventKind::Up(MouseButton::Left), 12, 5),
        Regular,
    );
    assert_eq!(up_inside, ButtonOutcome::Pressed);
}

#[test]
fn step1_paste_mask_toggle_auth_default_and_disabled_continue() {
    let mut ui = OnboardingState::new();
    let clip = LocalClipboard::new();
    assert_eq!(ui.selected_auth_method(), AuthMethod::Phone);
    let buf = render_frame(120, 38, &mut ui, RenderClock::default());
    let text = buffer_text(&buf);
    assert!(text.contains("Connect TgTrunk to Telegram"));
    assert!(text.contains("Phone + Code") && text.contains("QR Code (Fastest)"));
    assert!(text.contains("Paste") && text.contains("Show") && text.contains("Continue"));
    assert!(!ui.can_continue_step1());

    // Clicking disabled Continue keeps Step 1 and shows an inline validation message.
    let cont = ui.continue_btn.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), cont.x + 1, cont.y),
        &clip,
    );
    let res = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), cont.x + 1, cont.y),
        &clip,
    );
    assert!(res.is_none() && ui.step == 1 && ui.auth_error.is_some());

    // Clicking API ID's Paste button inserts clipboard text stripped of whitespace.
    clip.set_string(" 1234 5678 \n").expect("clip set");
    let pid = ui.paste_api_id.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), pid.x + 1, pid.y),
        &clip,
    );
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), pid.x + 1, pid.y),
        &clip,
    );
    assert_eq!(ui.api_id.text(), "12345678");

    // Clicking API Hash's Paste button fills secret; masked by default, revealed by Show button.
    let raw_hash = "0123456789abcdef0123456789abcdef";
    clip.set_string(raw_hash).expect("clip set");
    let ph = ui.paste_api_hash.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), ph.x + 1, ph.y),
        &clip,
    );
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), ph.x + 1, ph.y),
        &clip,
    );
    assert!(ui.can_continue_step1());

    let masked = buffer_text(&render_frame(120, 38, &mut ui, RenderClock::default()));
    assert!(!masked.contains(raw_hash));
    let show = ui.toggle_hash.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), show.x + 1, show.y),
        &clip,
    );
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), show.x + 1, show.y),
        &clip,
    );
    let revealed = buffer_text(&render_frame(120, 38, &mut ui, RenderClock::default()));
    assert!(revealed.contains(raw_hash) && revealed.contains("Hide"));
}

#[test]
fn step2a_qr_preview_uses_solid_white_quiet_zone_and_fits_80x24() {
    let mut ui = OnboardingState::new();
    ui.step = 2;
    ui.auth_step = AuthSubStep::QrPreview;
    ui.qr_link = "tg://login?token=PREVIEW_ONLY_DO_NOT_SCAN".to_owned();

    let buf_wide = render_frame(120, 38, &mut ui, RenderClock::default());
    let wide = buffer_text(&buf_wide);
    assert!(wide.contains("Preview") && wide.contains("Copy Link") && wide.contains("Use Phone"));
    // Verify at least one QR cell sits on solid `#FFFFFF` (never dark-mode inverted).
    let has_white_bg = buf_wide
        .content()
        .iter()
        .any(|c| c.bg == Color::Rgb(255, 255, 255));
    assert!(
        has_white_bg,
        "QR quiet zone must use solid #FFFFFF background"
    );

    let buf_compact = render_frame(80, 24, &mut ui, RenderClock::default());
    let compact = buffer_text(&buf_compact);
    assert!(compact.contains("Copy Link") && compact.contains("Use Phone"));

    // Copy Link emits OnboardingIntent::CopyText with exact QR URI.
    let clip = LocalClipboard::new();
    let copy_area = ui.copy_link_btn.area;
    let _ = ui.handle_event(
        &mouse(
            MouseEventKind::Down(MouseButton::Left),
            copy_area.x + 1,
            copy_area.y,
        ),
        &clip,
    );
    let intent = ui.handle_event(
        &mouse(
            MouseEventKind::Up(MouseButton::Left),
            copy_area.x + 1,
            copy_area.y,
        ),
        &clip,
    );
    assert_eq!(intent, Some(OnboardingIntent::CopyText(ui.qr_link.clone())));
}

#[test]
fn step2b_busy_locks_submit_and_shows_throbber() {
    let mut ui = OnboardingState::new();
    ui.step = 2;
    ui.auth_step = AuthSubStep::Phone;
    ui.phone.set_text("+1 555 010 9999");
    ui.set_busy("Connecting…");
    let text = buffer_text(&render_frame(
        120,
        38,
        &mut ui,
        RenderClock { elapsed_ms: 150 },
    ));
    assert!(text.contains("Connecting"));

    let clip = LocalClipboard::new();
    let submit = ui.submit_auth_btn.area;
    let _ = ui.handle_event(
        &mouse(
            MouseEventKind::Down(MouseButton::Left),
            submit.x + 1,
            submit.y,
        ),
        &clip,
    );
    let res = ui.handle_event(
        &mouse(
            MouseEventKind::Up(MouseButton::Left),
            submit.x + 1,
            submit.y,
        ),
        &clip,
    );
    assert!(res.is_none() && ui.busy);
}

#[test]
fn step3_skeleton_single_click_autostart_and_add_folder_handoff() {
    let mut ui = OnboardingState::new();
    ui.step = 3;
    ui.channels_load = ViewLoadState::Loading;
    assert!(
        ui.autostart.checked,
        "Start at login must default to checked"
    );

    // Loading state renders SkeletonList shimmer cleanly at 80x24 without panicking.
    let _ = render_frame(80, 24, &mut ui, RenderClock { elapsed_ms: 250 });

    ui.channels_load = ViewLoadState::Ready;
    ui.folder_input.set_text(r"D:\Projects\Work");
    ui.set_channels(vec![
        OnboardingChannel {
            channel_id: ChannelId::new(-100_111),
            title: "Personal Vault".to_owned(),
        },
        OnboardingChannel {
            channel_id: ChannelId::new(-100_222),
            title: "Work Backups".to_owned(),
        },
    ]);
    let buf = render_frame(120, 38, &mut ui, RenderClock::default());
    let text = buffer_text(&buf);
    assert!(
        text.contains("Personal Vault") && !text.contains("-100111") && !text.contains("-100_111")
    );
    assert!(
        text.contains("Start background sync when I sign in") && text.contains("Start Syncing")
    );
    assert!(text.contains("Skip for now"));

    // Single-click toggles the checkbox immediately (not double-click).
    let clip = LocalClipboard::new();
    let cb = ui.autostart.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), cb.x + 1, cb.y),
        &clip,
    );
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), cb.x + 1, cb.y),
        &clip,
    );
    assert!(!ui.autostart.checked);

    // Start Syncing emits Finish with the active FirstSyncDraft + autostart flag.
    let fin = ui.finish_btn.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), fin.x + 1, fin.y),
        &clip,
    );
    let intent = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), fin.x + 1, fin.y),
        &clip,
    );
    assert!(matches!(
        intent,
        Some(OnboardingIntent::Finish {
            mappings,
            start_at_login: false,
        }) if mappings.len() == 1 && mappings[0].channel_id == ChannelId::new(-100_111)
    ));

    // Tab moves focus inside FocusBuilder ring cleanly.
    ui.step = 1;
    let _ = render_frame(120, 38, &mut ui, RenderClock::default());
    let _ = ui.handle_event(&key(KeyCode::Tab, KeyModifiers::NONE), &clip);
    assert!(ui.api_hash.is_focused() || ui.paste_api_id.is_focused());
}

#[test]
fn launch_screen_skips_api_keys_when_signed_in_with_zero_folders() {
    assert_eq!(launch_screen_for(false, 0), (ActiveScreen::Onboarding, 1));
    assert_eq!(launch_screen_for(true, 0), (ActiveScreen::Onboarding, 3));
    assert_eq!(launch_screen_for(true, 2), (ActiveScreen::Files, 1));
}

#[test]
fn onboarding_step1_snapshot_is_deterministic() {
    let mut ui = OnboardingState::new();
    let frame = buffer_text(&render_frame(80, 24, &mut ui, RenderClock::default()));
    insta::assert_snapshot!("onboarding_step1_80x24", frame);
}

#[test]
fn os_term_profile_handles_wt_session_and_no_color() {
    assert_eq!(
        resolve_term_profile_for_os(
            TermProfile::Ansi16,
            true,
            true,
            None,
            Some("truecolor"),
            None
        ),
        TermProfile::NoColor
    );
    #[cfg(target_os = "windows")]
    assert_eq!(
        resolve_term_profile_for_os(TermProfile::Ansi16, false, true, None, None, None),
        TermProfile::TrueColor
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        resolve_term_profile_for_os(
            TermProfile::TrueColor,
            false,
            false,
            Some("Apple_Terminal"),
            None,
            None
        ),
        TermProfile::Ansi256
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        resolve_term_profile_for_os(
            TermProfile::Ansi16,
            false,
            false,
            None,
            None,
            Some("xterm-kitty")
        ),
        TermProfile::TrueColor
    );
}

#[test]
fn apple_dark_layered_surfaces_traffic_lights_and_focus_only_ring() {
    let mut ui = OnboardingState::new();
    let buf = render_frame(120, 38, &mut ui, RenderClock::default());
    // Full-height macOS sidebar (>= 96 cols): left edge is chrome (#1C1C1E), stage is surface (#242426), bottom bar is chrome.
    assert_eq!(buf[(0, 0)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(23, 0)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(119, 0)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert_eq!(buf[(0, 37)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(119, 37)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(119, 10)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert!(
        buf.content()
            .iter()
            .any(|c| c.bg == Color::Rgb(0x1A, 0x1A, 0x1C))
    );
    assert!(
        buf.content()
            .iter()
            .any(|c| c.fg == Color::Rgb(0x0A, 0x84, 0xFF))
    );
    assert!(
        buf.content()
            .iter()
            .any(|c| c.fg == Color::Rgb(0xFF, 0x5F, 0x56))
    );
    // Red traffic light emits Quit on click.
    let clip = LocalClipboard::new();
    let red = ui.close_dot_area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), red.x, red.y),
        &clip,
    );
    let intent = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), red.x, red.y),
        &clip,
    );
    assert_eq!(intent, Some(OnboardingIntent::Quit));
}

#[test]
fn phone_normalizer_and_resend_code_state_machine() {
    assert_eq!(
        onboarding::normalize_e164("+1 (425) 555-0199"),
        "+14255550199"
    );
    assert_eq!(
        onboarding::normalize_e164(" +44-7911 123456 "),
        "+447911123456"
    );

    let mut ui = OnboardingState::new();
    ui.step = 2;
    ui.auth_step = AuthSubStep::Code;
    ui.set_wait_code_meta(WaitCodeMeta {
        delivery: CodeDeliveryKind::TelegramMessage,
        next_delivery: Some(CodeDeliveryKind::Sms),
        timeout_secs: 48,
        masked_target: None,
    });
    let waiting = buffer_text(&render_frame(120, 38, &mut ui, RenderClock::default()));
    assert!(waiting.contains("\"Telegram\" chat") && waiting.contains("Resend in"));

    // Once countdown expires, Resend button becomes clickable and switches to Sending….
    ui.expire_resend_countdown();
    let ready = buffer_text(&render_frame(120, 38, &mut ui, RenderClock::default()));
    assert!(ready.contains("Resend via SMS"));
    let clip = LocalClipboard::new();
    let r = ui.resend_btn.area;
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y),
        &clip,
    );
    let intent = ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), r.x + 1, r.y),
        &clip,
    );
    assert_eq!(intent, Some(OnboardingIntent::ResendCode));
    assert!(ui.resend_in_flight);
    ui.mark_resend_ok(30);
    let sent = buffer_text(&render_frame(120, 38, &mut ui, RenderClock::default()));
    assert!(sent.contains("New code sent"));
}

#[test]
fn qr_guard_shows_resize_fallback_on_tiny_terminal() {
    let mut ui = OnboardingState::new();
    ui.step = 2;
    ui.auth_step = AuthSubStep::QrPreview;
    let tiny = buffer_text(&render_frame(44, 14, &mut ui, RenderClock::default()));
    assert!(tiny.contains("Widen terminal") || tiny.contains("Copy Link"));
}
