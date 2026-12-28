//! Zero-I/O domain kernel: strict types, caption codecs, errors, and port traits.

pub mod caption;
pub mod daemon_types;
pub mod error;
pub mod mount_types;
pub mod ports;
pub mod types;

pub use caption::{CAPTION_MAX_CHARS, CaptionV1, SnapshotCaptionV1};
pub use daemon_types::{
    BindingDraft, CachedFileEntry, DaemonAuthStep, DaemonCommand, DaemonEvent, DaemonHandshake,
    DaemonHealth, DaemonProtocolVersion, DaemonResponse, DaemonStatus,
};
pub use error::TgTrunkError;
pub use mount_types::{
    HydrationState, MOUNT_MARKER_FILE, MountBindingRecord, MountDisplayName, MountNodeState,
    MountRootConfig, VirtualMountEntry,
};
pub use ports::{
    Clock, FileSystem, LocalStore, MetadataStore, SecretStore, SyncDaemonClient, Transport,
    VirtualDriveProvider, WorkspaceStore,
};
pub use types::{
    AccountInfo, AppState, BindingEvent, BindingId, BindingStatus, ChannelId, ChannelRecord,
    ChannelSummary, DeletePolicy, DeviceId, DirEntry, DryRunPreview, FileEntry, LocalScanEntry,
    MessageId, NodeId, NodeKind, QueueJob, QueueJobId, QueueJobKind, RelPath, RemoteMessage,
    RemoteUpdate, ScanResult, Sha256Hex, SyncBinding, SyncEvent, SyncMode, SyncSide, ThemeAccent,
    ThemeBase, TransferProgress, TreeSnapshot, UiCorners, UiDensity, UiPreferences,
    strip_verbatim_prefix,
};
