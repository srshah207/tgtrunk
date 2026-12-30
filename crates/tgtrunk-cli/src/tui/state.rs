//! Pure TUI state, screen enums, file row types, presets, and row deduplication.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use tgtrunk_model::{
    AccountInfo, BindingId, BindingStatus, ChannelId, MessageId, NodeId, RelPath, Sha256Hex,
    SyncMode, ThemeAccent, ThemeBase, UiCorners, UiDensity, UiPreferences, strip_verbatim_prefix,
};

use super::file_index::WorkspaceFileIndex;
use super::transfers::{TransferTracker, compute_sync_progress};

use crate::release_updater::AvailableRelease;

#[allow(unused_imports)] // Re-exported for coordinator wiring in Tasks 9-11.
pub use super::actions::Action;
pub use super::actions::{HitRegistry, HitTarget};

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
    pub sha256: Option<Sha256Hex>,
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    #[default]
    Connecting,
    Syncing {
        active_files: usize,
        speed_bps: u64,
    },
    Synced,
    Offline {
        reason: String,
    },
}

/// Extended UI toggles not stored in SQLite `0004` (avoids colliding with backend migrations).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraUiPrefs {
    pub pause_on_metered: bool,
    pub notify_on_complete: bool,
    pub warn_over_2gb: bool,
    pub smooth_animations: bool,
    pub default_sync_mode: SyncMode,
    pub developer_mode: bool,
    pub parallel_transfers: usize,
}

