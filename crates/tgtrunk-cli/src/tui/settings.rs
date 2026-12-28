//! `6A` Settings & updates screen: category rail, appearance preset, inline updates, and sign-out.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use tgtrunk_model::{DeletePolicy, ThemeAccent, ThemeBase, UiCorners, UiDensity};
use tui_confirm_dialog::{ButtonLabel, ConfirmDialog, ConfirmDialogState, Listener};

use super::actions::{Action, HitRegistry, HitTarget};
use super::state::{AppState, SettingsCategory, UpdateViewState, is_recommended_preset};
use super::theme::ThemeTokens;
use super::widgets::{StatusTone, render_shell, render_status_dot, truncate_text};

use super::state::SettingsCategory as Sc;
use ThemeBase as Tb;
const CATEGORIES: [(Sc, &str); 6] = [
    (Sc::Account, "Account"),
    (Sc::SyncDefaults, "Sync defaults"),
    (Sc::Appearance, "Appearance"),
    (Sc::Storage, "Storage"),
    (Sc::Updates, "Updates"),
    (Sc::Technical, "Technical"),
];
const THEMES: [Tb; 4] = [Tb::Graphite, Tb::Cinema, Tb::Ink, Tb::Paper];
const ACCENTS: [(ThemeAccent, &str, Color); 6] = [
    (ThemeAccent::Blue, "Blue", Color::Rgb(79, 156, 249)),
    (ThemeAccent::Crimson, "Crimson", Color::Rgb(255, 92, 98)),
    (ThemeAccent::Teal, "Teal", Color::Rgb(45, 180, 168)),
    (ThemeAccent::Amber, "Amber", Color::Rgb(217, 155, 38)),
    (ThemeAccent::Sage, "Sage", Color::Rgb(76, 195, 138)),
    (ThemeAccent::Mono, "Mono", Color::Rgb(237, 237, 237)),
];

#[derive(Debug, Clone, Default)]
pub struct TechnicalPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub log_path: PathBuf,
    pub device_id: String,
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

fn ln(text: impl Into<String>, c: Color) -> Line<'static> {
    Line::styled(text.into(), Style::default().fg(c))
}

fn bold(text: impl Into<String>, c: Color) -> Line<'static> {
    let st = Style::default().fg(c).add_modifier(Modifier::BOLD);
    Line::styled(text.into(), st)
}

fn updates_action(u: &UpdateViewState, kc: KeyCode) -> Option<Action> {
    use UpdateViewState as U;
    match (u, kc) {
        (U::Available(_), KeyCode::Char('u') | KeyCode::Enter) => Some(Action::StartUpdate),
        (U::Idle | U::Error(_), KeyCode::Char('c') | KeyCode::Enter) => Some(Action::CheckUpdates),
        (
            U::AfterUpdate {
                previous_version: Some(_),
                ..
            },
            KeyCode::Char('b'),
        ) => Some(Action::RollbackUpdate),
        _ => None,
    }
}

fn appearance_lines(s: &AppState, sel: usize, t: &ThemeTokens) -> Vec<Line<'static>> {
    let p = &s.preferences;
    let m = |r| if sel == r { "▎ " } else { "  " };
    let rec = is_recommended_preset(p);
    let badge_s = Style::default().fg(if rec { t.ok } else { t.warn });
    let badge = Span::styled(
        if rec {
            "Recommended"
        } else {
            "Custom · r Reset"
        },
        badge_s,
    );
    let mut sw = vec![Span::styled(format!("{}Accent    ", m(1)), t.text_style())];
    for (acc, name, color) in ACCENTS {
        let st = if p.accent == acc {
            t.text_style().bg(t.raised)
        } else {
            Style::default().fg(t.sub)
        };
        sw.extend([
            Span::styled("■", Style::default().fg(color)),
            Span::styled(format!("{name} "), st),
        ]);
    }
    vec![
        Line::from(vec![
            Span::styled("Preset    ", Style::default().fg(t.sub)),
            badge,
        ]),
        ln(format!("{}Theme     {:?}", m(0), p.theme), t.text),
        Line::from(sw),
        ln(format!("{}Density   {:?}", m(2), p.density), t.text),
        ln(format!("{}Corners   {:?}", m(3), p.corners), t.text),
    ]
}

