//! Pure multi-row staging state, grouping, overlap guard, and plain-English copy for Step 3.

use std::path::{Path, PathBuf};

use indicatif::HumanBytes;
use ratatui::layout::Rect;
use tgtrunk_model::{ChannelId, DeletePolicy, DryRunPreview, RelPath, SyncMode};

use super::onboarding_port::FirstSyncDraft;

pub const CHANNEL_TITLE_MAX_CHARS: usize = 128;

/// Typed selector item for the channel dropdown, keeping `+ Create new` pinned inside the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelPick {
    #[default]
    None,
    Existing(usize),
    CreateNew,
}

/// Dry-run preview state attached to one staged mapping row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingPreviewState {
    #[allow(dead_code)] // Displayed while live coordinator preview runs asynchronously.
    Computing,
    Ready(DryRunPreview),
    Error(String),
}

/// One staged local folder ↔ private Telegram channel mapping before clicking `Start Syncing`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMapping {
    pub local_root: PathBuf,
    pub channel_id: ChannelId,
    pub channel_title: String,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub preview: MappingPreviewState,
}

impl PendingMapping {
    pub fn to_draft(&self) -> FirstSyncDraft {
        FirstSyncDraft {
            local_root: self.local_root.clone(),
            channel_id: self.channel_id,
            channel_title: self.channel_title.clone(),
            remote_prefix: self.remote_prefix.clone(),
            sync_mode: self.sync_mode,
            delete_policy: self.delete_policy,
        }
    }
}

/// Active overlay sheet floating cleanly over Step 3 (preserves staged mappings on `Esc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Step3Overlay {
    #[default]
    None,
    AddFolderSheet,
    SyncSettingsGlobal,
    SyncSettingsRow(usize),
    CreateChannelSheet,
    BrowseFolderModal,
}

/// Hit rectangles captured while drawing Step 3 rows for mouse click parity.
#[derive(Debug, Clone, Default)]
pub struct Step3HitRects {
    pub list_area: Rect,
    pub rows: Vec<(usize, Rect, Rect, Rect)>, // (mapping_idx, row_rect, settings_rect, remove_rect)
}

/// Normalizes virtual channel subfolders to clean `/` paths (empty string = channel root).
pub fn normalize_remote_prefix(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// Suggests a recognizable private channel name from the selected local folder leaf.
pub fn suggested_channel_title(folder_raw: &str) -> String {
    match folder_leaf(folder_raw) {
        Some(name) => format!("TgTrunk — {name}"),
        None => "TgTrunk Vault".to_owned(),
    }
}

/// Extracts the leaf folder name across Windows and POSIX separators.
pub fn folder_leaf(raw: &str) -> Option<&str> {
    raw.trim()
        .trim_matches('"')
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
}

/// Validates a new private channel title against empty and Telegram safety length limits.
pub fn validate_new_channel_title(raw: &str) -> Result<String, &'static str> {
    let title = raw.trim();
    if title.is_empty() {
        return Err("Enter a name for the new private channel");
    }
    if title.chars().count() > CHANNEL_TITLE_MAX_CHARS {
        return Err("Channel name must be 128 characters or fewer");
    }
    Ok(title.to_owned())
}

/// Auto-suggests `/<Leaf>` when a second local folder targets an already-used private channel.
pub fn auto_suggest_subfolder(
    local_root: &Path,
    channel_id: ChannelId,
    existing: &[PendingMapping],
) -> Option<RelPath> {
    if !existing.iter().any(|m| m.channel_id == channel_id) {
        return None;
    }
    let raw = crate::display_path(local_root);
    let leaf = folder_leaf(&raw)?;
    let normalized = normalize_remote_prefix(leaf);
    RelPath::parse(&normalized).ok()
}

