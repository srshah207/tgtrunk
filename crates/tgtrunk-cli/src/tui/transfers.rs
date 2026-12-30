//! GOAL: Real-time transfer telemetry via `indicatif::ProgressBar::hidden()` estimator, single-source snapshot, and per-file status.
//! FLOW: `SyncEvent` -> `TransferTracker` -> `compute_sync_progress` -> Sidebar/Footer/KPIs/LiveSync.
//! INVARIANT: Pending > 0 must NEVER display `"All folders are up to date"`; network speed excludes disk hashing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use std::time::Duration;

use indicatif::{HumanBytes, HumanDuration, ProgressBar};

pub use tgtrunk_model::TransferDirection;
use tgtrunk_model::{BindingId, BindingStatus};

use super::state::{FileRow, FileStatusKind};

const MAX_COMPLETED_HISTORY: usize = 25;
const MAX_FAILED_HISTORY: usize = 25;
/// First upload jump `>= 64 MiB` from `0` indicates `TDLib` resumed prior partial upload bytes.
const RESUME_JUMP_RESET_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferPhase {
    Hashing,
    Uploading,
    Downloading,
    Paused,
    Queued,
    Completed,
    Failed,
    SkippedTooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTransfer {
    pub id: String,
    pub binding_id: BindingId,
    pub file_name: String,
    pub local_path: PathBuf,
    pub folder_name: String,
    pub channel_title: String,
    pub remote_subfolder: String,
    pub direction: TransferDirection,
    pub phase: TransferPhase,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub speed_bps: u64,
    pub eta_secs: Option<u64>,
    pub error_reason: Option<String>,
}

impl ActiveTransfer {
    pub fn key(binding_id: BindingId, rel_path: &str) -> String {
        format!("{binding_id}:{rel_path}")
    }

    pub fn pct(&self) -> u8 {
        if self.bytes_total == 0 {
            return u8::from(self.phase == TransferPhase::Completed) * 100;
        }
        ((self.bytes_done.saturating_mul(100)) / self.bytes_total).min(100) as u8
    }

    pub fn ratio(&self) -> f64 {
        if self.bytes_total == 0 {
            return if self.phase == TransferPhase::Completed {
                1.0
            } else {
                0.0
            };
        }
        (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0)
    }
}

/// Strict per-file status rendered in the `Status` column of every file table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSyncStatus {
    Uploading { pct: u8 },
    Downloading { pct: u8 },
    Preparing,
    Paused,
    Failed,
    SkippedTooLarge,
    Queued,
    CloudOnly,
    Synced,
}

impl FileSyncStatus {
    pub fn label(self) -> String {
        match self {
            Self::Uploading { pct } => format!("↑ {pct}%"),
            Self::Downloading { pct } => format!("↓ {pct}%"),
            Self::Preparing => "Preparing".to_owned(),
            Self::Paused => "Paused".to_owned(),
            Self::Failed => "! Failed".to_owned(),
            Self::SkippedTooLarge => "! >2 GB".to_owned(),
            Self::Queued => "Queued".to_owned(),
            Self::CloudOnly => "Cloud".to_owned(),
            Self::Synced => "✓".to_owned(),
        }
    }
}

/// Unified snapshot driving sidebar badge, footer pill, Home KPIs, toolbar, and Live Sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncProgressSnapshot {
    pub active_count: usize,
    pub queued_count: usize,
    pub pending_count: usize,
    pub active_uploads: usize,
    pub active_downloads: usize,
    pub pending_uploads: usize,
    pub pending_downloads: usize,
    pub speed_bps: u64,
    pub overall_pct: Option<u8>,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub has_uploading: bool,
    pub has_downloading: bool,
    pub has_hashing: bool,
    pub any_in_flight: bool,
}

/// Single-source directional summary shared by sidebar `Live Sync`, topbar pill, and bottom bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionBadge {
    Neutral(usize),
    Upload(usize),
    Download(usize),
    Both { uploads: usize, downloads: usize },
}