fn updates_lines(s: &AppState, t: &ThemeTokens, w: usize) -> Vec<Line<'static>> {
    let cur = env!("CARGO_PKG_VERSION");
    match &s.update_state {
        UpdateViewState::Idle => vec![
            render_status_dot(format!("Up to date · v{cur}"), StatusTone::Ok, t),
            ln("[c] Check for updates", t.accent),
        ],
        UpdateViewState::Checking => vec![ln("Checking GitHub Releases…", t.muted)],
        UpdateViewState::Updating => vec![ln("Downloading and verifying update…", t.accent)],
        UpdateViewState::Available(r) => vec![
            bold(format!("v{} ready · you have v{cur}", r.version), t.accent),
            Line::styled("[u] Update now", t.primary_button_style()),
            ln(truncate_text(&r.release_notes, w), t.sub),
        ],
        UpdateViewState::AfterUpdate {
            version,
            notes,
            previous_version,
        } => {
            let prev = previous_version.as_deref().unwrap_or("previous");
            let note = truncate_text(notes, w.saturating_sub(14));
            vec![
                bold(format!("Updated to v{version}"), t.text),
                render_status_dot("Up to date", StatusTone::Ok, t),
                ln("What changed  Cleaner layout", t.sub),
                ln("Kept safe     Folders, links, and keys", t.sub),
                ln(format!("Rollback      [b] Restore v{prev}"), t.accent),
                ln("Recommended defaults stay active", t.muted),
                ln(format!("Notes         {note}"), t.sub),
            ]
        }
        UpdateViewState::Error(msg) => vec![
            ln(truncate_text(msg, w), t.warn),
            ln("[c] Retry check", t.accent),
        ],
    }
}

fn category_lines(
    s: &AppState,
    v: &SettingsViewState,
    t: &ThemeTokens,
    w: u16,
) -> Vec<Line<'static>> {
    let m = |r| if v.selected_row == r { "▎ " } else { "  " };
    let dp = |p: &PathBuf| crate::display_path(p);
    match s.settings_category {
        SettingsCategory::Account => {
            let mut out = vec![bold("Telegram account", t.text)];
            if let Some(a) = &s.account_info {
                out.push(ln(format!("  Name      {}", a.display_name), t.text));
                if let Some(p) = &a.phone_hint {
                    out.push(ln(format!("  Phone     {p}"), t.sub));
                }
                if let Some(u) = &a.username {
                    out.push(ln(format!("  Username  @{u}"), t.sub));
                }
            } else {
                out.push(ln("  Not signed in", t.muted));
            }
            out.push(ln(
                format!("  Keychain  {}", crate::os_keychain_name()),
                t.sub,
            ));
            out.push(ln("  [s] Sign out (keeps API keys and folders)", t.warn));
            out
        }
        SettingsCategory::SyncDefaults => {
            let keep = s.preferences.default_delete_policy == DeletePolicy::KeepRemote;
            let pol = if keep { "Keep Telegram" } else { "Delete both" };
            vec![
                bold("Sync defaults", t.text),
                ln(format!("{}On local delete   {pol}", m(0)), t.text),
                ln("  Mass-delete guard 2+ and >50%", t.sub),
            ]
        }
        SettingsCategory::Appearance => appearance_lines(s, v.selected_row, t),
        SettingsCategory::Storage => {
            let cache = HumanBytes(v.tech.tdlib_cache_bytes);
            vec![
                bold("Storage", t.text),
                ln(format!("  TDLib cache       {cache}"), t.text),
                ln("  [c] Clear cache", t.accent),
                ln("  [o] Open data folder", t.accent),
            ]
        }
        SettingsCategory::Updates => updates_lines(s, t, usize::from(w).max(20)),
        SettingsCategory::Technical => {
            let mut out = [
                ("Data  ", dp(&v.tech.data_dir)),
                ("DB    ", dp(&v.tech.db_path)),
                ("Log   ", dp(&v.tech.log_path)),
                ("Device", v.tech.device_id.clone()),
            ]
            .into_iter()
            .map(|(k, val)| ln(format!("{k} {val}"), t.sub))
            .collect::<Vec<_>>();
            out.extend(s.bindings.iter().map(|b| {
                let ck = b
                    .checkpoint_msg_id
                    .map_or_else(|| "none".into(), |i| i.0.to_string());
                ln(
                    format!(
                        "{}  id={}  ckpt={ck}",
                        b.channel_title, b.binding.channel_id.0
                    ),
                    t.text,
                )
            }));
            out
        }
    }
}

