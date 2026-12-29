//! `4B` Add folder screen: single-sheet binding state, `ratatui-explorer` picker, and keys.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::path::PathBuf;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui_explorer::{FileExplorer, FileExplorerBuilder, Input as EInput, Theme as ETheme};
use tgtrunk_model::{ChannelId, DeletePolicy, SyncMode, UiPreferences};
use tui_input::{Input, backend::crossterm::EventHandler};

use super::actions::Action;
#[allow(unused_imports)] // Re-exported for live TUI loop in Task 11.
pub use super::add_folder_render::render;
use super::theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddFolderField {
    #[default]
    ComputerFolder,
    TelegramChannel,
    Subfolder,
    SyncStyle,
    OnLocalDelete,
    StartSyncing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelOption {
    pub channel_id: ChannelId,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DryRunCounts {
    pub upload: usize,
    pub download: usize,
    pub skipped_over_limit: usize,
    pub cloud: usize,
}

#[derive(Debug)]
pub struct AddFolderState {
    pub focused: AddFolderField,
    pub folder_input: Input,
    pub channels: Vec<ChannelOption>,
    pub selected_channel: usize,
    pub creating_channel: bool,
    pub new_channel_title: Input,
    pub subfolder_input: Input,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub preview: DryRunCounts,
    pub explorer_open: bool,
    pub explorer: Option<FileExplorer>,
    pub error: Option<String>,
}

pub(super) const FIELDS: [AddFolderField; 6] = [
    AddFolderField::ComputerFolder,
    AddFolderField::TelegramChannel,
    AddFolderField::Subfolder,
    AddFolderField::SyncStyle,
    AddFolderField::OnLocalDelete,
    AddFolderField::StartSyncing,
];

impl Default for AddFolderState {
    fn default() -> Self {
        Self::from_preferences(&UiPreferences::default())
    }
}

impl AddFolderState {
    pub fn from_preferences(prefs: &UiPreferences) -> Self {
        Self {
            focused: AddFolderField::ComputerFolder,
            folder_input: Input::default(),
            channels: Vec::new(),
            selected_channel: 0,
            creating_channel: false,
            new_channel_title: Input::default(),
            subfolder_input: Input::default(),
            sync_mode: SyncMode::Mirror,
            delete_policy: prefs.default_delete_policy,
            preview: DryRunCounts::default(),
            explorer_open: false,
            explorer: None,
            error: None,
        }
    }

    pub fn resolved_folder_path(&self) -> PathBuf {
        let raw = self.folder_input.value().trim().trim_matches('"');
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        crate::expand_home_dir(raw, home.as_deref())
    }

    pub fn can_submit(&self) -> bool {
        let ch_ok = if self.creating_channel {
            !self.new_channel_title.value().trim().is_empty()
        } else {
            self.selected_channel < self.channels.len()
        };
        !self.folder_input.value().trim().is_empty() && ch_ok
    }

    /// Opens the directory-only `ratatui-explorer` picker near the entered folder or home.
    pub fn open_explorer(&mut self, t: &ThemeTokens) {
        match build_dir_explorer(self.resolved_folder_path(), t) {
            Ok(exp) => (self.explorer, self.explorer_open, self.error) = (Some(exp), true, None),
            Err(_) => self.error = Some("Could not open folder picker".into()),
        }
    }
}

/// Builds a shared directory-only `ratatui-explorer` picker for `AddFolder` and Step 3.
pub(super) fn build_dir_explorer(
    preferred: PathBuf,
    t: &ThemeTokens,
) -> std::io::Result<FileExplorer> {
    let start = open_start_dir(preferred);
    let hi = Style::default()
        .bg(t.raised)
        .fg(t.accent)
        .add_modifier(Modifier::BOLD);
    let theme = ETheme::default()
        .with_block(t.panel_block().title(" Choose folder "))
        .with_style(Style::default().bg(t.surface).fg(t.text))
        .with_dir_style(t.text_style())
        .with_highlight_dir_style(hi)
        .with_highlight_symbol("▎ ");
    FileExplorerBuilder::default()
        .working_dir(start)
        .filter_map(|f| f.is_dir.then_some(f))
        .theme(theme)
        .build()
}

fn open_start_dir(cand: PathBuf) -> PathBuf {
    if cand.is_dir() {
        return cand;
    }
    directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Handles keyboard input for `4B` Add folder and the embedded `ratatui-explorer` picker.
pub fn handle_key(key: KeyEvent, ui: &mut AddFolderState, t: &ThemeTokens) -> Option<Action> {
    if ui.explorer_open {
        match key.code {
            KeyCode::Esc => ui.explorer_open = false,
            KeyCode::Enter => {
                if let Some(exp) = &ui.explorer {
                    let p = if exp.current().name == ".." {
                        exp.cwd()
                    } else {
                        &exp.current().path
                    };
                    ui.folder_input = Input::new(crate::display_path(p));
                }
                ui.explorer_open = false;
            }
            _ => {
                if let Some(exp) = &mut ui.explorer {
                    let _ = exp.handle(EInput::from(&Event::Key(key)));
                }
            }
        }
        return None;
    }
    let has_mod = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let bare_s = !has_mod && key.code == KeyCode::Char('s') && ui.can_submit();
    let toggle = !has_mod
        && matches!(
            key.code,
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
        );
    let idx = FIELDS.iter().position(|&f| f == ui.focused).unwrap_or(0);
    match key.code {
        KeyCode::Esc if ui.focused == AddFolderField::TelegramChannel && ui.creating_channel => {
            ui.creating_channel = false;
            ui.new_channel_title.reset();
        }
        KeyCode::Esc => return Some(Action::Back),
        KeyCode::Tab | KeyCode::Down => ui.focused = FIELDS[(idx + 1) % FIELDS.len()],
        KeyCode::BackTab | KeyCode::Up => {
            ui.focused = FIELDS[(idx + FIELDS.len() - 1) % FIELDS.len()];
        }
        _ => match ui.focused {
            AddFolderField::ComputerFolder if key.code == KeyCode::Enter => ui.open_explorer(t),
            AddFolderField::ComputerFolder => {
                let _ = ui.folder_input.handle_event(&Event::Key(key));
            }
            AddFolderField::TelegramChannel
                if !ui.creating_channel && ui.channels.is_empty() && key.code == KeyCode::Enter =>
            {
                ui.creating_channel = true;
            }
            AddFolderField::TelegramChannel
                if !ui.creating_channel && matches!(key.code, KeyCode::Left | KeyCode::Right) =>
            {
                let n = ui.channels.len() + 1;
                let step = if key.code == KeyCode::Right { 1 } else { n - 1 };
                let next = (ui.selected_channel + step) % n;
                ui.creating_channel = next == ui.channels.len();
                if !ui.creating_channel {
                    ui.selected_channel = next;
                }
            }
            AddFolderField::TelegramChannel if ui.creating_channel => {
                let _ = ui.new_channel_title.handle_event(&Event::Key(key));
            }
            AddFolderField::Subfolder => {
                let _ = ui.subfolder_input.handle_event(&Event::Key(key));
            }
            AddFolderField::SyncStyle if toggle => {
                ui.sync_mode = match ui.sync_mode {
                    SyncMode::Mirror => SyncMode::OnDemand,
                    SyncMode::OnDemand => SyncMode::Mirror,
                };
            }
            AddFolderField::OnLocalDelete if toggle => {
                ui.delete_policy = match ui.delete_policy {
                    DeletePolicy::KeepRemote => DeletePolicy::Mirror,
                    DeletePolicy::Mirror => DeletePolicy::KeepRemote,
                };
            }
            AddFolderField::StartSyncing
                if (key.code == KeyCode::Enter || bare_s) && ui.can_submit() =>
            {
                return Some(Action::SubmitAddFolder);
            }
            _ if bare_s => return Some(Action::SubmitAddFolder),
            _ => {}
        },
    }
    None
}
