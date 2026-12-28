//! `6A` Settings & updates screen: single category rail, resolved swatches, and inline updates.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use tgtrunk_model::{DeletePolicy, DeviceId, UiCorners, UiDensity};
use tui_confirm_dialog::{ButtonLabel, ConfirmDialog, ConfirmDialogState, Listener};

use super::actions::{Action, HitRegistry, HitTarget};
use super::settings_panels::{ACCENTS, THEMES, category_lines, ln, updates_action};
use super::state::{ActiveScreen, AppState, SettingsCategory as Sc};
use super::theme::ThemeTokens;
use super::widgets::{render_keycap_footer, render_top_bar};

const CATEGORIES: [(Sc, &str); 6] = [
    (Sc::Account, "Account"),
    (Sc::SyncDefaults, "Sync defaults"),
    (Sc::Appearance, "Appearance"),
    (Sc::Storage, "Storage"),
    (Sc::Updates, "Updates"),
    (Sc::Technical, "Technical"),
];

#[derive(Debug, Clone, Default)]
pub struct TechnicalPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub log_path: PathBuf,
    pub device_id: Option<DeviceId>,
    pub tdlib_cache_bytes: u64,
}

#[derive(Debug)]
pub struct SettingsViewState {
    pub selected_row: usize,
    pub tech: TechnicalPaths,
    pub confirm_sign_out: ConfirmDialogState,
    sign_out_rx: Receiver<Listener>,
}

impl Default for SettingsViewState {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsViewState {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let msg = "Logs out your Telegram session only. API keys and folders stay safe.";
        let mut dlg = ConfirmDialogState::new(1, "Sign out", msg);
        dlg.with_yes_button(ButtonLabel::new("(y) Sign out", 'y'))
            .with_no_button(ButtonLabel::new("(n) Cancel", 'n'))
            .with_listener(Some(tx));
        Self {
            selected_row: 0,
            tech: TechnicalPaths::default(),
            confirm_sign_out: dlg,
            sign_out_rx: rx,
        }
    }
}

fn cycle<T: Copy + PartialEq>(items: &[T], cur: T, fwd: bool) -> T {
    let i = items.iter().position(|&v| v == cur).unwrap_or(0);
    items[if fwd { i + 1 } else { i + items.len() - 1 } % items.len()]
}

/// Renders the `6A` Settings & updates screen with its own single 16-col category rail.
pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &mut SettingsViewState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    f.render_widget(Block::default().style(Style::default().bg(t.base)), area);
    let rows = Layout::vertical([C::Length(1), C::Min(3), C::Length(1)]).split(area);
    render_top_bar(f, rows[0], state, t);
    let hints: &[(&str, &str)] = match (state.settings_category, &state.update_state) {
        (Sc::Appearance, _) => &[("←/→", "Change"), ("r", "Reset"), ("Esc", "Back")],
        (Sc::Storage, _) => &[("c", "Clear"), ("o", "Open data folder"), ("Esc", "Back")],
        (Sc::Updates, super::state::UpdateViewState::Available(_)) => {
            &[("u", "Update"), ("Esc", "Back")]
        }
        (
            Sc::Updates,
            super::state::UpdateViewState::AfterUpdate {
                previous_version: Some(_),
                ..
            },
        ) => &[("b", "Rollback"), ("c", "Check"), ("Esc", "Back")],
        (
            Sc::Updates,
            super::state::UpdateViewState::Checking | super::state::UpdateViewState::Updating,
        ) => &[("Esc", "Back")],
        (Sc::Updates, _) => &[("c", "Check"), ("Esc", "Back")],
        _ => &[("Tab", "Category"), ("Esc", "Back")],
    };
    let cat_w = 16_u16.min(rows[1].width / 3).max(12);
    let cols = Layout::horizontal([C::Length(cat_w), C::Min(20)]).split(rows[1]);
    f.render_widget(
        Block::default().style(Style::default().bg(t.chrome)),
        cols[0],
    );
    let back = Rect::new(cols[0].x, cols[0].y, cols[0].width, 1);
    f.render_widget(Paragraph::new(ln(" ← Files", t.muted)), back);
    hits.push(back, HitTarget::NavItem(ActiveScreen::Files));
    for (i, (cat, label)) in CATEGORIES.iter().enumerate() {
        let y = cols[0].y.saturating_add(1 + i as u16);
        if y >= cols[0].bottom() {
            break;
        }
        let on = state.settings_category == *cat;
        let (bg, fg) = if on {
            (t.raised, t.text)
        } else {
            (t.chrome, t.sub)
        };
        let r = Rect::new(cols[0].x, y, cols[0].width, 1);
        let mark = Span::styled(if on { "▎ " } else { "  " }, t.accent_style().bg(bg));
        let line = Line::from(vec![
            mark,
            Span::styled(*label, Style::default().fg(fg).bg(bg)),
        ]);
        f.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), r);
        hits.push(r, HitTarget::SettingsItem(*cat));
    }
    let pad = t.panel_padding();
    let iw = cols[1]
        .width
        .saturating_sub(2 + pad.left + pad.right)
        .max(16);
    let lines = category_lines(state, view, t, iw);
    let p = Paragraph::new(lines).block(t.panel_block().title(" Settings "));
    f.render_widget(p.wrap(Wrap { trim: false }), cols[1]);
    if view.confirm_sign_out.is_opened() {
        let w = rows[1].width.saturating_sub(4).clamp(34, 60);
        let h = rows[1].height.saturating_sub(2).clamp(7, 10);
        let x = rows[1].x + (rows[1].width - w) / 2;
        let y = rows[1].y + (rows[1].height - h) / 2;
        let pop = Rect::new(x, y, w, h);
        f.render_widget(Clear, pop);
        let dlg = ConfirmDialog::default()
            .borders(Borders::ALL)
            .border_type(t.border_type)
            .border_style(Style::default().fg(t.warn))
            .bg(t.surface)
            .text_style(t.text_style());
        f.render_stateful_widget(dlg, pop, &mut view.confirm_sign_out);
    }
    render_keycap_footer(f, rows[2], hints, t);
}

