//! GOAL: Telegram-safe dynamic concurrency cap shared across all bindings (`1..=4`, default `2`).
//! FLOW: `MultiBindingCoordinator` holds one `Arc<TransferConcurrencyLimiter>` -> engines call `acquire().await`.
//! INVARIANT: Effective limit is always clamped to `1..=4` so uploads never exceed Telegram safe limits.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::Notify;

pub const MIN_PARALLEL_TRANSFERS: usize = 1;
pub const DEFAULT_PARALLEL_TRANSFERS: usize = 2;
pub const MAX_PARALLEL_TRANSFERS: usize = 4;

/// Clamps any user or config value into the Telegram-safe `1..=4` range.
pub fn clamp_parallel_transfers(limit: usize) -> usize {
    limit.clamp(MIN_PARALLEL_TRANSFERS, MAX_PARALLEL_TRANSFERS)
}

/// Shared async gate bounding concurrent uploads/downloads across every folder link.
pub struct TransferConcurrencyLimiter {
    limit: AtomicUsize,
    active: Mutex<usize>,
    notify: Notify,
}

impl TransferConcurrencyLimiter {
    pub fn new(initial: usize) -> Self {
        Self {
            limit: AtomicUsize::new(clamp_parallel_transfers(initial)),
            active: Mutex::new(0),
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

    /// Waits until an active slot is free under the current live limit.
    pub async fn acquire(&self) -> TransferPermit<'_> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register waiter before inspecting `active` so a concurrent drop cannot lose the wakeup.
            notified.as_mut().enable();
            if let Ok(mut active) = self.active.lock()
                && *active < self.limit()
            {
                *active += 1;
                return TransferPermit { limiter: self };
            }
            notified.await;
        }
    }
}

pub struct TransferPermit<'a> {
    limiter: &'a TransferConcurrencyLimiter,
}

impl Drop for TransferPermit<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.limiter.active.lock() {
            *active = active.saturating_sub(1);
        }
        self.limiter.notify.notify_waiters();
    }
}
