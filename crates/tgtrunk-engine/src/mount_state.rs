//! Pure virtual-mount state machine, ownership marker guard, folder naming, and LRU eviction.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use tgtrunk_model::{
    BindingId, ChannelId, DeletePolicy, HydrationState, MOUNT_MARKER_FILE, MountDisplayName,
    MountNodeState, NodeId, RelPath, TgTrunkError,
};

const UNTITLED_CHANNEL_TITLE: &str = "Untitled channel";

/// Minimal label input used to compute collision-free top-level mount folder names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountBindingLabel {
    pub binding_id: BindingId,
    pub channel_title: String,
    pub remote_prefix: Option<RelPath>,
}

/// Lifecycle transition events for one virtual-mount placeholder entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HydrationEvent {
    StartHydrate,
    FinishHydrate,
    FailHydrate,
    Pin,
    Unpin,
    Dehydrate,
}

/// Action planned when a user deletes a file inside the virtual mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountAction {
    HideLocallyDismissed,
    EnqueueMirrorDelete,
}

/// Verifies `root` is empty/new or holds `.tgtrunk-mount`, creating and marking it if absent.
pub fn ensure_owned_mount_root(root: &Path) -> Result<(), TgTrunkError> {
    let marker = root.join(MOUNT_MARKER_FILE);
    if !root.exists() {
        fs::create_dir_all(root).map_err(|e| TgTrunkError::Filesystem(e.to_string()))?;
        fs::write(&marker, b"tgtrunk-mount\n")
            .map_err(|e| TgTrunkError::Filesystem(e.to_string()))?;
        return Ok(());
    }
    if !root.is_dir() {
        return Err(TgTrunkError::InvalidState(format!(
            "mount root '{}' exists but is not a directory",
            root.display()
        )));
    }
    if marker.is_file() {
        return Ok(());
    }
    if marker.exists() {
        return Err(TgTrunkError::InvalidState(format!(
            "ownership marker '{}' is not a regular file",
            marker.display()
        )));
    }
    let is_empty = fs::read_dir(root)
        .map_err(|e| TgTrunkError::Filesystem(e.to_string()))?
        .next()
        .is_none();
    if !is_empty {
        return Err(TgTrunkError::InvalidState(format!(
            "refusing to mount over non-empty directory '{}' lacking {MOUNT_MARKER_FILE}",
            root.display()
        )));
    }
    fs::write(&marker, b"tgtrunk-mount\n").map_err(|e| TgTrunkError::Filesystem(e.to_string()))
}

/// Computes deterministic top-level folder names using channel titles (never numeric channel IDs).
pub fn compute_mount_folder_names(
    bindings: &[MountBindingLabel],
) -> HashMap<BindingId, MountDisplayName> {
    let mut ordered: Vec<&MountBindingLabel> = bindings.iter().collect();
    ordered.sort_by_key(|item| item.binding_id);
    let mut used = HashSet::<String>::new();
    let mut result = HashMap::with_capacity(ordered.len());

    for item in ordered {
        let trimmed = item.channel_title.trim();
        let base_title = if trimmed.is_empty() || is_numeric_channel_fallback(trimmed) {
            UNTITLED_CHANNEL_TITLE
        } else {
            trimmed
        };
        let sanitized_base = sanitize_folder_label(base_title);
        let candidate = match &item.remote_prefix {
            Some(prefix) => {
                let tail = prefix.as_str().replace('/', " - ");
                format!("{sanitized_base} - {}", sanitize_folder_label(&tail))
            }
            None => sanitized_base,
        };
        let mut final_name = candidate.clone();
        let mut suffix = 2_usize;
        while used.contains(&final_name.to_lowercase()) {
            final_name = format!("{candidate} ({suffix})");
            suffix += 1;
        }
        used.insert(final_name.to_lowercase());
        if let Ok(display) = MountDisplayName::parse(&final_name) {
            result.insert(item.binding_id, display);
        }
    }
    result
}

fn is_numeric_channel_fallback(title: &str) -> bool {
    title.strip_prefix("Channel ").is_some_and(|rest| {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '-')
    })
}

