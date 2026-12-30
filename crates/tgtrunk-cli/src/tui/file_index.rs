//! GOAL: Single unified file projection (`Local Disk ∪ Remote DB ∪ TransferStore`) with zero hashing.
//! FLOW: `scan_local_folder_meta` -> `WorkspaceFileIndex::merge_binding_files` -> Sidebar/Home/Views/Spotlight.
//! INVARIANT: Newly linked folders show real counts & files immediately (never `0` until scanned empty).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use tgtrunk_fs::{EchoGuard, LocalFs};
use tgtrunk_model::{BindingId, BindingStatus, FileEntry, FileSystem, NodeId, RelPath, SyncMode};

use super::os_path::HostOs;
use super::state::{FileRow, FileStatusKind};
use super::transfers::{ActiveTransfer, TransferPhase};

/// Free-tier per-file upload cap matching `tgtrunk_sync::MAX_FILE_BYTES_FREE`.
pub const FREE_UPLOAD_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFileMeta {
    pub size: u64,
    pub modified_at: i64,
    pub full_path: PathBuf,
}

/// Fast metadata-only walk reusing `LocalFs::scan()` ignore rules (zero file reads/hashing).
pub fn scan_local_folder_meta(root: &Path) -> Vec<(RelPath, LocalFileMeta)> {
    if !root.is_dir() {
        return Vec::new();
    }
    let fs = LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new()));
    let Ok(scan) = fs.scan() else {
        return Vec::new();
    };
    scan.entries
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| {
            let full_path = fs.absolute_path(&e.rel_path);
            (
                e.rel_path,
                LocalFileMeta {
                    size: e.size,
                    modified_at: e.mtime,
                    full_path,
                },
            )
        })
        .collect()
}

fn canonical_rel_key(rel: &RelPath, os: HostOs) -> String {
    let raw = rel.as_str().replace('\\', "/");
    match os {
        HostOs::Windows | HostOs::MacOs => raw.to_ascii_lowercase(),
        HostOs::Linux => raw,
    }
}

