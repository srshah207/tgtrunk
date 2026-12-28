//! Zero-I/O virtual mount domain types shared by `tgtrunk-store`, `tgtrunk-engine`, and OS adapters.

use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::TgTrunkError;
use crate::types::{BindingId, ChannelId, DeletePolicy, NodeId, RelPath, SyncMode};

/// Ownership marker written at the root of an owned `TgTrunk` virtual mount directory.
pub const MOUNT_MARKER_FILE: &str = ".tgtrunk-mount";

/// Hydration lifecycle state persisted per node for mount-only bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HydrationState {
    Cloud,
    Hydrating,
    Synced,
    PinnedOffline,
    DirtyLocal,
    Error,
}

impl HydrationState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Hydrating => "hydrating",
            Self::Synced => "synced",
            Self::PinnedOffline => "pinned_offline",
            Self::DirtyLocal => "dirty_local",
            Self::Error => "error",
        }
    }
}

impl FromStr for HydrationState {
    type Err = TgTrunkError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cloud" => Ok(Self::Cloud),
            "hydrating" => Ok(Self::Hydrating),
            "synced" => Ok(Self::Synced),
            "pinned_offline" => Ok(Self::PinnedOffline),
            "dirty_local" => Ok(Self::DirtyLocal),
            "error" => Ok(Self::Error),
            other => Err(TgTrunkError::InvalidState(format!(
                "unknown hydration state '{other}'"
            ))),
        }
    }
}

/// Non-empty top-level folder label inside the virtual mount (channel title, never numeric ID).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MountDisplayName(String);

impl MountDisplayName {
    pub fn parse(raw: &str) -> Result<Self, TgTrunkError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(TgTrunkError::InvalidPath {
                path: raw.to_owned(),
                reason: "mount display name must not be empty".to_owned(),
            });
        }
        Ok(Self(trimmed.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Root directory and display identity passed when registering an OS virtual mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountRootConfig {
    pub mount_root: PathBuf,
    pub display_name: String,
    pub max_cache_bytes: u64,
}

/// Persisted hydration/pin/dirty metadata row stored in `mount_node_state` (migration `0005`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountNodeState {
    pub binding_id: BindingId,
    pub node_id: NodeId,
    pub hydration_state: HydrationState,
    pub pinned_offline: bool,
    pub dirty_local: bool,
    pub staged_path: Option<PathBuf>,
    pub size_bytes: u64,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

/// Mount-only binding row stored with `sync_bindings.local_root IS NULL` (migration `0005`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountBindingRecord {
    pub binding_id: BindingId,
    pub channel_id: ChannelId,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub paused: bool,
    pub created_at: i64,
}

/// Entry published by `tgtrunkd` to OS virtual-mount providers (`cfapi`, `fuser`, macOS Finder).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualMountEntry {
    pub binding_id: BindingId,
    pub node_id: NodeId,
    pub mount_rel_path: RelPath,
    pub size_bytes: u64,
    pub modified_at: i64,
    pub is_dir: bool,
    pub hydration_state: HydrationState,
    pub channel_title: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::VirtualDriveProvider;

    #[test]
    fn hydration_state_transitions_cover_all_variants() {
        assert_eq!(HydrationState::Cloud.as_str(), "cloud");
        assert_eq!(HydrationState::Hydrating.as_str(), "hydrating");
        assert_eq!(HydrationState::Synced.as_str(), "synced");
        assert_eq!(HydrationState::PinnedOffline.as_str(), "pinned_offline");
        assert_eq!(HydrationState::DirtyLocal.as_str(), "dirty_local");
        assert_eq!(HydrationState::Error.as_str(), "error");
        assert_eq!(
            "pinned_offline".parse::<HydrationState>().expect("parse"),
            HydrationState::PinnedOffline
        );
        assert!("bogus".parse::<HydrationState>().is_err());
    }

    #[test]
    fn mount_display_name_rejects_empty_and_preserves_title() {
        assert!(MountDisplayName::parse("   ").is_err());
        let name = MountDisplayName::parse("Courses - Math").expect("valid");
        assert_eq!(name.as_str(), "Courses - Math");
    }

    #[test]
    fn virtual_drive_provider_is_send_sync_and_dyn_safe() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<dyn VirtualDriveProvider>();
    }
}