/// Replaces OS-hostile punctuation, control chars, and Windows reserved device names.
fn sanitize_folder_label(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'..='\x1f' => '-',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return UNTITLED_CHANNEL_TITLE.to_owned();
    }
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    let is_reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Applies one hydration lifecycle transition, rejecting unsafe transitions such as dehydrating a pinned file.
pub fn transition_hydration(
    current: HydrationState,
    event: HydrationEvent,
) -> Result<HydrationState, TgTrunkError> {
    use HydrationEvent as E;
    use HydrationState as S;

    match (current, event) {
        (S::Cloud | S::Error, E::StartHydrate) => Ok(S::Hydrating),
        (S::Hydrating, E::FinishHydrate) => Ok(S::Synced),
        (S::Hydrating, E::FailHydrate) => Ok(S::Error),
        (S::Synced | S::Cloud | S::Error, E::Pin) => Ok(S::PinnedOffline),
        (S::PinnedOffline, E::Unpin) => Ok(S::Synced),
        (S::Synced | S::Error, E::Dehydrate) => Ok(S::Cloud),
        (S::PinnedOffline, E::Dehydrate) => Err(TgTrunkError::InvalidState(
            "cannot dehydrate a file pinned for offline access".to_owned(),
        )),
        (S::DirtyLocal, E::Dehydrate) => Err(TgTrunkError::InvalidState(
            "cannot dehydrate a file with pending local edits".to_owned(),
        )),
        (state, ev) => Err(TgTrunkError::InvalidState(format!(
            "invalid hydration transition: {state:?} + {ev:?}"
        ))),
    }
}

/// Maps binding delete policy to mount delete behavior without bypassing `KeepRemote`.
pub const fn plan_mount_delete(policy: DeletePolicy) -> MountAction {
    match policy {
        DeletePolicy::KeepRemote => MountAction::HideLocallyDismissed,
        DeletePolicy::Mirror => MountAction::EnqueueMirrorDelete,
    }
}

/// Allows same-channel renames/moves and blocks cross-channel moves (separate Loro logs/msg IDs).
pub fn plan_mount_rename(
    from_channel: ChannelId,
    to_channel: ChannelId,
) -> Result<(), TgTrunkError> {
    if from_channel != to_channel {
        return Err(TgTrunkError::InvalidState(
            "cross-channel moves are not supported; copy between channel folders instead"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Selects oldest clean, unpinned `Synced` entries to dehydrate until cache fits `max_cache_bytes`.
pub fn select_lru_evictions(
    entries: &[MountNodeState],
    max_cache_bytes: u64,
) -> Vec<(BindingId, NodeId)> {
    let mut total_bytes: u64 = entries
        .iter()
        .filter(|e| {
            matches!(
                e.hydration_state,
                HydrationState::Synced | HydrationState::PinnedOffline | HydrationState::DirtyLocal
            )
        })
        .fold(0_u64, |acc, e| acc.saturating_add(e.size_bytes));
    if total_bytes <= max_cache_bytes {
        return Vec::new();
    }

    let mut candidates: Vec<&MountNodeState> = entries
        .iter()
        .filter(|e| e.hydration_state == HydrationState::Synced && !e.pinned_offline)
        .collect();
    candidates.sort_by_key(|e| (e.updated_at, e.node_id));

    let mut evict = Vec::new();
    for entry in candidates {
        if total_bytes <= max_cache_bytes {
            break;
        }
        evict.push((entry.binding_id, entry.node_id));
        total_bytes = total_bytes.saturating_sub(entry.size_bytes);
    }
    evict
}

/// Result of splitting entries that collide under Unicode NFC + lowercase path folding.
pub type CaseFoldPartition = (Vec<(NodeId, RelPath)>, Vec<(NodeId, RelPath, String)>);

/// Folds `rel_path` via Unicode NFC + lowercase and splits colliding entries deterministically.
pub fn partition_case_fold_collisions(entries: &[(NodeId, RelPath)]) -> CaseFoldPartition {
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for (node_id, rel_path) in entries {
        let folded = nfc.normalize(rel_path.as_str()).to_lowercase();
        if seen.insert(folded.clone()) {
            kept.push((*node_id, rel_path.clone()));
        } else {
            skipped.push((
                *node_id,
                rel_path.clone(),
                format!("case/Unicode collision with existing path '{folded}'"),
            ));
        }
    }
    (kept, skipped)
}