/// Normalizes a local folder path for overlap comparisons across Windows/macOS/Linux.
pub fn norm_local_key(path: &Path) -> String {
    let s = crate::display_path(path)
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// Rejects exact duplicates and ancestor/descendant local folders targeting the same channel.
pub fn validate_against_pending(
    local_root: &Path,
    channel_id: ChannelId,
    channel_title: &str,
    existing: &[PendingMapping],
) -> Result<(), String> {
    let cand = norm_local_key(local_root);
    for m in existing {
        if m.channel_id != channel_id {
            continue;
        }
        let ex = norm_local_key(&m.local_root);
        if cand == ex {
            return Err(format!(
                "This folder is already linked to # {channel_title}. Pick another channel or edit its Settings."
            ));
        }
        let is_descendant = cand
            .strip_prefix(&ex)
            .is_some_and(|rest| rest.starts_with('/'));
        let is_ancestor = ex
            .strip_prefix(&cand)
            .is_some_and(|rest| rest.starts_with('/'));
        if is_descendant || is_ancestor {
            let shown = format_middle_path(&m.local_root, 26);
            return Err(format!(
                "Already synced to # {channel_title} ({shown}). Pick another folder/channel."
            ));
        }
    }
    Ok(())
}

/// Keeps rows sharing the same local folder consecutive so `1→2` fan-out renders `├─ same folder`.
pub fn group_mappings_in_place(mappings: &mut [PendingMapping]) {
    mappings.sort_by_key(|m| norm_local_key(&m.local_root));
}

/// Returns `true` when 2+ staged rows share the given channel (`N→1` fan-in).
pub fn is_shared_channel(channel_id: ChannelId, mappings: &[PendingMapping]) -> bool {
    mappings
        .iter()
        .filter(|m| m.channel_id == channel_id)
        .count()
        > 1
}

/// Sums ready dry-run previews across all staged mappings (`uploads, bytes, downloads, skipped`).
pub fn aggregate_preview(mappings: &[PendingMapping]) -> (usize, u64, usize, usize) {
    mappings
        .iter()
        .fold((0, 0, 0, 0), |(u, b, d, s), m| match &m.preview {
            MappingPreviewState::Ready(p) => (
                u + p.uploads,
                b + p.upload_bytes,
                d + p.downloads,
                s + p.skipped_too_large.len() + p.skipped_os.len(),
            ),
            MappingPreviewState::Computing | MappingPreviewState::Error(_) => (u, b, d, s),
        })
}

/// Shortens `$HOME`/`%USERPROFILE%` to `~` and middle-truncates long paths so anchor + leaf stay visible.
pub fn format_middle_path(path: &Path, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let full = crate::display_path(path);
    let shortened = shorten_home(&full);
    let chars: Vec<char> = shortened.chars().collect();
    if chars.len() <= max_cols {
        return shortened;
    }
    if max_cols <= 3 {
        return "…".to_owned();
    }
    let keep = max_cols - 1;
    let head_len = (keep / 3).max(2).min(keep - 1);
    let tail_len = keep - head_len;
    let mut out = String::with_capacity(max_cols + 2);
    out.extend(&chars[..head_len]);
    out.push('…');
    out.extend(&chars[chars.len() - tail_len..]);
    out
}

fn shorten_home(full: &str) -> String {
    let Some(base) = directories::BaseDirs::new() else {
        return full.to_owned();
    };
    let home = crate::display_path(base.home_dir());
    if home.is_empty() {
        return full.to_owned();
    }
    let prefix_match = if cfg!(any(target_os = "windows", target_os = "macos")) {
        full.get(..home.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(&home))
    } else {
        full.starts_with(&home)
    };
    if prefix_match {
        let rest = &full[home.len()..];
        if rest.is_empty() {
            return "~".to_owned();
        }
        if rest.starts_with(['/', '\\']) {
            return format!("~{rest}");
        }
    }
    // Also shorten synthetic `/Users/<name>/...` or `C:\Users\<name>\...` only when matching actual home.
    full.to_owned()
}

pub fn format_preview_line(p: &DryRunPreview) -> String {
    format_preview_totals(
        p.uploads,
        p.upload_bytes,
        p.downloads,
        p.skipped_too_large.len() + p.skipped_os.len(),
        true,
    )
}

pub fn format_preview_totals(
    uploads: usize,
    upload_bytes: u64,
    downloads: usize,
    skipped: usize,
    include_safe_note: bool,
) -> String {
    let mut parts = vec![format!("↑ {uploads} files ({})", HumanBytes(upload_bytes))];
    if downloads > 0 {
        parts.push(format!("↓ {downloads}"));
    }
    if skipped > 0 {
        parts.push(format!("{skipped} >2 GiB skipped"));
    }
    if include_safe_note {
        parts.push("Nothing sent yet".to_owned());
    }
    parts.join(" · ")
}

pub const fn mode_pill(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "Keep on both",
        SyncMode::OnDemand => "Cloud only",
    }
}

pub const fn delete_pill(policy: DeletePolicy) -> &'static str {
    match policy {
        DeletePolicy::KeepRemote => "Keep in Telegram",
        DeletePolicy::Mirror => "Delete both",
    }
}

pub fn format_defaults_line(mode: SyncMode, policy: DeletePolicy) -> String {
    format!("Defaults: {} · {}", mode_pill(mode), delete_pill(policy))
}
