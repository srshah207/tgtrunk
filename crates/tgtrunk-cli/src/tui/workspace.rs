//! GOAL: Phase 2 Home Workspace state machine, scope filtering, and keyboard/mouse routing.
//! FLOW: `Crossterm Event` -> `handle_key` -> Updates `WorkspaceState` or emits `Action`.
//! INVARIANT: Zero boolean soup; mutually exclusive popovers/sheets modeled via `WorkspaceOverlay`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rat_widget::table::TableState;
use rat_widget::table::selection::RowSelection;
use ratatui::Frame;
use ratatui::layout::Rect;
use tgtrunk_model::{BindingId, ChannelId};

use super::actions::Action;
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, SettingsCategory};
use super::theme::ThemeTokens;
use super::toast::ToastStack;
use super::workspace_render;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceScope {
    #[default]
    AllFiles,
    Recent,
    Skipped,
    Folder(BindingId),
    Channel(ChannelId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceOverlay {
    #[default]
    None,
    Transfers,
    ContextMenu,
    Shortcuts,
    InspectorSheet,
}

#[derive(Debug)]
pub struct WorkspaceState {
    pub scope: WorkspaceScope,
    pub overlay: WorkspaceOverlay,
    pub sidebar_open: bool,
    pub inspector_open: bool,
    pub file_list_focused: bool,
    pub hovered_row: Option<usize>,
    pub last_stage_width: u16,
    pub technical_expanded: bool,
    pub selected_row: usize,
    pub table_state: TableState<RowSelection>,
    pub menu_idx: usize,
    pub toasts: ToastStack,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceState {
    pub fn new() -> Self {
        Self {
            scope: WorkspaceScope::AllFiles,
            overlay: WorkspaceOverlay::None,
            sidebar_open: true,
            inspector_open: false,
            file_list_focused: true,
            hovered_row: None,
            last_stage_width: 0,
            technical_expanded: false,
            selected_row: 0,
            table_state: TableState::default(),
            menu_idx: 0,
            toasts: ToastStack::default(),
        }
    }

    pub fn filtered_files(&self, state: &AppState) -> Vec<FileRow> {
        let q = state.search_query.trim().to_ascii_lowercase();
        state
            .file_rows
            .iter()
            .filter(|r| match self.scope {
                WorkspaceScope::AllFiles => true,
                WorkspaceScope::Recent => true,
                WorkspaceScope::Skipped => r.status == FileStatusKind::Skipped,
                WorkspaceScope::Folder(bid) => r.binding_id == bid,
                WorkspaceScope::Channel(cid) => r.channel_id == cid,
            })
            .filter(|r| {
                q.is_empty()
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.primary_channel_title.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    }
}

pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
    now_unix: i64,
) {
    workspace_render::render(f, area, state, ws, t, now_unix);
}

pub fn handle_key(key: KeyEvent, state: &AppState, ws: &mut WorkspaceState) -> Option<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc if ws.overlay != WorkspaceOverlay::None => {
            ws.overlay = WorkspaceOverlay::None;
            None
        }
        KeyCode::Char('b') if ctrl => {
            ws.sidebar_open = !ws.sidebar_open;
            None
        }
        KeyCode::Char('i') if ctrl => {
            // Narrow stages show the Inspector as a floating sheet instead of squeezing the file table.
            if ws.last_stage_width > 0 && ws.last_stage_width < 82 {
                ws.overlay = if ws.overlay == WorkspaceOverlay::InspectorSheet {
                    WorkspaceOverlay::None
                } else {
                    WorkspaceOverlay::InspectorSheet
                };
            } else {
                ws.inspector_open = !ws.inspector_open;
            }
            None
        }
        KeyCode::Char('t') if ctrl => {
            ws.overlay = if ws.overlay == WorkspaceOverlay::Transfers {
                WorkspaceOverlay::None
            } else {
                WorkspaceOverlay::Transfers
            };
            None
        }
        KeyCode::Char(',') if ctrl => Some(Action::OpenSettings(SettingsCategory::Appearance)),
        KeyCode::Char('m') | KeyCode::Char('.') if !ctrl => {
            ws.menu_idx = 0;
            ws.overlay = WorkspaceOverlay::ContextMenu;
            None
        }
        KeyCode::Char('?') if !ctrl => {
            ws.overlay = if ws.overlay == WorkspaceOverlay::Shortcuts {
                WorkspaceOverlay::None
            } else {
                WorkspaceOverlay::Shortcuts
            };
            None
        }
        KeyCode::Char('r') | KeyCode::Char('R') if !ctrl => Some(Action::TriggerSyncAll),
        KeyCode::Char('a') if !ctrl => Some(Action::Navigate(ActiveScreen::AddFolder)),
        KeyCode::Char('o') if ctrl => {
            let rows = ws.filtered_files(state);
            rows.get(ws.selected_row).map(|r| {
                Action::OpenExternal(crate::display_path(&r.local_root.join(r.rel_path.as_str())))
            })
        }
        KeyCode::Down | KeyCode::Char('j') if !ctrl => {
            let len = ws.filtered_files(state).len();
            if len > 0 {
                ws.selected_row = (ws.selected_row + 1).min(len - 1);
            }
            None
        }
        KeyCode::Up | KeyCode::Char('k') if !ctrl => {
            ws.selected_row = ws.selected_row.saturating_sub(1);
            None
        }
        KeyCode::Enter if !ctrl => {
            let rows = ws.filtered_files(state);
            let row = rows.get(ws.selected_row)?;
            if row.status == FileStatusKind::Cloud {
                Some(Action::FetchNode {
                    binding_id: row.binding_id,
                    node_id: row.node_id,
                })
            } else {
                Some(Action::OpenExternal(crate::display_path(
                    &row.local_root.join(row.rel_path.as_str()),
                )))
            }
        }
        _ => None,
    }
}
