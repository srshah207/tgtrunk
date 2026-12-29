//! Pure `M3.5b` write-back temp filter, safe-save coalescer, pacing constants, and FloodWait scheduler.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tgtrunk_model::{
    BindingId, ChannelId, DeviceId, MOUNT_MARKER_FILE, NodeId, RelPath, TgTrunkError,
};
use tgtrunk_sync::{MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM, conflict_path};

/// Safety margin kept free beyond transfer footprint so SQLite WAL checkpoints never hit `SQLITE_FULL`.
pub const DISK_SPACE_MARGIN_BYTES: u64 = 256 * 1024 * 1024;
/// Minimum interval between `DaemonEvent::TransferProgress` emissions (`<= 4 Hz`).
pub const PROGRESS_THROTTLE_INTERVAL: Duration = Duration::from_millis(250);
/// Quiet window before committing a mount edit or delete (coalesces Word/VS Code rename swaps).
pub const WRITEBACK_DEBOUNCE: Duration = Duration::from_millis(2500);
/// Global concurrent upload cap preventing burst `420 FLOOD_WAIT` errors.
pub const MAX_GLOBAL_UPLOADS: usize = 2;
/// Minimum spacing between Telegram channel message posts per channel lane.
pub const CHANNEL_POST_SPACING: Duration = Duration::from_millis(2000);
/// Number of uploaded files triggering a batched `delta-*.loro` commit.
pub const MAX_BATCH_FILES: usize = 15;
/// Quiet window triggering a batched `delta-*.loro` commit when fewer than `MAX_BATCH_FILES` uploaded.
pub const BATCH_QUIET_WINDOW: Duration = Duration::from_secs(5);

/// Returns `true` for OS/editor temp, lock, and mount metadata files that must never enter `DirtyLocal`.
pub fn is_ignored_temp_or_lock_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    let Some(&file_name) = segments.last() else {
        return true;
    };
    let lower = file_name.to_ascii_lowercase();
    if lower.starts_with("~$")
        || lower == ".ds_store"
        || lower == "thumbs.db"
        || lower == "desktop.ini"
        || lower == MOUNT_MARKER_FILE
        || lower.ends_with(".tmp")
        || lower.ends_with(".part")
        || lower.ends_with(".crdownload")
        || lower.ends_with(".swp")
        || lower.ends_with(".swx")
    {
        return true;
    }
    segments.iter().any(|s| s.eq_ignore_ascii_case(".git")) && lower.ends_with(".lock")
}

/// Enforces Telegram's exact MTProto upload ceiling (`2,000 MiB` free / `4,000 MiB` Premium).
pub fn check_writeback_size_limit(size_bytes: u64, is_premium: bool) -> Result<(), TgTrunkError> {
    let limit = if is_premium {
        MAX_FILE_BYTES_PREMIUM
    } else {
        MAX_FILE_BYTES_FREE
    };
    if size_bytes > limit {
        let label = if is_premium { "4000 MiB" } else { "2000 MiB" };
        return Err(TgTrunkError::InvalidState(format!(
            "file exceeds Telegram {label} upload limit ({size_bytes} bytes)"
        )));
    }
    Ok(())
}

/// Returns `true` for terminal Telegram size rejections that must never retry in `transfer_queue`.
pub fn is_file_too_big_error(error_msg: &str) -> bool {
    let upper = error_msg.to_ascii_uppercase();
    upper.contains("FILE_TOO_BIG") || upper.contains("UPLOAD LIMIT")
}

/// Enforces `available_bytes >= needed_bytes + DISK_SPACE_MARGIN_BYTES` before large transfers.
pub fn check_free_disk_space(available_bytes: u64, needed_bytes: u64) -> Result<(), TgTrunkError> {
    let required = needed_bytes.saturating_add(DISK_SPACE_MARGIN_BYTES);
    if available_bytes < required {
        return Err(TgTrunkError::InvalidState(format!(
            "insufficient free disk space: need {required} bytes (including 256 MiB margin), have {available_bytes}"
        )));
    }
    Ok(())
}