impl Default for ExtraUiPrefs {
    fn default() -> Self {
        Self {
            pause_on_metered: false,
            notify_on_complete: true,
            warn_over_2gb: true,
            smooth_animations: true,
            default_sync_mode: SyncMode::Mirror,
            developer_mode: false,
            parallel_transfers: tgtrunk_engine::DEFAULT_PARALLEL_TRANSFERS,
        }
    }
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
    pub extra_prefs: ExtraUiPrefs,
    pub bindings: Vec<BindingStatus>,
    pub file_rows: Vec<FileRow>,
    pub active_transfers: BTreeMap<(BindingId, String), ActivityItem>,
    pub transfers: TransferTracker,
    pub file_index: WorkspaceFileIndex,
    pub timeline: VecDeque<TimelineEntry>,
    pub warnings: VecDeque<String>,
    pub account_info: Option<AccountInfo>,
    pub update_state: UpdateViewState,
    pub selected_file: usize,
    pub selected_folder: usize,
    pub search_query: String,
    pub onboarding_step: u8,
    pub connection_status: ConnectionStatus,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            onboarding_step: 1,
            ..Self::default()
        }
    }

    /// Single source of truth for header, sidebar, and offline banner status pills.
    pub fn connection_status(&self) -> ConnectionStatus {
        match &self.connection_status {
            ConnectionStatus::Offline { reason } => ConnectionStatus::Offline {
                reason: reason.clone(),
            },
            ConnectionStatus::Connecting => ConnectionStatus::Connecting,
            ConnectionStatus::Synced | ConnectionStatus::Syncing { .. } => {
                let snap = compute_sync_progress(&self.bindings, &self.transfers);
                let active_files = self.active_transfers.len().max(snap.active_count);
                if snap.any_in_flight || active_files > 0 {
                    ConnectionStatus::Syncing {
                        active_files,
                        speed_bps: snap.speed_bps,
                    }
                } else {
                    ConnectionStatus::Synced
                }
            }
        }
    }

    pub fn set_online(&mut self, online: bool) {
        self.connection_status = if online {
            ConnectionStatus::Synced
        } else {
            ConnectionStatus::Offline {
                reason: "Disconnected".to_owned(),
            }
        };
    }

    #[cfg(test)]
    pub fn is_online(&self) -> bool {
        matches!(
            self.connection_status,
            ConnectionStatus::Synced | ConnectionStatus::Syncing { .. }
        )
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
/// Rows without a `local_root` are cloud-only and remain distinct per channel.
#[allow(dead_code)] // Consumed by Files screen in Task 9.
pub fn deduplicate_file_rows(rows: Vec<FileRow>) -> Vec<FileRow> {
    let mut index_by_path: HashMap<String, usize> = HashMap::new();
    let mut merged: Vec<FileRow> = Vec::with_capacity(rows.len());
    for row in rows {
        if row.local_root.as_os_str().is_empty() {
            merged.push(row);
            continue;
        }
        let key = normalize_local_file_key(&row.local_root, &row.rel_path);
        if let Some(&idx) = index_by_path.get(&key) {
            let ex = &mut merged[idx];
            ex.status = merge_file_status(ex.status, row.status);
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
fn merge_file_status(current: FileStatusKind, incoming: FileStatusKind) -> FileStatusKind {
    match (current, incoming) {
        (FileStatusKind::Transferring(a), FileStatusKind::Transferring(b)) => {
            FileStatusKind::Transferring(a.max(b))
        }
        _ if status_rank(incoming) > status_rank(current) => incoming,
        _ => current,
    }
}

#[allow(dead_code)] // Used by merge_file_status.
const fn status_rank(status: FileStatusKind) -> u8 {
    match status {
        FileStatusKind::Cloud => 0,
        FileStatusKind::Synced => 1,
        FileStatusKind::Skipped => 2,
        FileStatusKind::Pending(_) => 3,
        FileStatusKind::Transferring(_) => 4,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn file_rows_deduplicate_shared_local_file_with_plus_n_suffix() {
        #[cfg(target_os = "windows")]
        let (a, b) = (r"D:\Photos", r"d:/photos");
        #[cfg(not(target_os = "windows"))]
        let (a, b) = ("/photos", "/photos");
        let mut r_sync = row("Personal", a);
        r_sync.status = FileStatusKind::Synced;
        let mut r_xfer = row("Family", b);
        r_xfer.status = FileStatusKind::Transferring(40);
        let mut r_xfer_hi = row("Archive", b);
        r_xfer_hi.status = FileStatusKind::Transferring(75);
        let mut r_cloud_a = row("CloudA", "");
        r_cloud_a.status = FileStatusKind::Cloud;
        let mut r_cloud_b = row("CloudB", "");
        r_cloud_b.status = FileStatusKind::Cloud;
        let deduped = deduplicate_file_rows(vec![
            r_sync,
            r_xfer,
            r_xfer_hi,
            row("Backup", "/other"),
            r_cloud_a,
            r_cloud_b,
        ]);
        assert_eq!(deduped.len(), 4);
        assert_eq!(deduped[0].channel_label(), "Personal +2");
        assert_eq!(
            deduped[0].other_channels,
            vec!["Family".to_owned(), "Archive".to_owned()]
        );
        assert_eq!(deduped[0].status, FileStatusKind::Transferring(75));
        assert_eq!(deduped[1].channel_label(), "Backup");
        assert_eq!(deduped[2].channel_label(), "CloudA");
        assert_eq!(deduped[3].channel_label(), "CloudB");
    }

    #[test]
    fn file_rows_merge_status_by_precedence() {
        let root = "/sync";
        let mut c = row("A", root);
        c.status = FileStatusKind::Cloud;
        let mut s = row("B", root);
        s.status = FileStatusKind::Synced;
        let mut sk = row("C", root);
        sk.status = FileStatusKind::Skipped;
        let mut p = row("D", root);
        p.status = FileStatusKind::Pending(2);
        let d1 = deduplicate_file_rows(vec![c, s.clone()]);
        assert_eq!(d1[0].status, FileStatusKind::Synced);
        let d2 = deduplicate_file_rows(vec![s, sk.clone()]);
        assert_eq!(d2[0].status, FileStatusKind::Skipped);
        let d3 = deduplicate_file_rows(vec![sk, p]);
        assert_eq!(d3[0].status, FileStatusKind::Pending(2));
        let mut t = row("E", root);
        t.status = FileStatusKind::Transferring(10);
        let d4 = deduplicate_file_rows(vec![d3[0].clone(), t]);
        assert_eq!(d4[0].status, FileStatusKind::Transferring(10));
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
}
