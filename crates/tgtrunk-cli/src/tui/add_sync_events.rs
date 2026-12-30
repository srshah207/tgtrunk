//! GOAL: Keyboard and mouse routing for the elevated `Add Sync Folder` sheet and its sub-overlays.
//! FLOW: Crossterm Event -> `add_sync_events` -> Mutates `AddSyncSheetState` or emits typed intent.
//! INVARIANT: Uses `sheet.hitmap` populated during render; zero duplicate hitbox math.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui_explorer::Input as EInput;
use tgtrunk_model::{DeletePolicy, SyncMode};

use super::add_sync_sheet::{AddSyncFocus, AddSyncHitTarget, AddSyncSheetState, AddSyncSubOverlay};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddSyncIntent {
    Close,
    PickFolder,
    PreviewChanged,
    CreateChannel(String),
    Commit,
}

pub fn handle_key(key: KeyEvent, sheet: &mut AddSyncSheetState) -> Option<AddSyncIntent> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match sheet.sub_overlay {
        AddSyncSubOverlay::BrowseFallback => return handle_explorer_key(key, sheet),
        AddSyncSubOverlay::CreateChannel => return handle_create_channel_key(key, sheet),
        AddSyncSubOverlay::SyncSettings => return handle_settings_key(key, sheet),
        AddSyncSubOverlay::None => {}
    }
    match key.code {
        KeyCode::Esc => return Some(AddSyncIntent::Close),
        KeyCode::Char('n') if ctrl => sheet.open_create_channel(),
        KeyCode::Char('o') if ctrl => return Some(AddSyncIntent::PickFolder),
        KeyCode::Tab => {
            sheet.focus = match sheet.focus {
                AddSyncFocus::Folder => AddSyncFocus::ChannelList,
                _ => AddSyncFocus::Folder,
            };
        }
        KeyCode::BackTab => {
            sheet.focus = match sheet.focus {
                AddSyncFocus::ChannelList => AddSyncFocus::Folder,
                _ => AddSyncFocus::ChannelList,
            };
        }
        KeyCode::Down if !sheet.channels.is_empty() && sheet.focus == AddSyncFocus::ChannelList => {
            move_channel_selection(sheet, 1);
            return Some(AddSyncIntent::PreviewChanged);
        }
        KeyCode::Up if !sheet.channels.is_empty() && sheet.focus == AddSyncFocus::ChannelList => {
            move_channel_selection(sheet, -1);
            return Some(AddSyncIntent::PreviewChanged);
        }
        KeyCode::Enter if sheet.can_submit() => return Some(AddSyncIntent::Commit),
        KeyCode::Backspace if sheet.focus == AddSyncFocus::Folder => {
            sheet.folder_path.pop();
            return Some(AddSyncIntent::PreviewChanged);
        }
        KeyCode::Backspace if sheet.focus == AddSyncFocus::ChannelFilter => {
            sheet.channel_filter.pop();
        }
        KeyCode::Char(ch) if !ctrl && sheet.focus == AddSyncFocus::Folder => {
            sheet.folder_path.push(ch);
            return Some(AddSyncIntent::PreviewChanged);
        }
        KeyCode::Char(ch) if !ctrl && sheet.focus == AddSyncFocus::ChannelFilter => {
            sheet.channel_filter.push(ch);
        }
        _ => {}
    }
    None
}

pub fn handle_mouse(mouse: MouseEvent, sheet: &mut AddSyncSheetState) -> Option<AddSyncIntent> {
    let target = sheet.hitmap.hit_test(mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Moved => {
            sheet.hitmap.hovered = target;
            None
        }
        MouseEventKind::ScrollDown => {
            if sheet
                .hitmap
                .channel_list_area
                .contains((mouse.column, mouse.row).into())
            {
                sheet.channel_scroll = sheet.channel_scroll.saturating_add(1);
            }
            None
        }
        MouseEventKind::ScrollUp => {
            if sheet
                .hitmap
                .channel_list_area
                .contains((mouse.column, mouse.row).into())
            {
                sheet.channel_scroll = sheet.channel_scroll.saturating_sub(1);
            }
            None
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if target == Some(AddSyncHitTarget::StartSyncingBtn) && sheet.can_submit() {
                sheet.cta_pressed = true;
                return None;
            }
            sheet.cta_pressed = false;
            handle_click(target?, sheet)
        }
        MouseEventKind::Up(MouseButton::Left) => {
            let was_pressed = sheet.cta_pressed;
            sheet.cta_pressed = false;
            if was_pressed
                && target == Some(AddSyncHitTarget::StartSyncingBtn)
                && sheet.can_submit()
            {
                return Some(AddSyncIntent::Commit);
            }
            None
        }
        _ => None,
    }
}