/// Handles keyboard input for `6A` Settings categories, appearance tokens, updates, and sign-out.
pub fn handle_key(key: KeyEvent, state: &AppState, view: &mut SettingsViewState) -> Option<Action> {
    if view.confirm_sign_out.is_opened() {
        view.confirm_sign_out.handle(&key);
        return matches!(view.sign_out_rx.try_recv(), Ok((_, Some(true))))
            .then_some(Action::SignOut);
    }
    let has_mod = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let kc = key.code;
    let ck = !has_mod && matches!(kc, KeyCode::Left | KeyCode::Right | KeyCode::Char(' '));
    match kc {
        KeyCode::Esc => return Some(Action::Back),
        KeyCode::Tab | KeyCode::BackTab => {
            view.selected_row = 0;
            let cats = CATEGORIES.map(|(c, _)| c);
            return Some(Action::OpenSettings(cycle(
                &cats,
                state.settings_category,
                kc == KeyCode::Tab,
            )));
        }
        KeyCode::Up | KeyCode::Char('k') if !has_mod => {
            view.selected_row = view.selected_row.saturating_sub(1);
            return None;
        }
        KeyCode::Down | KeyCode::Char('j') if !has_mod => {
            view.selected_row = (view.selected_row + 1).min(3);
            return None;
        }
        _ => {}
    }
    let mut n = state.preferences.clone();
    match (state.settings_category, kc) {
        (Sc::Appearance, KeyCode::Char('r')) if !has_mod => Some(Action::ResetAppearance),
        (Sc::Appearance, _) if ck => {
            let fwd = kc != KeyCode::Left;
            match view.selected_row {
                0 => n.theme = cycle(&THEMES, n.theme, fwd),
                1 => n.accent = cycle(&ACCENTS.map(|(a, _)| a), n.accent, fwd),
                2 => n.density = cycle(&[UiDensity::Compact, UiDensity::Airy], n.density, fwd),
                _ => n.corners = cycle(&[UiCorners::Sharp, UiCorners::Round], n.corners, fwd),
            }
            Some(Action::UpdatePreferences(Box::new(n)))
        }
        (Sc::SyncDefaults, _) if ck || (!has_mod && kc == KeyCode::Char('d')) => {
            n.default_delete_policy = cycle(
                &[DeletePolicy::KeepRemote, DeletePolicy::Mirror],
                n.default_delete_policy,
                true,
            );
            Some(Action::UpdatePreferences(Box::new(n)))
        }
        (Sc::Storage, KeyCode::Char('o')) if !has_mod => Some(Action::OpenExternal(
            crate::display_path(&view.tech.data_dir),
        )),
        (Sc::Storage, KeyCode::Char('c')) if !has_mod => Some(Action::ClearCache),
        (Sc::Updates, _) if !has_mod => updates_action(&state.update_state, kc),
        (Sc::Account, KeyCode::Char('s') | KeyCode::Enter) if !has_mod => {
            view.confirm_sign_out.open();
            None
        }
        _ => None,
    }
}
