//! `1B` Onboarding screen: split setup guide + credentials, auth, and channel picker.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use tgtrunk_model::ChannelId;
use tui_input::Input;
use tui_input::backend::crossterm::EventHandler;

use super::actions::{Action, HitRegistry, HitTarget};
use super::state::ActiveScreen;
use super::theme::ThemeTokens;
use super::widgets::{render_keycap_footer, truncate_text};

pub const MAX_AUTH_ATTEMPTS: usize = 3;
pub const TELEGRAM_APPS_URL: &str = "https://my.telegram.org/apps";
const API_HASH_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthSubStep {
    #[default]
    Phone,
    Code,
    Password,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Step1Field {
    #[default]
    ApiId,
    ApiHash,
    Continue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingChannel {
    pub channel_id: ChannelId,
    pub title: String,
}

#[derive(Debug, Clone, Default)]
pub struct OnboardingState {
    pub step: u8,
    pub step1_field: Step1Field,
    pub api_id: Input,
    pub api_hash: Input,
    pub auth_step: AuthSubStep,
    pub phone: Input,
    pub code: Input,
    pub password: Input,
    pub auth_attempts: usize,
    pub auth_error: Option<String>,
    pub channels: Vec<OnboardingChannel>,
    pub selected_channel: usize,
    pub new_channel_title: Input,
    pub creating_channel: bool,
}

impl OnboardingState {
    pub fn new() -> Self {
        Self {
            step: 1,
            ..Self::default()
        }
    }
    pub fn api_id_valid(&self) -> bool {
        self.api_id
            .value()
            .trim()
            .parse::<i32>()
            .is_ok_and(|v| v > 0)
    }
    fn active_input(&mut self) -> Option<&mut Input> {
        match (self.step, self.step1_field, self.auth_step) {
            (1, Step1Field::ApiId, _) => Some(&mut self.api_id),
            (1, Step1Field::ApiHash, _) => Some(&mut self.api_hash),
            (2, _, AuthSubStep::Phone) => Some(&mut self.phone),
            (2, _, AuthSubStep::Code) => Some(&mut self.code),
            (2, _, AuthSubStep::Password) => Some(&mut self.password),
            (3, _, _) if self.creating_channel => Some(&mut self.new_channel_title),
            _ => None,
        }
    }
}

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}
fn bold(c: Color) -> Style {
    fg(c).add_modifier(Modifier::BOLD)
}
fn box_str(v: &str, ph: &str, w: u16) -> String {
    let s = if v.is_empty() { ph } else { v };
    format!(
        " {} ",
        truncate_text(s, usize::from(w.saturating_sub(6)).max(8))
    )
}

/// Renders the full-frame `1B` onboarding split guide and form.
pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &OnboardingState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    f.render_widget(Block::default().style(Style::default().bg(t.base)), area);
    let rows = Layout::vertical([C::Length(1), C::Min(8), C::Length(1)]).split(area);
    let step = ui.step.clamp(1, 3);
    let hdr = Layout::horizontal([C::Min(18), C::Length(22)]).split(rows[0]);
    f.render_widget(
        Block::default().style(Style::default().bg(t.chrome)),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(" "),
            Span::styled("Connect Telegram", bold(t.text)),
        ])),
        hdr[0],
    );
    let mut dots = vec![Span::styled(format!("Step {step} of 3 "), t.muted_style())];
    for i in 1..=3_u8 {
        dots.push(Span::styled(
            if i == step { "● " } else { "○ " },
            fg(if i <= step { t.accent } else { t.border_strong }),
        ));
    }
    f.render_widget(
        Paragraph::new(Line::from(dots)).alignment(Alignment::Right),
        hdr[1],
    );

    let panel = |f: &mut Frame<'_>, r: Rect, title: &'static str, lines: Vec<Line<'_>>| {
        let p = Paragraph::new(lines).block(t.panel_block().title(title));
        f.render_widget(p.wrap(Wrap { trim: false }), r);
    };
    let body = rows[1];
    let w = body.width;
    let hi = fg(t.text).bg(t.raised);
    let hints: &[(&str, &str)] = match step {
        2 => {
            let pw_mask = "•".repeat(ui.password.value().chars().count());
            let (lbl, val, ph) = match ui.auth_step {
                AuthSubStep::Phone => ("Phone number", ui.phone.value(), "+1 555 010 9999"),
                AuthSubStep::Code => ("Login code", ui.code.value(), "12345"),
                AuthSubStep::Password => ("Two-step password", pw_mask.as_str(), "Password"),
            };
            let left = MAX_AUTH_ATTEMPTS.saturating_sub(ui.auth_attempts);
            let tries = format!(
                "Attempt {}/{MAX_AUTH_ATTEMPTS} ({left} left)",
                ui.auth_attempts
            );
            let mut lines = vec![
                Line::styled(lbl, bold(t.text)),
                Line::styled(box_str(val, ph, w), hi),
                Line::raw(""),
                Line::styled(tries, t.muted_style()),
            ];
            if let Some(err) = &ui.auth_error {
                lines.extend([Line::raw(""), Line::styled(err.as_str(), fg(t.warn))]);
            }
            panel(f, body, " Sign in ", lines);
            &[("Enter", "Submit"), ("Esc", "Back")]
        }
        3 => {
            let mut lines = vec![
                Line::styled("Choose a private channel", bold(t.text)),
                Line::styled("Files stay under its title.", t.muted_style()),
                Line::raw(""),
            ];
            if ui.channels.is_empty() {
                lines.push(Line::styled(
                    "No private channels found. Press [n] to create one.",
                    fg(t.sub),
                ));
            }
            for (i, ch) in ui.channels.iter().enumerate() {
                let sel = !ui.creating_channel && i == ui.selected_channel;
                let title = truncate_text(&ch.title, usize::from(w.saturating_sub(8)));
                lines.push(Line::from(vec![
                    Span::styled(if sel { "▎ " } else { "  " }, fg(t.accent)),
                    Span::styled(
                        title,
                        if sel {
                            bold(t.text).bg(t.raised)
                        } else {
                            fg(t.sub)
                        },
                    ),
                ]));
                let y = body.y.saturating_add(4).saturating_add(i as u16);
                if y < body.bottom() {
                    hits.push(Rect::new(body.x, y, w, 1), HitTarget::FolderItem(i));
                }
            }
            if ui.creating_channel {
                let b = box_str(ui.new_channel_title.value(), "Personal Sync", w);
                lines.extend([
                    Line::raw(""),
                    Line::styled("New channel title", fg(t.accent)),
                    Line::styled(b, hi),
                ]);
            }
            panel(f, body, " Private channel ", lines);
            &[("Enter", "Continue"), ("n", "New channel"), ("Esc", "Back")]
        }
        _ => {
            let cols = Layout::horizontal([C::Percentage(52), C::Percentage(48)]).split(body);
            let guide = vec![
                Line::styled("Get your API credentials", bold(t.text)),
                Line::raw(""),
                Line::styled("1. Open my.telegram.org/apps", fg(t.sub)),
                Line::styled("2. Sign in with your phone", fg(t.sub)),
                Line::styled("3. Choose API development tools", fg(t.sub)),
                Line::styled("4. Copy API ID and API hash", fg(t.sub)),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("[o]", bold(t.text).bg(t.raised)),
                    Span::styled(" Open browser", fg(t.accent)),
                ]),
                Line::raw(""),
                Line::styled(
                    format!("Stored in {} only.", crate::os_keychain_name()),
                    t.muted_style(),
                ),
            ];
            panel(f, cols[0], " Guide ", guide);
            let cw = cols[1].width;
            let h_len = ui.api_hash.value().trim().len();
            let id_ok = ui.api_id_valid();
            let h_ok = h_len == API_HASH_LEN;
            let f_on = ui.step1_field;
            let (id_l, id_v) = if f_on == Step1Field::ApiId {
                (bold(t.accent), hi)
            } else {
                (fg(t.sub), fg(t.sub).bg(t.base))
            };
            let (h_l, h_v) = if f_on == Step1Field::ApiHash {
                (bold(t.accent), hi)
            } else {
                (fg(t.sub), fg(t.sub).bg(t.base))
            };
            let btn = if f_on == Step1Field::Continue {
                t.primary_button_style()
            } else {
                hi
            };
            let mask = "•".repeat(h_len.min(API_HASH_LEN));
            let mut form = vec![
                Line::from(vec![
                    Span::styled("API ID", id_l),
                    Span::styled(if id_ok { " ✓" } else { "" }, fg(t.ok)),
                ]),
                Line::styled(box_str(ui.api_id.value(), "12345678", cw), id_v),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("API hash", h_l),
                    Span::styled(
                        format!("  {h_len}/{API_HASH_LEN}"),
                        if h_ok { fg(t.ok) } else { t.muted_style() },
                    ),
                ]),
                Line::styled(box_str(&mask, "32-char hex string", cw), h_v),
                Line::raw(""),
                Line::from(Span::styled("  Continue  ", btn)),
            ];
            if let Some(err) = &ui.auth_error {
                form.extend([Line::raw(""), Line::styled(err.as_str(), fg(t.warn))]);
            }
            panel(f, cols[1], " Credentials ", form);
            hits.push(
                Rect::new(cols[1].x, cols[1].y.saturating_add(7), cw, 1),
                HitTarget::Action("onboarding_continue"),
            );
            &[
                ("o", "Open browser"),
                ("Tab", "Next"),
                ("Enter", "Continue"),
            ]
        }
    };
    render_keycap_footer(f, rows[2], hints, t);
}