/// Full-outer merge of local metadata, remote synced index, and live transfer telemetry.
pub fn merge_binding_files(
    binding: &BindingStatus,
    local_files: &[(RelPath, LocalFileMeta)],
    remote_files: &[FileEntry],
    os_skipped: &HashSet<NodeId>,
    local_dismissed: &HashSet<NodeId>,
    transfers: &[ActiveTransfer],
    host_os: HostOs,
) -> Vec<FileRow> {
    let bid = binding.binding.binding_id;
    let local_root = binding.binding.local_root.clone().unwrap_or_default();
    let mut local_map: BTreeMap<String, (&RelPath, &LocalFileMeta)> = BTreeMap::new();
    for (rel, meta) in local_files {
        local_map.insert(canonical_rel_key(rel, host_os), (rel, meta));
    }
    let mut remote_map: BTreeMap<String, &FileEntry> = BTreeMap::new();
    for entry in remote_files {
        remote_map.insert(canonical_rel_key(&entry.rel_path, host_os), entry);
    }

    let mut keys: Vec<String> = local_map.keys().chain(remote_map.keys()).cloned().collect();
    keys.sort();
    keys.dedup();

    let mut rows = Vec::with_capacity(keys.len());
    for key in keys {
        let loc = local_map.get(&key).copied();
        let rem = remote_map.get(&key).copied();
        let (rel_path, name, size, modified_unix, node_id, msg_id, sha256) = match (loc, rem) {
            (Some((lrel, lmeta)), Some(r)) => (
                lrel.clone(),
                r.name.clone(),
                lmeta.size,
                lmeta.modified_at,
                r.node_id,
                r.msg_id,
                Some(r.sha256.clone()),
            ),
            (Some((lrel, lmeta)), None) => (
                lrel.clone(),
                lrel.file_name().unwrap_or_else(|| lrel.as_str()).to_owned(),
                lmeta.size,
                lmeta.modified_at,
                NodeId::from_str("00000000-0000-0000-0000-000000000000")
                    .unwrap_or_else(|_| NodeId::new()),
                None,
                None,
            ),
            (None, Some(r)) => (
                r.rel_path.clone(),
                r.name.clone(),
                r.size,
                r.mtime,
                r.node_id,
                r.msg_id,
                Some(r.sha256.clone()),
            ),
            (None, None) => continue,
        };

        let xfer_id = ActiveTransfer::key(bid, rel_path.as_str());
        let active_phase = transfers.iter().find(|t| t.id == xfer_id).map(|t| t.phase);

        let is_skipped_os = rem.is_some_and(|r| os_skipped.contains(&r.node_id));
        let (status, row_root, skip_reason) = match (loc, rem, active_phase) {
            (_, _, Some(TransferPhase::SkippedTooLarge)) => (
                FileStatusKind::Skipped,
                local_root.clone(),
                Some("Exceeds 2 GB limit".to_owned()),
            ),
            (Some(_), _, _) if is_skipped_os => (
                FileStatusKind::Skipped,
                local_root.clone(),
                Some("OS filename rule".to_owned()),
            ),
            (Some((_, lmeta)), None, None) if lmeta.size > FREE_UPLOAD_LIMIT_BYTES => (
                FileStatusKind::Skipped,
                local_root.clone(),
                Some("Exceeds 2 GB limit".to_owned()),
            ),
            (Some(_), _, Some(TransferPhase::Uploading | TransferPhase::Downloading)) => {
                let pct = transfers
                    .iter()
                    .find(|t| t.id == xfer_id)
                    .map_or(0, ActiveTransfer::pct);
                (FileStatusKind::Transferring(pct), local_root.clone(), None)
            }
            (Some(_), _, Some(TransferPhase::Completed)) => {
                (FileStatusKind::Synced, local_root.clone(), None)
            }
            (Some((_, lmeta)), Some(r), None)
                if lmeta.size == r.size && (lmeta.modified_at == r.mtime || r.mtime == 0) =>
            {
                (FileStatusKind::Synced, local_root.clone(), None)
            }
            // Covers Hashing, Paused, Queued, Failed, and unsynced/modified local files.
            (Some(_), _, _) => (FileStatusKind::Pending(0), local_root.clone(), None),
            (None, Some(_), Some(TransferPhase::Downloading)) => {
                let pct = transfers
                    .iter()
                    .find(|t| t.id == xfer_id)
                    .map_or(0, ActiveTransfer::pct);
                (FileStatusKind::Transferring(pct), PathBuf::new(), None)
            }
            (None, Some(r), _)
                if binding.binding.sync_mode == SyncMode::OnDemand
                    || local_dismissed.contains(&r.node_id) =>
            {
                (FileStatusKind::Cloud, PathBuf::new(), None)
            }
            (None, Some(_), _) => (FileStatusKind::Pending(0), PathBuf::new(), None),
            (None, None, _) => continue,
        };

        rows.push(FileRow {
            node_id,
            binding_id: bid,
            rel_path,
            local_root: row_root,
            name,
            size,
            modified_unix,
            primary_channel_title: binding.channel_title.clone(),
            channel_id: binding.binding.channel_id,
            other_channels: Vec::new(),
            status,
            msg_id,
            sha256,
            checkpoint_msg_id: binding.checkpoint_msg_id,
            skip_reason,
        });
    }
    rows
}

/// Single source of truth for per-folder item counts across Sidebar, Home cards, Settings, KPIs, and Footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BindingStats {
    pub scanned: bool,
    pub total_items: usize,
    pub total_bytes: u64,
    pub synced_items: usize,
    pub pending_items: usize,
    pub skipped_items: usize,
    pub evictable_items: usize,
    pub evictable_bytes: u64,
}

impl BindingStats {
    /// Calm plain-English item count copy shared by Home folder cards and Settings -> Sync Rules.
    pub fn item_summary_copy(self, is_active_folder: bool) -> String {
        if !self.scanned {
            return "Scanning…".to_owned();
        }
        let items = super::widgets::pluralize(self.total_items, "item", "items");
        if self.pending_items == 0 {
            items
        } else if is_active_folder {
            format!("{items} ({} syncing)", self.pending_items)
        } else {
            format!("{items} ({} queued)", self.pending_items)
        }
    }
}

/// Cached per-binding local metadata scans so sidebar counts and views update in place.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceFileIndex {
    pub local_scans: HashMap<BindingId, Vec<(RelPath, LocalFileMeta)>>,
    pub remote_files: HashMap<BindingId, Vec<FileEntry>>,
    pub os_skipped: HashMap<BindingId, HashSet<NodeId>>,
    pub local_dismissed: HashMap<BindingId, HashSet<NodeId>>,
    pub scanning: HashSet<BindingId>,
    pub merged_counts: HashMap<BindingId, usize>,
    pub stats: HashMap<BindingId, BindingStats>,
}

