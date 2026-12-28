//! Pure TUI state, screen enums, hit-testing registry, actions, and row deduplication.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::{Position, Rect};
use tgtrunk_model::{
    AccountInfo, BindingEvent, BindingId, BindingStatus, ChannelId, MessageId, NodeId, RelPath,
    SyncEvent, SyncSide, ThemeAccent, ThemeBase, UiCorners, UiDensity, UiPreferences,
    strip_verbatim_prefix,
};

use crate::release_updater::AvailableRelease;

pub const MAX_EVENTS: usize = 200;
pub const MAX_WARNINGS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)] // Full screen routing lands in Tasks 9-11.
pub enum ActiveScreen {
    Onboarding,
    #[default]
    Files,
    Folders,
    AddFolder,
    Activity,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)] // Consumed by Folders screen in Task 9.
pub enum FolderGroupBy {
    #[default]
    ByFolder,
    ByChannel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)] // Consumed by Settings screen in Task 10.
pub enum SettingsCategory {
    Account,
    SyncDefaults,
    #[default]
    Appearance,
    Storage,
    Updates,
    Technical,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(dead_code)] // Consumed by Settings screen in Task 10.
pub enum UpdateViewState {
    #[default]
    Idle,
    Checking,
    Available(AvailableRelease),
    Updating,
    AfterUpdate {
        version: String,
        notes: String,
        previous_version: Option<String>,
    },
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Consumed by Files screen in Task 9.
pub enum FileStatusKind {
    Transferring(u8),
    Synced,
    Pending(usize),
    Cloud,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // Consumed by Files screen in Task 9.
pub struct FileRow {
    pub node_id: NodeId,
    pub binding_id: BindingId,
    pub rel_path: RelPath,
    pub local_root: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified_unix: i64,
    pub primary_channel_title: String,
    pub channel_id: ChannelId,
    pub other_channels: Vec<String>,
    pub status: FileStatusKind,
    pub msg_id: Option<MessageId>,
    pub sha256: Option<String>,
    pub checkpoint_msg_id: Option<MessageId>,
    pub skip_reason: Option<String>,
}

impl FileRow {
    #[allow(dead_code)] // Consumed by Files screen in Task 9.
    pub fn channel_label(&self) -> String {
        if self.other_channels.is_empty() {
            self.primary_channel_title.clone()
        } else {
            format!(
                "{} +{}",
                self.primary_channel_title,
                self.other_channels.len()
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityItem {
    pub binding_id: BindingId,
    pub channel_title: String,
    pub local_root: PathBuf,
    pub rel_path: RelPath,
    pub done: u64,
    pub total: u64,
    pub started_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Consumed by Activity screen in Task 10.
pub enum TimelineTone {
    Neutral,
    Ok,
    Warn,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    pub timestamp_unix: i64,
    pub message: String,
    pub tone: TimelineTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Remaining targets wired in Tasks 9-10.
pub enum HitTarget {
    NavItem(ActiveScreen),
    SettingsItem(SettingsCategory),
    FileRow(usize),
    FolderItem(usize),
    ThemeBaseOption(ThemeBase),
    ThemeAccentOption(ThemeAccent),
    DensityOption(UiDensity),
    CornersOption(UiCorners),
    Action(&'static str),
}

/// Per-frame hit-rectangle table queried in reverse paint order so topmost widgets win.
#[derive(Debug, Clone, Default)]
pub struct HitRegistry {
    entries: Vec<(Rect, HitTarget)>,
}

impl HitRegistry {
    pub fn clear(&mut self) {
        self.entries.clear();
    }
    pub fn push(&mut self, rect: Rect, target: HitTarget) {
        self.entries.push((rect, target));
    }
    pub fn hit_test(&self, col: u16, row: u16) -> Option<&HitTarget> {
        let pos = Position::new(col, row);
        self.entries
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(pos))
            .map(|(_, t)| t)
    }
}

/// Bounded message passed through the async TUI loop (kept `<= 128` bytes).
#[derive(Debug, Clone)]
#[allow(dead_code)] // Dispatched by coordinator loop in Task 11.
pub enum Action {
    Quit,
    Tick,
    Resize(u16, u16),
    Navigate(ActiveScreen),
    OpenSettings(SettingsCategory),
    Back,
    ToggleHelp,
    ToggleTechnicalInfo,
    ToggleFolderGroupBy,
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    SetStatus(Vec<BindingStatus>),
    ApplyBindingEvent(Box<BindingEvent>),
    SetAccountInfo(Option<Box<AccountInfo>>),
    SetUpdateState(Box<UpdateViewState>),
    UpdatePreferences(Box<UiPreferences>),
    ResetAppearance,
    TogglePauseBinding(BindingId),
    TriggerSyncAll,
    TriggerSyncBinding(BindingId),
    FetchNode {
        binding_id: BindingId,
        node_id: NodeId,
    },
    ConfirmBlockedDeletes(BindingId),
    SignOut,
    Notice(String),
    Warning(String),
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)] // Remaining screen fields consumed in Tasks 9-11.
pub struct AppState {
    pub screen: ActiveScreen,
    pub previous_screen: ActiveScreen,
    pub folder_group_by: FolderGroupBy,
    pub settings_category: SettingsCategory,
    pub show_help: bool,
    pub show_technical_info: bool,
    pub preferences: UiPreferences,
    pub bindings: Vec<BindingStatus>,
    pub file_rows: Vec<FileRow>,
    pub active_transfers: BTreeMap<(BindingId, String), ActivityItem>,
    pub timeline: VecDeque<TimelineEntry>,
    pub events: VecDeque<String>,
    pub warnings: VecDeque<String>,
    pub account_info: Option<AccountInfo>,
    pub update_state: UpdateViewState,
    pub selected_file: usize,
    pub selected_folder: usize,
    pub scroll_offset: usize,
    pub search_query: String,
    pub onboarding_step: u8,
    pub online: bool,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            onboarding_step: 1,
            ..Self::default()
        }
    }

    pub fn attention_count(&self) -> usize {
        self.bindings
            .iter()
            .map(|s| s.blocked_deletes + usize::from(s.index_unavailable))
            .sum()
    }

    pub fn any_sync_in_flight(&self) -> bool {
        !self.active_transfers.is_empty() || self.bindings.iter().any(|s| s.sync_in_flight)
    }

    pub fn all_paused(&self) -> bool {
        !self.bindings.is_empty() && self.bindings.iter().all(|s| s.binding.paused)
    }

    #[allow(dead_code)] // Consumed by Settings screen in Task 10.
    pub fn reset_appearance_to_recommended(&mut self) {
        apply_recommended_preset(&mut self.preferences);
    }

    pub fn apply_binding_event(&mut self, event: &BindingEvent, now_unix: i64) {
        let id = event.binding_id;
        match &event.event {
            SyncEvent::Started => {
                if let Some(s) = self.binding_mut(id) {
                    s.sync_in_flight = true;
                }
            }
            SyncEvent::Progress {
                rel_path,
                done,
                total,
            } => {
                let (title, root) = self
                    .bindings
                    .iter()
                    .find(|s| s.binding.binding_id == id)
                    .map_or_else(
                        || ("Sync channel".to_owned(), PathBuf::new()),
                        |s| (s.channel_title.clone(), s.binding.local_root.clone()),
                    );
                let key = (id, rel_path.as_str().to_owned());
                let entry = self
                    .active_transfers
                    .entry(key)
                    .or_insert_with(|| ActivityItem {
                        binding_id: id,
                        channel_title: title,
                        local_root: root,
                        rel_path: rel_path.clone(),
                        done: *done,
                        total: *total,
                        started_at: Instant::now(),
                    });
                entry.done = *done;
                entry.total = *total;
            }
            SyncEvent::Uploaded { rel_path, .. } => {
                self.active_transfers
                    .remove(&(id, rel_path.as_str().to_owned()));
                self.push_log(
                    format!("uploaded {rel_path}"),
                    TimelineTone::Ok,
                    now_unix,
                    false,
                );
            }
            SyncEvent::Downloaded { rel_path, .. } => {
                self.active_transfers
                    .remove(&(id, rel_path.as_str().to_owned()));
                self.push_log(
                    format!("downloaded {rel_path}"),
                    TimelineTone::Ok,
                    now_unix,
                    false,
                );
            }
            SyncEvent::Skipped { rel_path, reason } => {
                self.record_warning(format!("skipped {rel_path}: {reason}"), now_unix)
            }
            SyncEvent::Conflict {
                rel_path,
                conflict_path,
            } => self.record_warning(
                format!("conflict: {rel_path} kept {conflict_path}"),
                now_unix,
            ),
            SyncEvent::Deleted { rel_path, side } => {
                let label = if matches!(side, SyncSide::Local) {
                    "local"
                } else {
                    "remote"
                };
                self.record_notice(format!("deleted {label}: {rel_path}"), now_unix);
            }
            SyncEvent::DeleteGuardPaused {
                count,
                total_synced,
            } => {
                if let Some(s) = self.binding_mut(id) {
                    s.blocked_deletes = *count;
                }
                self.record_warning(
                    format!("delete guard paused {count} of {total_synced} synced files"),
                    now_unix,
                );
            }
            SyncEvent::IndexUnavailable { reason } => {
                self.clear_binding_activity(id);
                if let Some(s) = self.binding_mut(id) {
                    s.index_unavailable = true;
                }
                self.record_warning(format!("index unavailable: {reason}"), now_unix);
            }
            SyncEvent::CheckpointWritten { msg_id, .. } => {
                if let Some(s) = self.binding_mut(id) {
                    s.sync_in_flight = false;
                    s.checkpoint_msg_id = Some(*msg_id);
                }
                self.push_log(
                    "checkpoint saved".to_owned(),
                    TimelineTone::Ok,
                    now_unix,
                    false,
                );
            }
            SyncEvent::Error { message } => {
                self.clear_binding_activity(id);
                self.push_log(
                    format!("error: {message}"),
                    TimelineTone::Danger,
                    now_unix,
                    true,
                );
            }
            SyncEvent::Finished => self.clear_binding_activity(id),
        }
    }

    pub fn clear_binding_activity(&mut self, binding_id: BindingId) {
        if let Some(s) = self.binding_mut(binding_id) {
            s.sync_in_flight = false;
        }
        self.active_transfers.retain(|(id, _), _| *id != binding_id);
    }

    fn binding_mut(&mut self, id: BindingId) -> Option<&mut BindingStatus> {
        self.bindings
            .iter_mut()
            .find(|s| s.binding.binding_id == id)
    }

    pub fn scroll_up(&mut self) {
        self.scroll_offset = (self.scroll_offset + 1).min(self.events.len().saturating_sub(1));
    }

    pub fn scroll_down(&mut self) {
        self.scroll_offset = self.scroll_offset.saturating_sub(1);
    }

    pub fn record_notice(&mut self, message: impl Into<String>, now_unix: i64) {
        self.push_log(message.into(), TimelineTone::Neutral, now_unix, false);
    }

    pub fn record_warning(&mut self, message: impl Into<String>, now_unix: i64) {
        self.push_log(message.into(), TimelineTone::Warn, now_unix, true);
    }

    fn push_log(&mut self, message: String, tone: TimelineTone, now_unix: i64, warn: bool) {
        let line = if warn {
            push_bounded(&mut self.warnings, message.clone(), MAX_WARNINGS);
            format!("[WARN] {message}")
        } else {
            message.clone()
        };
        push_bounded(&mut self.events, line, MAX_EVENTS);
        self.scroll_offset = self.scroll_offset.min(self.events.len().saturating_sub(1));
        push_bounded(
            &mut self.timeline,
            TimelineEntry {
                timestamp_unix: now_unix,
                message,
                tone,
            },
            MAX_EVENTS,
        );
    }
}

/// Returns `true` when appearance tokens match `Graphite · Blue · Compact · Sharp`.
#[allow(dead_code)] // Consumed by Settings screen in Task 10.
pub fn is_recommended_preset(prefs: &UiPreferences) -> bool {
    prefs.theme == ThemeBase::Graphite
        && prefs.accent == ThemeAccent::Blue
        && prefs.density == UiDensity::Compact
        && prefs.corners == UiCorners::Sharp
}

/// Resets only appearance tokens to the recommended preset.
#[allow(dead_code)] // Consumed by Settings screen in Task 10.
pub fn apply_recommended_preset(prefs: &mut UiPreferences) {
    (prefs.theme, prefs.accent, prefs.density, prefs.corners) = (
        ThemeBase::Graphite,
        ThemeAccent::Blue,
        UiDensity::Compact,
        UiCorners::Sharp,
    );
}

/// Deduplicates files bound to multiple channels from the same local path into `Channel +N`.
#[allow(dead_code)] // Consumed by Files screen in Task 9.
pub fn deduplicate_file_rows(rows: Vec<FileRow>) -> Vec<FileRow> {
    let mut index_by_path: HashMap<String, usize> = HashMap::new();
    let mut merged: Vec<FileRow> = Vec::with_capacity(rows.len());
    for row in rows {
        let key = normalize_local_file_key(&row.local_root, &row.rel_path);
        if let Some(&idx) = index_by_path.get(&key) {
            let ex = &mut merged[idx];
            for ch in std::iter::once(row.primary_channel_title).chain(row.other_channels) {
                if ch != ex.primary_channel_title && !ex.other_channels.contains(&ch) {
                    ex.other_channels.push(ch);
                }
            }
        } else {
            index_by_path.insert(key, merged.len());
            merged.push(row);
        }
    }
    merged
}

#[allow(dead_code)] // Used by deduplicate_file_rows.
fn normalize_local_file_key(local_root: &Path, rel_path: &RelPath) -> String {
    let root = strip_verbatim_prefix(local_root.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/");
    let combined = format!("{}/{}", root.trim_end_matches('/'), rel_path.as_str());
    #[cfg(target_os = "windows")]
    {
        combined.to_ascii_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        combined
    }
}

fn push_bounded<T>(queue: &mut VecDeque<T>, value: T, capacity: usize) {
    while queue.len() >= capacity {
        queue.pop_front();
    }
    queue.push_back(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tgtrunk_model::{DeletePolicy, SyncBinding, SyncMode};

    fn row(ch: &str, root: &str) -> FileRow {
        FileRow {
            node_id: NodeId::new(),
            binding_id: BindingId::new(),
            rel_path: RelPath::parse("Trips/beach.jpg").expect("path"),
            local_root: PathBuf::from(root),
            name: "beach.jpg".to_owned(),
            size: 4096,
            modified_unix: 100,
            primary_channel_title: ch.to_owned(),
            channel_id: ChannelId::new(-100_001),
            other_channels: Vec::new(),
            status: FileStatusKind::Synced,
            msg_id: Some(MessageId::new(10)),
            sha256: None,
            checkpoint_msg_id: None,
            skip_reason: None,
        }
    }

    #[test]
    fn action_enum_fits_in_128_bytes() {
        assert!(std::mem::size_of::<Action>() <= 128);
    }

    #[test]
    fn hit_registry_returns_topmost_matching_target() {
        let mut hits = HitRegistry::default();
        hits.push(
            Rect::new(0, 0, 40, 20),
            HitTarget::NavItem(ActiveScreen::Files),
        );
        hits.push(Rect::new(5, 5, 10, 4), HitTarget::Action("confirm"));
        assert_eq!(hits.hit_test(6, 6), Some(&HitTarget::Action("confirm")));
        assert_eq!(
            hits.hit_test(1, 1),
            Some(&HitTarget::NavItem(ActiveScreen::Files))
        );
        assert_eq!(hits.hit_test(50, 50), None);
        hits.clear();
        assert_eq!(hits.hit_test(6, 6), None);
    }

    #[test]
    fn file_rows_deduplicate_shared_local_file_with_plus_n_suffix() {
        #[cfg(target_os = "windows")]
        let (a, b) = (r"D:\Photos", r"d:/photos");
        #[cfg(not(target_os = "windows"))]
        let (a, b) = ("/photos", "/photos");
        let deduped = deduplicate_file_rows(vec![
            row("Personal", a),
            row("Family", b),
            row("Backup", "/other"),
        ]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].channel_label(), "Personal +1");
        assert_eq!(deduped[0].other_channels, vec!["Family".to_owned()]);
        assert_eq!(deduped[1].channel_label(), "Backup");
    }

    #[test]
    fn recommended_preset_detection_and_reset_preserve_non_appearance_fields() {
        let mut prefs = UiPreferences {
            theme: ThemeBase::Paper,
            accent: ThemeAccent::Sage,
            last_seen_version: Some("0.1.0".to_owned()),
            ..UiPreferences::default()
        };
        assert!(!is_recommended_preset(&prefs));
        apply_recommended_preset(&mut prefs);
        assert!(
            is_recommended_preset(&prefs) && prefs.last_seen_version.as_deref() == Some("0.1.0")
        );
    }

    #[test]
    fn binding_events_update_transfers_safety_flags_and_scroll_bounds() {
        let (mut state, id, ch) = (AppState::new(), BindingId::new(), ChannelId::new(-100_001));
        state.bindings.push(BindingStatus {
            binding: SyncBinding {
                binding_id: id,
                channel_id: ch,
                local_root: PathBuf::from("sync"),
                remote_prefix: None,
                sync_mode: SyncMode::Mirror,
                delete_policy: DeletePolicy::KeepRemote,
                paused: false,
                created_at: 0,
            },
            channel_title: "Personal".to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 0,
            sync_in_flight: false,
        });
        let p = RelPath::parse("docs/notes.md").expect("path");
        let emit = |st: &mut AppState, event: SyncEvent| {
            st.apply_binding_event(
                &BindingEvent {
                    binding_id: id,
                    channel_id: ch,
                    event,
                },
                42,
            )
        };
        emit(&mut state, SyncEvent::Started);
        assert!(state.any_sync_in_flight() && state.events.is_empty());
        emit(
            &mut state,
            SyncEvent::Progress {
                rel_path: p.clone(),
                done: 50,
                total: 100,
            },
        );
        assert_eq!(state.active_transfers.len(), 1);
        emit(
            &mut state,
            SyncEvent::Uploaded {
                rel_path: p,
                msg_id: MessageId::new(11),
            },
        );
        assert!(state.active_transfers.is_empty());
        emit(
            &mut state,
            SyncEvent::DeleteGuardPaused {
                count: 3,
                total_synced: 4,
            },
        );
        assert_eq!(state.attention_count(), 3);
        emit(
            &mut state,
            SyncEvent::IndexUnavailable {
                reason: "missing".to_owned(),
            },
        );
        assert_eq!(state.attention_count(), 4);
        state.scroll_up();
        assert_eq!(state.scroll_offset, 1);
        state.scroll_down();
        assert_eq!(state.scroll_offset, 0);
    }
}