/// Handles keyboard input for `1B` onboarding without performing network I/O.
pub fn handle_key(key: KeyEvent, ui: &mut OnboardingState) -> Option<Action> {
    let cycle = |f: Step1Field, fwd: bool| match (f, fwd) {
        (Step1Field::ApiId, true) | (Step1Field::Continue, false) => Step1Field::ApiHash,
        (Step1Field::ApiHash, true) | (Step1Field::ApiId, false) => Step1Field::Continue,
        (Step1Field::Continue, true) | (Step1Field::ApiHash, false) => Step1Field::ApiId,
    };
    match (ui.step, key.code) {
        (1, KeyCode::Char('o'))
            if key.modifiers.is_empty() && ui.step1_field == Step1Field::Continue =>
        {
            let _ = open::that_detached(TELEGRAM_APPS_URL);
            return Some(Action::Notice(format!("Opened {TELEGRAM_APPS_URL}")));
        }
        (1, KeyCode::Tab | KeyCode::Down) => ui.step1_field = cycle(ui.step1_field, true),
        (1, KeyCode::BackTab | KeyCode::Up) => ui.step1_field = cycle(ui.step1_field, false),
        (1, KeyCode::Enter) => (ui.step, ui.auth_error) = (2, None),
        (2, KeyCode::Esc) => ui.step = 1,
        (2, KeyCode::Enter) if ui.auth_step == AuthSubStep::Phone => {
            ui.auth_step = AuthSubStep::Code
        }
        (2, KeyCode::Enter) => ui.step = 3,
        (3, KeyCode::Esc) if ui.creating_channel => ui.creating_channel = false,
        (3, KeyCode::Esc) => ui.step = 2,
        (3, KeyCode::Char('n')) if !ui.creating_channel && key.modifiers == KeyModifiers::NONE => {
            ui.creating_channel = true
        }
        (3, KeyCode::Up | KeyCode::Char('k')) if !ui.creating_channel => {
            ui.selected_channel = ui.selected_channel.saturating_sub(1)
        }
        (3, KeyCode::Down | KeyCode::Char('j'))
            if !ui.creating_channel && !ui.channels.is_empty() =>
        {
            ui.selected_channel = (ui.selected_channel + 1).min(ui.channels.len() - 1);
        }
        (3, KeyCode::Enter) => return Some(Action::Navigate(ActiveScreen::AddFolder)),
        _ => {
            if let Some(inp) = ui.active_input() {
                inp.handle_event(&Event::Key(key));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use termprofile::TermProfile;
    use tgtrunk_model::UiPreferences;

    fn snap(ui: &OnboardingState, w: u16, h: u16) -> String {
        let t = ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let (mut hits, mut term) = (
            HitRegistry::default(),
            Terminal::new(TestBackend::new(w, h)).expect("term"),
        );
        term.draw(|f| render(f, f.area(), ui, &t, &mut hits))
            .expect("draw");
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn onboarding_steps_render_copy_hide_ids_and_navigate() {
        let mut ui = OnboardingState {
            api_id: Input::new("12345678".into()),
            api_hash: Input::new("0123456789abcdef".into()),
            ..OnboardingState::new()
        };
        let keys = [
            "Connect Telegram",
            "Step 1 of 3",
            "my.telegram.org/apps",
            crate::os_keychain_name(),
            "16/32",
            "✓",
            "Continue",
        ];
        for (w, h) in [(80, 24), (120, 36)] {
            let out = snap(&ui, w, h);
            assert!(keys.iter().all(|s| out.contains(s)), "{w}x{h} missing copy");
            assert!(!out.contains('!') && !out.contains("0123456789abcdef"));
        }
        (ui.step, ui.auth_step, ui.auth_attempts) = (2, AuthSubStep::Code, 1);
        let s2 = snap(&ui, 80, 24);
        assert!(s2.contains("Step 2 of 3") && s2.contains("1/3") && !s2.contains('!'));
        ui.step = 3;
        ui.channels.push(OnboardingChannel {
            channel_id: ChannelId::new(-1006062023612),
            title: "Personal".into(),
        });
        let s3 = snap(&ui, 80, 24);
        assert!(s3.contains("Step 3 of 3") && s3.contains("Personal"));
        assert!(!s3.contains("-1006062023612") && !s3.contains('!'));
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(matches!(
            handle_key(enter, &mut ui),
            Some(Action::Navigate(ActiveScreen::AddFolder))
        ));
    }
}
