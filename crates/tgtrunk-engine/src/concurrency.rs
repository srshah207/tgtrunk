//! GOAL: Telegram-safe dynamic concurrency cap shared across all bindings (`1..=4`, default `2`).
//! FLOW: `MultiBindingCoordinator` holds one `Arc<TransferConcurrencyLimiter>` -> engines call `acquire_for_key().await`.
//! INVARIANT: Effective limit is always clamped to `1..=4`; resumed uploads reserve slots so fresh files never starve them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tgtrunk_model::{PendingUploadInfo, strip_verbatim_prefix};
use tokio::sync::Notify;

pub const MIN_PARALLEL_TRANSFERS: usize = 1;
pub const DEFAULT_PARALLEL_TRANSFERS: usize = 2;
pub const MAX_PARALLEL_TRANSFERS: usize = 4;

/// Clamps any user or config value into the Telegram-safe `1..=4` range.
pub fn clamp_parallel_transfers(limit: usize) -> usize {
    limit.clamp(MIN_PARALLEL_TRANSFERS, MAX_PARALLEL_TRANSFERS)
}

/// Three coupled `1..=4` gates for the 2-stage pipeline:
/// Stage 1 (`hash`) -> Ready buffer (`ready`, max `N`) -> Stage 2 (`upload`).
#[derive(Clone)]
pub(crate) struct PipelineLimiters {
    pub(crate) hash: Arc<TransferConcurrencyLimiter>,
    pub(crate) ready: Arc<TransferConcurrencyLimiter>,
    pub(crate) upload: Arc<TransferConcurrencyLimiter>,
}

impl PipelineLimiters {
    pub(crate) fn new(initial: usize) -> Self {
        let clamped = clamp_parallel_transfers(initial);
        Self {
            hash: Arc::new(TransferConcurrencyLimiter::new(clamped)),
            ready: Arc::new(TransferConcurrencyLimiter::new(clamped)),
            upload: Arc::new(TransferConcurrencyLimiter::new(clamped)),
        }
    }

    pub(crate) fn limit(&self) -> usize {
        self.upload.limit()
    }

    /// Updates hash, ready-buffer, and upload caps together so live setting changes stay aligned.
    pub(crate) fn set_limit(&self, next: usize) -> usize {
        let clamped = clamp_parallel_transfers(next);
        let _ = self.hash.set_limit(clamped);
        let _ = self.ready.set_limit(clamped);
        self.upload.set_limit(clamped)
    }
}

/// Groups pending uploads by normalized local path, keeping the highest `uploaded_bytes`.
pub(crate) fn pending_bytes_by_path(items: Vec<PendingUploadInfo>) -> HashMap<String, u64> {
    items
        .into_iter()
        .filter(|p| !p.local_path.as_os_str().is_empty())
        .fold(HashMap::new(), |mut acc, p| {
            let key = normalized_local_path_key(&p.local_path);
            acc.entry(key)
                .and_modify(|prev: &mut u64| *prev = (*prev).max(p.uploaded_bytes))
                .or_insert(p.uploaded_bytes);
            acc
        })
}

/// Normalizes a local filesystem path into a stable cross-call key for resume matching.
pub(crate) fn normalized_local_path_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let stripped = strip_verbatim_prefix(abs);
    let raw = stripped.to_string_lossy();
    #[cfg(target_os = "windows")]
    {
        raw.replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        raw.trim_end_matches('/').to_owned()
    }
}

#[derive(Default)]
struct LimiterState {
    active: usize,
    reserved: HashSet<String>,
    priority_waiters: usize,
}

/// Shared async gate bounding concurrent uploads/downloads across every folder link.
pub struct TransferConcurrencyLimiter {
    limit: AtomicUsize,
    state: Mutex<LimiterState>,
    notify: Notify,
}

impl TransferConcurrencyLimiter {
    pub fn new(initial: usize) -> Self {
        Self {
            limit: AtomicUsize::new(clamp_parallel_transfers(initial)),
            state: Mutex::new(LimiterState::default()),
            notify: Notify::new(),
        }
    }

    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Acquire)
    }

    /// Updates the live concurrency limit (clamped `1..=4`) and wakes waiting transfers.
    pub fn set_limit(&self, next: usize) -> usize {
        let clamped = clamp_parallel_transfers(next);
        self.limit.store(clamped, Ordering::Release);
        self.notify.notify_waiters();
        clamped
    }

    /// Reserves a slot for an already-resuming upload path until claimed or dropped.
    pub fn reserve_resumed(self: &Arc<Self>, key: impl Into<String>) -> ResumeReservationGuard {
        let key = key.into();
        if let Ok(mut state) = self.state.lock() {
            state.reserved.insert(key.clone());
        }
        ResumeReservationGuard {
            limiter: Arc::clone(self),
            key,
        }
    }

    /// Waits until an active slot is free under the current live limit.
    pub async fn acquire(&self) -> TransferPermit<'_> {
        self.acquire_for_key(None).await
    }

    /// Waits for a slot, letting priority waiters (downloads) jump ahead of queued uploads.
    pub async fn acquire_priority(&self) -> TransferPermit<'_> {
        if let Ok(mut state) = self.state.lock() {
            state.priority_waiters += 1;
        }
        let mut guard = PriorityWaiterGuard {
            limiter: self,
            active: true,
        };
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Ok(mut state) = self.state.lock() {
                let limit = self.limit();
                // Priority waiters ignore sibling resume reservations so downloads never starve.
                if state.active < limit {
                    state.priority_waiters = state.priority_waiters.saturating_sub(1);
                    state.active += 1;
                    // Disarm before releasing `state` so `Drop` never re-locks on the same thread.
                    guard.active = false;
                    return TransferPermit { limiter: self };
                }
            }
            notified.await;
        }
    }

    /// Waits for a slot, letting keys reserved for resumed uploads bypass fresh-upload holdbacks.
    pub async fn acquire_for_key(&self, resume_key: Option<&str>) -> TransferPermit<'_> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register waiter before inspecting `state` so a concurrent drop cannot lose the wakeup.
            notified.as_mut().enable();
            if let Ok(mut state) = self.state.lock() {
                let limit = self.limit();
                let is_reserved = resume_key.is_some_and(|k| state.reserved.contains(k));
                let reserved_slots = state.reserved.len().min(limit);
                let can_enter = if is_reserved {
                    state.active < limit
                } else {
                    state.priority_waiters == 0 && state.active + reserved_slots < limit
                };
                if can_enter {
                    if let Some(k) = resume_key {
                        state.reserved.remove(k);
                    }
                    state.active += 1;
                    return TransferPermit { limiter: self };
                }
            }
            notified.await;
        }
    }
}

