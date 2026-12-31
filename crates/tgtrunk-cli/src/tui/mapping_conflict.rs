//! GOAL: Typed binding conflict mapper, plain-English copy, and smart channel selection helpers.
//! FLOW: Draft `(folder, channel, prefix)` -> `check_binding_conflict` -> `MappingConflict` -> `! ...`.
//! INVARIANT: Zero raw `TgTrunkError` strings (`invalid state`, `subtree '/'`) and zero `U+26A0` glyphs.

use std::collections::HashSet;
use std::path::Path;

use tgtrunk_engine::disambiguate_leaf_prefix;
use tgtrunk_model::{BindingStatus, ChannelId, RelPath};

use super::add_folder::ChannelOption;
use super::os_path::{self, HostOs};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingConflict {
    ChannelRootAlreadyBound {
        channel_title: String,
        existing_folder_display: String,
        suggested_empty_channel: Option<String>,
    },
    ChannelSubfolderOverlap {
        channel_title: String,
        existing_subfolder: String,
        existing_folder_display: String,
    },
    LocalFolderOverlapsSameChannel {
        channel_title: String,
        existing_folder_display: String,
    },
    OverlapsMountRoot {
        mount_root_display: String,
    },
    FolderNotAccessible {
        path_display: String,
    },
}

