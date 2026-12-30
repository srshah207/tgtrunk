//! GOAL: Real-time transfer telemetry, EWMA speed/ETA, single-source snapshot, and per-file status.
//! FLOW: `SyncEvent` -> `TransferTracker` -> `compute_sync_progress` -> Sidebar/Footer/KPIs/LiveSync.
//! INVARIANT: Pending > 0 must NEVER display `"All folders are up to date"` or `"24 left"` on file rows.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

pub use tgtrunk_model::TransferDirection;
use tgtrunk_model::{BindingId, BindingStatus};

use super::state::{FileRow, FileStatusKind};

const MAX_COMPLETED_HISTORY: usize = 25;
const MAX_FAILED_HISTORY: usize = 25;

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
    pub speed_bps: u64,
    pub overall_pct: Option<u8>,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub has_uploading: bool,
    pub has_downloading: bool,
    pub has_hashing: bool,
    pub any_in_flight: bool,
}

/// Single source of truth derived from bindings + live `TransferTracker`.
pub fn compute_sync_progress(
    bindings: &[BindingStatus],
    transfers: &TransferTracker,
) -> SyncProgressSnapshot {
    let in_prog = transfers.in_progress_items();
    let queued = transfers.queued_items();
    let db_pending: usize = bindings.iter().map(|b| b.pending_jobs).sum();
    let pending_count = (in_prog.len() + queued.len()).max(db_pending);
    let (bytes_done, bytes_total) = transfers.total_bytes_summary();
    let has_uploading = in_prog.iter().any(|t| t.phase == TransferPhase::Uploading);
    let has_downloading = in_prog
        .iter()
        .any(|t| t.phase == TransferPhase::Downloading);
    let has_hashing = in_prog.iter().any(|t| t.phase == TransferPhase::Hashing);
    let any_in_flight = has_uploading
        || has_downloading
        || has_hashing
        || bindings.iter().any(|b| b.sync_in_flight);
    SyncProgressSnapshot {
        active_count: in_prog.len(),
        queued_count: queued.len(),
        pending_count,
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

/// Tracks active/queued/completed/failed transfers with smoothed EWMA speed and ETA.
#[derive(Debug, Clone, Default)]
pub struct TransferTracker {
    pub active: Vec<ActiveTransfer>,
    pub completed: VecDeque<ActiveTransfer>,
    pub issues: VecDeque<ActiveTransfer>,
    samples: HashMap<String, (u64, Instant)>,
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
        self.active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Hashing
                        | TransferPhase::Uploading
                        | TransferPhase::Downloading
                        | TransferPhase::Paused
                )
            })
            .collect()
    }

    pub fn queued_items(&self) -> Vec<&ActiveTransfer> {
        self.active
            .iter()
            .filter(|t| t.phase == TransferPhase::Queued)
            .collect()
    }

    pub fn total_speed_bps(&self) -> u64 {
        self.active
            .iter()
            .filter(|t| {
                matches!(
                    t.phase,
                    TransferPhase::Hashing | TransferPhase::Uploading | TransferPhase::Downloading
                )
            })
            .map(|t| t.speed_bps)
            .sum()
    }

    pub fn overall_pct(&self) -> Option<u8> {
        let mut done = 0_u64;
        let mut total = 0_u64;
        for t in self.in_progress_items() {
            done = done.saturating_add(t.bytes_done);
            total = total.saturating_add(t.bytes_total);
        }
        (total > 0).then(|| ((done.saturating_mul(100)) / total).min(100) as u8)
    }

    pub fn total_bytes_summary(&self) -> (u64, u64) {
        self.active.iter().fold((0_u64, 0_u64), |(d, t), item| {
            (
                d.saturating_add(item.bytes_done),
                t.saturating_add(item.bytes_total),
            )
        })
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

    pub fn record_progress(&mut self, mut item: ActiveTransfer, now: Instant) {
        let phase_changed = self
            .active
            .iter()
            .find(|x| x.id == item.id)
            .is_some_and(|x| x.phase != item.phase);
        if phase_changed {
            // Reset EWMA baseline on Hashing -> Uploading so speed reflects network bytes only.
            self.samples.remove(&item.id);
        }
        let mut update_sample = true;
        if let Some((prev_bytes, prev_at)) = self.samples.get(&item.id) {
            let dt = now.saturating_duration_since(*prev_at).as_secs_f64();
            if dt >= 0.05 && item.bytes_done >= *prev_bytes {
                let inst = ((item.bytes_done - *prev_bytes) as f64 / dt) as u64;
                let prev_speed = self
                    .active
                    .iter()
                    .find(|x| x.id == item.id)
                    .map_or(inst, |x| x.speed_bps);
                // Smooth throughput with 0.35 EWMA so MB/s and ETA stay calm to read.
                item.speed_bps = ((prev_speed as f64 * 0.65) + (inst as f64 * 0.35)) as u64;
                if item.speed_bps > 0 && item.bytes_total > item.bytes_done {
                    item.eta_secs = Some((item.bytes_total - item.bytes_done) / item.speed_bps);
                }
            } else if dt < 0.05 {
                // Keep prior sample anchor so rapid <50ms ticks accumulate into a valid dt window.
                update_sample = false;
            }
        }
        if update_sample {
            self.samples.insert(item.id.clone(), (item.bytes_done, now));
        }
        if let Some(existing) = self.active.iter_mut().find(|x| x.id == item.id) {
            if !phase_changed && item.speed_bps == 0 && existing.speed_bps > 0 {
                item.speed_bps = existing.speed_bps;
                item.eta_secs = existing.eta_secs;
            }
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
        self.samples.remove(id);
        if let Some(pos) = self.active.iter().position(|x| x.id == id) {
            let mut done = self.active.remove(pos);
            done.phase = TransferPhase::Completed;
            done.bytes_done = done.bytes_total;
            done.eta_secs = Some(0);
            self.completed.push_front(done);
            while self.completed.len() > MAX_COMPLETED_HISTORY {
                self.completed.pop_back();
            }
        }
    }

    pub fn mark_issue(&mut self, mut item: ActiveTransfer) {
        self.samples.remove(&item.id);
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
        if let Some(item) = self.active.iter_mut().find(|x| x.id == id) {
            item.phase = match item.phase {
                TransferPhase::Paused => match item.direction {
                    TransferDirection::Upload => TransferPhase::Uploading,
                    TransferDirection::Download => TransferPhase::Downloading,
                },
                TransferPhase::Uploading | TransferPhase::Downloading | TransferPhase::Hashing => {
                    TransferPhase::Paused
                }
                other => other,
            };
        }
    }

    pub fn cancel_item(&mut self, id: &str) {
        self.samples.remove(id);
        self.active.retain(|x| x.id != id);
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
            self.samples.remove(&id);
        }
        self.active.retain(|t| t.binding_id != binding_id);
    }
}

/// Formats seconds into compact calm ETA copy (`~1m 08s left`, `~42s left`).
pub fn format_eta(secs: Option<u64>) -> String {
    match secs {
        None => "calculating…".to_owned(),
        Some(0) => "almost done".to_owned(),
        Some(s) if s < 60 => format!("~{s}s left"),
        Some(s) if s < 3600 => format!("~{}m {:02}s left", s / 60, s % 60),
        Some(s) => format!("~{}h {:02}m left", s / 3600, (s % 3600) / 60),
    }
}

/// Formats throughput in calm `MB/s` or `KB/s` units.
pub fn format_speed(bps: u64) -> String {
    if bps >= 1_048_576 {
        format!("{:.1} MB/s", bps as f64 / 1_048_576.0)
    } else if bps >= 1024 {
        format!("{:.0} KB/s", bps as f64 / 1024.0)
    } else if bps > 0 {
        format!("{bps} B/s")
    } else {
        "0 KB/s".to_owned()
    }
}