impl DirectionBadge {
    /// Exposes direction arrows only when every item in `total` has a known direction.
    pub fn from_counts(uploads: usize, downloads: usize, total: usize) -> Self {
        let known = uploads + downloads;
        if known == 0 || known < total {
            return Self::Neutral(total);
        }
        match (uploads, downloads) {
            (u, d) if u > 0 && d > 0 => Self::Both {
                uploads: u,
                downloads: d,
            },
            (u, 0) if u > 0 => Self::Upload(u),
            (0, d) if d > 0 => Self::Download(d),
            _ => Self::Neutral(0),
        }
    }

    pub fn text(self) -> String {
        match self {
            Self::Neutral(n) => n.to_string(),
            Self::Upload(u) => format!("↑ {u}"),
            Self::Download(d) => format!("↓ {d}"),
            Self::Both { uploads, downloads } => format!("↑{uploads} ↓{downloads}"),
        }
    }
}

impl SyncProgressSnapshot {
    pub fn pending_badge(&self) -> DirectionBadge {
        DirectionBadge::from_counts(
            self.pending_uploads,
            self.pending_downloads,
            self.pending_count,
        )
    }

    pub fn active_badge(&self) -> DirectionBadge {
        DirectionBadge::from_counts(
            self.active_uploads,
            self.active_downloads,
            self.active_count,
        )
    }
}

/// Single source of truth derived from bindings + live `TransferTracker`.
pub fn compute_sync_progress(
    bindings: &[BindingStatus],
    transfers: &TransferTracker,
) -> SyncProgressSnapshot {
    let in_prog = transfers.in_progress_items();
    let queued = transfers.queued_items();
    let active_uploads = in_prog
        .iter()
        .filter(|t| t.direction == TransferDirection::Upload)
        .count();
    let active_downloads = in_prog
        .iter()
        .filter(|t| t.direction == TransferDirection::Download)
        .count();
    let pending_uploads = active_uploads
        + queued
            .iter()
            .filter(|t| t.direction == TransferDirection::Upload)
            .count();
    let pending_downloads = active_downloads
        + queued
            .iter()
            .filter(|t| t.direction == TransferDirection::Download)
            .count();
    let db_pending: usize = bindings.iter().map(|b| b.pending_jobs).sum();
    let pending_count = (in_prog.len() + queued.len()).max(db_pending);
    let (bytes_done, bytes_total) = transfers.total_bytes_summary();
    let has_uploading = in_prog.iter().any(|t| t.phase == TransferPhase::Uploading);
    let has_downloading = in_prog
        .iter()
        .any(|t| t.phase == TransferPhase::Downloading);
    let has_hashing = queued.iter().any(|t| t.phase == TransferPhase::Hashing);
    let any_in_flight = has_uploading
        || has_downloading
        || has_hashing
        || bindings.iter().any(|b| b.sync_in_flight);
    SyncProgressSnapshot {
        active_count: in_prog.len(),
        queued_count: queued.len(),
        pending_count,
        active_uploads,
        active_downloads,
        pending_uploads,
        pending_downloads,
        speed_bps: transfers.total_speed_bps(),
        overall_pct: transfers.overall_pct(),
        bytes_done,
        bytes_total,
        has_uploading,
        has_downloading,
        has_hashing,
        any_in_flight,
    }
}

