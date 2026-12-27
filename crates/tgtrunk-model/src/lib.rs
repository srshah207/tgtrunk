//! Zero-I/O domain kernel: strict types, caption codecs, errors, and port traits.

pub mod caption;
pub mod error;
pub mod ports;
pub mod types;

pub use caption::{CAPTION_MAX_CHARS, CaptionV1, SnapshotCaptionV1};
pub use error::TgTrunkError;
pub use ports::{Clock, FileSystem, LocalStore, MetadataStore, SecretStore, Transport};
pub use types::{
    AppState, ChannelId, ChannelSummary, DeletePolicy, DeviceId, DirEntry, FileEntry,
    LocalScanEntry, MessageId, NodeId, NodeKind, QueueJob, QueueJobId, QueueJobKind, RelPath,
    RemoteMessage, RemoteUpdate, ScanResult, Sha256Hex, SyncEvent, SyncMode, SyncSide,
    TransferProgress, TreeSnapshot, strip_verbatim_prefix,
};
