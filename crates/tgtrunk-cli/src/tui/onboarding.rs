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
    pub fn api_hash_valid(&self) -> bool {
        let r = self.api_hash.value().trim();
        r.len() == API_HASH_LEN && r.bytes().all(|b| b.is_ascii_hexdigit())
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

fn box_str(v: &str, ph: &str, inner_w: u16) -> String {
    let s = if v.is_empty() { ph } else { v };
    format!(
        " {} ",
        truncate_text(s, usize::from(inner_w.saturating_sub(2)).max(6))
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
    let title = Line::from(vec![
        Span::raw(" "),
        Span::styled("Connect Telegram", bold(t.text)),
    ]);
    f.render_widget(Paragraph::new(title), hdr[0]);
    let mut dots = vec![Span::styled(format!("Step {step} of 3 "), t.muted_style())];
    for i in 1..=3_u8 {
        let c = if i <= step { t.accent } else { t.border_strong };
        dots.push(Span::styled(if i == step { "● " } else { "○ " }, fg(c)));
    }
    f.render_widget(
        Paragraph::new(Line::from(dots)).alignment(Alignment::Right),
        hdr[1],
    );

    let panel = |f: &mut Frame<'_>, r: Rect, title: &'static str, lines: Vec<Line<'_>>| {
        let p = Paragraph::new(lines).block(t.panel_block().title(title));
        f.render_widget(p.wrap(Wrap { trim: false }), r);
    };
    let (body, w, hi) = (rows[1], rows[1].width, fg(t.text).bg(t.raised));
    let pad = t.panel_padding();
    let pad_h = 2_u16.saturating_add(pad.left).saturating_add(pad.right);
    let hints: &[(&str, &str)] = match step {
        2 => {
            let pw = "•".repeat(ui.password.value().chars().count());
            let (lbl, val, ph) = match ui.auth_step {
                AuthSubStep::Phone => ("Phone number", ui.phone.value(), "+1 555 010 9999"),
                AuthSubStep::Code => ("Login code", ui.code.value(), "12345"),
                AuthSubStep::Password => ("Two-step password", pw.as_str(), "Password"),
            };
            let left = MAX_AUTH_ATTEMPTS.saturating_sub(ui.auth_attempts);
            let tries = format!(
                "Attempt {}/{MAX_AUTH_ATTEMPTS} ({left} left)",
                ui.auth_attempts
            );
            let mut lines = vec![
                Line::styled(lbl, bold(t.text)),
                Line::styled(box_str(val, ph, w.saturating_sub(pad_h)), hi),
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
                let y = body
                    .y
                    .saturating_add(1 + pad.top + 3)
                    .saturating_add(i as u16);
                if y < body.bottom().saturating_sub(1 + pad.bottom) {
                    hits.push(Rect::new(body.x, y, w, 1), HitTarget::FolderItem(i));
                }
            }
            if ui.creating_channel {
                lines.extend([
                    Line::raw(""),
                    Line::styled("New channel title", fg(t.accent)),
                    Line::styled(
                        box_str(
                            ui.new_channel_title.value(),
                            "Personal Sync",
                            w.saturating_sub(pad_h),
                        ),
                        hi,
                    ),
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
            let (cw, h_len, id_ok, h_ok) = (
                cols[1].width,
                ui.api_hash.value().trim().len(),
                ui.api_id_valid(),
                ui.api_hash_valid(),
            );
            let inner_cw = cw.saturating_sub(pad_h);
            let (id_l, id_v) = if ui.step1_field == Step1Field::ApiId {
                (bold(t.accent), hi)
            } else {
                (fg(t.sub), fg(t.sub).bg(t.base))
            };
            let (h_l, h_v) = if ui.step1_field == Step1Field::ApiHash {
                (bold(t.accent), hi)
            } else {
                (fg(t.sub), fg(t.sub).bg(t.base))
            };
            let btn = if ui.step1_field == Step1Field::Continue {
                t.primary_button_style()
            } else {
                hi
            };
            let mut form = vec![
                Line::from(vec![
                    Span::styled("API ID", id_l),
                    Span::styled(if id_ok { " ✓" } else { "" }, fg(t.ok)),
                ]),
                Line::styled(box_str(ui.api_id.value(), "12345678", inner_cw), id_v),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("API hash", h_l),
                    Span::styled(
                        format!("  {h_len}/{API_HASH_LEN}"),
                        if h_ok { fg(t.ok) } else { t.muted_style() },
                    ),
                ]),
                Line::styled(
                    box_str(
                        &"•".repeat(h_len.min(API_HASH_LEN)),
                        "32-char hex string",
                        inner_cw,
                    ),
                    h_v,
                ),
                Line::raw(""),
                Line::from(Span::styled("  Continue  ", btn)),
            ];
            if let Some(err) = &ui.auth_error {
                form.extend([Line::raw(""), Line::styled(err.as_str(), fg(t.warn))]);
            }
            panel(f, cols[1], " Credentials ", form);
            let btn_y = cols[1].y.saturating_add(1 + pad.top + 6);
            if btn_y < cols[1].bottom().saturating_sub(1 + pad.bottom) {
                hits.push(
                    Rect::new(cols[1].x, btn_y, cw, 1),
                    HitTarget::Action("onboarding_continue"),
                );
            }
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
        // `'o'` is never valid in numeric API ID or hex API hash, so allow it from any Step 1 field.
        (1, KeyCode::Char('o')) if key.modifiers.is_empty() => {
            return Some(Action::OpenExternal(TELEGRAM_APPS_URL.to_owned()));
        }
        (1, KeyCode::Tab | KeyCode::Down) => ui.step1_field = cycle(ui.step1_field, true),
        (1, KeyCode::BackTab | KeyCode::Up) => ui.step1_field = cycle(ui.step1_field, false),
        (1, KeyCode::Enter) => {
            if ui.api_id_valid() && ui.api_hash_valid() {
                (ui.step, ui.auth_error) = (2, None);
            } else {
                ui.auth_error = Some("Enter a positive API ID and 32-char hex API hash.".into());
            }
        }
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
