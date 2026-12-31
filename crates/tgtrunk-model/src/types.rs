//! Strict domain newtypes, enums, records, and sync event payloads.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use relative_path::{Component, RelativePath, RelativePathBuf};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::TgTrunkError;

/// Exact Telegram `MTProto` standard single-file upload limit (`4,000 * 512 KiB = 2,000 MiB`).
pub const MAX_FILE_BYTES_FREE: u64 = 2_000 * 1024 * 1024;

/// Exact Telegram `MTProto` Premium single-file upload limit (`8,000 * 512 KiB = 4,000 MiB`).
pub const MAX_FILE_BYTES_PREMIUM: u64 = 4_000 * 1024 * 1024;

/// Returns the active Telegram per-file upload limit for the account tier.
pub const fn max_file_bytes(is_premium: bool) -> u64 {
    if is_premium {
        MAX_FILE_BYTES_PREMIUM
    } else {
        MAX_FILE_BYTES_FREE
    }
}

/// Strips Windows verbatim (`\\?\`, `\\?\UNC\`) prefixes for path matching and UI display.
#[cfg(target_os = "windows")]
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    if let Some(unc_tail) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc_tail}"))
    } else if let Some(plain_tail) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(plain_tail)
    } else {
        path
    }
}

/// Strips Windows verbatim prefixes (no-op on macOS).
#[cfg(target_os = "macos")]
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Strips Windows verbatim prefixes (no-op on Linux).
#[cfg(target_os = "linux")]
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Strips Windows verbatim prefixes (no-op on other targets).
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Stable identifier of a folder or file node inside `LoroTree`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub Uuid);

