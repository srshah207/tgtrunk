//! Zero-I/O daemon control protocol types shared by `tgtrunk-ipc`, `tgtrunk-daemon`, and clients.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::types::{
    AccountInfo, BindingEvent, BindingId, BindingStatus, BindingUpdate, BindingUpdateOutcome,
    ChannelId, ChannelSummary, DeletePolicy, DryRunPreview, FileEntry, NodeId, RelPath,
    SyncBinding, SyncMode, UiPreferences,
};

/// Wire protocol version checked on every IPC handshake before commands are accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DaemonProtocolVersion(pub u32);

impl DaemonProtocolVersion {
    pub const CURRENT: Self = Self(2);
}

/// High-level runtime state reported by `tgtrunkd` to TUI, CLI, and tray clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonHealth {
    Starting,
    Running,
    Syncing,
    Paused,
    NeedsAuth,
    VersionMismatch,
}

/// Transport-agnostic Telegram authentication step pushed to thin clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonAuthStep {
    Starting,
    NeedsCredentials,
    WaitPhone,
    WaitCode,
    WaitPassword,
    Ready,
    Closed,
}

/// Identity payload exchanged during initial IPC handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonHandshake {
    pub protocol_version: DaemonProtocolVersion,
    pub daemon_version: String,
    pub pid: u32,
}

/// Summary status returned by `tgtrunkd` for dashboard, CLI, and tray display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub protocol_version: DaemonProtocolVersion,
    pub daemon_version: String,
    pub pid: u32,
    pub health: DaemonHealth,
    pub auth_step: DaemonAuthStep,
    pub autostart_enabled: bool,
    pub account_info: Option<AccountInfo>,
    pub bindings_count: usize,
    pub active_transfers: usize,
    pub paused_deletes_total: usize,
    pub tdlib_cache_bytes: u64,
    #[serde(default)]
    pub flood_wait_secs: Option<u64>,
}

/// Draft configuration submitted when previewing or creating a channel-folder binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingDraft {
    pub local_root: Option<PathBuf>,
    pub channel_id: ChannelId,
    pub channel_title: String,
    pub remote_prefix: Option<RelPath>,
    pub mode: SyncMode,
    pub delete_policy: DeletePolicy,
}

/// Paginated slice of cached file entries returned by IPC v2 to stay under the frame cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedFilePage {
    pub entries: Vec<CachedFileEntry>,
    pub next_cursor: Option<String>,
}

/// Cached file row returned by `tgtrunkd` so thin clients never open `local.db` directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedFileEntry {
    pub entry: FileEntry,
    pub blocked_delete: bool,
    pub os_skipped: bool,
    pub local_present: bool,
}

/// Request envelope sent from thin clients to `tgtrunkd`.
/// Never serialize secrets back in `DaemonResponse`; daemon reads keychain directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonCommand {
    Handshake(DaemonHandshake),
    Status,
    ListBindings,
    ListCachedFiles {
        binding_id: BindingId,
        cursor: Option<String>,
        limit: u32,
    },
    ListDismissedCounts,
    GetUiPreferences,
    SyncAll,
    SyncAllUserRequested,
    SyncBinding {
        binding_id: BindingId,
    },
    FetchNode {
        binding_id: BindingId,
        node_id: NodeId,
    },
    PinNode {
        binding_id: BindingId,
        node_id: NodeId,
        pinned: bool,
    },
    DehydrateNode {
        binding_id: BindingId,
        node_id: NodeId,
    },
    RenameVirtualPath {
        from_binding: BindingId,
        to_binding: BindingId,
        node_id: NodeId,
        new_rel_path: RelPath,
    },
    DeleteVirtualPath {
        binding_id: BindingId,
        node_id: NodeId,
    },
    ConfirmBlockedDeletes {
        binding_id: BindingId,
    },
    SetPaused {
        binding_id: BindingId,
        paused: bool,
    },
    SetAllPaused {
        paused: bool,
    },
    PreviewBinding(BindingDraft),
    CreateBinding(BindingDraft),
    UpdateBindingRules {
        binding_id: BindingId,
        mode: SyncMode,
        delete_policy: DeletePolicy,
    },
    UpdateBinding(BindingUpdate),
    ListRemoteFiles {
        binding_id: BindingId,
    },
    ListBlockedDeletePaths {
        binding_id: BindingId,
    },
    ResyncDismissed {
        binding_id: BindingId,
    },
    RemoveBinding {
        binding_id: BindingId,
    },
    CreateChannel {
        title: String,
    },
    SaveUiPreferences(UiPreferences),
    SetAutostart {
        enabled: bool,
    },
    ClearCache,
    OnboardingSubmitCredentials {
        api_id: i32,
        api_hash: String,
    },
    OnboardingSubmitPhone {
        phone: String,
    },
    OnboardingSubmitCode {
        code: String,
    },
    OnboardingSubmitPassword {
        password: String,
    },
    ListTelegramChannels,
    SignOut,
    ShutdownForUpdate,
}

