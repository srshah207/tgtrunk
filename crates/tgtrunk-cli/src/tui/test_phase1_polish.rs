//! GOAL: Headless TDD tests for Phase 1 macOS primitives, full-height Setup sidebar, and live QR/resend.
//! FLOW: Render at 80x24 / 110x32 -> Assert zero corner bleed, flush inputs, sidebar collapse, auth states.
//! INVARIANT: Zero `Instant::now()` calls and zero secrets/IDs in rendered output.

use rat_widget::text_input::TextInputState;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;
use termprofile::TermProfile;
use tgtrunk_model::UiPreferences;

use super::mac_primitives::render_mac_input;
use super::onboarding::{self, AuthSubStep, OnboardingState};
use super::onboarding_port::RenderClock;
use super::theme::ThemeTokens;

fn dark_theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn render_onboarding(w: u16, h: u16, ui: &mut OnboardingState) -> ratatui::buffer::Buffer {
    let t = dark_theme();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| onboarding::render(f, f.area(), ui, &t, RenderClock::default()))
        .expect("draw");
    term.backend().buffer().clone()
}

fn buf_text(buf: &ratatui::buffer::Buffer) -> String {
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
fn mac_input_has_zero_corner_bleed_and_shows_calm_placeholder() {
    let t = dark_theme();
    let mut input = TextInputState::new();
    let area = Rect::new(2, 1, 30, 3);
    let mut term = Terminal::new(TestBackend::new(40, 6)).expect("term");
    term.draw(|f| {
        f.render_widget(
            ratatui::widgets::Block::default()
                .style(ratatui::style::Style::default().bg(t.surface)),
            f.area(),
        );
        render_mac_input(f, area, &mut input, false, false, "e.g. 12345678", &t);
    })
    .expect("draw");
    let buf = term.backend().buffer();
    // INVARIANT: Rounded border corners keep surface bg (#242426), never input_bg (#1A1A1C).
    assert_eq!(buf[(2, 1)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert_eq!(buf[(31, 1)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert_eq!(buf[(2, 3)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert_eq!(buf[(31, 3)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert_eq!(buf[(3, 2)].bg, Color::Rgb(0x1A, 0x1A, 0x1C));
    assert_eq!(buf[(4, 2)].fg, Color::Rgb(0x6E, 0x6E, 0x73));
    assert!(buf_text(buf).contains("e.g. 12345678"));
}

#[test]
fn step1_wide_renders_full_height_sidebar_and_flush_input_grid() {
    let mut ui = OnboardingState::new();
    let buf = render_onboarding(110, 32, &mut ui);
    let text = buf_text(&buf);

    // Full-height 24-col macOS sidebar reaches row 0 with SETUP stepper and $0 footer.
    assert_eq!(buf[(0, 0)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(23, 0)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(0, 31)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(24, 10)].symbol(), "│");
    assert_eq!(buf[(25, 10)].bg, Color::Rgb(0x24, 0x24, 0x26));
    assert!(text.contains("SETUP") && text.contains("Local only · $0"));
    assert!(text.contains("Keys stay on device"));

    // Flush grid: API ID and API Hash boxes share exact x and width.
    assert_eq!(ui.api_id.area.x, ui.api_hash.area.x);
    assert_eq!(ui.api_id.area.width, ui.api_hash.area.width);
    // [Paste] and [Show] sit on the label row directly above each box.
    assert_eq!(ui.paste_api_id.area.y + 1, ui.api_id.area.y);
    assert_eq!(ui.paste_api_hash.area.y + 1, ui.api_hash.area.y);
    assert_eq!(ui.toggle_hash.area.y + 1, ui.api_hash.area.y);
    assert_eq!(ui.paste_api_id.area.right(), ui.api_id.area.right(),);
    assert_eq!(ui.paste_api_hash.area.right(), ui.api_hash.area.right(),);
    // Zero corner bleed on both Step 1 inputs.
    assert_eq!(
        buf[(ui.api_id.area.x, ui.api_id.area.y)].bg,
        Color::Rgb(0x24, 0x24, 0x26)
    );
    assert_eq!(
        buf[(ui.api_hash.area.x, ui.api_hash.area.y)].bg,
        Color::Rgb(0x24, 0x24, 0x26)
    );
    insta::assert_snapshot!("step1_wide_sidebar_110x32", text);
}

#[test]
fn step1_compact_collapses_sidebar_to_topbar_with_flush_inputs() {
    let mut ui = OnboardingState::new();
    let buf = render_onboarding(80, 24, &mut ui);
    let text = buf_text(&buf);
    assert!(!text.contains("Keys stay on device"));
    assert_eq!(ui.api_id.area.x, ui.api_hash.area.x);
    assert_eq!(ui.api_id.area.width, ui.api_hash.area.width);
    assert_eq!(ui.paste_api_id.area.y + 1, ui.api_id.area.y);
    assert_eq!(ui.paste_api_hash.area.y + 1, ui.api_hash.area.y);
}

#[test]
fn step2_phone_and_password_inputs_use_label_row_pills_and_zero_bleed() {
    let mut ui = OnboardingState::new();
    ui.step = 2;
    ui.auth_step = AuthSubStep::Phone;
    let buf_phone = render_onboarding(110, 32, &mut ui);
    assert_eq!(ui.paste_auth.area.y + 1, ui.phone.area.y);
    assert_eq!(
        buf_phone[(ui.phone.area.x, ui.phone.area.y)].bg,
        Color::Rgb(0x24, 0x24, 0x26)
    );

    ui.auth_step = AuthSubStep::Password;
    ui.password_hint = Some("favorite dog".to_owned());
    let buf_pw = render_onboarding(110, 32, &mut ui);
    assert_eq!(ui.toggle_pw.area.y + 1, ui.password.area.y);
    assert_eq!(ui.paste_auth.area.y + 1, ui.password.area.y);
    assert!(buf_text(&buf_pw).contains("favorite dog"));
}
