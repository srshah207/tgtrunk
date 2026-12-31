//! GOAL: Complete keyboard + mouse routing for Home Workspace via `HomeHitMap` and `MouseFlags`.
//! FLOW: `MouseEvent` / `KeyEvent` -> Hit-test `ws.hitmap` -> Mutate `WorkspaceState` or emit `Action`.
//! INVARIANT: Every button/pill/row/header shares exact hitboxes with render; zero duplicate rect math.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::actions::Action;
use super::home_hitmap::HomeHitTarget;
use super::state::{AppState, FileRow, FileStatusKind, SettingsCategory};
use super::workspace::{WorkspaceOverlay, WorkspaceScope, WorkspaceState};
use super::workspace_overlays::context_menu_items;

pub fn handle_key(key: KeyEvent, state: &AppState, ws: &mut WorkspaceState) -> Option<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if ws.overlay == WorkspaceOverlay::ContextMenu {
        return handle_context_menu_key(key, state, ws);
    }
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
            toggle_inspector(ws);
            None
        }
        KeyCode::Char('t') if ctrl => {
            if ws.scope == WorkspaceScope::LiveSync {
                ws.go_back();
            } else {
                ws.push_scope(WorkspaceScope::LiveSync);
            }
            None
        }
        KeyCode::Char(',') if ctrl => Some(Action::OpenSettings(SettingsCategory::Updates)),
        KeyCode::Char('m' | '.') if !ctrl => {
            ws.menu_idx = 0;
            ws.menu_anchor = None;
            ws.menu_target_row = Some(ws.selected_row);
            ws.menu_target_binding = None;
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
        KeyCode::Char('r' | 'R') if !ctrl => Some(Action::TriggerSyncAll),
        KeyCode::Char('a') if !ctrl => Some(Action::OpenAddSyncSheet),
        KeyCode::Char('o') if ctrl => {
            let rows = ws.filtered_files(state);
            rows.get(ws.selected_row)
                .map(|r| Action::RevealExternal(full_row_path(r)))
        }
        KeyCode::Char('c') if ctrl => {
            let rows = ws.filtered_files(state);
            rows.get(ws.selected_row)
                .map(|r| Action::CopyPath(full_row_path(r)))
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
            let rect = ws.hitmap.rect_of(HomeHitTarget::FileRow(ws.selected_row));
            Some(open_or_fetch_row_with_feedback(row, rect, ws))
        }
        _ => None,
    }
}

pub fn handle_mouse(
    mouse: MouseEvent,
    state: &AppState,
    ws: &mut WorkspaceState,
) -> Option<Action> {
    let target = ws.hitmap.hit_test(mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Moved => {
            ws.hitmap.hovered = target;
            ws.hovered_row = match target {
                Some(HomeHitTarget::FileRow(idx)) => Some(idx),
                _ => None,
            };
            None
        }
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            handle_scroll(mouse, state, ws);
            None
        }
        MouseEventKind::Down(MouseButton::Right) => {
            handle_right_click(mouse, target, ws);
            None
        }
        MouseEventKind::Up(MouseButton::Left) => {
            ws.pressed_row = None;
            if let Some(HomeHitTarget::FileRow(idx)) = target
                && let Some(rect) = ws.hitmap.rect_of(HomeHitTarget::FileRow(idx))
                && ws.row_click.doubleclick(rect, &mouse)
            {
                let rows = ws.filtered_files(state);
                return rows
                    .get(idx)
                    .map(|r| open_or_fetch_row_with_feedback(r, Some(rect), ws));
            }
            None
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(HomeHitTarget::FileRow(idx)) = target
                && let Some(rect) = ws.hitmap.rect_of(HomeHitTarget::FileRow(idx))
            {
                ws.pressed_row = Some(idx);
                if ws.selected_row != idx {
                    ws.row_click.clear_doubleclick();
                    ws.selected_row = idx;
                }
                ws.file_list_focused = true;
                let _ = ws.row_click.doubleclick(rect, &mouse);
                return None;
            }
            ws.pressed_row = None;
            ws.row_click.clear_doubleclick();
            handle_left_click(target?, state, ws)
        }
        _ => None,
    }
}

