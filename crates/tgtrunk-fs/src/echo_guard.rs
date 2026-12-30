use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tgtrunk_model::{RelPath, Sha256Hex};

const DEFAULT_ECHO_TTL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
struct EchoEntry {
    expected_sha256: Sha256Hex,
    in_flight: bool,
    finished_at: Option<Instant>,
}

/// Suppresses filesystem watcher echo events caused by our own download commits and evictions.
#[derive(Debug)]
pub struct EchoGuard {
    entries: Mutex<HashMap<RelPath, EchoEntry>>,
    evicting: Mutex<HashMap<RelPath, Instant>>,
    ttl: Duration,
}

impl Default for EchoGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl EchoGuard {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_ECHO_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            evicting: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    /// Marks `path` as evicted locally so watcher `Remove` events never trigger remote deletes.
    pub fn mark_evicting(&self, path: &RelPath) {
        let mut guard = self
            .evicting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(path.clone(), Instant::now());
    }

    /// Returns `true` when `path` was recently evicted locally within the suppression TTL.
    pub fn is_evicting(&self, path: &RelPath) -> bool {
        let mut guard = self
            .evicting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        guard.retain(|_, ts| now.saturating_duration_since(*ts) <= self.ttl);
        guard.contains_key(path)
    }

    /// Marks `path` as actively being written with `expected_sha256`.
    pub fn mark_in_flight(&self, path: &RelPath, expected_sha256: Sha256Hex) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
            path.clone(),
            EchoEntry {
                expected_sha256,
                in_flight: true,
                finished_at: None,
            },
        );
    }

    /// Transitions `path` from in-flight to recently committed so asynchronous watcher events are suppressed.
    pub fn finish(&self, path: &RelPath) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get_mut(path) {
            entry.in_flight = false;
            entry.finished_at = Some(Instant::now());
        }
    }

    /// Clears `path` if a commit aborted before modifying the destination.
    pub fn cancel(&self, path: &RelPath) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(path);
    }

    /// Returns `true` if `path` has an unexpired or in-flight echo-suppression entry.
    pub fn has_active_entry(&self, path: &RelPath) -> bool {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_expired(&mut guard, self.ttl);
        guard.contains_key(path)
    }

    /// Returns `true` when `current_sha256` matches a recent or in-flight commit for `path`.
    pub fn should_suppress(&self, path: &RelPath, current_sha256: &Sha256Hex) -> bool {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_expired(&mut guard, self.ttl);

        match guard.get(path) {
            Some(entry) if &entry.expected_sha256 == current_sha256 => true,
            Some(entry) => {
                // Keep active in-flight entries so a pre-persist check on the old file doesn't disable echo suppression.
                if !entry.in_flight {
                    guard.remove(path);
                }
                false
            }
            None => false,
        }
    }
}

fn prune_expired(entries: &mut HashMap<RelPath, EchoEntry>, ttl: Duration) {
    let now = Instant::now();
    entries.retain(|_, entry| {
        entry.in_flight
            || entry
                .finished_at
                .is_some_and(|ts| now.saturating_duration_since(ts) <= ttl)
    });
}