impl NodeId {
    // Explicit constructor avoids silently minting random v4 UUIDs via `Default::default()`.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for NodeId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

impl From<Uuid> for NodeId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// Stable identifier of one local `TgTrunk` device installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub Uuid);

impl DeviceId {
    // Explicit constructor avoids silently minting random v4 UUIDs via `Default::default()`.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for DeviceId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

impl From<Uuid> for DeviceId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// Stable identifier for one local folder to Telegram channel binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BindingId(pub Uuid);

impl BindingId {
    // Explicit constructor avoids silently minting random v4 UUIDs via `Default::default()`.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for BindingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for BindingId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

impl From<Uuid> for BindingId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// Telegram private channel chat identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChannelId(pub i64);

impl ChannelId {
    pub const fn new(raw: i64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for ChannelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<i64> for ChannelId {
    fn from(raw: i64) -> Self {
        Self(raw)
    }
}

/// Telegram channel message identifier (monotonic per channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(pub i64);

impl MessageId {
    pub const fn new(raw: i64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<i64> for MessageId {
    fn from(raw: i64) -> Self {
        Self(raw)
    }
}

/// Persisted `local.db` `transfer_queue` row identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QueueJobId(pub i64);

impl QueueJobId {
    pub const fn new(raw: i64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for QueueJobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<i64> for QueueJobId {
    fn from(raw: i64) -> Self {
        Self(raw)
    }
}

/// Lowercase 64-char hexadecimal SHA-256 content digest.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Hex(String);

impl Sha256Hex {
    pub fn parse(raw: &str) -> Result<Self, TgTrunkError> {
        if raw.len() != 64 || !raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(TgTrunkError::InvalidSha256 {
                value: raw.to_owned(),
            });
        }
        Ok(Self(raw.to_ascii_lowercase()))
    }

    /// Wraps a raw 32-byte SHA-256 digest as lowercase 64-char hex without fallible re-parsing.
    pub fn from_digest(bytes: [u8; 32]) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for byte in bytes {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        Self(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for Sha256Hex {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Sha256Hex {
    type Err = TgTrunkError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = TgTrunkError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<Sha256Hex> for String {
    fn from(value: Sha256Hex) -> Self {
        value.0
    }
}

/// Validated POSIX UTF-8 relative path inside a synced folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelPath(RelativePathBuf);

fn invalid_path(raw: &str, reason: &str) -> TgTrunkError {
    TgTrunkError::InvalidPath {
        path: raw.to_owned(),
        reason: reason.to_owned(),
    }
}

fn has_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
}

impl RelPath {
    /// Parses a relative path, normalizing `\` to `/` and rejecting absolute, traversal, or empty segments.
    pub fn parse(raw: &str) -> Result<Self, TgTrunkError> {
        if raw.is_empty() {
            return Err(invalid_path(raw, "path is empty"));
        }
        if raw.contains('\0') {
            return Err(invalid_path(raw, "path contains NUL byte"));
        }
        if raw.starts_with('/') || raw.starts_with('\\') || has_windows_drive_prefix(raw) {
            return Err(invalid_path(raw, "absolute paths are not allowed"));
        }
        let normalized = raw.replace('\\', "/");
        // Check empty segments before RelativePathBuf collapses repeated or trailing slashes.
        if normalized.split('/').any(str::is_empty) {
            return Err(invalid_path(raw, "path contains an empty segment"));
        }
        let rel = RelativePathBuf::from(normalized);
        // Reject `..` and `.` before any normalization could hide traversal or break canonical equality.
        for component in rel.components() {
            match component {
                Component::Normal(_) => {}
                Component::ParentDir => {
                    return Err(invalid_path(raw, "parent traversal '..' is not allowed"));
                }
                Component::CurDir => {
                    return Err(invalid_path(raw, "current-dir segment '.' is not allowed"));
                }
            }
        }
        Ok(Self(rel))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn as_relative_path(&self) -> &RelativePath {
        self.0.as_relative_path()
    }

    pub fn file_name(&self) -> Option<&str> {
        self.0.file_name()
    }

    pub fn parent(&self) -> Option<Self> {
        self.0
            .parent()
            .filter(|parent| !parent.as_str().is_empty())
            .map(|parent| Self(parent.to_owned()))
    }

    pub fn join_segment(&self, segment: &str) -> Result<Self, TgTrunkError> {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(['/', '\\', '\0'])
        {
            return Err(invalid_path(segment, "expected a single path segment"));
        }
        Ok(Self(self.0.join(segment)))
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.iter()
    }
}

impl AsRef<str> for RelPath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RelPath {
    type Err = TgTrunkError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for RelPath {
    type Error = TgTrunkError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<RelPath> for String {
    fn from(value: RelPath) -> Self {
        value.0.into_string()
    }
}

/// Kind of node stored in `LoroTree`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeKind {
    Dir,
    File,
}

/// Folder sync mode controlling whether absent local files represent deletions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SyncMode {
    #[default]
    Mirror,
    OnDemand,
}

/// Deletion behavior for local deletions in `Mirror` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DeletePolicy {
    #[default]
    Mirror,
    KeepRemote,
}

/// Which side a deletion event applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SyncSide {
    Local,
    Remote,
}

/// Metadata record for a synced file in `LoroTree` or `local.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub node_id: NodeId,
    pub rel_path: RelPath,
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    pub sha256: Sha256Hex,
    pub msg_id: Option<MessageId>,
    pub remote_file_id: Option<String>,
    pub device_id: DeviceId,
}

/// Metadata record for a synced directory in `LoroTree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub node_id: NodeId,
    pub rel_path: RelPath,
    pub name: String,
}

/// Materialized snapshot of directories and files reconstructed from `LoroTree`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSnapshot {
    pub dirs: Vec<DirEntry>,
    pub files: Vec<FileEntry>,
}

/// Summary of a Telegram private channel visible to the account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub id: ChannelId,
    pub title: String,
}

/// Normalized view of a Telegram channel message returned by a `Transport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMessage {
    pub msg_id: MessageId,
    pub caption: Option<String>,
    pub file_name: Option<String>,
    pub file_size: u64,
    pub remote_file_id: Option<String>,
    /// Telegram server-assigned send timestamp (Unix seconds); safe against client clock skew.
    #[serde(default)]
    pub date: i64,
    pub edit_date: i64,
    pub is_pinned: bool,
}

/// Live channel mutation emitted by `Transport::subscribe_updates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteUpdate {
    NewMessage {
        channel_id: ChannelId,
        message: RemoteMessage,
    },
    MessageEdited {
        channel_id: ChannelId,
        message: RemoteMessage,
    },
    MessagesDeleted {
        channel_id: ChannelId,
        msg_ids: Vec<MessageId>,
    },
}

impl RemoteUpdate {
    pub fn channel_id(&self) -> ChannelId {
        match self {
            Self::NewMessage { channel_id, .. }
            | Self::MessageEdited { channel_id, .. }
            | Self::MessagesDeleted { channel_id, .. } => *channel_id,
        }
    }
}

/// Kind of durable operation tracked in `local.db`'s `transfer_queue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QueueJobKind {
    Upload,
    Download,
    DeleteRemote,
    DeleteLocal,
    DeleteSupersededMsg,
}

/// Persisted transfer or delete job stored in `local.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueJob {
    pub id: QueueJobId,
    pub kind: QueueJobKind,
    pub node_id: Option<NodeId>,
    pub rel_path: RelPath,
    pub target_msg_id: Option<MessageId>,
    pub attempts: u32,
    pub last_error: Option<String>,
}

/// Machine-local pairing and checkpoint state persisted in `local.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppState {
    pub device_id: DeviceId,
    pub channel_id: Option<ChannelId>,
    pub sync_root: Option<PathBuf>,
    pub checkpoint_msg_id: Option<MessageId>,
    pub last_loro_vv: Option<Vec<u8>>,
    pub last_snapshot_edit_date: i64,
    pub paused: bool,
}

/// Metadata entry observed during a local directory walk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalScanEntry {
    pub rel_path: RelPath,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
}

/// Result of scanning the local sync root without following symlinks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanResult {
    pub entries: Vec<LocalScanEntry>,
    pub skipped_symlinks: Vec<PathBuf>,
    pub ignored_paths: Vec<PathBuf>,
}

