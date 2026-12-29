//! GOAL: Phase 3 macOS 6-tab System Settings sidebar & inset cards wired to `UiPreferences`.
//! FLOW: `settings_macos::render` -> 22-col category rail | Inset card for active tab.
//! INVARIANT: Numeric `channel_id`, DB/log paths, and Loro revisions appear ONLY in `Technical Info`.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Paragraph};
use tgtrunk_model::{DeletePolicy, ThemeAccent, ThemeBase, UiCorners, UiDensity};

use super::actions::Action;
use super::settings::TechnicalPaths;
use super::state::{AppState, UpdateViewState};
use super::theme::ThemeTokens;
use super::widgets::truncate_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MacSettingsTab {
    #[default]
    General,
    SyncRules,
    Account,
    Appearance,
    StorageAndLimits,
    TechnicalInfo,
}

pub const ALL_TABS: [MacSettingsTab; 6] = [
    MacSettingsTab::General,
    MacSettingsTab::SyncRules,
    MacSettingsTab::Account,
    MacSettingsTab::Appearance,
    MacSettingsTab::StorageAndLimits,
    MacSettingsTab::TechnicalInfo,
];

impl MacSettingsTab {
    pub fn label(self, binding_count: usize) -> String {
        match self {
            Self::General => "General".to_owned(),
            Self::SyncRules => format!("Sync Rules ({binding_count})"),
            Self::Account => "Account".to_owned(),
            Self::Appearance => "Appearance".to_owned(),
            Self::StorageAndLimits => "Storage & Limits".to_owned(),
            Self::TechnicalInfo => "Technical Info".to_owned(),
        }
    }
}