struct PriorityWaiterGuard<'a> {
    limiter: &'a TransferConcurrencyLimiter,
    active: bool,
}

impl Drop for PriorityWaiterGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut state) = self.limiter.state.lock() {
            state.priority_waiters = state.priority_waiters.saturating_sub(1);
        }
        self.limiter.notify.notify_waiters();
    }
}

/// Releases an unclaimed resume reservation on drop so errors/skips never stall fresh uploads.
pub struct ResumeReservationGuard {
    limiter: Arc<TransferConcurrencyLimiter>,
    key: String,
}

impl Drop for ResumeReservationGuard {
    fn drop(&mut self) {
        let removed = self
            .limiter
            .state
            .lock()
            .is_ok_and(|mut state| state.reserved.remove(&self.key));
        if removed {
            self.limiter.notify.notify_waiters();
        }
    }
}

pub struct TransferPermit<'a> {
    limiter: &'a TransferConcurrencyLimiter,
}

impl Drop for TransferPermit<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.limiter.state.lock() {
            state.active = state.active.saturating_sub(1);
        }
        self.limiter.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn resumed_reservations_block_fresh_until_claimed_or_dropped() {
        let limiter = Arc::new(TransferConcurrencyLimiter::new(2));
        let guard_a = limiter.reserve_resumed("java2");
        let guard_b = limiter.reserve_resumed("dsa2");

        // Fresh transfer must wait while both slots are reserved by resuming uploads.
        let lim_fresh = Arc::clone(&limiter);
        let fresh_task = tokio::spawn(async move {
            let _permit = lim_fresh.acquire_for_key(Some("dsa1")).await;
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            !fresh_task.is_finished(),
            "fresh must not steal reserved slot"
        );

        // Claiming both resumed slots succeeds immediately; dropping one releases fresh.
        let p_a = limiter.acquire_for_key(Some("java2")).await;
        let p_b = limiter.acquire_for_key(Some("dsa2")).await;
        drop(guard_a);
        drop(guard_b);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !fresh_task.is_finished(),
            "fresh must wait while active == 2"
        );

        drop(p_a);
        tokio::time::timeout(Duration::from_millis(200), fresh_task)
            .await
            .expect("fresh must run once a slot frees")
            .expect("join ok");
        drop(p_b);

        // Unclaimed reservation dropped without acquiring must not leak slots.
        let leaked = limiter.reserve_resumed("ghost");
        drop(leaked);
        let _p1 = tokio::time::timeout(
            Duration::from_millis(100),
            limiter.acquire_for_key(Some("x1")),
        )
        .await
        .expect("slot 1 available");
        let _p2 = tokio::time::timeout(
            Duration::from_millis(100),
            limiter.acquire_for_key(Some("x2")),
        )
        .await
        .expect("slot 2 available");
    }

    #[tokio::test]
    async fn priority_acquire_jumps_ahead_of_queued_normal_transfer() {
        let limiter = Arc::new(TransferConcurrencyLimiter::new(1));
        let held = limiter.acquire().await;
        let order = Arc::new(Mutex::new(Vec::new()));

        let l1 = Arc::clone(&limiter);
        let o1 = Arc::clone(&order);
        let normal = tokio::spawn(async move {
            let _p = l1.acquire().await;
            o1.lock().expect("lock").push("upload");
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let l2 = Arc::clone(&limiter);
        let o2 = Arc::clone(&order);
        let prio = tokio::spawn(async move {
            let _p = l2.acquire_priority().await;
            o2.lock().expect("lock").push("download");
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        drop(held);
        prio.await.expect("prio");
        normal.await.expect("normal");
        assert_eq!(*order.lock().expect("lock"), vec!["download", "upload"]);
    }

    #[tokio::test]
    async fn priority_acquire_is_not_starved_by_resume_reservations() {
        let limiter = Arc::new(TransferConcurrencyLimiter::new(2));
        let _res_a = limiter.reserve_resumed("resumed-a");
        let _res_b = limiter.reserve_resumed("resumed-b");

        // Zero active transfers: priority download must not block behind sibling reservations.
        let _permit = tokio::time::timeout(Duration::from_millis(100), limiter.acquire_priority())
            .await
            .expect("priority acquire must not starve behind resume reservations");
    }
}
