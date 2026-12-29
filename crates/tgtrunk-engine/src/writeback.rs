//! Pure `M3.5b` write-back temp filter, safe-save coalescer, pacing constants, and FloodWait scheduler.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tgtrunk_model::{BindingId, ChannelId, MOUNT_MARKER_FILE, NodeId, RelPath, TgTrunkError};
use tgtrunk_sync::{MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM};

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

/// Enforces Telegram's pre-flight upload size ceiling (`2 GiB` free / `4 GiB` Premium).
pub fn check_writeback_size_limit(size_bytes: u64, is_premium: bool) -> Result<(), TgTrunkError> {
    let limit = if is_premium {
        MAX_FILE_BYTES_PREMIUM
    } else {
        MAX_FILE_BYTES_FREE
    };
    if size_bytes > limit {
        let label = if is_premium { "4 GiB" } else { "2 GiB" };
        return Err(TgTrunkError::InvalidState(format!(
            "file exceeds Telegram {label} upload limit ({size_bytes} bytes)"
        )));
    }
    Ok(())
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

/// Per-path debouncer that collapses Word/VS Code `delete(P) + create(P)` swaps into `UploadEdit`.
pub struct WritebackCoalescer {
    debounce: Duration,
    pending: HashMap<(BindingId, RelPath), PendingEntry>,
}

impl WritebackCoalescer {
    pub fn new(debounce: Duration) -> Self {
        Self {
            debounce,
            pending: HashMap::new(),
        }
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