/// Renders the `6A` Settings & updates screen with category rail and inline update views.
pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &mut SettingsViewState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    let hints: &[(&str, &str)] = match state.settings_category {
        SettingsCategory::Appearance => &[("←/→", "Change"), ("r", "Reset"), ("Esc", "Back")],
        SettingsCategory::Storage => &[("c", "Clear"), ("o", "Open data folder"), ("Esc", "Back")],
        SettingsCategory::Updates => &[("u", "Update"), ("c", "Check"), ("Esc", "Back")],
        _ => &[("Tab", "Category"), ("Esc", "Back")],
    };
    render_shell(f, area, state, t, hits, hints, |f, body, hits| {
        let cat_w = 16_u16.min(body.width / 3).max(12);
        let cols = Layout::horizontal([C::Length(cat_w), C::Min(20)]).split(body);
        f.render_widget(
            Block::default().style(Style::default().bg(t.chrome)),
            cols[0],
        );
        let back = Rect::new(cols[0].x, cols[0].y, cols[0].width, 1);
        f.render_widget(Paragraph::new(ln(" ← Files", t.muted)), back);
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
            let w = body.width.saturating_sub(4).clamp(34, 60);
            let h = body.height.saturating_sub(2).clamp(7, 10);
            let pop = Rect::new(
                body.x + (body.width - w) / 2,
                body.y + (body.height - h) / 2,
                w,
                h,
            );
            f.render_widget(Clear, pop);
            let dlg = ConfirmDialog::default()
                .borders(Borders::ALL)
                .border_type(t.border_type)
                .border_style(Style::default().fg(t.warn))
                .bg(t.surface)
                .text_style(t.text_style());
            f.render_stateful_widget(dlg, pop, &mut view.confirm_sign_out);
        }
    });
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
    let back_cats = || {
        let cats = CATEGORIES.map(|(c, _)| c);
        cycle(&cats, state.settings_category, kc == KeyCode::Tab)
    };
    match kc {
        KeyCode::Esc => return Some(Action::Back),
        KeyCode::Tab | KeyCode::BackTab => {
            view.selected_row = 0;
            return Some(Action::OpenSettings(back_cats()));
        }
        KeyCode::Up | KeyCode::Char('k') if !has_mod => {
            view.selected_row = view.selected_row.saturating_sub(1)
        }
        KeyCode::Down | KeyCode::Char('j') if !has_mod => {
            view.selected_row = (view.selected_row + 1).min(3)
        }
        _ => {}
    }
    if matches!(kc, KeyCode::Up | KeyCode::Down | KeyCode::Char('k' | 'j')) && !has_mod {
        return None;
    }
    let flip_pol = |p| cycle(&[DeletePolicy::KeepRemote, DeletePolicy::Mirror], p, true);
    let mut n = state.preferences.clone();
    match (state.settings_category, kc) {
        (Sc::Appearance, KeyCode::Char('r')) if !has_mod => Some(Action::ResetAppearance),
        (Sc::Appearance, _) if ck => {
            let fwd = kc != KeyCode::Left;
            match view.selected_row {
                0 => n.theme = cycle(&THEMES, n.theme, fwd),
                1 => n.accent = cycle(&ACCENTS.map(|(a, _, _)| a), n.accent, fwd),
                2 => n.density = cycle(&[UiDensity::Compact, UiDensity::Airy], n.density, fwd),
                _ => n.corners = cycle(&[UiCorners::Sharp, UiCorners::Round], n.corners, fwd),
            }
            Some(Action::UpdatePreferences(Box::new(n)))
        }
        (Sc::SyncDefaults, _) if ck || (!has_mod && kc == KeyCode::Char('d')) => {
            n.default_delete_policy = flip_pol(n.default_delete_policy);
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
