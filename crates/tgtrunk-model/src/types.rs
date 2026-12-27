//! Strict domain newtypes, enums, records, and sync event payloads.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use relative_path::{Component, RelativePath, RelativePathBuf};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::TgTrunkError;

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

/// Stable identifier of one local TgTrunk device installation.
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

/// Typed progress and safety events broadcast by `tgtrunk-engine` to all frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncEvent {
    Started,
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
}
