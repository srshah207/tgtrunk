//! GOAL: Unified Apple Sequoia 6-tab System Settings shell matching `Home` 1:1.
//! FLOW: 24-col sidebar (`← Back to Drive` + 6 tabs) | Toolbar + `MacCard` body + footer.
//! INVARIANT: Zero legacy hotkey parens `(l)`/`[u]`/`(p)`; numeric IDs ONLY in `Technical Info`.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use tgtrunk_model::{
    BindingId, DeletePolicy, SyncMode, ThemeAccent, ThemeBase, UiCorners, UiDensity,
};

use super::actions::Action;
use super::hit_list::HitList;
use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::settings::TechnicalPaths;
use super::settings_macos_tabs;
use super::state::AppState;
use super::text_fit::truncate_end;
use super::theme::ThemeTokens;

const TRAFFIC_RED: Color = Color::Rgb(0xFF, 0x5F, 0x56);
const TRAFFIC_AMBER: Color = Color::Rgb(0xFF, 0xBD, 0x2E);
const TRAFFIC_GREEN: Color = Color::Rgb(0x27, 0xC9, 0x3F);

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
    pub const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::SyncRules => "Sync Rules",
            Self::Account => "Account",
            Self::Appearance => "Appearance",
            Self::StorageAndLimits => "Storage & Limits",
            Self::TechnicalInfo => "Technical Info",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsHitTarget {
    Back,
    Tab(MacSettingsTab),
    AddFolder,
    NewChannel,
    ToggleLogin,
    SetNotifyMode(tgtrunk_model::DesktopNotifyMode),
    CheckUpdates,
    StartUpdate,
    RollbackUpdate,
    CycleDefaultMode,
    CycleDefaultDelete,
    ToggleKeepOldVersions,
    BindingOpen(BindingId),
    BindingSync(BindingId),
    BindingFreeSpace(BindingId),
    BindingTogglePause(BindingId),
    BindingSettings(BindingId),
    BindingRemove(BindingId),
    UpdateApiKeys,
    SignOut,
    SetTheme(ThemeBase),
    SetAccent(ThemeAccent),
    ToggleDensity,
    ToggleCorners,
    ClearCache,
    EvictUnused,
    ViewSkipped,
    OpenLogFolder,
    CopyDiagnostics,
    ToggleDeveloperMode,
    ParallelTransfersDec,
    ParallelTransfersInc,
}

#[derive(Debug, Default)]
pub struct MacSettingsHits {
    hits: HitList<SettingsHitTarget>,
}

