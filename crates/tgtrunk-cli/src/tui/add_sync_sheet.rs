//! GOAL: Elevated Apple `Add Sync Folder` sheet state, channel metadata, validation, and hitboxes.
//! FLOW: Home `+ Sync` -> `AddSyncSheetState` -> Native picker / Channel list / `SyncSettings` -> Commit.
//! INVARIANT: Zero DB/disk/Telegram writes until user clicks `[  Start Syncing →  ]`; zero numeric IDs.

use std::path::PathBuf;

use ratatui::layout::Rect;
use ratatui_explorer::FileExplorer;
use tgtrunk_model::{BindingStatus, ChannelId, DeletePolicy, DryRunPreview, RelPath, SyncMode};

use super::add_folder::{ChannelOption, build_dir_explorer};
use super::first_sync::{delete_pill, mode_pill, suggested_channel_title};
use super::mac_sheet::ModalChromeHitbox;
use super::mapping_conflict::{MappingConflict, auto_select_channel_index};
use super::os_path::{self, HostOs};
use super::theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddSyncFocus {
    #[default]
    Folder,
    ChannelList,
    ChannelFilter,
    NewChannelInput,
    SubfolderInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddSyncSubOverlay {
    #[default]
    None,
    SyncSettings,
    CreateChannel,
    BrowseFallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AddSyncPreview {
    #[default]
    Idle,
    Computing,
    Ready(DryRunPreview),
    Blocked(MappingConflict),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddSyncHitTarget {
    Cancel,
    Browse,
    FolderInput,
    NewChannelBtn,
    ChannelFilter,
    ChannelRow(usize),
    CreateNewRow,
    CreateFirstChannelBtn,
    SyncSettingsBtn,
    StartSyncingBtn,
    Backdrop,
    ModeMirror,
    ModeOnDemand,
    DeleteKeep,
    DeleteMirror,
    ConfirmDeleteCancel,
    ConfirmDeleteAccept,
    SettingsCancel,
    SettingsDone,
    CreateTitleInput,
    CreateCancel,
    CreateSubmit,
}

#[derive(Debug, Default)]
pub struct AddSyncHitMap {
    entries: Vec<(Rect, AddSyncHitTarget)>,
    pub sheet: Rect,
    pub chrome: ModalChromeHitbox,
    pub channel_list_area: Rect,
    pub hovered: Option<AddSyncHitTarget>,
}

impl AddSyncHitMap {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.sheet = Rect::default();
        self.chrome = ModalChromeHitbox::default();
        self.channel_list_area = Rect::default();
    }
    pub fn push(&mut self, rect: Rect, target: AddSyncHitTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.entries.push((rect, target));
        }
    }
    pub fn hit_test(&self, col: u16, row: u16) -> Option<AddSyncHitTarget> {
        let pos = (col, row).into();
        self.entries
            .iter()
            .rev()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, t)| *t)
    }
    pub fn is_hovered(&self, target: AddSyncHitTarget) -> bool {
        self.hovered == Some(target)
    }
    #[cfg(test)]
    pub fn rect_of(&self, target: AddSyncHitTarget) -> Option<Rect> {
        self.entries
            .iter()
            .rev()
            .find(|(_, t)| *t == target)
            .map(|(r, _)| *r)
    }
}

#[derive(Debug)]
pub struct AddSyncSheetState {
    pub folder_path: String,
    pub channel_filter: String,
    pub channels: Vec<ChannelOption>,
    pub selected_channel: Option<ChannelId>,
    pub channel_scroll: usize,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub confirm_delete_both: bool,
    pub subfolder: String,
    pub subfolder_manually_edited: bool,
    pub preview: AddSyncPreview,
    pub error: Option<String>,
    pub picking_folder: bool,
    pub focus: AddSyncFocus,
    pub sub_overlay: AddSyncSubOverlay,
    pub new_channel_title: String,
    pub creating_channel: bool,
    pub cta_pressed: bool,
    pub explorer: Option<FileExplorer>,
    pub hitmap: AddSyncHitMap,
}

impl Default for AddSyncSheetState {
    fn default() -> Self {
        Self::new(DeletePolicy::KeepRemote)
    }
}

