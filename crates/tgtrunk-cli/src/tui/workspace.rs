//! GOAL: Home Workspace state machine, scope filtering, sorting, navigation history, and dispatch.
//! FLOW: Events mutate `WorkspaceState` via `home_events`; `workspace_render` paints state + `hitmap`.
//! INVARIANT: Zero boolean soup; mutually exclusive popovers/sheets live in `WorkspaceOverlay`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyEvent, MouseEvent};
use rat_event::util::MouseFlags;
use rat_widget::table::TableState;
use rat_widget::table::selection::RowSelection;
use ratatui::Frame;
use ratatui::layout::Rect;
use tachyonfx::{CellFilter, EffectManager, Interpolation, Motion, fx};
use tgtrunk_model::{BindingId, ChannelId, DeletePolicy};
use throbber_widgets_tui::ThrobberState;

use super::actions::Action;
use super::add_sync_sheet::AddSyncSheetState;
use super::file_table::FileSortColumn;
use super::folder_picker_port::os_file_manager_name;
use super::home_events;
use super::home_hitmap::HomeHitMap;
use super::modal_host::{ModalHost, ModalKind};
use super::state::{AppState, FileRow, FileStatusKind};
use super::sync_settings_sheet::SyncSettingsSheetState;
use super::theme::ThemeTokens;
use super::toast::{ToastStack, ToastTone};
use super::workspace_render;

pub const MIN_OPENING_FEEDBACK: Duration = Duration::from_millis(500);
const OPEN_SHEEN_MS: u32 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceScope {
    #[default]
    Home,
    AllFiles,
    Recent,
    LiveSync,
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
    SyncSettings(BindingId),
    AddSync,
}

#[derive(Debug)]
pub struct WorkspaceState {
    pub scope: WorkspaceScope,
    pub nav_history: Vec<WorkspaceScope>,
    pub nav_cursor: usize,
    pub overlay: WorkspaceOverlay,
    pub modals: ModalHost,
    pub sidebar_open: bool,
    pub sidebar_scroll: usize,
    pub overview_scroll: usize,
    pub live_sync_scroll: usize,
    pub inspector_open: bool,
    pub file_list_focused: bool,
    pub hovered_row: Option<usize>,
    pub pressed_row: Option<usize>,
    pub opening_file: Option<(PathBuf, Instant)>,
    pub effects: EffectManager<&'static str>,
    pub throbber: ThrobberState,
    pub last_frame_at: Instant,
    pub add_sync: AddSyncSheetState,
    pub sync_settings: Option<SyncSettingsSheetState>,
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
            modals: ModalHost::default(),
            sidebar_open: true,
            sidebar_scroll: 0,
            overview_scroll: 0,
            live_sync_scroll: 0,
            inspector_open: false,
            file_list_focused: true,
            hovered_row: None,
            pressed_row: None,
            opening_file: None,
            effects: EffectManager::default(),
            throbber: ThrobberState::default(),
            last_frame_at: Instant::now(),
            add_sync: AddSyncSheetState::new(DeletePolicy::KeepRemote),
            sync_settings: None,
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

    /// Triggers the 3 simultaneous Apple feedback signals when opening a file or folder.
    pub fn trigger_open_feedback(
        &mut self,
        path: PathBuf,
        display_name: &str,
        row_rect: Option<Rect>,
        now: Instant,
    ) {
        self.opening_file = Some((path, now));
        if let Some(rect) = row_rect {
            self.effects.add_unique_effect(
                "row_open_sheen",
                fx::sweep_in(
                    Motion::LeftToRight,
                    6,
                    0,
                    ratatui::style::Color::Rgb(0x40, 0x9C, 0xFF),
                    (OPEN_SHEEN_MS, Interpolation::QuadOut),
                )
                .with_filter(CellFilter::Area(rect)),
            );
        }
        self.toasts.push(
            format!("Opened \"{display_name}\" in {}", os_file_manager_name()),
            ToastTone::Ok,
            now,
        );
    }

    pub fn active_opening_path(&self, now: Instant) -> Option<&Path> {
        let (path, started) = self.opening_file.as_ref()?;
        (now.saturating_duration_since(*started) < MIN_OPENING_FEEDBACK).then_some(path.as_path())
    }

    pub fn prune_opening_feedback(&mut self, now: Instant) {
        if let Some((_, started)) = &self.opening_file
            && now.saturating_duration_since(*started) >= MIN_OPENING_FEEDBACK
        {
            self.opening_file = None;
        }
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        self.effects.is_running()
            || self.active_opening_path(now).is_some()
            || self.add_sync.picking_folder
    }