/// Byte progress snapshot for an active document upload or download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferProgress {
    pub done: u64,
    pub total: u64,
}

/// Local unsent document upload already tracked by the transport (e.g. resumed across restarts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUploadInfo {
    pub msg_id: MessageId,
    pub local_path: PathBuf,
    pub caption: Option<String>,
    pub size: u64,
    pub uploaded_bytes: u64,
}

/// Direction of a queued or active file transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferDirection {
    Upload,
    Download,
}

/// Metadata for a pending transfer seeded before hashing or byte streaming begins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedTransferItem {
    pub rel_path: RelPath,
    pub total: u64,
    pub direction: TransferDirection,
}

/// Typed progress and safety events broadcast by `tgtrunk-engine` to all frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncEvent {
    Started,
    /// Full queue snapshot emitted before hashing or network transfers begin.
    QueueSeeded {
        items: Vec<QueuedTransferItem>,
    },
    /// Chunked local hashing progress emitted before `TDLib` upload starts.
    Preparing {
        rel_path: RelPath,
        done: u64,
        total: u64,
    },
    /// Demotes a hashed item back to `Queued` until a shared `1..=4` transfer slot is free.
    WaitingForSlot {
        rel_path: RelPath,
        total: u64,
        direction: TransferDirection,
    },
    /// Result of safe verified local eviction for `OnDemand` or `Free Space`.
    EvictionCompleted {
        evicted_files: usize,
        freed_bytes: u64,
        kept_unsynced_files: usize,
    },
    Progress {
        rel_path: RelPath,
        done: u64,
        total: u64,
    },
    Uploaded {
        rel_path: RelPath,
        msg_id: MessageId,
    },
    Downloaded {
        rel_path: RelPath,
        msg_id: MessageId,
    },
    Skipped {
        rel_path: RelPath,
        reason: String,
    },
    Conflict {
        rel_path: RelPath,
        conflict_path: RelPath,
    },
    Deleted {
        rel_path: RelPath,
        side: SyncSide,
    },
    DeleteGuardPaused {
        count: usize,
        total_synced: usize,
    },
    IndexUnavailable {
        reason: String,
    },
    CheckpointWritten {
        msg_id: MessageId,
        checkpoint_msg_id: MessageId,
    },
    Error {
        message: String,
    },
    Finished,
}

