//! GOAL: Home Workspace state machine, scope filtering, sorting, navigation history, and dispatch.
//! FLOW: Events mutate `WorkspaceState` via `home_events`; `workspace_render` paints state + `hitmap`.
//! INVARIANT: Zero boolean soup; mutually exclusive popovers/sheets live in `WorkspaceOverlay`.

use std::path::Path;

use crossterm::event::{KeyEvent, MouseEvent};
use rat_event::util::MouseFlags;
use rat_widget::table::TableState;
use rat_widget::table::selection::RowSelection;
use ratatui::Frame;
use ratatui::layout::Rect;
use tgtrunk_model::{BindingId, ChannelId};

use super::actions::Action;
use super::file_table::FileSortColumn;
use super::home_events;
use super::home_hitmap::HomeHitMap;
use super::state::{AppState, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::toast::ToastStack;
use super::workspace_render;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceScope {
    #[default]
    Home,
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
    ConfirmRemove(BindingId),
}

#[derive(Debug)]
pub struct WorkspaceState {
    pub scope: WorkspaceScope,
    pub nav_history: Vec<WorkspaceScope>,
    pub nav_cursor: usize,
    pub overlay: WorkspaceOverlay,
    pub sidebar_open: bool,
    pub sidebar_scroll: usize,
    pub overview_scroll: usize,
    pub inspector_open: bool,
    pub file_list_focused: bool,
    pub hovered_row: Option<usize>,
    pub last_stage_width: u16,
    pub technical_expanded: bool,
    pub selected_row: usize,
    pub sort_col: FileSortColumn,
    pub sort_desc: bool,
    pub table_state: TableState<RowSelection>,
    pub menu_idx: usize,
    pub menu_anchor: Option<(u16, u16)>,
    pub menu_target_row: Option<usize>,
    pub menu_target_binding: Option<BindingId>,
    pub hitmap: HomeHitMap,
    pub row_click: MouseFlags,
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
            scope: WorkspaceScope::Home,
            nav_history: vec![WorkspaceScope::Home],
            nav_cursor: 0,
            overlay: WorkspaceOverlay::None,
            sidebar_open: true,
            sidebar_scroll: 0,
            overview_scroll: 0,
            inspector_open: false,
            file_list_focused: true,
            hovered_row: None,
            last_stage_width: 0,
            technical_expanded: false,
            selected_row: 0,
            sort_col: FileSortColumn::Name,
            sort_desc: false,
            table_state: TableState::default(),
            menu_idx: 0,
            menu_anchor: None,
            menu_target_row: None,
            menu_target_binding: None,
            hitmap: HomeHitMap::default(),
            row_click: MouseFlags::default(),
            toasts: ToastStack::default(),
        }
    }

    pub fn push_scope(&mut self, next: WorkspaceScope) {
        if self.scope == next {
            return;
        }
        self.scope = next;
        self.selected_row = 0;
        self.overview_scroll = 0;
        self.nav_history.truncate(self.nav_cursor + 1);
        self.nav_history.push(next);
        self.nav_cursor = self.nav_history.len() - 1;
    }

    pub fn go_back(&mut self) {
        if self.nav_cursor > 0 {
            self.nav_cursor -= 1;
            self.scope = self.nav_history[self.nav_cursor];
            self.selected_row = 0;
        }
    }

    pub fn go_forward(&mut self) {
        if self.nav_cursor + 1 < self.nav_history.len() {
            self.nav_cursor += 1;
            self.scope = self.nav_history[self.nav_cursor];
            self.selected_row = 0;
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.nav_cursor > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.nav_cursor + 1 < self.nav_history.len()
    }

    pub fn toggle_sort(&mut self, col: FileSortColumn) {
        if self.sort_col == col {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_col = col;
            self.sort_desc = matches!(col, FileSortColumn::Modified | FileSortColumn::Size);
        }
    }

    pub fn filtered_files(&self, state: &AppState) -> Vec<FileRow> {
        let q = state.search_query.trim().to_ascii_lowercase();
        let mut rows: Vec<FileRow> = state
            .file_rows
            .iter()
            .filter(|r| match self.scope {
                WorkspaceScope::Home | WorkspaceScope::AllFiles | WorkspaceScope::Recent => true,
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
            .collect();
        rows.sort_by(|a, b| {
            let ord = match self.sort_col {
                FileSortColumn::Name => a
                    .name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase()),
                FileSortColumn::Modified => a.modified_unix.cmp(&b.modified_unix),
                FileSortColumn::Size => a.size.cmp(&b.size),
                FileSortColumn::Status => {
                    status_sort_rank(a.status).cmp(&status_sort_rank(b.status))
                }
            };
            if self.sort_desc { ord.reverse() } else { ord }
        });
        if matches!(self.scope, WorkspaceScope::Recent) {
            rows.truncate(24);
        }
        rows
    }
}

const fn status_sort_rank(st: FileStatusKind) -> u8 {
    match st {
        FileStatusKind::Transferring(_) => 0,
        FileStatusKind::Pending(_) => 1,
        FileStatusKind::Skipped => 2,
        FileStatusKind::Cloud => 3,
        FileStatusKind::Synced => 4,
    }
}

/// Extracts a clean leaf folder name for the sidebar and overview cards.
pub fn leaf_folder_name(root: Option<&Path>) -> String {
    let Some(path) = root else {
        return "TgTrunk mount".to_owned();
    };
    let display = crate::display_path(path);
    let leaf = Path::new(&display)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    leaf.unwrap_or(display)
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
    home_events::handle_key(key, state, ws)
}

pub fn handle_mouse(
    mouse: MouseEvent,
    state: &AppState,
    ws: &mut WorkspaceState,
) -> Option<Action> {
    home_events::handle_mouse(mouse, state, ws)
}
