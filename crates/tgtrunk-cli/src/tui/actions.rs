//! TUI action enum, hit-testing registry, and binding-event state transitions.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::{Position, Rect};
use tgtrunk_model::{
    AccountInfo, BindingEvent, BindingId, BindingStatus, BindingUpdate, NodeId, SyncEvent,
    SyncSide, ThemeAccent, ThemeBase, UiCorners, UiDensity, UiPreferences,
};

use super::state::{
    ActiveScreen, ActivityItem, AppState, MAX_EVENTS, MAX_WARNINGS, SettingsCategory,
    TimelineEntry, TimelineTone, UpdateViewState,
};
use super::transfers::{ActiveTransfer, TransferDirection, TransferPhase};
use super::workspace::leaf_folder_name;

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
    TogglePauseAllBindings,
    ToggleBindingSyncMode(BindingId),
    ToggleBindingDeletePolicy(BindingId),
    ClearDismissedNodes(BindingId),
    ConfirmRemoveBinding(BindingId),
    TriggerSyncAll,
    TriggerSyncBinding(BindingId),
    FetchNode {
        binding_id: BindingId,
        node_id: NodeId,
    },
    ConfirmBlockedDeletes(BindingId),
    EvictBindingLocalFiles(BindingId),
    EvictSingleFile {
        binding_id: BindingId,
        rel_path: tgtrunk_model::RelPath,
    },
    EvictAllCloudOnly,
    SubmitAddFolder,
    CheckUpdates,
    StartUpdate,
    RollbackUpdate,
    ClearCache,
    OpenAddSyncSheet,
    OpenSpotlight,
    OpenQuickLook,
    OpenCreateChannel,
    OpenSyncSettings(BindingId),
    UpdateBinding(Box<BindingUpdate>),
    ToggleExtraPref(&'static str),
    SetParallelTransfers(usize),
    OpenSkippedFiles,
    OpenLiveSync,
    OpenLogFolder,
    CopyDiagnostics,
    TransferTogglePause(usize),
    TransferCancelInProg(usize),
    TransferCancelQueued(usize),
    TransferRetry(usize),
    TransferClearDone,
    PickFolderForSheet,
    PickFolderForOnboarding,
    PreviewAddSyncChanged,
    CreateChannelFromSheet(String),
    CommitAddSync,
    OpenExternal(String),
    RevealExternal(String),
    CopyPath(String),
    SignOut,
    Notice(String),
    Warning(String),
}