    pub fn tick_animations(&mut self, now: Instant) {
        self.prune_opening_feedback(now);
        self.throbber.calc_next();
        self.toasts.prune_expired(now);
    }

    pub fn open_add_sync_sheet(&mut self, state: &AppState) {
        self.add_sync.sync_mode = state.preferences.default_sync_mode;
        self.add_sync.delete_policy = state.preferences.default_delete_policy;
        self.add_sync.error = None;
        if self.add_sync.folder_path.trim().is_empty() {
            self.add_sync.subfolder_manually_edited = false;
        }
        self.add_sync.auto_select_default_channel(&state.bindings);
        self.add_sync.focus = super::add_sync_sheet::AddSyncFocus::Folder;
        self.add_sync.sub_overlay = super::add_sync_sheet::AddSyncSubOverlay::None;
        self.overlay = WorkspaceOverlay::AddSync;
        self.modals.clear();
        self.modals.push(ModalKind::AddSyncSheet);
    }

    pub fn open_create_channel_sheet(&mut self, state: &AppState) {
        self.open_add_sync_sheet(state);
        self.add_sync.open_create_channel();
        self.modals.push(ModalKind::CreateChannelSheet);
    }

    pub fn open_sync_settings_sheet(&mut self, binding_id: BindingId, state: &AppState) -> bool {
        let Some(status) = state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id == binding_id)
        else {
            return false;
        };
        let bstats = state.file_index.binding_stats(status);
        self.sync_settings = Some(SyncSettingsSheetState::from_binding_with_evictable(
            status,
            bstats.evictable_items,
            bstats.evictable_bytes,
        ));
        self.overlay = WorkspaceOverlay::SyncSettings(binding_id);
        self.modals.push(ModalKind::SyncSettingsRow(binding_id));
        true
    }

    /// Synchronizes legacy `overlay` enum with the central `ModalHost` stack.
    pub fn set_overlay(&mut self, next: WorkspaceOverlay) {
        self.overlay = next;
        self.modals.clear();
        if !matches!(next, WorkspaceOverlay::SyncSettings(_)) {
            self.sync_settings = None;
        }
        let kind = match next {
            WorkspaceOverlay::None => return,
            WorkspaceOverlay::Transfers => ModalKind::TransfersPopover,
            WorkspaceOverlay::ContextMenu => ModalKind::ContextMenu,
            WorkspaceOverlay::Shortcuts => ModalKind::ShortcutsHud,
            WorkspaceOverlay::InspectorSheet => ModalKind::InspectorSheet,
            WorkspaceOverlay::ConfirmRemove(bid) => ModalKind::ConfirmDialog(bid),
            WorkspaceOverlay::SyncSettings(bid) => ModalKind::SyncSettingsRow(bid),
            WorkspaceOverlay::AddSync => ModalKind::AddSyncSheet,
        };
        self.modals.push(kind);
    }

    /// Pops the topmost modal and updates `overlay` so both views stay strictly in sync.
    pub fn sync_overlay_from_modals(&mut self) {
        self.overlay = match self.modals.top() {
            None | Some(ModalKind::Spotlight | ModalKind::QuickLook) => {
                self.sync_settings = None;
                WorkspaceOverlay::None
            }
            Some(
                ModalKind::AddSyncSheet
                | ModalKind::SyncSettingsGlobal
                | ModalKind::CreateChannelSheet,
            ) => WorkspaceOverlay::AddSync,
            Some(ModalKind::SyncSettingsRow(bid)) => WorkspaceOverlay::SyncSettings(bid),
            Some(ModalKind::TransfersPopover) => WorkspaceOverlay::Transfers,
            Some(ModalKind::ContextMenu) => WorkspaceOverlay::ContextMenu,
            Some(ModalKind::ShortcutsHud) => WorkspaceOverlay::Shortcuts,
            Some(ModalKind::InspectorSheet) => WorkspaceOverlay::InspectorSheet,
            Some(ModalKind::ConfirmDialog(bid)) => WorkspaceOverlay::ConfirmRemove(bid),
        };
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

    #[allow(dead_code)]
    pub fn can_go_back(&self) -> bool {
        self.nav_cursor > 0
    }

    #[allow(dead_code)]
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
                WorkspaceScope::Home
                | WorkspaceScope::AllFiles
                | WorkspaceScope::Recent
                | WorkspaceScope::LiveSync => true,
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