/// Persisted channel metadata and shared CRDT checkpoint state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRecord {
    pub channel_id: ChannelId,
    pub title: String,
    pub checkpoint_msg_id: Option<MessageId>,
    pub last_loro_vv: Option<Vec<u8>>,
    pub last_snapshot_edit_date: i64,
    pub last_seen_at: Option<i64>,
}

/// Link between one optional local directory (`None` = mount-only) and a Telegram channel subtree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBinding {
    pub binding_id: BindingId,
    pub channel_id: ChannelId,
    pub local_root: Option<PathBuf>,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub paused: bool,
    pub created_at: i64,
}

/// Base surface palette selected in TUI appearance preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeBase {
    #[default]
    Graphite,
    Cinema,
    Ink,
    Paper,
}

impl ThemeBase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::Cinema => "cinema",
            Self::Ink => "ink",
            Self::Paper => "paper",
        }
    }
}

impl fmt::Display for ThemeBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ThemeBase {
    type Err = TgTrunkError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "graphite" => Ok(Self::Graphite),
            "cinema" => Ok(Self::Cinema),
            "ink" => Ok(Self::Ink),
            "paper" => Ok(Self::Paper),
            _ => Err(TgTrunkError::InvalidState(format!(
                "unknown theme base '{raw}'"
            ))),
        }
    }
}

/// Accent swatch selected in TUI appearance preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeAccent {
    #[default]
    Blue,
    Crimson,
    Teal,
    Amber,
    Sage,
    Mono,
}

impl ThemeAccent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Crimson => "crimson",
            Self::Teal => "teal",
            Self::Amber => "amber",
            Self::Sage => "sage",
            Self::Mono => "mono",
        }
    }
}

impl fmt::Display for ThemeAccent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ThemeAccent {
    type Err = TgTrunkError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "blue" => Ok(Self::Blue),
            "crimson" => Ok(Self::Crimson),
            "teal" => Ok(Self::Teal),
            "amber" => Ok(Self::Amber),
            "sage" => Ok(Self::Sage),
            "mono" => Ok(Self::Mono),
            _ => Err(TgTrunkError::InvalidState(format!(
                "unknown theme accent '{raw}'"
            ))),
        }
    }
}

/// Row and spacing density selected in TUI appearance preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiDensity {
    #[default]
    Compact,
    Airy,
}

impl UiDensity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Airy => "airy",
        }
    }
}

impl fmt::Display for UiDensity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for UiDensity {
    type Err = TgTrunkError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "compact" => Ok(Self::Compact),
            "airy" => Ok(Self::Airy),
            _ => Err(TgTrunkError::InvalidState(format!(
                "unknown ui density '{raw}'"
            ))),
        }
    }
}

/// Box border corner style selected in TUI appearance preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiCorners {
    #[default]
    Sharp,
    Round,
}

impl UiCorners {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sharp => "sharp",
            Self::Round => "round",
        }
    }
}

impl fmt::Display for UiCorners {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for UiCorners {
    type Err = TgTrunkError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "sharp" => Ok(Self::Sharp),
            "round" => Ok(Self::Round),
            _ => Err(TgTrunkError::InvalidState(format!(
                "unknown ui corners '{raw}'"
            ))),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_parallel_transfers() -> usize {
    2
}

/// Cross-OS desktop notification delivery preference (`Off | Silent | Sound`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopNotifyMode {
    Off,
    #[default]
    Silent,
    Sound,
}

impl DesktopNotifyMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Silent, Self::Sound];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Silent => "silent",
            Self::Sound => "sound",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Silent => "Silent",
            Self::Sound => "Sound",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

impl fmt::Display for DesktopNotifyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DesktopNotifyMode {
    type Err = TgTrunkError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "off" => Ok(Self::Off),
            "silent" => Ok(Self::Silent),
            "sound" => Ok(Self::Sound),
            _ => Err(TgTrunkError::InvalidState(format!(
                "unknown desktop notify mode '{raw}'"
            ))),
        }
    }
}

