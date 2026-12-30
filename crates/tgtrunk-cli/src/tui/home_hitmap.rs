//! GOAL: Single source of truth mapping rendered Workspace rectangles to typed mouse targets.
//! FLOW: `workspace_render` / `home_overview` populate `HomeHitMap` -> `home_events` hit-tests it.
//! INVARIANT: Zero duplicate rect math; reverse scan ensures overlays/modals always win over stage.

use ratatui::layout::Rect;
use tgtrunk_model::BindingId;

use super::file_table::FileSortColumn;
use super::hit_list::HitList;
use super::workspace::WorkspaceScope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeHitTarget {
    QuitDot,
    NavBack,
    NavForward,
    SearchPill,
    AddSyncBtn,
    TransfersBtn,
    InspectorBtn,
    SettingsBtn,
    SidebarScope(WorkspaceScope),
    SidebarAddFolder,
    SidebarAddChannel,
    OverviewAddFolder,
    OverviewViewAll,
    FolderCard(BindingId),
    FolderOpen(BindingId),
    FolderSync(BindingId),
    FolderFreeSpace(BindingId),
    FolderSettings(BindingId),
    SortHeader(FileSortColumn),
    FileRow(usize),
    OfflineRetry,
    StatusSyncPill,
    LiveSyncAllBtn,
    LiveSyncPauseAllBtn,
    LiveSyncClearDoneBtn,
    TransferInProgPause(usize),
    TransferInProgCancel(usize),
    TransferQueuedCancel(usize),
    TransferOpenDone(usize),
    TransferRetry(usize),
    InspectorClose,
    InspectorTechToggle,
    Backdrop,
    ContextMenuItem(usize),
    ConfirmRemoveCancel,
    ConfirmRemoveConfirm(BindingId),
}

/// Per-frame hitbox registry plus pane regions for wheel scrolling and hover highlights.
#[derive(Debug, Default)]
pub struct HomeHitMap {
    hits: HitList<HomeHitTarget>,
    pub sidebar_area: Rect,
    pub stage_area: Rect,
    pub inspector_area: Rect,
    pub modal_area: Rect,
    pub hovered: Option<HomeHitTarget>,
}

impl HomeHitMap {
    pub fn clear(&mut self) {
        self.hits.clear();
        self.sidebar_area = Rect::default();
        self.stage_area = Rect::default();
        self.inspector_area = Rect::default();
        self.modal_area = Rect::default();
    }

    pub fn push(&mut self, rect: Rect, target: HomeHitTarget) {
        self.hits.push(rect, target);
    }

    /// Queries in reverse paint order so topmost pills, menus, and modals always win.
    pub fn hit_test(&self, col: u16, row: u16) -> Option<HomeHitTarget> {
        self.hits.hit_test_copy(col, row)
    }

    pub fn is_hovered(&self, target: HomeHitTarget) -> bool {
        self.hovered == Some(target)
    }

    pub fn rect_of(&self, target: HomeHitTarget) -> Option<Rect> {
        self.hits.rect_of(&target)
    }
}