pub fn handle_key(key: KeyEvent, state: &AppState, tab: &mut MacSettingsTab) -> Option<Action> {
    let idx = ALL_TABS.iter().position(|&t| t == *tab).unwrap_or(0);
    match key.code {
        KeyCode::Esc => Some(Action::Back),
        KeyCode::Tab | KeyCode::Down => {
            *tab = ALL_TABS[(idx + 1) % ALL_TABS.len()];
            None
        }
        KeyCode::BackTab | KeyCode::Up => {
            *tab = ALL_TABS[(idx + ALL_TABS.len() - 1) % ALL_TABS.len()];
            None
        }
        KeyCode::Char('l') if *tab == MacSettingsTab::General => {
            let mut next = state.preferences.clone();
            next.start_at_login = !next.start_at_login;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        KeyCode::Char('t') if *tab == MacSettingsTab::Appearance => {
            let mut next = state.preferences.clone();
            next.theme = match next.theme {
                ThemeBase::Graphite => ThemeBase::Cinema,
                ThemeBase::Cinema => ThemeBase::Ink,
                ThemeBase::Ink => ThemeBase::Paper,
                ThemeBase::Paper => ThemeBase::Graphite,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        KeyCode::Char('a') if *tab == MacSettingsTab::Appearance => {
            let mut next = state.preferences.clone();
            next.accent = match next.accent {
                ThemeAccent::Blue => ThemeAccent::Crimson,
                ThemeAccent::Crimson => ThemeAccent::Teal,
                ThemeAccent::Teal => ThemeAccent::Amber,
                ThemeAccent::Amber => ThemeAccent::Sage,
                ThemeAccent::Sage => ThemeAccent::Mono,
                ThemeAccent::Mono => ThemeAccent::Blue,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        KeyCode::Char('d') if *tab == MacSettingsTab::Appearance => {
            let mut next = state.preferences.clone();
            next.density = match next.density {
                UiDensity::Compact => UiDensity::Airy,
                UiDensity::Airy => UiDensity::Compact,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        KeyCode::Char('k') if *tab == MacSettingsTab::Appearance => {
            let mut next = state.preferences.clone();
            next.corners = match next.corners {
                UiCorners::Sharp => UiCorners::Round,
                UiCorners::Round => UiCorners::Sharp,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        KeyCode::Char('c') if *tab == MacSettingsTab::StorageAndLimits => Some(Action::ClearCache),
        KeyCode::Char('u') if *tab == MacSettingsTab::General => Some(Action::CheckUpdates),
        KeyCode::Char('p') if *tab == MacSettingsTab::SyncRules => {
            let mut next = state.preferences.clone();
            next.default_delete_policy = match next.default_delete_policy {
                DeletePolicy::KeepRemote => DeletePolicy::Mirror,
                DeletePolicy::Mirror => DeletePolicy::KeepRemote,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        _ => None,
    }
}

#[derive(Debug, Default)]
pub struct MacSettingsHits {
    pub back: Rect,
    pub tabs: [(Rect, MacSettingsTab); 6],
    pub action_row: Rect,
}

pub fn handle_mouse(
    mouse: MouseEvent,
    state: &AppState,
    tab: &mut MacSettingsTab,
    hits: &MacSettingsHits,
) -> Option<Action> {
    if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        return None;
    }
    let pos = Position::new(mouse.column, mouse.row);
    if hits.back.contains(pos) {
        return Some(Action::Back);
    }
    for (rect, target) in hits.tabs {
        if rect.contains(pos) {
            *tab = target;
            return None;
        }
    }
    if hits.action_row.contains(pos) {
        return match *tab {
            MacSettingsTab::General => {
                let mut next = state.preferences.clone();
                next.start_at_login = !next.start_at_login;
                Some(Action::UpdatePreferences(Box::new(next)))
            }
            MacSettingsTab::StorageAndLimits => Some(Action::ClearCache),
            MacSettingsTab::SyncRules => {
                let mut next = state.preferences.clone();
                next.default_delete_policy = match next.default_delete_policy {
                    DeletePolicy::KeepRemote => DeletePolicy::Mirror,
                    DeletePolicy::Mirror => DeletePolicy::KeepRemote,
                };
                Some(Action::UpdatePreferences(Box::new(next)))
            }
            _ => None,
        };
    }
    None
}

pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    tab: MacSettingsTab,
    tech: &TechnicalPaths,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    f.render_widget(Block::default().style(Style::default().bg(t.surface)), area);
    let cols = Layout::horizontal([C::Length(22.min(area.width / 3)), C::Length(1), C::Min(24)])
        .split(area);
    f.render_widget(
        Block::default().style(Style::default().bg(t.chrome)),
        cols[0],
    );
    for y in cols[1].top()..cols[1].bottom() {
        f.render_widget(
            Paragraph::new(Line::styled(
                "│",
                Style::default().fg(t.divider).bg(t.surface),
            )),
            Rect::new(cols[1].x, y, 1, 1),
        );
    }

    // Left category rail
    let back_rect = Rect::new(cols[0].x, cols[0].y, cols[0].width, 1);
    hits.back = back_rect;
    f.render_widget(
        Paragraph::new(Line::styled(
            " ← Back  Settings",
            Style::default().fg(t.muted),
        )),
        back_rect,
    );
    for (i, &c) in ALL_TABS.iter().enumerate() {
        let y = cols[0].y.saturating_add(2 + i as u16);
        if y >= cols[0].bottom() {
            break;
        }
        let active = c == tab;
        let bg = if active { t.active_pill_bg } else { t.chrome };
        let tab_rect = Rect::new(cols[0].x + 1, y, cols[0].width.saturating_sub(2), 1);
        hits.tabs[i] = (tab_rect, c);
        let line = Line::styled(
            format!(
                " {} {}",
                if active { "●" } else { " " },
                c.label(state.bindings.len())
            ),
            Style::default()
                .fg(if active { t.text } else { t.sub })
                .bg(bg)
                .add_modifier(if active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        );
        f.render_widget(
            Paragraph::new(line).style(Style::default().bg(bg)),
            tab_rect,
        );
    }

    // Right inset rounded card
    let card_area = Rect::new(
        cols[2].x.saturating_add(2),
        cols[2].y.saturating_add(1),
        cols[2].width.saturating_sub(4).max(20),
        cols[2].height.saturating_sub(2).max(6),
    );
    let card_block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.hairline).bg(t.surface))
        .style(Style::default().bg(t.surface))
        .title(format!(" {} ", tab.label(state.bindings.len())));
    let inner = card_block.inner(card_area);
    f.render_widget(card_block, card_area);
    f.render_widget(
        Block::default().style(Style::default().bg(t.card_bg)),
        inner,
    );
    hits.action_row = Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1);

    let lines = tab_lines(state, tab, tech, t, usize::from(inner.width));
    f.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.card_bg)),
        inner,
    );
}

fn tab_lines(
    s: &AppState,
    tab: MacSettingsTab,
    tech: &TechnicalPaths,
    t: &ThemeTokens,
    max_w: usize,
) -> Vec<Line<'static>> {
    match tab {
        MacSettingsTab::General => {
            let toggle = if s.preferences.start_at_login {
                "[  ●]"
            } else {
                "[●  ]"
            };
            let upd = match &s.update_state {
                UpdateViewState::Available(r) => format!("Update v{} available", r.version),
                _ => format!("v{} · Up to date", env!("CARGO_PKG_VERSION")),
            };
            vec![
                Line::styled(
                    "STARTUP & BACKGROUND",
                    Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
                ),
                Line::styled(
                    format!("Start TgTrunk when I sign in   {toggle}  (l)"),
                    t.text_style(),
                ),
                Line::raw(""),
                Line::styled(
                    "UPDATES",
                    Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
                ),
                Line::styled(
                    format!("{upd}   [u] Check for Updates"),
                    Style::default().fg(t.sub),
                ),
                Line::raw(""),
                Line::styled("All changes save automatically.", t.muted_style()),
            ]
        }
        MacSettingsTab::SyncRules => {
            let def_del = if s.preferences.default_delete_policy == DeletePolicy::KeepRemote {
                "Keep backup in Telegram"
            } else {
                "Delete from both places"
            };
            let mut out = vec![
                Line::styled(format!("Default on delete: {def_del}  (p)"), t.text_style()),
                Line::raw(""),
                Line::styled(
                    "ACTIVE MAPPINGS",
                    Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
                ),
            ];
            for b in &s.bindings {
                let root = crate::display_binding_root(b.binding.local_root.as_deref());
                let st = if b.binding.paused { "Paused" } else { "Active" };
                out.push(Line::styled(
                    truncate_text(&format!("  {root} → # {}  [{st}]", b.channel_title), max_w),
                    Style::default().fg(t.sub),
                ));
            }
            out
        }
        MacSettingsTab::Account => {
            let mut out = vec![Line::styled(
                "CONNECTED ACCOUNT",
                Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
            )];
            if let Some(a) = &s.account_info {
                out.push(Line::styled(
                    format!("Name: {}", a.display_name),
                    t.text_style(),
                ));
                if let Some(p) = &a.phone_hint {
                    out.push(Line::styled(
                        format!("Phone: {p}"),
                        Style::default().fg(t.sub),
                    ));
                }
            } else {
                out.push(Line::styled("Not signed in", t.muted_style()));
            }
            out.push(Line::styled(
                format!("Session stored in {}", crate::os_keychain_name()),
                t.muted_style(),
            ));
            out.push(Line::raw(""));
            out.push(Line::styled(
                "Sign Out of Telegram…  (keeps API keys & folders)",
                Style::default().fg(t.danger),
            ));
            out
        }
        MacSettingsTab::Appearance => vec![
            Line::styled(
                format!("Theme Base   {:?}   (t)", s.preferences.theme),
                t.text_style(),
            ),
            Line::styled(
                format!("Accent       {:?}   (a)", s.preferences.accent),
                t.text_style(),
            ),
            Line::styled(
                format!("Density      {:?}   (d)", s.preferences.density),
                t.text_style(),
            ),
            Line::styled(
                format!("Corners      {:?}   (k)", s.preferences.corners),
                t.text_style(),
            ),
        ],
        MacSettingsTab::StorageAndLimits => vec![
            Line::styled(
                format!("Cache size: {}", HumanBytes(tech.tdlib_cache_bytes)),
                t.text_style(),
            ),
            Line::styled("[c] Clear Cache", Style::default().fg(t.accent)),
            Line::raw(""),
            Line::styled(
                "Upload limit: 2 GB per raw file (never split)",
                t.muted_style(),
            ),
        ],
        MacSettingsTab::TechnicalInfo => {
            let mut out = vec![
                Line::styled(
                    "DIAGNOSTICS (INTERNAL IDS)",
                    Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
                ),
                Line::styled(
                    format!("TermProfile: {:?}", t.color_profile),
                    Style::default().fg(t.sub),
                ),
                Line::styled(
                    truncate_text(&format!("DB: {}", tech.db_path.display()), max_w),
                    t.muted_style(),
                ),
                Line::styled(
                    truncate_text(&format!("Log: {}", tech.log_path.display()), max_w),
                    t.muted_style(),
                ),
            ];
            for b in &s.bindings {
                out.push(Line::styled(
                    format!(
                        "  {} -> channel_id={}",
                        b.channel_title,
                        b.binding.channel_id.get()
                    ),
                    t.muted_style(),
                ));
            }
            out
        }
    }
}