impl AppState {
    pub fn apply_binding_event(&mut self, event: &BindingEvent, now_unix: i64) {
        let id = event.binding_id;
        match &event.event {
            SyncEvent::Started => {
                if let Some(s) = self.binding_mut(id) {
                    s.sync_in_flight = true;
                }
            }
            SyncEvent::QueueSeeded { items } => {
                let (channel_title, local_root, folder_name, remote_subfolder) =
                    self.binding_transfer_meta(id);
                let seeded = items
                    .iter()
                    .map(|it| {
                        let file_name = it
                            .rel_path
                            .as_str()
                            .rsplit('/')
                            .next()
                            .unwrap_or(it.rel_path.as_str())
                            .to_owned();
                        ActiveTransfer {
                            id: ActiveTransfer::key(id, it.rel_path.as_str()),
                            binding_id: id,
                            file_name,
                            local_path: local_root.join(it.rel_path.as_str()),
                            folder_name: folder_name.clone(),
                            channel_title: channel_title.clone(),
                            remote_subfolder: remote_subfolder.clone(),
                            direction: it.direction,
                            phase: TransferPhase::Queued,
                            bytes_done: 0,
                            bytes_total: it.total,
                            speed_bps: 0,
                            eta_secs: None,
                            error_reason: None,
                        }
                    })
                    .collect();
                self.transfers.seed_queue(seeded);
                self.refresh_file_index_rows();
            }
            SyncEvent::Preparing {
                rel_path,
                done,
                total,
            } => {
                self.record_transfer_event(
                    id,
                    rel_path,
                    *done,
                    *total,
                    TransferDirection::Upload,
                    TransferPhase::Hashing,
                );
                self.refresh_file_index_rows();
            }
            SyncEvent::WaitingForSlot {
                rel_path,
                total,
                direction,
            } => {
                let (channel_title, local_root, folder_name, remote_subfolder) =
                    self.binding_transfer_meta(id);
                let file_name = rel_path
                    .as_str()
                    .rsplit('/')
                    .next()
                    .unwrap_or(rel_path.as_str())
                    .to_owned();
                self.active_transfers
                    .remove(&(id, rel_path.as_str().to_owned()));
                self.transfers.mark_waiting_for_slot(ActiveTransfer {
                    id: ActiveTransfer::key(id, rel_path.as_str()),
                    binding_id: id,
                    file_name,
                    local_path: local_root.join(rel_path.as_str()),
                    folder_name,
                    channel_title,
                    remote_subfolder,
                    direction: *direction,
                    phase: TransferPhase::Queued,
                    bytes_done: 0,
                    bytes_total: *total,
                    speed_bps: 0,
                    eta_secs: None,
                    error_reason: None,
                });
                self.refresh_file_index_rows();
            }
            SyncEvent::EvictionCompleted {
                evicted_files,
                freed_bytes,
                kept_unsynced_files,
            } => {
                let msg = format_eviction_toast(*evicted_files, *freed_bytes, *kept_unsynced_files);
                self.push_log(msg, TimelineTone::Ok, now_unix, false);
            }
            SyncEvent::Progress {
                rel_path,
                done,
                total,
            } => {
                let xfer_id = ActiveTransfer::key(id, rel_path.as_str());
                let direction = self.transfers.direction_for(&xfer_id);
                let phase = match direction {
                    TransferDirection::Upload => TransferPhase::Uploading,
                    TransferDirection::Download => TransferPhase::Downloading,
                };
                self.record_transfer_event(id, rel_path, *done, *total, direction, phase);
                self.refresh_file_index_rows();
            }
            SyncEvent::Uploaded { rel_path, .. } => {
                self.active_transfers
                    .remove(&(id, rel_path.as_str().to_owned()));
                self.transfers
                    .mark_completed(&ActiveTransfer::key(id, rel_path.as_str()));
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
                self.transfers
                    .mark_completed(&ActiveTransfer::key(id, rel_path.as_str()));
                self.push_log(
                    format!("downloaded {rel_path}"),
                    TimelineTone::Ok,
                    now_unix,
                    false,
                );
            }
            SyncEvent::Skipped { rel_path, reason } => {
                let file_name = rel_path
                    .as_str()
                    .rsplit('/')
                    .next()
                    .unwrap_or(rel_path.as_str())
                    .to_owned();
                self.transfers.mark_issue(ActiveTransfer {
                    id: ActiveTransfer::key(id, rel_path.as_str()),
                    binding_id: id,
                    file_name,
                    local_path: PathBuf::new(),
                    folder_name: String::new(),
                    channel_title: String::new(),
                    remote_subfolder: String::new(),
                    direction: TransferDirection::Upload,
                    phase: TransferPhase::SkippedTooLarge,
                    bytes_done: 0,
                    bytes_total: 0,
                    speed_bps: 0,
                    eta_secs: None,
                    error_reason: Some(reason.clone()),
                });
                self.record_warning(format!("skipped {rel_path}: {reason}"), now_unix);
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
                // Keep sibling active/queued items alive; surface failure inside Live Sync issues.
                let (channel_title, local_root, folder_name, remote_subfolder) =
                    self.binding_transfer_meta(id);
                self.transfers.mark_issue(ActiveTransfer {
                    id: format!("{id}:error:{now_unix}:{}", self.transfers.issues.len()),
                    binding_id: id,
                    file_name: if folder_name.is_empty() {
                        "Sync error".to_owned()
                    } else {
                        folder_name.clone()
                    },
                    local_path: local_root,
                    folder_name,
                    channel_title,
                    remote_subfolder,
                    direction: TransferDirection::Upload,
                    phase: TransferPhase::Failed,
                    bytes_done: 0,
                    bytes_total: 0,
                    speed_bps: 0,
                    eta_secs: None,
                    error_reason: Some(message.clone()),
                });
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

    fn binding_transfer_meta(&self, id: BindingId) -> (String, PathBuf, String, String) {
        self.bindings
            .iter()
            .find(|s| s.binding.binding_id == id)
            .map_or_else(
                || {
                    (
                        "Sync channel".to_owned(),
                        PathBuf::new(),
                        "Folder".to_owned(),
                        "/".to_owned(),
                    )
                },
                |s| {
                    (
                        s.channel_title.clone(),
                        s.binding.local_root.clone().unwrap_or_default(),
                        leaf_folder_name(s.binding.local_root.as_deref()),
                        s.binding
                            .remote_prefix
                            .as_ref()
                            .map_or_else(|| "/".to_owned(), |p| format!("/{p}")),
                    )
                },
            )
    }

    fn record_transfer_event(
        &mut self,
        id: BindingId,
        rel_path: &tgtrunk_model::RelPath,
        done: u64,
        total: u64,
        direction: TransferDirection,
        phase: TransferPhase,
    ) {
        let (title, root, folder_name, remote_subfolder) = self.binding_transfer_meta(id);
        let key = (id, rel_path.as_str().to_owned());
        let entry = self
            .active_transfers
            .entry(key)
            .or_insert_with(|| ActivityItem {
                binding_id: id,
                channel_title: title,
                local_root: root,
                rel_path: rel_path.clone(),
                done,
                total,
                started_at: Instant::now(),
            });
        entry.done = done;
        entry.total = total;
        let file_name = rel_path
            .as_str()
            .rsplit('/')
            .next()
            .unwrap_or(rel_path.as_str())
            .to_owned();
        let local_path = entry.local_root.join(rel_path.as_str());
        self.transfers.record_progress(ActiveTransfer {
            id: ActiveTransfer::key(id, rel_path.as_str()),
            binding_id: id,
            file_name,
            local_path,
            folder_name,
            channel_title: entry.channel_title.clone(),
            remote_subfolder,
            direction,
            phase,
            bytes_done: done,
            bytes_total: total,
            speed_bps: 0,
            eta_secs: None,
            error_reason: None,
        });
    }

    /// Re-merges `file_rows` in place whenever local scans or transfer phases change.
    pub fn refresh_file_index_rows(&mut self) {
        if self.file_index.local_scans.is_empty() && self.file_index.remote_files.is_empty() {
            return;
        }
        self.file_rows = self.file_index.rebuild_rows(
            &self.bindings,
            &self.transfers.active,
            super::os_path::HostOs::current(),
        );
    }

    /// Seeds unsynced non-paused local files into `Live Sync` `QUEUED` immediately (even while a peer holds `replay_lock`).
    pub fn sync_pending_local_transfers(&mut self) {
        let mut pending = Vec::new();
        for row in &self.file_rows {
            if !matches!(row.status, super::state::FileStatusKind::Pending(_))
                || row.local_root.as_os_str().is_empty()
            {
                continue;
            }
            let paused = self
                .bindings
                .iter()
                .find(|b| b.binding.binding_id == row.binding_id)
                .is_none_or(|b| b.binding.paused);
            if paused {
                continue;
            }
            let key = ActiveTransfer::key(row.binding_id, row.rel_path.as_str());
            if self.transfers.completed.iter().any(|c| c.id == key)
                || self.transfers.issues.iter().any(|i| i.id == key)
            {
                continue;
            }
            let (channel_title, local_root, folder_name, remote_subfolder) =
                self.binding_transfer_meta(row.binding_id);
            pending.push(ActiveTransfer {
                id: key,
                binding_id: row.binding_id,
                file_name: row.name.clone(),
                local_path: local_root.join(row.rel_path.as_str()),
                folder_name,
                channel_title,
                remote_subfolder,
                direction: TransferDirection::Upload,
                phase: TransferPhase::Queued,
                bytes_done: 0,
                bytes_total: row.size,
                speed_bps: 0,
                eta_secs: None,
                error_reason: None,
            });
        }
        self.transfers.seed_queue(pending);
    }

    pub fn clear_binding_activity(&mut self, binding_id: BindingId) {
        if let Some(s) = self.binding_mut(binding_id) {
            s.sync_in_flight = false;
        }
        self.active_transfers.retain(|(id, _), _| *id != binding_id);
        self.transfers.clear_binding(binding_id);
    }

    fn binding_mut(&mut self, id: BindingId) -> Option<&mut BindingStatus> {
        self.bindings
            .iter_mut()
            .find(|s| s.binding.binding_id == id)
    }

    pub fn record_notice(&mut self, message: impl Into<String>, now_unix: i64) {
        self.push_log(message.into(), TimelineTone::Neutral, now_unix, false);
    }

    pub fn record_warning(&mut self, message: impl Into<String>, now_unix: i64) {
        self.push_log(message.into(), TimelineTone::Warn, now_unix, true);
    }

    fn push_log(&mut self, message: String, tone: TimelineTone, now_unix: i64, warn: bool) {
        if warn {
            push_bounded(&mut self.warnings, message.clone(), MAX_WARNINGS);
        }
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

/// Formats calm Apple toast copy after safe verified local eviction.
pub fn format_eviction_toast(
    evicted_files: usize,
    freed_bytes: u64,
    kept_unsynced: usize,
) -> String {
    let freed = indicatif::HumanBytes(freed_bytes);
    let evicted_lbl = super::widgets::pluralize(evicted_files, "file", "files");
    if evicted_files == 0 && kept_unsynced > 0 {
        return "Can't free space yet — waiting for Telegram backup to finish".to_owned();
    }
    if kept_unsynced > 0 {
        let kept_lbl = super::widgets::pluralize(kept_unsynced, "unsynced file", "unsynced files");
        format!("Freed {freed} ({evicted_lbl}) · {kept_lbl} kept locally")
    } else {
        format!("Freed {freed} on this device ({evicted_lbl} kept safely in Telegram)")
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
    use tgtrunk_model::{ChannelId, DeletePolicy, MessageId, RelPath, SyncBinding, SyncMode};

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
    fn binding_events_update_transfers_safety_flags_and_scroll_bounds() {
        let (mut state, id, ch) = (AppState::new(), BindingId::new(), ChannelId::new(-100_001));
        state.bindings.push(BindingStatus {
            binding: SyncBinding {
                binding_id: id,
                channel_id: ch,
                local_root: Some(PathBuf::from("sync")),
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
            );
        };
        emit(&mut state, SyncEvent::Started);
        assert!(state.any_sync_in_flight() && state.timeline.is_empty());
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
    }
}
