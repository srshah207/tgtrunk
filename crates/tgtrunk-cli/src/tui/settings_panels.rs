//! Category body renderers and update action mapping for `6A` Settings & updates.

use std::path::PathBuf;

use crossterm::event::KeyCode;
use indicatif::HumanBytes;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use tgtrunk_model::{DeletePolicy, ThemeAccent, ThemeBase};

use super::actions::Action;
use super::settings::SettingsViewState;
use super::state::{AppState, SettingsCategory as Sc, UpdateViewState, is_recommended_preset};
use super::theme::ThemeTokens;
use super::widgets::{StatusTone, render_status_dot, truncate_text};

pub(super) const THEMES: [ThemeBase; 4] = [
    ThemeBase::Graphite,
    ThemeBase::Cinema,
    ThemeBase::Ink,
    ThemeBase::Paper,
];
pub(super) const ACCENTS: [(ThemeAccent, &str); 6] = [
    (ThemeAccent::Blue, "Blue"),
    (ThemeAccent::Crimson, "Crimson"),
    (ThemeAccent::Teal, "Teal"),
    (ThemeAccent::Amber, "Amber"),
    (ThemeAccent::Sage, "Sage"),
    (ThemeAccent::Mono, "Mono"),
];

pub(super) fn ln(text: impl Into<String>, c: Color) -> Line<'static> {
    Line::styled(text.into(), Style::default().fg(c))
}

fn bold(text: impl Into<String>, c: Color) -> Line<'static> {
    Line::styled(
        text.into(),
        Style::default().fg(c).add_modifier(Modifier::BOLD),
    )
}

pub(super) fn updates_action(u: &UpdateViewState, kc: KeyCode) -> Option<Action> {
    use UpdateViewState as U;
    match (u, kc) {
        (U::Available(_), KeyCode::Char('u') | KeyCode::Enter) => Some(Action::StartUpdate),
        (U::Idle | U::Error(_) | U::AfterUpdate { .. }, KeyCode::Char('c') | KeyCode::Enter) => {
            Some(Action::CheckUpdates)
        }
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
    let mut sw = vec![Span::styled(format!("{}Accent   ", m(1)), t.text_style())];
    for (acc, name) in ACCENTS {
        let on = p.accent == acc;
        let st = if on {
            t.text_style().bg(t.raised)
        } else {
            Style::default().fg(t.sub)
        };
        let color = t.resolved_accent_color(p.theme, acc);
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

fn first_note_line(notes: &str, max_chars: usize) -> String {
    let line = notes
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("See release notes");
    truncate_text(line, max_chars)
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
            let summary = first_note_line(notes, w.saturating_sub(14));
            let (rb_text, rb_color) = match previous_version.as_deref() {
                Some(prev) => (format!("Rollback      [b] Restore v{prev}"), t.accent),
                None => ("Rollback      Not available".to_owned(), t.muted),
            };
            vec![
                bold(format!("Updated to v{version}"), t.text),
                render_status_dot("Up to date", StatusTone::Ok, t),
                ln(format!("What changed  {summary}"), t.sub),
                ln("Kept safe     Folders, links, and keys", t.sub),
                ln(rb_text, rb_color),
                ln("Recommended defaults stay active", t.muted),
            ]
        }
        UpdateViewState::Error(msg) => vec![
            ln(truncate_text(msg, w), t.warn),
            ln("[c] Retry check", t.accent),
        ],
    }
}

pub(super) fn category_lines(
    s: &AppState,
    v: &SettingsViewState,
    t: &ThemeTokens,
    w: u16,
) -> Vec<Line<'static>> {
    let m = |r| if v.selected_row == r { "▎ " } else { "  " };
    let dp = |p: &PathBuf| crate::display_path(p);
    match s.settings_category {
        Sc::Account => {
            let mut out = vec![bold("Telegram account", t.text)];
            if let Some(a) = &s.account_info {
                out.push(ln(format!("  Name      {}", a.display_name), t.text));
                out.extend(
                    a.phone_hint
                        .iter()
                        .map(|p| ln(format!("  Phone     {p}"), t.sub)),
                );
                out.extend(
                    a.username
                        .iter()
                        .map(|u| ln(format!("  Username  @{u}"), t.sub)),
                );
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
        Sc::SyncDefaults => {
            let keep = s.preferences.default_delete_policy == DeletePolicy::KeepRemote;
            let pol = if keep { "Keep Telegram" } else { "Delete both" };
            vec![
                bold("Sync defaults", t.text),
                ln(format!("{}On local delete   {pol}", m(0)), t.text),
                ln("  Mass-delete guard 2+ and >50%", t.sub),
            ]
        }
        Sc::Appearance => appearance_lines(s, v.selected_row, t),
        Sc::Storage => {
            let cache = HumanBytes(v.tech.tdlib_cache_bytes);
            vec![
                bold("Storage", t.text),
                ln(format!("  TDLib cache       {cache}"), t.text),
                ln("  [c] Clear cache", t.accent),
                ln("  [o] Open data folder", t.accent),
            ]
        }
        Sc::Updates => updates_lines(s, t, usize::from(w).max(20)),
        Sc::Technical => {
            let dev = v
                .tech
                .device_id
                .map_or_else(|| "none".to_owned(), |id| id.to_string());
            let mut out = [
                ("Data  ", dp(&v.tech.data_dir)),
                ("DB    ", dp(&v.tech.db_path)),
                ("Log   ", dp(&v.tech.log_path)),
                ("Device", dev),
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