impl WorkspaceFileIndex {
    pub fn mark_scanning(&mut self, binding_id: BindingId) {
        if !self.local_scans.contains_key(&binding_id) {
            self.scanning.insert(binding_id);
        }
    }

    pub fn set_local_scan(
        &mut self,
        binding_id: BindingId,
        entries: Vec<(RelPath, LocalFileMeta)>,
    ) {
        self.scanning.remove(&binding_id);
        self.local_scans.insert(binding_id, entries);
    }

    /// Rebuilds the unified `FileRow` slice and refreshes sidebar merged counts and `BindingStats`.
    pub fn rebuild_rows(
        &mut self,
        bindings: &[BindingStatus],
        transfers: &[ActiveTransfer],
        host_os: HostOs,
    ) -> Vec<FileRow> {
        self.merged_counts.clear();
        self.stats.clear();
        let mut all = Vec::new();
        for b in bindings {
            let bid = b.binding.binding_id;
            let scanned = self.local_scans.contains_key(&bid);
            let local = self.local_scans.get(&bid).map_or(&[][..], Vec::as_slice);
            let remote = self.remote_files.get(&bid).map_or(&[][..], Vec::as_slice);
            let skipped = self.os_skipped.get(&bid);
            let dismissed = self.local_dismissed.get(&bid);
            let empty_set = HashSet::new();
            let merged = merge_binding_files(
                b,
                local,
                remote,
                skipped.unwrap_or(&empty_set),
                dismissed.unwrap_or(&empty_set),
                transfers,
                host_os,
            );
            let mut st = BindingStats {
                scanned,
                total_items: merged.len(),
                ..BindingStats::default()
            };
            for r in &merged {
                st.total_bytes = st.total_bytes.saturating_add(r.size);
                match r.status {
                    FileStatusKind::Synced => {
                        st.synced_items += 1;
                        if r.msg_id.is_some()
                            && r.size <= FREE_UPLOAD_LIMIT_BYTES
                            && !r.local_root.as_os_str().is_empty()
                        {
                            st.evictable_items += 1;
                            st.evictable_bytes = st.evictable_bytes.saturating_add(r.size);
                        }
                    }
                    FileStatusKind::Skipped => st.skipped_items += 1,
                    FileStatusKind::Pending(_) | FileStatusKind::Transferring(_) => {
                        st.pending_items += 1;
                    }
                    FileStatusKind::Cloud => {}
                }
            }
            if b.pending_jobs > st.pending_items {
                st.pending_items = b.pending_jobs;
            }
            self.merged_counts.insert(bid, merged.len());
            self.stats.insert(bid, st);
            all.extend(merged);
        }
        all
    }

    /// Returns cached `BindingStats`, falling back gracefully when tests seed `BindingStatus` directly.
    pub fn binding_stats(&self, binding: &BindingStatus) -> BindingStats {
        let bid = binding.binding.binding_id;
        if let Some(st) = self.stats.get(&bid) {
            return *st;
        }
        if self.scanning.contains(&bid) {
            return BindingStats {
                scanned: false,
                ..BindingStats::default()
            };
        }
        BindingStats {
            scanned: true,
            total_items: binding.synced_count,
            total_bytes: 0,
            synced_items: binding.synced_count,
            pending_items: binding.pending_jobs,
            skipped_items: 0,
            evictable_items: 0,
            evictable_bytes: 0,
        }
    }

    /// Sums `BindingStats` across all bindings for consistent KPIs and footer totals.
    pub fn aggregate_stats(&self, bindings: &[BindingStatus]) -> BindingStats {
        let mut total = BindingStats {
            scanned: !bindings.is_empty(),
            ..BindingStats::default()
        };
        for b in bindings {
            let st = self.binding_stats(b);
            total.scanned &= st.scanned;
            total.total_items += st.total_items;
            total.total_bytes = total.total_bytes.saturating_add(st.total_bytes);
            total.synced_items += st.synced_items;
            total.pending_items += st.pending_items;
            total.skipped_items += st.skipped_items;
            total.evictable_items += st.evictable_items;
            total.evictable_bytes = total.evictable_bytes.saturating_add(st.evictable_bytes);
        }
        total
    }

    /// Returns `"…"` while the initial `< 20 ms` scan is running, otherwise exact merged count.
    pub fn sidebar_count_label(&self, binding: &BindingStatus) -> String {
        let st = self.binding_stats(binding);
        if st.scanned {
            st.total_items.to_string()
        } else {
            "…".to_owned()
        }
    }
}