/// Returns `true` for transient Windows sharing/lock errors while an app is still writing a file.
pub fn is_sharing_violation_os_error(raw_os_error: Option<i32>) -> bool {
    matches!(raw_os_error, Some(32 | 33))
}

/// Computes a non-clobbering conflict path when a peer edited the same file before `DirtyLocal` flushed.
pub fn mount_conflict_rel_path(
    rel_path: &RelPath,
    device_id: &DeviceId,
    unix_secs: i64,
) -> RelPath {
    conflict_path(rel_path, device_id, unix_secs)
}

/// Outcome emitted when [`WritebackCoalescer::drain_ready_checked`] flushes expired paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritebackFlushOutcome {
    pub actions: Vec<WritebackAction>,
    pub blocked_mass_deletes: Vec<BlockedDeleteBatch>,
}

/// Cumulative delete batch held back by the `>= 2 && > 50%` Mass-Delete Guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedDeleteBatch {
    pub binding_id: BindingId,
    pub baseline_synced_count: usize,
    pub deletes: Vec<(NodeId, RelPath)>,
}

/// Throttles per-transfer progress notifications to `<= 4 Hz` while always forwarding start/end edges.
#[derive(Debug)]
pub struct TransferProgressThrottler {
    interval: Duration,
    last_emit: HashMap<(BindingId, RelPath), Instant>,
    started_at: HashMap<(BindingId, RelPath), Instant>,
}

impl Default for TransferProgressThrottler {
    fn default() -> Self {
        Self::new(PROGRESS_THROTTLE_INTERVAL)
    }
}

impl TransferProgressThrottler {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_emit: HashMap::new(),
            started_at: HashMap::new(),
        }
    }

    /// Returns `Some(bytes_per_sec)` when an event should emit (edge or elapsed >= interval).
    pub fn should_emit(
        &mut self,
        binding_id: BindingId,
        rel_path: &RelPath,
        done_bytes: u64,
        total_bytes: u64,
        force: bool,
        now: Instant,
    ) -> Option<u64> {
        let key = (binding_id, rel_path.clone());
        let is_complete = total_bytes > 0 && done_bytes >= total_bytes;
        let is_first = !self.started_at.contains_key(&key);
        let due = force
            || is_first
            || is_complete
            || self
                .last_emit
                .get(&key)
                .is_none_or(|prev| now.saturating_duration_since(*prev) >= self.interval);
        if !due {
            return None;
        }
        let start = *self.started_at.entry(key.clone()).or_insert(now);
        self.last_emit.insert(key.clone(), now);
        let elapsed_ms = now.saturating_duration_since(start).as_millis();
        let bps = if elapsed_ms == 0 {
            0
        } else {
            done_bytes.saturating_mul(1000) / u64::try_from(elapsed_ms).unwrap_or(u64::MAX).max(1)
        };
        if is_complete || force {
            self.last_emit.remove(&key);
            self.started_at.remove(&key);
        }
        Some(bps)
    }
}