/// Pure 9-level per-file resolver — never leaks binding-level `"24 left"` onto file rows.
pub fn resolve_file_status(row: &FileRow, transfers: &[ActiveTransfer]) -> FileSyncStatus {
    let key = ActiveTransfer::key(row.binding_id, row.rel_path.as_str());
    if let Some(xfer) = transfers.iter().find(|t| t.id == key) {
        return match xfer.phase {
            TransferPhase::Uploading => FileSyncStatus::Uploading { pct: xfer.pct() },
            TransferPhase::Downloading => FileSyncStatus::Downloading { pct: xfer.pct() },
            TransferPhase::Hashing => FileSyncStatus::Preparing,
            TransferPhase::Paused => FileSyncStatus::Paused,
            TransferPhase::Failed => FileSyncStatus::Failed,
            TransferPhase::SkippedTooLarge => FileSyncStatus::SkippedTooLarge,
            TransferPhase::Queued => FileSyncStatus::Queued,
            TransferPhase::Completed => FileSyncStatus::Synced,
        };
    }
    match row.status {
        FileStatusKind::Transferring(pct) => FileSyncStatus::Uploading { pct },
        FileStatusKind::Skipped => FileSyncStatus::SkippedTooLarge,
        FileStatusKind::Pending(_) => FileSyncStatus::Queued,
        FileStatusKind::Cloud => FileSyncStatus::CloudOnly,
        FileStatusKind::Synced => FileSyncStatus::Synced,
    }
}

/// Tracks active/queued/completed/failed transfers using `indicatif::ProgressBar::hidden()` for speed/ETA.
#[derive(Debug, Clone, Default)]
pub struct TransferTracker {
    pub active: Vec<ActiveTransfer>,
    pub completed: VecDeque<ActiveTransfer>,
    pub issues: VecDeque<ActiveTransfer>,
    estimators: HashMap<String, ProgressBar>,
    batch_completed_bytes: u64,
}

impl TransferTracker {
    pub fn has_active(&self) -> bool {
        self.active.iter().any(|t| {
            matches!(
                t.phase,
                TransferPhase::Hashing | TransferPhase::Uploading | TransferPhase::Downloading
            )
        })
    }