/// Response envelope returned by `tgtrunkd` for every `DaemonCommand`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonResponse {
    Handshake(DaemonHandshake),
    Status(DaemonStatus),
    Bindings(Vec<BindingStatus>),
    CachedFiles(CachedFilePage),
    DismissedCounts(Vec<(BindingId, usize)>),
    UiPreferences(UiPreferences),
    Binding(SyncBinding),
    BindingUpdated(BindingUpdateOutcome),
    RemoteFiles(Vec<FileEntry>),
    BlockedDeletePaths(Vec<RelPath>),
    BindingRemoved(bool),
    Preview(DryRunPreview),
    Channel(ChannelSummary),
    Channels(Vec<ChannelSummary>),
    CacheCleared(u64),
    Autostart(bool),
    Ack,
    Error {
        message: String,
        version_mismatch: Option<(String, String)>,
    },
}

pub use crate::types::TransferDirection;

/// Push event broadcast from `tgtrunkd` to subscribed thin clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonEvent {
    Binding(Box<BindingEvent>),
    TransferProgress {
        binding_id: BindingId,
        node_id: Option<NodeId>,
        rel_path: RelPath,
        direction: TransferDirection,
        done_bytes: u64,
        total_bytes: u64,
        bytes_per_sec: u64,
    },
    StatusChanged(DaemonStatus),
    AuthStateChanged {
        step: DaemonAuthStep,
        error: Option<String>,
    },
    ResyncRequired,
    ShuttingDown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::TgTrunkError;

    #[test]
    fn ui_preferences_defaults_start_at_login_to_true() {
        assert!(UiPreferences::default().start_at_login);
    }

    #[test]
    fn daemon_protocol_version_is_two() {
        assert_eq!(DaemonProtocolVersion::CURRENT, DaemonProtocolVersion(2));
    }

    #[test]
    fn daemon_version_mismatch_error_formats_versions_without_secrets() {
        let err = TgTrunkError::DaemonVersionMismatch {
            running: "0.1.0".to_owned(),
            expected: "0.2.0".to_owned(),
        };
        let msg = err.to_string();
        assert!(msg.contains("0.1.0") && msg.contains("0.2.0"));
        assert!(!msg.contains("api_hash"));
    }

    #[test]
    fn daemon_command_and_event_are_send_sync_and_dyn_client_safe() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<DaemonCommand>();
        assert_send_sync::<DaemonResponse>();
        assert_send_sync::<DaemonEvent>();
        assert_send_sync::<dyn crate::ports::SyncDaemonClient>();
    }

    #[test]
    fn transfer_progress_event_round_trips_serde() {
        let ev = DaemonEvent::TransferProgress {
            binding_id: BindingId::new(),
            node_id: Some(NodeId::new()),
            rel_path: RelPath::parse("Courses/video.mp4").expect("rel"),
            direction: TransferDirection::Upload,
            done_bytes: 512,
            total_bytes: 1024,
            bytes_per_sec: 256,
        };
        let raw = serde_json::to_string(&ev).expect("serialize");
        let parsed: DaemonEvent = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(parsed, ev);
    }
}