/// Extracts wait duration in seconds from `420 FLOOD_WAIT_X` or `FLOOD_PREMIUM_WAIT_X`.
pub fn parse_flood_wait_secs(error_msg: &str) -> Option<u64> {
    let upper = error_msg.to_ascii_uppercase();
    for marker in ["FLOOD_PREMIUM_WAIT_", "FLOOD_WAIT_", "FLOOD_WAIT "] {
        if let Some(idx) = upper.find(marker) {
            let digits: String = upper[idx + marker.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(secs) = digits.parse::<u64>() {
                return Some(secs);
            }
        }
    }
    None
}

/// Computes durable retry unix timestamp `now + wait_secs + clamp(jitter, 1..=5)`.
pub fn compute_flood_retry_at(now_unix: i64, wait_secs: u64, jitter_secs: u64) -> i64 {
    let jitter = jitter_secs.clamp(1, 5);
    let delta = i64::try_from(wait_secs.saturating_add(jitter)).unwrap_or(i64::MAX);
    now_unix.saturating_add(delta)
}

/// Returns `true` when batched `delta-*.loro` metadata should flush to Telegram.
pub fn should_flush_delta_batch(uploaded_count: usize, elapsed_since_first: Duration) -> bool {
    uploaded_count > 0
        && (uploaded_count >= MAX_BATCH_FILES || elapsed_since_first >= BATCH_QUIET_WINDOW)
}

/// Raw filesystem/CFAPI event fed into [`WritebackCoalescer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WritebackInput {
    Upsert {
        binding_id: BindingId,
        rel_path: RelPath,
    },
    Delete {
        binding_id: BindingId,
        node_id: NodeId,
        rel_path: RelPath,
    },
}

/// Coalesced write-back action emitted once the quiet window elapses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WritebackAction {
    UploadNew {
        binding_id: BindingId,
        rel_path: RelPath,
    },
    UploadEdit {
        binding_id: BindingId,
        node_id: NodeId,
        rel_path: RelPath,
    },
    Delete {
        binding_id: BindingId,
        node_id: NodeId,
        rel_path: RelPath,
    },
}

struct PendingEntry {
    action: WritebackAction,
    deadline: Instant,
}

/// Per-path debouncer that collapses Word/VS Code `delete(P) + create(P)` swaps into `UploadEdit`
/// and evaluates the cumulative `>= 2 && > 50%` Mass-Delete Guard per binding at flush time.
pub struct WritebackCoalescer {
    debounce: Duration,
    pending: HashMap<(BindingId, RelPath), PendingEntry>,
    delete_baselines: HashMap<BindingId, usize>,
}

impl WritebackCoalescer {
    pub fn new(debounce: Duration) -> Self {
        Self {
            debounce,
            pending: HashMap::new(),
            delete_baselines: HashMap::new(),
        }
    }

    /// Captures the pre-batch `synced_count` when the first delete enters the quiet window.
    pub fn push_delete_with_baseline(
        &mut self,
        binding_id: BindingId,
        node_id: NodeId,
        rel_path: RelPath,
        baseline_synced_count: usize,
        now: Instant,
    ) {
        if is_ignored_temp_or_lock_path(rel_path.as_str()) {
            return;
        }
        self.delete_baselines
            .entry(binding_id)
            .or_insert(baseline_synced_count);
        self.push(
            WritebackInput::Delete {
                binding_id,
                node_id,
                rel_path,
            },
            now,
        );
    }

    pub fn push(&mut self, input: WritebackInput, now: Instant) {
        let deadline = now + self.debounce;
        match input {
            WritebackInput::Upsert {
                binding_id,
                rel_path,
            } => {
                if is_ignored_temp_or_lock_path(rel_path.as_str()) {
                    return;
                }
                let key = (binding_id, rel_path.clone());
                let action = match self.pending.get(&key).map(|p| &p.action) {
                    // Collapse safe-save rename swap into an in-place edit preserving NodeId.
                    Some(WritebackAction::Delete { node_id, .. })
                    | Some(WritebackAction::UploadEdit { node_id, .. }) => {
                        WritebackAction::UploadEdit {
                            binding_id,
                            node_id: *node_id,
                            rel_path,
                        }
                    }
                    _ => WritebackAction::UploadNew {
                        binding_id,
                        rel_path,
                    },
                };
                self.pending.insert(key, PendingEntry { action, deadline });
            }
            WritebackInput::Delete {
                binding_id,
                node_id,
                rel_path,
            } => {
                if is_ignored_temp_or_lock_path(rel_path.as_str()) {
                    return;
                }
                let key = (binding_id, rel_path.clone());
                self.pending.insert(
                    key,
                    PendingEntry {
                        action: WritebackAction::Delete {
                            binding_id,
                            node_id,
                            rel_path,
                        },
                        deadline,
                    },
                );
            }
        }
    }