/// Single source of truth for persisted UI, policy-default, notification, and update settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPreferences {
    pub theme: ThemeBase,
    pub accent: ThemeAccent,
    pub density: UiDensity,
    pub corners: UiCorners,
    pub default_delete_policy: DeletePolicy,
    pub last_seen_version: Option<String>,
    pub pending_release_notes: Option<String>,
    pub previous_version: Option<String>,
    pub start_at_login: bool,
    #[serde(default = "default_true")]
    pub keep_old_versions: bool,
    #[serde(default)]
    pub desktop_notify_mode: DesktopNotifyMode,
    #[serde(default)]
    pub default_sync_mode: SyncMode,
    #[serde(default)]
    pub developer_mode: bool,
    #[serde(default = "default_parallel_transfers")]
    pub parallel_transfers: usize,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            theme: ThemeBase::Graphite,
            accent: ThemeAccent::Blue,
            density: UiDensity::Compact,
            corners: UiCorners::Sharp,
            // Manual Default keeps new bindings non-destructive instead of DeletePolicy::Mirror.
            default_delete_policy: DeletePolicy::KeepRemote,
            last_seen_version: None,
            pending_release_notes: None,
            previous_version: None,
            start_at_login: true,
            keep_old_versions: true,
            desktop_notify_mode: DesktopNotifyMode::Silent,
            default_sync_mode: SyncMode::Mirror,
            developer_mode: false,
            parallel_transfers: default_parallel_transfers(),
        }
    }
}

/// Live-editable update payload for an existing folder↔channel binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingUpdate {
    pub binding_id: BindingId,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub remote_prefix: Option<RelPath>,
    /// When switching to `OnDemand`, remove verified synced local copies safely.
    #[serde(default)]
    pub evict_synced_local_now: bool,
}

/// Counts and reclaimed bytes produced by verified local eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionSummary {
    pub binding_id: BindingId,
    pub evicted_files: usize,
    pub freed_bytes: u64,
    pub kept_unsynced_files: usize,
}

/// Result of updating a binding, surfacing transition flags and any immediate eviction stats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingUpdateOutcome {
    pub binding: SyncBinding,
    pub prefix_changed: bool,
    pub switched_to_mirror: bool,
    pub eviction: Option<EvictionSummary>,
}

/// Case-insensitive subtree overlap check shared across backend and all frontends.
/// Virtual Telegram subfolders ignore ASCII case so Linux cannot create Windows/macOS collisions.
pub fn remote_prefixes_overlap(a: &str, b: &str) -> bool {
    let a = a.trim_matches('/');
    let b = b.trim_matches('/');
    if a.is_empty() || b.is_empty() {
        return true;
    }
    let (la, lb) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    la == lb
        || la.strip_prefix(&lb).is_some_and(|r| r.starts_with('/'))
        || lb.strip_prefix(&la).is_some_and(|r| r.starts_with('/'))
}

/// Read-only plan summary shown before starting a new binding's first sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunPreview {
    pub uploads: usize,
    pub upload_bytes: u64,
    pub downloads: usize,
    pub download_bytes: u64,
    pub cloud_only: usize,
    pub cloud_bytes: u64,
    pub skipped_too_large: Vec<(RelPath, u64)>,
    pub skipped_os: Vec<(RelPath, String)>,
    /// `(existing_leaf, new_prefix)` when adding a 2nd disjoint folder auto-namespaces a Root binding.
    #[serde(default)]
    pub will_namespace_existing_root: Option<(String, String)>,
}

/// Signed-in Telegram account details displayed in Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub display_name: String,
    pub phone_hint: Option<String>,
    pub username: Option<String>,
    pub is_premium: bool,
}

/// Combined binding config and live sync counters consumed by TUI views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingStatus {
    pub binding: SyncBinding,
    pub channel_title: String,
    pub checkpoint_msg_id: Option<MessageId>,
    pub pending_jobs: usize,
    pub blocked_deletes: usize,
    pub index_unavailable: bool,
    pub active_transfers: usize,
    pub synced_count: usize,
    pub sync_in_flight: bool,
    #[serde(default)]
    pub flood_wait_secs: Option<u64>,
}

