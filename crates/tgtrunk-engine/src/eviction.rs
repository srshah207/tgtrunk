//! GOAL: Shared 4-point safe local eviction service for `OnDemand` and `Free Space`.
//! FLOW: Verify remote backup, idle queue, `<= 2 GiB`, and matching disk state -> `evict_file`.
//! INVARIANT: Never delete `local_root`, unsynced/modified/active/`>2 GiB` files, or remote copies.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use tgtrunk_model::{
    BindingId, EvictionSummary, FileEntry, FileSystem, LocalStore, RelPath, SyncMode, TgTrunkError,
};
use tgtrunk_sync::MAX_FILE_BYTES_FREE;

/// Evicts verified local copies inside `local_root`, returning freed bytes and kept count.
pub fn evict_verified_local_files(
    binding_id: BindingId,
    sync_mode: SyncMode,
    local_root: &Path,
    fs_adapter: &dyn FileSystem,
    local_store: &dyn LocalStore,
    active_transfer_paths: &HashSet<RelPath>,
    only_rel: Option<&RelPath>,
) -> Result<EvictionSummary, TgTrunkError> {
    if sync_mode != SyncMode::OnDemand {
        return Err(TgTrunkError::InvalidState(
            "cannot evict local copies from a Mirror binding".to_owned(),
        ));
    }
    let synced = local_store.list_synced_files()?;
    let skipped_os = local_store.list_os_skipped()?;
    let pending_paths: HashSet<RelPath> = local_store
        .list_pending_jobs()?
        .into_iter()
        .map(|j| j.rel_path)
        .collect();
    let synced_by_path: HashMap<RelPath, FileEntry> = synced
        .into_iter()
        .map(|e| (e.rel_path.clone(), e))
        .collect();

    let scan = fs_adapter.scan()?;
    let mut summary = EvictionSummary {
        binding_id,
        evicted_files: 0,
        freed_bytes: 0,
        kept_unsynced_files: 0,
    };
    let mut dirs_to_check = Vec::new();

    for entry in scan.entries {
        if entry.is_dir {
            continue;
        }
        if let Some(target) = only_rel
            && &entry.rel_path != target
        {
            continue;
        }

        // Gate 1: Must exist in committed synced index with a Telegram msg_id (and not OS-skipped).
        let Some(remote) = synced_by_path.get(&entry.rel_path) else {
            summary.kept_unsynced_files += 1;
            continue;
        };
        if remote.msg_id.is_none() || skipped_os.contains(&remote.node_id) {
            summary.kept_unsynced_files += 1;
            continue;
        }

        // Gate 2: Must not be queued, hashing, uploading, downloading, paused, or failed.
        if active_transfer_paths.contains(&entry.rel_path)
            || pending_paths.contains(&entry.rel_path)
        {
            summary.kept_unsynced_files += 1;
            continue;
        }

        // Gate 3: Never delete files above the 2 GiB free cap (no guaranteed backup).
        if remote.size > MAX_FILE_BYTES_FREE || entry.size > MAX_FILE_BYTES_FREE {
            summary.kept_unsynced_files += 1;
            continue;
        }

        // Gate 4: Current size + mtime (or SHA-256 fallback) must match the verified Telegram backup.
        let abs = fs_adapter.absolute_path(&entry.rel_path);
        let Ok(meta) = fs::metadata(&abs) else {
            continue;
        };
        if !meta.is_file() || meta.len() != remote.size {
            summary.kept_unsynced_files += 1;
            continue;
        }
        let disk_mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0);
        if disk_mtime != remote.mtime && fs_adapter.sha256_file(&entry.rel_path)? != remote.sha256 {
            summary.kept_unsynced_files += 1;
            continue;
        }

        // Always persist local dismissal before unlink so Telegram backups stay safe across mode switches.
        local_store.mark_local_dismissed(&remote.node_id, &remote.rel_path)?;
        if let Some(parent) = abs.parent()
            && parent != local_root
        {
            dirs_to_check.push(parent.to_path_buf());
        }
        fs_adapter.evict_file(&entry.rel_path)?;
        summary.evicted_files += 1;
        summary.freed_bytes = summary.freed_bytes.saturating_add(remote.size);
    }

    // Prune empty nested subdirectories deepest-first while strictly preserving `local_root`.
    dirs_to_check.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    dirs_to_check.dedup();
    for dir in dirs_to_check {
        let mut cur = dir.as_path();
        while cur != local_root && cur.starts_with(local_root) {
            if fs::remove_dir(cur).is_err() {
                break;
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
    }

    Ok(summary)
}