    pub fn drain_ready(&mut self, now: Instant) -> Vec<WritebackAction> {
        let ready_keys: Vec<(BindingId, RelPath)> = self
            .pending
            .iter()
            .filter(|(_, entry)| entry.deadline <= now)
            .map(|(k, _)| k.clone())
            .collect();
        ready_keys
            .into_iter()
            .filter_map(|key| self.pending.remove(&key).map(|entry| entry.action))
            .collect()
    }

    /// Flushes expired items and blocks any binding whose cumulative deletes trip `>= 2 && > 50%`.
    pub fn drain_ready_checked(&mut self, now: Instant) -> WritebackFlushOutcome {
        let mut actions = Vec::new();
        let mut deletes_by_binding: HashMap<BindingId, Vec<(NodeId, RelPath)>> = HashMap::new();
        for action in self.drain_ready(now) {
            match action {
                WritebackAction::Delete {
                    binding_id,
                    node_id,
                    rel_path,
                } => {
                    deletes_by_binding
                        .entry(binding_id)
                        .or_default()
                        .push((node_id, rel_path));
                }
                other => actions.push(other),
            }
        }

        let mut blocked_mass_deletes = Vec::new();
        for (binding_id, deletes) in deletes_by_binding {
            let still_pending_deletes = self.pending.values().any(|entry| {
                matches!(entry.action, WritebackAction::Delete { binding_id: b, .. } if b == binding_id)
            });
            let baseline = if still_pending_deletes {
                self.delete_baselines
                    .get(&binding_id)
                    .copied()
                    .unwrap_or(deletes.len())
            } else {
                self.delete_baselines
                    .remove(&binding_id)
                    .unwrap_or(deletes.len())
            };
            if deletes.len() >= 2 && deletes.len().saturating_mul(2) > baseline {
                blocked_mass_deletes.push(BlockedDeleteBatch {
                    binding_id,
                    baseline_synced_count: baseline,
                    deletes,
                });
            } else {
                for (node_id, rel_path) in deletes {
                    actions.push(WritebackAction::Delete {
                        binding_id,
                        node_id,
                        rel_path,
                    });
                }
            }
        }

        WritebackFlushOutcome {
            actions,
            blocked_mass_deletes,
        }
    }
}

/// Tracks per-channel `FLOOD_WAIT` cooldown deadlines without blocking unrelated channels.
#[derive(Debug, Default)]
pub struct FloodWaitScheduler {
    paused_until: HashMap<ChannelId, i64>,
}

impl FloodWaitScheduler {
    pub fn record_flood_wait(
        &mut self,
        channel_id: ChannelId,
        now_unix: i64,
        wait_secs: u64,
        jitter_secs: u64,
    ) -> i64 {
        let until = compute_flood_retry_at(now_unix, wait_secs, jitter_secs);
        let slot = self.paused_until.entry(channel_id).or_insert(until);
        if until > *slot {
            *slot = until;
        }
        *slot
    }

    pub fn can_write(&mut self, channel_id: ChannelId, now_unix: i64) -> bool {
        self.remaining_secs(channel_id, now_unix).is_none()
    }

    pub fn remaining_secs(&mut self, channel_id: ChannelId, now_unix: i64) -> Option<u64> {
        let &until = self.paused_until.get(&channel_id)?;
        if now_unix >= until {
            self.paused_until.remove(&channel_id);
            return None;
        }
        u64::try_from(until - now_unix).ok()
    }

    pub fn max_remaining_secs(&mut self, now_unix: i64) -> Option<u64> {
        let ids: Vec<ChannelId> = self.paused_until.keys().copied().collect();
        ids.into_iter()
            .filter_map(|id| self.remaining_secs(id, now_unix))
            .max()
    }
}
