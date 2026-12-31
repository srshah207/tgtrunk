//! Zero-I/O domain kernel: strict types, caption codecs, errors, and port traits.

pub mod caption;
pub mod daemon_types;
pub mod error;
pub mod mount_types;
pub mod policy_labels;
pub mod ports;
pub mod types;

pub use caption::{
    CAPTION_MAX_CHARS, CaptionV1, IMMUTABLE_SNAPSHOT_KIND, ImmutableSnapshotCaption,
    SnapshotCaptionV1, format_immutable_snapshot_name, is_immutable_snapshot_filename,
};
pub use daemon_types::{
    BindingDraft, CachedFileEntry, CachedFilePage, DaemonAuthStep, DaemonCommand, DaemonEvent,
    DaemonHandshake, DaemonHealth, DaemonProtocolVersion, DaemonResponse, DaemonStatus,
};
pub use error::TgTrunkError;
pub use mount_types::{
    DEFAULT_MOUNT_DIR_NAME, HydrationState, MOUNT_MARKER_FILE, MountDisplayName, MountNodeState,
    MountRootConfig, VirtualMountEntry,
};
pub use ports::{
    Clock, FileSystem, LocalStore, MetadataStore, SecretStore, SnapshotIndexEntry,
    SnapshotIndexStore, SyncDaemonClient, Transport, VirtualDriveProvider, WorkspaceStore,
};
pub use types::{
    AccountInfo, AppState, BindingEvent, BindingId, BindingStatus, BindingUpdate,
    BindingUpdateOutcome, ChannelId, ChannelRecord, ChannelSummary, DeletePolicy,
    DesktopNotifyMode, DeviceId, DirEntry, DryRunPreview, EvictionSummary, FileEntry,
    LocalScanEntry, MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM, MessageId, NodeId, NodeKind,
    PendingUploadInfo, QueueJob, QueueJobId, QueueJobKind, QueuedTransferItem, RelPath,
    RemoteMessage, RemoteUpdate, ScanResult, Sha256Hex, SyncBinding, SyncEvent, SyncMode, SyncSide,
    ThemeAccent, ThemeBase, TransferDirection, TransferProgress, TreeSnapshot, UiCorners,
    UiDensity, UiPreferences, max_file_bytes, remote_prefixes_overlap, strip_verbatim_prefix,
};