fn handle_left_click(
    target: HomeHitTarget,
    state: &AppState,
    ws: &mut WorkspaceState,
) -> Option<Action> {
    match target {
        HomeHitTarget::QuitDot => Some(Action::Quit),
        HomeHitTarget::NavBack => {
            ws.go_back();
            None
        }
        HomeHitTarget::NavForward => {
            ws.go_forward();
            None
        }
        HomeHitTarget::SearchPill => Some(Action::OpenSpotlight),
        HomeHitTarget::AddSyncBtn
        | HomeHitTarget::SidebarAddFolder
        | HomeHitTarget::OverviewAddFolder => Some(Action::OpenAddSyncSheet),
        HomeHitTarget::SidebarAddChannel => Some(Action::OpenCreateChannel),
        HomeHitTarget::TransfersBtn | HomeHitTarget::StatusSyncPill => {
            ws.set_overlay(WorkspaceOverlay::None);
            if ws.scope == WorkspaceScope::LiveSync {
                ws.push_scope(WorkspaceScope::Home);
            } else {
                ws.push_scope(WorkspaceScope::LiveSync);
            }
            None
        }
        HomeHitTarget::LiveSyncAllBtn | HomeHitTarget::OfflineRetry => Some(Action::TriggerSyncAll),
        HomeHitTarget::LiveSyncPauseAllBtn => {
            (!state.bindings.is_empty()).then_some(Action::TogglePauseAllBindings)
        }
        HomeHitTarget::LiveSyncClearDoneBtn => {
            (!state.transfers.completed.is_empty()).then_some(Action::TransferClearDone)
        }
        HomeHitTarget::TransferInProgPause(i) => Some(Action::TransferTogglePause(i)),
        HomeHitTarget::TransferInProgCancel(i) => Some(Action::TransferCancelInProg(i)),
        HomeHitTarget::TransferQueuedCancel(i) => Some(Action::TransferCancelQueued(i)),
        HomeHitTarget::TransferOpenDone(i) => state
            .transfers
            .completed
            .get(i)
            .map(|x| Action::OpenExternal(crate::display_path(&x.local_path))),
        HomeHitTarget::TransferRetry(i) => Some(Action::TransferRetry(i)),
        HomeHitTarget::InspectorBtn => {
            toggle_inspector(ws);
            None
        }
        HomeHitTarget::SettingsBtn => Some(Action::OpenSettings(SettingsCategory::Updates)),
        HomeHitTarget::SidebarScope(scope) => {
            ws.set_overlay(WorkspaceOverlay::None);
            ws.push_scope(scope);
            None
        }
        HomeHitTarget::OverviewViewAll => {
            ws.push_scope(WorkspaceScope::AllFiles);
            None
        }
        HomeHitTarget::FolderCard(bid) => {
            ws.push_scope(WorkspaceScope::Folder(bid));
            None
        }
        HomeHitTarget::FolderOpen(bid) => state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id == bid)
            .and_then(|b| {
                let target = crate::binding_open_target(b.binding.local_root.as_deref())?;
                let leaf = super::workspace::leaf_folder_name(b.binding.local_root.as_deref());
                let rect = ws.hitmap.rect_of(HomeHitTarget::FolderCard(bid));
                ws.trigger_open_feedback(
                    std::path::PathBuf::from(&target),
                    &leaf,
                    rect,
                    Instant::now(),
                );
                Some(Action::OpenExternal(target))
            }),
        HomeHitTarget::FolderSync(bid) => Some(Action::TriggerSyncBinding(bid)),
        HomeHitTarget::FolderFreeSpace(bid) => Some(Action::EvictBindingLocalFiles(bid)),
        HomeHitTarget::FolderSettings(bid) => Some(Action::OpenSyncSettings(bid)),
        HomeHitTarget::SortHeader(col) => {
            ws.toggle_sort(col);
            None
        }
        HomeHitTarget::FileRow(_) => None,
        HomeHitTarget::InspectorClose => {
            ws.inspector_open = false;
            if ws.overlay == WorkspaceOverlay::InspectorSheet {
                ws.overlay = WorkspaceOverlay::None;
            }
            None
        }
        HomeHitTarget::InspectorTechToggle => {
            ws.technical_expanded = !ws.technical_expanded;
            None
        }
        HomeHitTarget::Backdrop | HomeHitTarget::ConfirmRemoveCancel => {
            ws.set_overlay(WorkspaceOverlay::None);
            None
        }
        HomeHitTarget::ContextMenuItem(idx) => {
            ws.set_overlay(WorkspaceOverlay::None);
            execute_context_item(idx, state, ws)
        }
        HomeHitTarget::ConfirmRemoveConfirm(bid) => {
            ws.set_overlay(WorkspaceOverlay::None);
            Some(Action::ConfirmRemoveBinding(bid))
        }
    }
}

fn handle_right_click(mouse: MouseEvent, target: Option<HomeHitTarget>, ws: &mut WorkspaceState) {
    match target {
        Some(HomeHitTarget::FileRow(idx)) => {
            ws.selected_row = idx;
            ws.menu_idx = 0;
            ws.menu_anchor = Some((mouse.column, mouse.row));
            ws.menu_target_row = Some(idx);
            ws.menu_target_binding = None;
            ws.set_overlay(WorkspaceOverlay::ContextMenu);
        }
        Some(
            HomeHitTarget::SidebarScope(WorkspaceScope::Folder(bid))
            | HomeHitTarget::FolderCard(bid),
        ) => {
            ws.menu_idx = 0;
            ws.menu_anchor = Some((mouse.column, mouse.row));
            ws.menu_target_row = None;
            ws.menu_target_binding = Some(bid);
            ws.overlay = WorkspaceOverlay::ContextMenu;
        }
        _ => {}
    }
}