impl MappingConflict {
    /// Renders calm, monochrome plain-English copy (never leaks raw backend terms or U+26A0).
    pub fn to_user_message(&self) -> String {
        match self {
            Self::ChannelRootAlreadyBound {
                channel_title,
                existing_folder_display,
                suggested_empty_channel: Some(alt),
            } => format!(
                "! # {channel_title} already syncs \"{existing_folder_display}\" to its root. Pick # {alt} or create a new channel."
            ),
            Self::ChannelRootAlreadyBound {
                channel_title,
                existing_folder_display,
                suggested_empty_channel: None,
            } => format!(
                "! # {channel_title} already syncs \"{existing_folder_display}\" to its root. Click + New Channel to back up this folder separately."
            ),
            Self::ChannelSubfolderOverlap {
                channel_title,
                existing_subfolder,
                existing_folder_display: _,
            } => format!(
                "! Subfolder /{existing_subfolder} is already used in # {channel_title}. Pick a different subfolder name in Sync settings."
            ),
            Self::LocalFolderOverlapsSameChannel {
                channel_title,
                existing_folder_display,
            } => format!(
                "! This folder overlaps \"{existing_folder_display}\" already synced to # {channel_title}. Pick a separate folder or a different channel."
            ),
            Self::OverlapsMountRoot { mount_root_display } => format!(
                "! This folder overlaps TgTrunk's virtual cloud drive ({mount_root_display}). Pick a separate folder."
            ),
            Self::FolderNotAccessible { path_display } => {
                format!("! Folder \"{path_display}\" is missing or can't be opened.")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelAvailability {
    Empty,
    RootBound,
    Subfolders(usize),
}

impl ChannelAvailability {
    pub fn format_label(self) -> String {
        match self {
            Self::Empty => "Empty".to_owned(),
            Self::RootBound | Self::Subfolders(1) => "1 folder".to_owned(),
            Self::Subfolders(n) => format!("{n} folders"),
        }
    }
}

pub fn channel_availability(
    channel_id: ChannelId,
    bindings: &[BindingStatus],
) -> ChannelAvailability {
    let mut has_root = false;
    let mut count = 0_usize;
    for b in bindings {
        if b.binding.channel_id == channel_id {
            count += 1;
            if b.binding.remote_prefix.is_none() {
                has_root = true;
            }
        }
    }
    if count == 0 {
        ChannelAvailability::Empty
    } else if has_root {
        ChannelAvailability::RootBound
    } else {
        ChannelAvailability::Subfolders(count)
    }
}

/// Auto-selects the first channel without a Root (`/`) binding; falls back to index `0`.
pub fn auto_select_channel_index(
    channels: &[ChannelOption],
    bindings: &[BindingStatus],
) -> Option<usize> {
    if channels.is_empty() {
        return None;
    }
    channels
        .iter()
        .position(|c| {
            channel_availability(c.channel_id, bindings) != ChannelAvailability::RootBound
        })
        .or(Some(0))
}

/// Defaults new bindings to `/<Leaf>` and auto-disambiguates collisions (`Notes-2`, `Notes-3`).
pub fn resolve_default_subfolder(
    local_root: &str,
    channel_id: ChannelId,
    bindings: &[BindingStatus],
    os: HostOs,
) -> Option<RelPath> {
    let leaf = os_path::sanitize_leaf_to_rel_path(local_root, os)?;
    let mut used: HashSet<String> = HashSet::new();
    for b in bindings {
        if b.binding.channel_id != channel_id {
            continue;
        }
        if let Some(p) = &b.binding.remote_prefix {
            used.insert(p.as_str().to_ascii_lowercase());
        } else if let Some(ex_leaf) = b
            .binding
            .local_root
            .as_deref()
            .and_then(|p| os_path::sanitize_leaf_to_rel_path(&p.to_string_lossy(), os))
        {
            // Reserve legacy Root binding's projected namespace so duplicate leaves become `-2`.
            used.insert(ex_leaf.as_str().to_ascii_lowercase());
        }
    }
    Some(disambiguate_leaf_prefix(&leaf, &used))
}

/// Checks a candidate binding against existing `bindings` plus an optional virtual `mount_root`.
#[allow(clippy::too_many_arguments)]
pub fn check_binding_conflict(
    local_root: &Path,
    channel_id: ChannelId,
    channel_title: &str,
    remote_prefix: Option<&RelPath>,
    bindings: &[BindingStatus],
    _all_channels: &[ChannelOption],
    mount_root: Option<&Path>,
    os: HostOs,
) -> Option<MappingConflict> {
    let cand_local = local_root.to_string_lossy();
    if let Some(mount) = mount_root {
        let mount_str = mount.to_string_lossy();
        if os_path::paths_overlap_for_os(&cand_local, &mount_str, os) {
            return Some(MappingConflict::OverlapsMountRoot {
                mount_root_display: os_path::normalize_display_for_os(&mount_str, os),
            });
        }
    }
    for b in bindings {
        if b.binding.channel_id != channel_id {
            continue;
        }
        let ex_label = binding_folder_leaf(b, os);
        if let Some(ex_root) = &b.binding.local_root
            && os_path::paths_overlap_for_os(&cand_local, &ex_root.to_string_lossy(), os)
        {
            return Some(MappingConflict::LocalFolderOverlapsSameChannel {
                channel_title: channel_title.to_owned(),
                existing_folder_display: ex_label,
            });
        }
        // Disjoint folder targeting a legacy Root binding is ALLOWED (auto-namespaced on commit).
        let Some(ex_prefix) = &b.binding.remote_prefix else {
            continue;
        };
        if let Some(cand_prefix) = remote_prefix
            && remote_prefixes_overlap(cand_prefix.as_str(), ex_prefix.as_str())
        {
            return Some(MappingConflict::ChannelSubfolderOverlap {
                channel_title: channel_title.to_owned(),
                existing_subfolder: ex_prefix.as_str().to_owned(),
                existing_folder_display: ex_label,
            });
        }
    }
    None
}

/// Returns the first empty channel title other than `exclude_channel`.
pub fn first_empty_channel_title(
    exclude_channel: ChannelId,
    channels: &[ChannelOption],
    bindings: &[BindingStatus],
) -> Option<String> {
    channels
        .iter()
        .find(|c| {
            c.channel_id != exclude_channel
                && channel_availability(c.channel_id, bindings) == ChannelAvailability::Empty
        })
        .map(|c| c.title.clone())
}

/// Safety net mapping raw backend error strings into typed plain-English conflicts.
pub fn map_backend_binding_error(
    raw_err: &str,
    channel_id: ChannelId,
    channel_title: &str,
    bindings: &[BindingStatus],
    all_channels: &[ChannelOption],
    os: HostOs,
) -> Option<MappingConflict> {
    let lower = raw_err.to_ascii_lowercase();
    if lower.contains("channel subtree") || lower.contains("overlaps existing binding subtree") {
        let existing = bindings.iter().find(|b| b.binding.channel_id == channel_id);
        let ex_label = existing.map_or_else(
            || "existing folder".to_owned(),
            |b| binding_folder_leaf(b, os),
        );
        if let Some(prefix) = existing.and_then(|b| b.binding.remote_prefix.as_ref())
            && !lower.contains("binding subtree '/'")
        {
            return Some(MappingConflict::ChannelSubfolderOverlap {
                channel_title: channel_title.to_owned(),
                existing_subfolder: prefix.as_str().to_owned(),
                existing_folder_display: ex_label,
            });
        }
        return Some(MappingConflict::ChannelRootAlreadyBound {
            channel_title: channel_title.to_owned(),
            existing_folder_display: ex_label,
            suggested_empty_channel: first_empty_channel_title(channel_id, all_channels, bindings),
        });
    }
    if lower.contains("overlaps with existing folder") {
        let ex_label = bindings
            .iter()
            .find(|b| b.binding.channel_id == channel_id)
            .map_or_else(
                || "existing folder".to_owned(),
                |b| binding_folder_leaf(b, os),
            );
        return Some(MappingConflict::LocalFolderOverlapsSameChannel {
            channel_title: channel_title.to_owned(),
            existing_folder_display: ex_label,
        });
    }
    None
}

fn binding_folder_leaf(b: &BindingStatus, os: HostOs) -> String {
    b.binding
        .local_root
        .as_deref()
        .and_then(|p| os_path::extract_leaf_name(&p.to_string_lossy(), os).map(str::to_owned))
        .unwrap_or_else(|| "Cloud mount".to_owned())
}

fn remote_prefixes_overlap(a: &str, b: &str) -> bool {
    tgtrunk_model::remote_prefixes_overlap(a, b)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tgtrunk_model::{BindingId, DeletePolicy, SyncBinding, SyncMode};

    use super::*;

    fn mk_binding(cid: ChannelId, root: &str, prefix: Option<&str>) -> BindingStatus {
        BindingStatus {
            binding: SyncBinding {
                binding_id: BindingId::new(),
                channel_id: cid,
                local_root: Some(PathBuf::from(root)),
                remote_prefix: prefix.map(|p| RelPath::parse(p).unwrap()),
                sync_mode: SyncMode::Mirror,
                delete_policy: DeletePolicy::KeepRemote,
                paused: false,
                created_at: 0,
            },
            channel_title: "Test".to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 1,
            sync_in_flight: false,
            flood_wait_secs: None,
        }
    }

    #[test]
    fn maps_root_and_subfolder_conflicts_without_raw_backend_jargon() {
        let root_cid = ChannelId::new(-1_001);
        let empty_cid = ChannelId::new(-1_002);
        let channels = vec![
            ChannelOption {
                channel_id: root_cid,
                title: "Shubham-TelegramDrive".to_owned(),
            },
            ChannelOption {
                channel_id: empty_cid,
                title: "Courses [TD]".to_owned(),
            },
        ];
        let bindings = vec![mk_binding(
            root_cid,
            r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG",
            None,
        )];

        assert_eq!(auto_select_channel_index(&channels, &bindings), Some(1));
        assert_eq!(
            channel_availability(root_cid, &bindings).format_label(),
            "1 folder"
        );
        assert_eq!(
            channel_availability(empty_cid, &bindings).format_label(),
            "Empty"
        );

        let mapped = map_backend_binding_error(
            "invalid state: channel subtree '/' overlaps existing binding subtree '/'",
            root_cid,
            "Shubham-TelegramDrive",
            &bindings,
            &channels,
            HostOs::Windows,
        )
        .expect("should map raw error");
        let msg = mapped.to_user_message();
        assert_eq!(
            msg,
            "! # Shubham-TelegramDrive already syncs \"Amazon_SDE_Test_Series_GFG\" to its root. Pick # Courses [TD] or create a new channel."
        );
        assert!(!msg.contains('\u{26A0}'));

        let no_alt = MappingConflict::ChannelRootAlreadyBound {
            channel_title: "Main".to_owned(),
            existing_folder_display: "Docs".to_owned(),
            suggested_empty_channel: None,
        }
        .to_user_message();
        assert!(no_alt.contains("Click + New Channel"));
    }

    #[test]
    fn non_root_channel_auto_suggests_leaf_and_checks_os_case_sensitivity() {
        let shared = ChannelId::new(-1_009);
        let bindings = vec![mk_binding(shared, "/home/dev/Work", Some("Work"))];
        assert_eq!(
            channel_availability(shared, &bindings).format_label(),
            "1 folder"
        );
        let sug = resolve_default_subfolder("/home/dev/Photos", shared, &bindings, HostOs::Linux);
        assert_eq!(sug.as_ref().map(RelPath::as_str), Some("Photos"));
        let disambig =
            resolve_default_subfolder("/home/dev/other/Work", shared, &bindings, HostOs::Linux);
        assert_eq!(disambig.as_ref().map(RelPath::as_str), Some("Work-2"));
        // Linux: `/home/dev/work` != `/home/dev/Work` locally; distinct remote subfolder is allowed.
        assert!(
            check_binding_conflict(
                Path::new("/home/dev/work"),
                shared,
                "Shared",
                Some(&RelPath::parse("work-linux").unwrap()),
                &bindings,
                &[],
                None,
                HostOs::Linux,
            )
            .is_none()
        );
        // macOS: same path collides case-insensitively.
        assert!(matches!(
            check_binding_conflict(
                Path::new("/home/dev/work"),
                shared,
                "Shared",
                Some(&RelPath::parse("other").unwrap()),
                &bindings,
                &[],
                None,
                HostOs::MacOs,
            ),
            Some(MappingConflict::LocalFolderOverlapsSameChannel { .. })
        ));
    }

    #[test]
    fn remote_prefixes_overlap_is_case_insensitive_in_conflict_check() {
        let shared = ChannelId::new(-1_010);
        let bindings = vec![mk_binding(shared, "/home/dev/Work", Some("Work"))];
        assert!(matches!(
            check_binding_conflict(
                Path::new("/home/dev/Other"),
                shared,
                "Shared",
                Some(&RelPath::parse("work").unwrap()),
                &bindings,
                &[],
                None,
                HostOs::Linux,
            ),
            Some(MappingConflict::ChannelSubfolderOverlap { .. })
        ));
        assert!(matches!(
            check_binding_conflict(
                Path::new("/home/dev/Other"),
                shared,
                "Shared",
                Some(&RelPath::parse("WORK/Sub").unwrap()),
                &bindings,
                &[],
                None,
                HostOs::Linux,
            ),
            Some(MappingConflict::ChannelSubfolderOverlap { .. })
        ));
    }

    #[test]
    fn mount_root_overlap_is_blocked_in_conflict_check() {
        let ch = ChannelId::new(-1_011);
        let mount_root = Path::new(r"C:\Users\dev\TgTrunk");
        assert!(matches!(
            check_binding_conflict(
                Path::new(r"C:\Users\dev\TgTrunk\Sub"),
                ch,
                "Main",
                Some(&RelPath::parse("Sub").unwrap()),
                &[],
                &[],
                Some(mount_root),
                HostOs::Windows,
            ),
            Some(MappingConflict::OverlapsMountRoot { .. })
        ));
        assert!(matches!(
            check_binding_conflict(
                Path::new(r"c:\users\dev\tgtrunk"),
                ch,
                "Main",
                Some(&RelPath::parse("Main").unwrap()),
                &[],
                &[],
                Some(mount_root),
                HostOs::Windows,
            ),
            Some(MappingConflict::OverlapsMountRoot { .. })
        ));
    }
}