impl AddSyncSheetState {
    pub fn new(default_delete_policy: DeletePolicy) -> Self {
        Self {
            folder_path: String::new(),
            channel_filter: String::new(),
            channels: Vec::new(),
            selected_channel: None,
            channel_scroll: 0,
            sync_mode: SyncMode::Mirror,
            delete_policy: default_delete_policy,
            confirm_delete_both: false,
            subfolder: String::new(),
            subfolder_manually_edited: false,
            preview: AddSyncPreview::Idle,
            error: None,
            picking_folder: false,
            focus: AddSyncFocus::Folder,
            sub_overlay: AddSyncSubOverlay::None,
            new_channel_title: String::new(),
            creating_channel: false,
            cta_pressed: false,
            explorer: None,
            hitmap: AddSyncHitMap::default(),
        }
    }

    pub fn sync_channels(&mut self, list: Vec<ChannelOption>) {
        self.channels = list;
        if let Some(sel) = self.selected_channel
            && !self.channels.iter().any(|c| c.channel_id == sel)
        {
            self.selected_channel = None;
        }
    }

    /// Picks the first non-root-bound channel when opening with no channel pre-selected.
    pub fn auto_select_default_channel(&mut self, bindings: &[BindingStatus]) {
        if self.selected_channel.is_some() {
            return;
        }
        if let Some(idx) = auto_select_channel_index(&self.channels, bindings) {
            self.selected_channel = Some(self.channels[idx].channel_id);
        }
    }

    pub fn filtered_channels(&self) -> Vec<(usize, &ChannelOption)> {
        let q = self.channel_filter.trim().to_ascii_lowercase();
        self.channels
            .iter()
            .enumerate()
            .filter(|(_, c)| q.is_empty() || c.title.to_ascii_lowercase().contains(&q))
            .collect()
    }

    pub fn resolved_folder_path(&self) -> PathBuf {
        let raw = os_path::strip_verbatim_for_os(&self.folder_path, HostOs::current());
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        crate::expand_home_dir(&raw, home.as_deref())
    }

    pub fn parsed_prefix(&self) -> Option<RelPath> {
        let norm = os_path::normalize_remote_subfolder(&self.subfolder);
        (!norm.is_empty())
            .then(|| RelPath::parse(&norm).ok())
            .flatten()
    }

    pub fn selected_channel_opt(&self) -> Option<&ChannelOption> {
        let id = self.selected_channel?;
        self.channels.iter().find(|c| c.channel_id == id)
    }

    pub fn can_submit(&self) -> bool {
        // INVARIANT: Valid folder + channel + zero conflict enables Start Syncing immediately,
        // even while async metadata preview is still computing.
        !self.folder_path.trim().is_empty()
            && self.selected_channel_opt().is_some()
            && self.error.is_none()
            && !matches!(
                self.preview,
                AddSyncPreview::Blocked(_) | AddSyncPreview::Error(_)
            )
    }

    pub fn disabled_hint(&self) -> &'static str {
        if self.folder_path.trim().is_empty() {
            "Choose a folder to start"
        } else if self.selected_channel_opt().is_none() {
            "Pick a channel to start"
        } else if matches!(self.preview, AddSyncPreview::Blocked(_)) || self.error.is_some() {
            "Resolve the warning above"
        } else {
            "Ready to sync"
        }
    }

    pub fn behavior_summary(&self) -> String {
        let root = self
            .parsed_prefix()
            .map_or_else(|| "Root".to_owned(), |p| format!("/{p}"));
        let store = if self.sync_mode == SyncMode::Mirror {
            "Keep on both"
        } else {
            "Cloud only"
        };
        let del = if self.delete_policy == DeletePolicy::KeepRemote {
            "Keep in Telegram"
        } else {
            "Delete both"
        };
        let _ = (mode_pill, delete_pill);
        format!("{store} · {del} · {root}")
    }

    pub fn open_create_channel(&mut self) {
        self.new_channel_title = suggested_channel_title(&self.folder_path);
        self.error = None;
        self.focus = AddSyncFocus::NewChannelInput;
        self.sub_overlay = AddSyncSubOverlay::CreateChannel;
    }

    pub fn open_fallback_explorer(&mut self, t: &ThemeTokens) {
        if let Ok(exp) = build_dir_explorer(self.resolved_folder_path(), t) {
            self.explorer = Some(exp);
            self.sub_overlay = AddSyncSubOverlay::BrowseFallback;
        }
    }
}