impl MacSettingsHits {
    pub fn clear(&mut self) {
        self.hits.clear();
    }
    pub fn push(&mut self, rect: Rect, target: SettingsHitTarget) {
        self.hits.push(rect, target);
    }
    pub fn hit_test(&self, col: u16, row: u16) -> Option<SettingsHitTarget> {
        self.hits.hit_test_copy(col, row)
    }
    #[cfg(test)]
    pub fn rect_of(&self, target: SettingsHitTarget) -> Option<Rect> {
        self.hits.rect_of(&target)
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
        KeyCode::Char(' ') if *tab == MacSettingsTab::General => {
            let mut next = state.preferences.clone();
            next.start_at_login = !next.start_at_login;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        _ => None,
    }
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
    let target = hits.hit_test(mouse.column, mouse.row)?;
    dispatch_target(target, state, tab)
}

fn dispatch_target(
    target: SettingsHitTarget,
    state: &AppState,
    tab: &mut MacSettingsTab,
) -> Option<Action> {
    match target {
        SettingsHitTarget::Back => Some(Action::Back),
        SettingsHitTarget::Tab(next) => {
            *tab = next;
            None
        }
        SettingsHitTarget::AddFolder => Some(Action::OpenAddSyncSheet),
        SettingsHitTarget::NewChannel => Some(Action::OpenCreateChannel),
        SettingsHitTarget::ToggleLogin => {
            let mut next = state.preferences.clone();
            next.start_at_login = !next.start_at_login;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::SetNotifyMode(mode) => {
            let mut next = state.preferences.clone();
            next.desktop_notify_mode = mode;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::CheckUpdates => Some(Action::CheckUpdates),
        SettingsHitTarget::StartUpdate => Some(Action::StartUpdate),
        SettingsHitTarget::RollbackUpdate => Some(Action::RollbackUpdate),
        SettingsHitTarget::CycleDefaultMode => {
            let mut next = state.preferences.clone();
            next.default_sync_mode = match next.default_sync_mode {
                SyncMode::Mirror => SyncMode::OnDemand,
                SyncMode::OnDemand => SyncMode::Mirror,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::CycleDefaultDelete => {
            let mut next = state.preferences.clone();
            next.default_delete_policy = match next.default_delete_policy {
                DeletePolicy::KeepRemote => DeletePolicy::Mirror,
                DeletePolicy::Mirror => DeletePolicy::KeepRemote,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::ToggleKeepOldVersions => {
            let mut next = state.preferences.clone();
            next.keep_old_versions = !next.keep_old_versions;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::BindingOpen(bid) => state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id == bid)
            .and_then(|b| {
                crate::binding_open_target(b.binding.local_root.as_deref())
                    .map(Action::OpenExternal)
            }),
        SettingsHitTarget::BindingSync(bid) => Some(Action::TriggerSyncBinding(bid)),
        SettingsHitTarget::BindingFreeSpace(bid) => Some(Action::EvictBindingLocalFiles(bid)),
        SettingsHitTarget::BindingTogglePause(bid) => Some(Action::TogglePauseBinding(bid)),
        SettingsHitTarget::BindingSettings(bid) => Some(Action::OpenSyncSettings(bid)),
        SettingsHitTarget::BindingRemove(bid) => Some(Action::RequestRemoveBinding(bid)),
        SettingsHitTarget::UpdateApiKeys => {
            Some(Action::Notice("Sign out to update API keys".to_owned()))
        }
        SettingsHitTarget::SignOut => Some(Action::SignOut),
        SettingsHitTarget::SetTheme(theme) => {
            let mut next = state.preferences.clone();
            next.theme = theme;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::SetAccent(accent) => {
            let mut next = state.preferences.clone();
            next.accent = accent;
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::ToggleDensity => {
            let mut next = state.preferences.clone();
            next.density = match next.density {
                UiDensity::Compact => UiDensity::Airy,
                UiDensity::Airy => UiDensity::Compact,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::ToggleCorners => {
            let mut next = state.preferences.clone();
            next.corners = match next.corners {
                UiCorners::Sharp => UiCorners::Round,
                UiCorners::Round => UiCorners::Sharp,
            };
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::ClearCache => Some(Action::ClearCache),
        SettingsHitTarget::EvictUnused => Some(Action::EvictAllCloudOnly),
        SettingsHitTarget::ViewSkipped => Some(Action::OpenSkippedFiles),
        SettingsHitTarget::OpenLogFolder => Some(Action::OpenLogFolder),
        SettingsHitTarget::CopyDiagnostics => Some(Action::CopyDiagnostics),
        SettingsHitTarget::ToggleDeveloperMode => {
            let mut next = state.preferences.clone();
            next.developer_mode = !next.developer_mode;
            if !next.developer_mode {
                next.parallel_transfers = tgtrunk_engine::DEFAULT_PARALLEL_TRANSFERS;
            }
            Some(Action::UpdatePreferences(Box::new(next)))
        }
        SettingsHitTarget::ParallelTransfersDec => state.preferences.developer_mode.then(|| {
            let mut next = state.preferences.clone();
            next.parallel_transfers =
                tgtrunk_engine::clamp_parallel_transfers(next.parallel_transfers.saturating_sub(1));
            Action::UpdatePreferences(Box::new(next))
        }),
        SettingsHitTarget::ParallelTransfersInc => state.preferences.developer_mode.then(|| {
            let mut next = state.preferences.clone();
            next.parallel_transfers =
                tgtrunk_engine::clamp_parallel_transfers(next.parallel_transfers.saturating_add(1));
            Action::UpdatePreferences(Box::new(next))
        }),
    }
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
    hits.clear();
    f.render_widget(Block::default().style(Style::default().bg(t.surface)), area);
    let sidebar_w = if area.width >= 96 { 24 } else { 20 };
    let cols = Layout::horizontal([C::Length(sidebar_w), C::Length(1), C::Min(26)]).split(area);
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
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(" "),
            Span::styled("●", Style::default().fg(TRAFFIC_RED).bg(t.chrome)),
            Span::raw(" "),
            Span::styled("●", Style::default().fg(TRAFFIC_AMBER).bg(t.chrome)),
            Span::raw(" "),
            Span::styled("●", Style::default().fg(TRAFFIC_GREEN).bg(t.chrome)),
        ])),
        Rect::new(cols[0].x, cols[0].y, cols[0].width, 1),
    );
    let back_rect = Rect::new(
        cols[0].x + 1,
        cols[0].y.saturating_add(2),
        cols[0].width.saturating_sub(2),
        1,
    );
    MacButton::render_frame(
        f,
        back_rect,
        "← Back to Drive",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.chrome,
        t,
    );
    hits.push(back_rect, SettingsHitTarget::Back);

    for (i, &c) in ALL_TABS.iter().enumerate() {
        let y = cols[0].y.saturating_add(5 + i as u16);
        if y >= cols[0].bottom() {
            break;
        }
        let active = c == tab;
        let bg = if active { t.active_pill_bg } else { t.chrome };
        let r = Rect::new(cols[0].x + 1, y, cols[0].width.saturating_sub(2), 1);
        let cnt = (c == MacSettingsTab::SyncRules).then(|| state.bindings.len().to_string());
        let cw = cnt.as_deref().map_or(0, |s| s.len() as u16 + 1);
        let split = Layout::horizontal([C::Min(6), C::Length(cw)]).split(r);
        f.render_widget(Block::default().style(Style::default().bg(bg)), r);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    if active { " ● " } else { "   " },
                    Style::default()
                        .fg(if active { t.focus_ring } else { t.muted })
                        .bg(bg),
                ),
                Span::styled(
                    truncate_end(c.title(), usize::from(split[0].width.saturating_sub(3))),
                    Style::default()
                        .fg(if active { t.text } else { t.sub })
                        .bg(bg)
                        .add_modifier(if active {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ])),
            split[0],
        );
        if let Some(cstr) = cnt {
            f.render_widget(
                Paragraph::new(Line::styled(
                    format!("{cstr} "),
                    Style::default().fg(t.muted).bg(bg),
                ))
                .alignment(Alignment::Right),
                split[1],
            );
        }
        hits.push(r, SettingsHitTarget::Tab(c));
    }

    // Right stage: Toolbar + hairline + body + hairline + footer
    let stage = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Fill(1),
        C::Length(1),
        C::Length(1),
    ])
    .split(cols[2]);
    f.render_widget(
        Block::default().style(Style::default().bg(t.chrome)),
        stage[0],
    );
    if tab == MacSettingsTab::SyncRules {
        let add_w = MacButton::width("+ Add Folder", ButtonVariant::Primary);
        let new_w = MacButton::width("+ New Channel", ButtonVariant::Tinted);
        let bar = Layout::horizontal([
            C::Length(2),
            C::Min(8),
            C::Length(add_w),
            C::Length(1),
            C::Length(new_w),
            C::Length(1),
        ])
        .split(stage[0]);
        f.render_widget(
            Paragraph::new(Line::styled(
                tab.title(),
                Style::default()
                    .fg(t.text)
                    .bg(t.chrome)
                    .add_modifier(Modifier::BOLD),
            )),
            bar[1],
        );
        MacButton::render_frame(
            f,
            bar[2],
            "+ Add Folder",
            ButtonVariant::Primary,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        MacButton::render_frame(
            f,
            bar[4],
            "+ New Channel",
            ButtonVariant::Tinted,
            ButtonState::Normal,
            t.chrome,
            t,
        );
        hits.push(bar[2], SettingsHitTarget::AddFolder);
        hits.push(bar[4], SettingsHitTarget::NewChannel);
    } else {
        f.render_widget(
            Paragraph::new(Line::styled(
                format!("  {}", tab.title()),
                Style::default()
                    .fg(t.text)
                    .bg(t.chrome)
                    .add_modifier(Modifier::BOLD),
            )),
            stage[0],
        );
    }
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(stage[1].width)),
            Style::default().fg(t.divider).bg(t.surface),
        )),
        stage[1],
    );
    let pad = if stage[2].width >= 60 { 2 } else { 1 };
    let body = Rect::new(
        stage[2].x.saturating_add(pad),
        stage[2].y.saturating_add(u16::from(stage[2].height >= 14)),
        stage[2].width.saturating_sub(pad * 2),
        stage[2]
            .height
            .saturating_sub(u16::from(stage[2].height >= 14)),
    );
    match tab {
        MacSettingsTab::General => settings_macos_tabs::render_general(f, body, state, hits, t),
        MacSettingsTab::SyncRules => {
            settings_macos_tabs::render_sync_rules(f, body, state, hits, t);
        }
        MacSettingsTab::Account => settings_macos_tabs::render_account(f, body, state, hits, t),
        MacSettingsTab::Appearance => {
            settings_macos_tabs::render_appearance(f, body, state, hits, t);
        }
        MacSettingsTab::StorageAndLimits => {
            settings_macos_tabs::render_storage(f, body, state, tech, hits, t);
        }
        MacSettingsTab::TechnicalInfo => {
            settings_macos_tabs::render_technical(f, body, state, tech, hits, t);
        }
    }
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(stage[3].width)),
            Style::default().fg(t.divider).bg(t.surface),
        )),
        stage[3],
    );
    f.render_widget(
        Block::default().style(Style::default().bg(t.chrome)),
        stage[4],
    );
    let foot = Layout::horizontal([C::Min(10), C::Length(34)]).split(stage[4]);
    f.render_widget(
        Paragraph::new(Line::styled(
            " All changes save automatically",
            Style::default().fg(t.muted).bg(t.chrome),
        )),
        foot[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "Esc Back · ↑↓ Navigate · Space ",
            Style::default().fg(t.muted).bg(t.chrome),
        ))
        .alignment(Alignment::Right),
        foot[1],
    );
    let _ = SyncMode::Mirror;
}