/// Engine sync event tagged with the originating binding and channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingEvent {
    pub binding_id: BindingId,
    pub channel_id: ChannelId,
    pub event: SyncEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_path_normalizes_backslashes_and_rejects_traversal() {
        let normalized = RelPath::parse(r"a\b\c.txt").expect("backslash path should normalize");
        assert_eq!(normalized.as_str(), "a/b/c.txt");
        assert_eq!(normalized.file_name(), Some("c.txt"));
        assert_eq!(
            normalized.parent().as_ref().map(RelPath::as_str),
            Some("a/b")
        );
        assert_eq!(
            normalized.segments().collect::<Vec<_>>(),
            vec!["a", "b", "c.txt"]
        );

        let top_level = RelPath::parse("root.txt").expect("single segment path should succeed");
        assert_eq!(top_level.parent(), None);

        for invalid in [
            "",
            "/abs",
            r"\abs",
            r"C:\abs",
            "C:/abs",
            "../escape",
            "a/../b",
            "a//b",
            "a/",
            "./a",
            "a/./b",
            "a\0b",
        ] {
            assert!(
                RelPath::parse(invalid).is_err(),
                "expected RelPath::parse({invalid:?}) to fail"
            );
        }
    }

    #[test]
    fn rel_path_join_segment_validates_single_segment() {
        let base = RelPath::parse("Finance/2026").expect("valid base path");
        assert_eq!(
            base.join_segment("budget.xlsx")
                .expect("valid segment")
                .as_str(),
            "Finance/2026/budget.xlsx"
        );
        for invalid in ["", ".", "..", "a/b", r"a\b", "a\0b"] {
            assert!(
                base.join_segment(invalid).is_err(),
                "expected join_segment({invalid:?}) to fail"
            );
        }
    }

    #[test]
    fn sha256_hex_normalizes_lowercase_and_rejects_invalid() {
        let upper = "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855";
        let parsed = Sha256Hex::parse(upper).expect("valid 64-char hex should parse");
        assert_eq!(
            parsed.as_str(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(Sha256Hex::parse("abcd").is_err());
        assert!(Sha256Hex::parse(&"z".repeat(64)).is_err());
        let mut raw = [0u8; 32];
        raw[0] = 0x0a;
        raw[31] = 0xff;
        let from_raw = Sha256Hex::from_digest(raw);
        assert_eq!(from_raw.as_str().len(), 64);
        assert!(from_raw.as_str().starts_with("0a"));
        assert!(from_raw.as_str().ends_with("ff"));
        assert_eq!(Sha256Hex::parse(from_raw.as_str()).ok(), Some(from_raw));
    }

    #[test]
    fn remote_update_exposes_channel_id_for_all_variants() {
        let channel_id = ChannelId::new(-100_123_456);
        let msg = RemoteMessage {
            msg_id: MessageId::new(1),
            caption: None,
            file_name: None,
            file_size: 0,
            remote_file_id: None,
            date: 0,
            edit_date: 0,
            is_pinned: false,
        };
        assert_eq!(
            RemoteUpdate::NewMessage {
                channel_id,
                message: msg.clone(),
            }
            .channel_id(),
            channel_id
        );
        assert_eq!(
            RemoteUpdate::MessageEdited {
                channel_id,
                message: msg,
            }
            .channel_id(),
            channel_id
        );
        assert_eq!(
            RemoteUpdate::MessagesDeleted {
                channel_id,
                msg_ids: vec![MessageId::new(2)],
            }
            .channel_id(),
            channel_id
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn strip_verbatim_prefix_removes_windows_prefixes() {
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\D:\Courses\file.zip")),
            PathBuf::from(r"D:\Courses\file.zip")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\doc.pdf")),
            PathBuf::from(r"\\server\share\doc.pdf")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"D:\plain\path")),
            PathBuf::from(r"D:\plain\path")
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn strip_verbatim_prefix_preserves_non_windows_paths() {
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from("/tmp/sync/file.txt")),
            PathBuf::from("/tmp/sync/file.txt")
        );
    }

    #[test]
    fn binding_id_round_trips_display_and_from_str() {
        let raw_uuid = Uuid::parse_str("00000000-0000-4000-8000-000000000001").expect("valid uuid");
        let id = BindingId::from_uuid(raw_uuid);
        assert_eq!(id.as_uuid(), raw_uuid);
        assert_eq!(BindingId::from(raw_uuid), id);
        let formatted = id.to_string();
        assert_eq!(formatted, "00000000-0000-4000-8000-000000000001");
        assert_eq!(
            BindingId::from_str(&formatted).expect("valid binding id"),
            id
        );
        assert!(BindingId::from_str("not-a-uuid").is_err());

        let generated_a = BindingId::new();
        let generated_b = BindingId::new();
        assert_ne!(generated_a, generated_b);
    }

    #[test]
    fn ui_preferences_default_matches_recommended_preset() {
        let prefs = UiPreferences::default();
        assert_eq!(prefs.theme, ThemeBase::Graphite);
        assert_eq!(prefs.accent, ThemeAccent::Blue);
        assert_eq!(prefs.density, UiDensity::Compact);
        assert_eq!(prefs.corners, UiCorners::Sharp);
        assert_eq!(prefs.default_delete_policy, DeletePolicy::KeepRemote);
        assert_eq!(prefs.last_seen_version, None);
        assert_eq!(prefs.pending_release_notes, None);
        assert_eq!(prefs.previous_version, None);
    }

    #[test]
    fn theme_enums_round_trip_as_str_and_from_str_and_reject_unknown() {
        assert_eq!(ThemeBase::default(), ThemeBase::Graphite);
        for (variant, expected) in [
            (ThemeBase::Graphite, "graphite"),
            (ThemeBase::Cinema, "cinema"),
            (ThemeBase::Ink, "ink"),
            (ThemeBase::Paper, "paper"),
        ] {
            assert_eq!(variant.as_str(), expected);
            assert_eq!(variant.to_string(), expected);
            assert_eq!(ThemeBase::from_str(expected).expect("valid base"), variant);
        }
        assert!(ThemeBase::from_str("unknown").is_err());

        assert_eq!(ThemeAccent::default(), ThemeAccent::Blue);
        for (variant, expected) in [
            (ThemeAccent::Blue, "blue"),
            (ThemeAccent::Crimson, "crimson"),
            (ThemeAccent::Teal, "teal"),
            (ThemeAccent::Amber, "amber"),
            (ThemeAccent::Sage, "sage"),
            (ThemeAccent::Mono, "mono"),
        ] {
            assert_eq!(variant.as_str(), expected);
            assert_eq!(variant.to_string(), expected);
            assert_eq!(
                ThemeAccent::from_str(expected).expect("valid accent"),
                variant
            );
        }
        assert!(ThemeAccent::from_str("purple").is_err());

        assert_eq!(UiDensity::default(), UiDensity::Compact);
        for (variant, expected) in [(UiDensity::Compact, "compact"), (UiDensity::Airy, "airy")] {
            assert_eq!(variant.as_str(), expected);
            assert_eq!(variant.to_string(), expected);
            assert_eq!(
                UiDensity::from_str(expected).expect("valid density"),
                variant
            );
        }
        assert!(UiDensity::from_str("dense").is_err());

        assert_eq!(UiCorners::default(), UiCorners::Sharp);
        for (variant, expected) in [(UiCorners::Sharp, "sharp"), (UiCorners::Round, "round")] {
            assert_eq!(variant.as_str(), expected);
            assert_eq!(variant.to_string(), expected);
            assert_eq!(
                UiCorners::from_str(expected).expect("valid corners"),
                variant
            );
        }
        assert!(UiCorners::from_str("pill").is_err());
    }

    #[test]
    fn dry_run_preview_defaults_to_zero_counts_and_empty_skips() {
        let preview = DryRunPreview::default();
        assert_eq!(preview.uploads, 0);
        assert_eq!(preview.upload_bytes, 0);
        assert_eq!(preview.downloads, 0);
        assert_eq!(preview.download_bytes, 0);
        assert_eq!(preview.cloud_only, 0);
        assert_eq!(preview.cloud_bytes, 0);
        assert_eq!(preview.skipped_too_large, Vec::<(RelPath, u64)>::new());
        assert_eq!(preview.skipped_os, Vec::<(RelPath, String)>::new());
    }
}