fn handle_scroll(mouse: MouseEvent, state: &AppState, ws: &mut WorkspaceState) {
    let pos = (mouse.column, mouse.row).into();
    let down = matches!(mouse.kind, MouseEventKind::ScrollDown);
    if ws.hitmap.sidebar_area.contains(pos) {
        if down {
            ws.sidebar_scroll = ws.sidebar_scroll.saturating_add(1);
        } else {
            ws.sidebar_scroll = ws.sidebar_scroll.saturating_sub(1);
        }
    } else if ws.scope == WorkspaceScope::Home {
        if down {
            ws.overview_scroll = ws.overview_scroll.saturating_add(2).min(20);
        } else {
            ws.overview_scroll = ws.overview_scroll.saturating_sub(2);
        }
    } else if ws.scope == WorkspaceScope::LiveSync {
        if down {
            ws.live_sync_scroll = ws.live_sync_scroll.saturating_add(2).min(40);
        } else {
            ws.live_sync_scroll = ws.live_sync_scroll.saturating_sub(2);
        }
    } else {
        let len = ws.filtered_files(state).len();
        if len > 0 {
            if down {
                ws.selected_row = (ws.selected_row + 1).min(len - 1);
            } else {
                ws.selected_row = ws.selected_row.saturating_sub(1);
            }
        }
    }
}

fn handle_context_menu_key(
    key: KeyEvent,
    state: &AppState,
    ws: &mut WorkspaceState,
) -> Option<Action> {
    let is_folder = ws.menu_target_binding.is_some() && ws.menu_target_row.is_none();
    let items = context_menu_items(is_folder);
    let n = items.len();
    if n == 0 {
        return None;
    }
    match key.code {
        KeyCode::Esc => {
            ws.overlay = WorkspaceOverlay::None;
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            ws.menu_idx = (ws.menu_idx + 1) % n;
            None
        }
        KeyCode::Up | KeyCode::Char('k') => {
            ws.menu_idx = (ws.menu_idx + n - 1) % n;
            None
        }
        KeyCode::Enter => {
            let action_id = items.get(ws.menu_idx).map_or(items[0].0, |x| x.0);
            ws.overlay = WorkspaceOverlay::None;
            execute_context_item(action_id, state, ws)
        }
        _ => None,
    }
}

fn execute_context_item(idx: usize, state: &AppState, ws: &mut WorkspaceState) -> Option<Action> {
    let rows = ws.filtered_files(state);
    let row = ws
        .menu_target_row
        .or(Some(ws.selected_row))
        .and_then(|i| rows.get(i));
    let bid = ws.menu_target_binding.or_else(|| row.map(|r| r.binding_id));
    match idx {
        0 => Some(Action::OpenQuickLook),
        1 => {
            if let Some(r) = row {
                Some(open_or_fetch_row(r))
            } else {
                let target_bid = bid?;
                let b = state
                    .bindings
                    .iter()
                    .find(|b| b.binding.binding_id == target_bid)?;
                crate::binding_open_target(b.binding.local_root.as_deref())
                    .map(Action::OpenExternal)
            }
        }
        2 => row.map(|r| Action::RevealExternal(full_row_path(r))),
        3 => bid
            .map(Action::TriggerSyncBinding)
            .or(Some(Action::TriggerSyncAll)),
        4 => row.map(|r| Action::CopyPath(full_row_path(r))),
        5 => {
            if let Some(r) = row {
                Some(Action::EvictSingleFile {
                    binding_id: r.binding_id,
                    rel_path: r.rel_path.clone(),
                })
            } else {
                bid.map(Action::EvictBindingLocalFiles)
            }
        }
        6 => bid.map(Action::OpenSyncSettings),
        7 => {
            if let Some(target_bid) = bid {
                ws.overlay = WorkspaceOverlay::ConfirmRemove(target_bid);
            }
            None
        }
        _ => None,
    }
}

fn toggle_inspector(ws: &mut WorkspaceState) {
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
}

fn full_row_path(row: &FileRow) -> String {
    crate::display_path(&row.local_root.join(row.rel_path.as_str()))
}

pub fn open_or_fetch_row(row: &FileRow) -> Action {
    if row.status == FileStatusKind::Cloud {
        Action::FetchNode {
            binding_id: row.binding_id,
            node_id: row.node_id,
        }
    } else {
        Action::OpenExternal(full_row_path(row))
    }
}

pub fn open_or_fetch_row_with_feedback(
    row: &FileRow,
    row_rect: Option<ratatui::layout::Rect>,
    ws: &mut WorkspaceState,
) -> Action {
    if row.status != FileStatusKind::Cloud {
        ws.trigger_open_feedback(
            row.local_root.join(row.rel_path.as_str()),
            &row.name,
            row_rect,
            Instant::now(),
        );
    }
    open_or_fetch_row(row)
}