fn handle_click(target: AddSyncHitTarget, sheet: &mut AddSyncSheetState) -> Option<AddSyncIntent> {
    match target {
        AddSyncHitTarget::Cancel | AddSyncHitTarget::Backdrop => {
            if sheet.confirm_delete_both {
                sheet.confirm_delete_both = false;
                None
            } else if sheet.sub_overlay == AddSyncSubOverlay::None {
                Some(AddSyncIntent::Close)
            } else {
                sheet.sub_overlay = AddSyncSubOverlay::None;
                None
            }
        }
        AddSyncHitTarget::FolderInput => {
            sheet.focus = AddSyncFocus::Folder;
            None
        }
        AddSyncHitTarget::Browse => Some(AddSyncIntent::PickFolder),
        AddSyncHitTarget::NewChannelBtn
        | AddSyncHitTarget::CreateNewRow
        | AddSyncHitTarget::CreateFirstChannelBtn => {
            sheet.open_create_channel();
            None
        }
        AddSyncHitTarget::ChannelFilter => {
            sheet.focus = AddSyncFocus::ChannelFilter;
            None
        }
        AddSyncHitTarget::ChannelRow(idx) => {
            if let Some(ch) = sheet.channels.get(idx) {
                sheet.selected_channel = Some(ch.channel_id);
                sheet.focus = AddSyncFocus::ChannelList;
                return Some(AddSyncIntent::PreviewChanged);
            }
            None
        }
        AddSyncHitTarget::SyncSettingsBtn => {
            sheet.sub_overlay = AddSyncSubOverlay::SyncSettings;
            sheet.focus = AddSyncFocus::SubfolderInput;
            None
        }
        AddSyncHitTarget::StartSyncingBtn => sheet.can_submit().then_some(AddSyncIntent::Commit),
        AddSyncHitTarget::ModeMirror => {
            sheet.sync_mode = SyncMode::Mirror;
            None
        }
        AddSyncHitTarget::ModeOnDemand => {
            sheet.sync_mode = SyncMode::OnDemand;
            None
        }
        AddSyncHitTarget::DeleteKeep => {
            sheet.delete_policy = DeletePolicy::KeepRemote;
            sheet.confirm_delete_both = false;
            None
        }
        AddSyncHitTarget::DeleteMirror => {
            if sheet.delete_policy == DeletePolicy::KeepRemote {
                sheet.confirm_delete_both = true;
            }
            None
        }
        AddSyncHitTarget::ConfirmDeleteCancel => {
            sheet.confirm_delete_both = false;
            None
        }
        AddSyncHitTarget::ConfirmDeleteAccept => {
            sheet.delete_policy = DeletePolicy::Mirror;
            sheet.confirm_delete_both = false;
            None
        }
        AddSyncHitTarget::SettingsCancel | AddSyncHitTarget::SettingsDone => {
            sheet.sub_overlay = AddSyncSubOverlay::None;
            sheet.focus = AddSyncFocus::Folder;
            Some(AddSyncIntent::PreviewChanged)
        }
        AddSyncHitTarget::CreateTitleInput => {
            sheet.focus = AddSyncFocus::NewChannelInput;
            None
        }
        AddSyncHitTarget::CreateCancel => {
            sheet.sub_overlay = AddSyncSubOverlay::None;
            sheet.focus = AddSyncFocus::ChannelList;
            None
        }
        AddSyncHitTarget::CreateSubmit => {
            let title = sheet.new_channel_title.trim().to_owned();
            if title.is_empty() || sheet.creating_channel {
                sheet.error = Some("Enter a name for the new private channel".to_owned());
                None
            } else {
                sheet.creating_channel = true;
                Some(AddSyncIntent::CreateChannel(title))
            }
        }
    }
}

fn handle_explorer_key(key: KeyEvent, sheet: &mut AddSyncSheetState) -> Option<AddSyncIntent> {
    match key.code {
        KeyCode::Esc => {
            sheet.sub_overlay = AddSyncSubOverlay::None;
            None
        }
        KeyCode::Enter => {
            if let Some(exp) = &sheet.explorer {
                let p = if exp.current().name == ".." {
                    exp.cwd()
                } else {
                    &exp.current().path
                };
                sheet.folder_path = crate::display_path(p);
            }
            sheet.sub_overlay = AddSyncSubOverlay::None;
            Some(AddSyncIntent::PreviewChanged)
        }
        _ => {
            if let Some(exp) = &mut sheet.explorer {
                let _ = exp.handle(EInput::from(&Event::Key(key)));
            }
            None
        }
    }
}

fn handle_create_channel_key(
    key: KeyEvent,
    sheet: &mut AddSyncSheetState,
) -> Option<AddSyncIntent> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            sheet.sub_overlay = AddSyncSubOverlay::None;
            None
        }
        KeyCode::Backspace => {
            sheet.new_channel_title.pop();
            None
        }
        KeyCode::Enter => handle_click(AddSyncHitTarget::CreateSubmit, sheet),
        KeyCode::Char(ch) if !ctrl => {
            sheet.new_channel_title.push(ch);
            None
        }
        _ => None,
    }
}

fn handle_settings_key(key: KeyEvent, sheet: &mut AddSyncSheetState) -> Option<AddSyncIntent> {
    if sheet.confirm_delete_both {
        return match key.code {
            KeyCode::Esc => {
                sheet.confirm_delete_both = false;
                None
            }
            KeyCode::Enter => {
                sheet.delete_policy = DeletePolicy::Mirror;
                sheet.confirm_delete_both = false;
                None
            }
            _ => None,
        };
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            sheet.sub_overlay = AddSyncSubOverlay::None;
            None
        }
        KeyCode::Enter => handle_click(AddSyncHitTarget::SettingsDone, sheet),
        KeyCode::Backspace => {
            sheet.subfolder.pop();
            sheet.subfolder_manually_edited = true;
            None
        }
        KeyCode::Char(ch) if !ctrl => {
            sheet.subfolder.push(ch);
            sheet.subfolder_manually_edited = true;
            None
        }
        _ => None,
    }
}

fn move_channel_selection(sheet: &mut AddSyncSheetState, delta: isize) {
    let filtered = sheet.filtered_channels();
    if filtered.is_empty() {
        return;
    }
    let cur = sheet
        .selected_channel
        .and_then(|id| filtered.iter().position(|(_, c)| c.channel_id == id))
        .unwrap_or(0) as isize;
    let next = (cur + delta).clamp(0, filtered.len() as isize - 1) as usize;
    sheet.selected_channel = Some(filtered[next].1.channel_id);
}