    pub fn in_progress_items(&self) -> Vec<&ActiveTransfer> {
        // Show only active/paused network transfers here; hashing stays in QUEUED.
        self.active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Uploading | TransferPhase::Downloading | TransferPhase::Paused
                )
            })
            .collect()
    }

    pub fn queued_items(&self) -> Vec<&ActiveTransfer> {
        self.active
            .iter()
            .filter(|t| matches!(t.phase, TransferPhase::Queued | TransferPhase::Hashing))
            .collect()
    }

    pub fn total_speed_bps(&self) -> u64 {
        // Network throughput ONLY — exclude local NVMe/SSD hashing reads (~1,900 MB/s).
        self.active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Uploading | TransferPhase::Downloading
                )
            })
            .map(|t| t.speed_bps)
            .sum()
    }

    pub fn overall_pct(&self) -> Option<u8> {
        // Hide % until real network bytes begin; once started, track smooth full-batch progress.
        let (done, total) = self.batch_bytes_if_started()?;
        (total > 0).then(|| ((done.saturating_mul(100)) / total).min(100) as u8)
    }

    /// Full-batch `(done, total)` matching `overall_pct()` identically; falls back to `(0, pending_total)`.
    pub fn total_bytes_summary(&self) -> (u64, u64) {
        if let Some(pair) = self.batch_bytes_if_started() {
            return pair;
        }
        let pending_total = self.pending_bytes_total();
        (0, pending_total)
    }

    fn batch_bytes_if_started(&self) -> Option<(u64, u64)> {
        let (net_done, net_total) = self.network_bytes_summary();
        if net_total == 0 && self.batch_completed_bytes == 0 {
            return None;
        }
        let done = self.batch_completed_bytes.saturating_add(net_done);
        let remaining_total = self
            .active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Uploading
                        | TransferPhase::Downloading
                        | TransferPhase::Hashing
                        | TransferPhase::Paused
                        | TransferPhase::Queued
                )
            })
            .fold(0_u64, |acc, item| acc.saturating_add(item.bytes_total));
        Some((
            done,
            self.batch_completed_bytes.saturating_add(remaining_total),
        ))
    }

    fn pending_bytes_total(&self) -> u64 {
        self.active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Hashing | TransferPhase::Paused | TransferPhase::Queued
                )
            })
            .fold(0_u64, |acc, item| acc.saturating_add(item.bytes_total))
    }

    fn network_bytes_summary(&self) -> (u64, u64) {
        self.active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Uploading | TransferPhase::Downloading
                )
            })
            .fold((0_u64, 0_u64), |(d, t), item| {
                (
                    d.saturating_add(item.bytes_done),
                    t.saturating_add(item.bytes_total),
                )
            })
    }

    /// Demotes a hashed item back to `Queued` and clears local-disk speed/bytes until a network slot opens.
    pub fn mark_waiting_for_slot(&mut self, item: ActiveTransfer) {
        self.estimators.remove(&item.id);
        if let Some(existing) = self.active.iter_mut().find(|x| x.id == item.id) {
            existing.phase = TransferPhase::Queued;
            existing.bytes_done = 0;
            existing.bytes_total = item.bytes_total;
            existing.speed_bps = 0;
            existing.eta_secs = None;
        } else {
            self.active.push(item);
        }
    }

    /// Adds missing queued transfers without overwriting any active or paused item.
    pub fn seed_queue(&mut self, items: Vec<ActiveTransfer>) {
        for item in items {
            if self.active.iter().any(|x| x.id == item.id) {
                continue;
            }
            self.active.push(item);
        }
    }

    /// Syncs `Queued` items with persisted SQLite `transfer_queue` for non-running bindings.
    pub fn reconcile_db_queue(
        &mut self,
        db_items: Vec<ActiveTransfer>,
        in_flight_bindings: &HashSet<BindingId>,
    ) {
        let keep_ids: HashSet<String> = db_items.iter().map(|i| i.id.clone()).collect();
        self.active.retain(|item| {
            item.phase != TransferPhase::Queued
                || in_flight_bindings.contains(&item.binding_id)
                || keep_ids.contains(&item.id)
        });
        self.seed_queue(db_items);
    }

    pub fn record_progress(&mut self, mut item: ActiveTransfer) {
        let prev = self
            .active
            .iter()
            .find(|x| x.id == item.id)
            .map(|x| (x.phase, x.bytes_done));
        let phase_changed = prev.is_some_and(|(p, _)| p != item.phase);
        if phase_changed {
            // Reset estimator on phase transition so SSD read speed never leaks into network rate.
            self.estimators.remove(&item.id);
            item.speed_bps = 0;
            item.eta_secs = None;
        }
        // Treat a first multi-64-MiB upload jump from 0 as a resumed TDLib baseline, not throughput.
        let resumed_jump = prev.is_some_and(|(_, done)| done == 0)
            && item.phase == TransferPhase::Uploading
            && item.bytes_done >= RESUME_JUMP_RESET_BYTES;
        // Reuse indicatif's double-exponential rate, ETA, and built-in stall-decay estimator.
        let is_new = !self.estimators.contains_key(&item.id);
        let pb = self.estimators.entry(item.id.clone()).or_insert_with(|| {
            let bar = ProgressBar::hidden();
            bar.set_length(item.bytes_total);
            bar.set_position(item.bytes_done);
            bar.reset_eta();
            bar
        });
        if !is_new {
            pb.set_length(item.bytes_total);
            pb.set_position(item.bytes_done);
            if resumed_jump {
                pb.reset_eta();
                item.speed_bps = 0;
                item.eta_secs = None;
            } else {
                let per_sec = pb.per_sec();
                if per_sec.is_finite() && per_sec > 0.0 {
                    item.speed_bps = per_sec as u64;
                    if item.bytes_total > item.bytes_done {
                        item.eta_secs = Some(pb.eta().as_secs());
                    }
                } else {
                    item.speed_bps = 0;
                    item.eta_secs = None;
                }
            }
        }
        if let Some(existing) = self.active.iter_mut().find(|x| x.id == item.id) {
            *existing = item;
        } else {
            self.active.push(item);
        }
    }

    pub fn direction_for(&self, id: &str) -> TransferDirection {
        self.active
            .iter()
            .find(|x| x.id == id)
            .map_or(TransferDirection::Upload, |x| x.direction)
    }

    pub fn mark_completed(&mut self, id: &str) {
        self.estimators.remove(id);
        if let Some(pos) = self.active.iter().position(|x| x.id == id) {
            let mut done = self.active.remove(pos);
            done.phase = TransferPhase::Completed;
            done.bytes_done = done.bytes_total;
            done.eta_secs = Some(0);
            self.batch_completed_bytes =
                self.batch_completed_bytes.saturating_add(done.bytes_total);
            self.completed.push_front(done);
            while self.completed.len() > MAX_COMPLETED_HISTORY {
                self.completed.pop_back();
            }
            if self.active.is_empty() {
                self.batch_completed_bytes = 0;
            }
        }
    }

    pub fn mark_issue(&mut self, mut item: ActiveTransfer) {
        self.estimators.remove(&item.id);
        self.active.retain(|x| x.id != item.id);
        if item.phase != TransferPhase::SkippedTooLarge {
            item.phase = TransferPhase::Failed;
        }
        self.issues.push_front(item);
        while self.issues.len() > MAX_FAILED_HISTORY {
            self.issues.pop_back();
        }
    }

    pub fn toggle_pause_item(&mut self, id: &str) {
        self.estimators.remove(id);
        if let Some(item) = self.active.iter_mut().find(|x| x.id == id) {
            match item.phase {
                TransferPhase::Paused => {
                    item.phase = match item.direction {
                        TransferDirection::Upload => TransferPhase::Uploading,
                        TransferDirection::Download => TransferPhase::Downloading,
                    };
                }
                TransferPhase::Hashing => {
                    // Clear disk-read bytes so resuming into Uploading never displays stale 100%.
                    item.phase = TransferPhase::Paused;
                    item.bytes_done = 0;
                    item.speed_bps = 0;
                    item.eta_secs = None;
                }
                TransferPhase::Uploading | TransferPhase::Downloading => {
                    item.phase = TransferPhase::Paused;
                    item.speed_bps = 0;
                    item.eta_secs = None;
                }
                _ => {}
            }
        }
    }

    pub fn cancel_item(&mut self, id: &str) {
        self.estimators.remove(id);
        self.active.retain(|x| x.id != id);
        if self.active.is_empty() {
            self.batch_completed_bytes = 0;
        }
    }

    pub fn retry_issue(&mut self, id: &str) -> Option<BindingId> {
        let pos = self.issues.iter().position(|x| x.id == id)?;
        let mut item = self.issues.remove(pos)?;
        let bid = item.binding_id;
        item.phase = TransferPhase::Queued;
        item.error_reason = None;
        self.active.push(item);
        Some(bid)
    }

    pub fn clear_completed(&mut self) {
        self.completed.clear();
    }

    pub fn clear_binding(&mut self, binding_id: BindingId) {
        let ids: Vec<String> = self
            .active
            .iter()
            .filter(|t| t.binding_id == binding_id)
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            self.estimators.remove(&id);
        }
        self.active.retain(|t| t.binding_id != binding_id);
    }
}

/// Formats ETA via `indicatif::HumanDuration` (`~75s left`, `~2m left`).
pub fn format_eta(secs: Option<u64>) -> String {
    match secs {
        None => "calculating…".to_owned(),
        Some(0) => "almost done".to_owned(),
        Some(s) => format!("~{:#} left", HumanDuration(Duration::from_secs(s))),
    }
}

/// Formats throughput via `indicatif::HumanBytes` (`14.20 MiB/s`, `0 B/s`).
pub fn format_speed(bps: u64) -> String {
    format!("{}/s", HumanBytes(bps))
}
