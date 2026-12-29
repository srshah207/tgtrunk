//! Serialized per-`file_id` partial-range hydration broker over `RangeFetcher` (`tdlib/td#3017`).

use std::collections::HashMap;
use std::fs::File;
use std::future::Future;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tgtrunk_model::{ChannelId, MessageId, TgTrunkError};
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio_util::sync::CancellationToken;

/// Default TDLib prefetch window (4 MiB) so sequential 256 KiB reads reuse sparse bytes.
pub const PREFETCH_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
/// Default global concurrent hydration cap to prevent thumbnailer `FLOOD_WAIT` storms.
pub const MAX_CONCURRENT_HYDRATIONS: usize = 2;
/// Default LRU budget for TDLib `files_directory` cache (2 GiB).
pub const DEFAULT_HYDRATION_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Inactivity/stall timeout (resets whenever `downloaded_prefix_size` advances).
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Safety fallback wakeup tick in case an `Update::File` raced `download_file`.
pub const DOWNLOAD_POLL_FALLBACK: Duration = Duration::from_secs(1);
const ALIGN_BYTES: u64 = 4096;

/// Metadata required to fetch one byte range from Telegram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HydrationRequest {
    pub channel_id: ChannelId,
    pub msg_id: Option<MessageId>,
    pub remote_file_id: Option<String>,
    pub total_size: u64,
}

/// Abstract TDLib range-fetch port enabling offline unit testing without live sessions.
#[async_trait]
pub trait RangeFetcher: Send + Sync + 'static {
    async fn resolve_file_id(&self, remote_file_id: &str) -> Result<i32, TgTrunkError>;
    async fn refresh_file_id(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<String, TgTrunkError>;
    async fn download_range(
        &self,
        file_id: i32,
        offset: u64,
        limit: u64,
        cancel: CancellationToken,
    ) -> Result<PathBuf, TgTrunkError>;
    async fn delete_cached_file(&self, file_id: i32) -> Result<(), TgTrunkError>;
}

/// Shared per-`file_id` `Notify` registry woken by TDLib's `Update::File` receive loop.
#[derive(Clone, Default)]
pub struct FileNotifiers {
    map: Arc<StdMutex<HashMap<i32, Arc<Notify>>>>,
}

impl FileNotifiers {
    pub fn register(&self, file_id: i32) -> (Arc<Notify>, NotifierGuard) {
        let notify = self
            .map
            .lock()
            .ok()
            .map(|mut guard| Arc::clone(guard.entry(file_id).or_default()))
            .unwrap_or_else(|| Arc::new(Notify::new()));
        let guard = NotifierGuard {
            map: Arc::clone(&self.map),
            file_id,
        };
        (notify, guard)
    }

    pub fn signal(&self, file_id: i32) {
        if let Ok(guard) = self.map.lock()
            && let Some(notify) = guard.get(&file_id)
        {
            notify.notify_waiters();
        }
    }
}

/// Removes a `file_id` waiter entry automatically when a range download finishes or cancels.
pub struct NotifierGuard {
    map: Arc<StdMutex<HashMap<i32, Arc<Notify>>>>,
    file_id: i32,
}

impl Drop for NotifierGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock() {
            guard.remove(&self.file_id);
        }
    }
}

/// Waits on `notify` (with `fallback_tick`) until `poll()` covers `target_bytes` or stalls past `stall_timeout`.
pub async fn poll_range_until_covered<P, Fut>(
    target_bytes: u64,
    notify: Arc<Notify>,
    cancel: CancellationToken,
    stall_timeout: Duration,
    fallback_tick: Duration,
    mut poll: P,
) -> Result<(), TgTrunkError>
where
    P: FnMut() -> Fut,
    Fut: Future<Output = Result<(u64, bool), TgTrunkError>>,
{
    let mut best_prefix = 0_u64;
    let mut last_progress = Instant::now();
    loop {
        if cancel.is_cancelled() {
            return Err(TgTrunkError::Transport("download cancelled".to_owned()));
        }
        // Register waiter before polling so an Update::File racing poll() cannot lose the wakeup.
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let (prefix_size, completed) = poll().await?;
        if completed || prefix_size >= target_bytes {
            return Ok(());
        }
        if prefix_size > best_prefix {
            best_prefix = prefix_size;
            last_progress = Instant::now();
        } else if last_progress.elapsed() >= stall_timeout {
            return Err(TgTrunkError::Transport(
                "TDLib partial-range download stalled without progress".to_owned(),
            ));
        }

        let remaining_stall = stall_timeout.saturating_sub(last_progress.elapsed());
        let wait_dur = fallback_tick.min(remaining_stall);
        tokio::select! {
            () = cancel.cancelled() => {
                return Err(TgTrunkError::Transport("download cancelled".to_owned()));
            }
            () = &mut notified => {}
            () = tokio::time::sleep(wait_dur) => {}
        }
    }
}

/// Active reader lease preventing LRU eviction from deleting a cached `file_id` mid-read.
pub struct ReaderLease {
    cache: Arc<StdMutex<BrokerCache>>,
    file_id: i32,
}

impl Drop for ReaderLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.cache.lock()
            && let Some(count) = guard.in_flight_readers.get_mut(&self.file_id)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.in_flight_readers.remove(&self.file_id);
            }
        }
    }
}

struct CachedRange {
    start: u64,
    end: u64,
    local_path: PathBuf,
    approx_bytes: u64,
    last_used_seq: u64,
}

#[derive(Default)]
struct BrokerCache {
    next_seq: u64,
    file_locks: HashMap<i32, Arc<Mutex<()>>>,
    ranges: HashMap<i32, CachedRange>,
    /// Tracks active reader leases so LRU eviction never deletes a file mid-read.
    in_flight_readers: HashMap<i32, usize>,
    /// Remembers refreshed `file_id`s so subsequent chunks bypass expired `remote_file_id` hints.
    refreshed_files: HashMap<(ChannelId, MessageId), i32>,
}

/// Coordinates single-flight range downloads, `FILE_REFERENCE_EXPIRED` refreshes, and LRU cache eviction.
pub struct TdlibHydrationBroker<F: RangeFetcher + ?Sized> {
    fetcher: Arc<F>,
    global_slots: Arc<Semaphore>,
    max_cache_bytes: u64,
    cache: Arc<StdMutex<BrokerCache>>,
}

impl<F: RangeFetcher + ?Sized> TdlibHydrationBroker<F> {
    pub fn new(fetcher: Arc<F>, max_cache_bytes: u64) -> Self {
        Self {
            fetcher,
            global_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_HYDRATIONS)),
            max_cache_bytes,
            cache: Arc::new(StdMutex::new(BrokerCache::default())),
        }
    }

    /// Acquires a lease pinning `file_id` against LRU eviction until dropped.
    pub fn acquire_reader_lease(&self, file_id: i32) -> Result<ReaderLease, TgTrunkError> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("hydration broker lock poisoned".to_owned()))?;
        *guard.in_flight_readers.entry(file_id).or_insert(0) += 1;
        Ok(ReaderLease {
            cache: Arc::clone(&self.cache),
            file_id,
        })
    }

    /// Reads bytes at `offset` into `dst`, prefetching aligned 4 MiB windows with single-flight locking.
    pub async fn read_chunk(
        &self,
        req: &HydrationRequest,
        offset: u64,
        dst: &mut [u8],
        cancel: CancellationToken,
    ) -> Result<usize, TgTrunkError> {
        if req.total_size == 0 || req.msg_id.is_none() || offset >= req.total_size || dst.is_empty()
        {
            return Ok(0);
        }
        if cancel.is_cancelled() {
            return Err(TgTrunkError::Transport("hydration cancelled".to_owned()));
        }
        let remote_id = req
            .remote_file_id
            .clone()
            .ok_or_else(|| TgTrunkError::NotFound("cloud file has no remote_file_id".to_owned()))?;
        let want = usize::try_from((req.total_size - offset).min(dst.len() as u64)).unwrap_or(0);
        if want == 0 {
            return Ok(0);
        }

        let mut file_id = match self.cached_refreshed_file_id(req.channel_id, req.msg_id)? {
            Some(id) => id,
            None => self.fetcher.resolve_file_id(&remote_id).await?,
        };
        let mut refreshed = false;

        loop {
            let lease = self.acquire_reader_lease(file_id)?;
            if let Some(local_path) = self.cached_path_covering(file_id, offset, want as u64)? {
                let res = read_slice_from_file(&local_path, offset, &mut dst[..want]);
                drop(lease);
                return res;
            }
            drop(lease);

            let file_lock = self.file_lock_for(file_id)?;
            // Serialize per file_id first so concurrent range calls never supersede each other (tdlib/td#3017).
            let _single_flight = file_lock.lock().await;
            if cancel.is_cancelled() {
                return Err(TgTrunkError::Transport("hydration cancelled".to_owned()));
            }
            let lease = self.acquire_reader_lease(file_id)?;
            if let Some(local_path) = self.cached_path_covering(file_id, offset, want as u64)? {
                let res = read_slice_from_file(&local_path, offset, &mut dst[..want]);
                drop(lease);
                return res;
            }

            let _permit =
                self.global_slots.acquire().await.map_err(|_| {
                    TgTrunkError::Transport("hydration semaphore closed".to_owned())
                })?;
            let win_start = (offset / ALIGN_BYTES) * ALIGN_BYTES;
            let win_len = PREFETCH_WINDOW_BYTES
                .max((offset - win_start).saturating_add(want as u64))
                .min(req.total_size.saturating_sub(win_start));

            match self
                .fetcher
                .download_range(file_id, win_start, win_len, cancel.clone())
                .await
            {
                Ok(local_path) => {
                    let evict_ids = self.record_cached_range(
                        file_id,
                        win_start,
                        win_start.saturating_add(win_len),
                        local_path.clone(),
                        win_len,
                    )?;
                    drop(_permit);
                    drop(_single_flight);
                    let res = read_slice_from_file(&local_path, offset, &mut dst[..want]);
                    drop(lease);
                    for evict_id in evict_ids {
                        let _ = self.fetcher.delete_cached_file(evict_id).await;
                    }
                    return res;
                }
                Err(err) if !refreshed && is_expired_file_ref_error(&err) => {
                    drop(lease);
                    let Some(msg_id) = req.msg_id else {
                        return Err(err);
                    };
                    refreshed = true;
                    let new_remote = self.fetcher.refresh_file_id(req.channel_id, msg_id).await?;
                    file_id = self.fetcher.resolve_file_id(&new_remote).await?;
                    self.record_refreshed_file_id(req.channel_id, msg_id, file_id)?;
                }
                Err(err) => {
                    drop(lease);
                    return Err(err);
                }
            }
        }
    }

    fn cached_refreshed_file_id(
        &self,
        channel_id: ChannelId,
        msg_id: Option<MessageId>,
    ) -> Result<Option<i32>, TgTrunkError> {
        let Some(msg_id) = msg_id else {
            return Ok(None);
        };
        let guard = self
            .cache
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("hydration broker lock poisoned".to_owned()))?;
        Ok(guard.refreshed_files.get(&(channel_id, msg_id)).copied())
    }

    fn record_refreshed_file_id(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
        file_id: i32,
    ) -> Result<(), TgTrunkError> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("hydration broker lock poisoned".to_owned()))?;
        guard.refreshed_files.insert((channel_id, msg_id), file_id);
        Ok(())
    }

    fn file_lock_for(&self, file_id: i32) -> Result<Arc<Mutex<()>>, TgTrunkError> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("hydration broker lock poisoned".to_owned()))?;
        Ok(Arc::clone(
            guard
                .file_locks
                .entry(file_id)
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        ))
    }

    fn cached_path_covering(
        &self,
        file_id: i32,
        offset: u64,
        len: u64,
    ) -> Result<Option<PathBuf>, TgTrunkError> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("hydration broker lock poisoned".to_owned()))?;
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let seq = guard.next_seq;
        let end = offset.saturating_add(len);
        let Some(entry) = guard.ranges.get_mut(&file_id) else {
            return Ok(None);
        };
        if entry.start <= offset && entry.end >= end && entry.local_path.is_file() {
            entry.last_used_seq = seq;
            return Ok(Some(entry.local_path.clone()));
        }
        Ok(None)
    }

    fn record_cached_range(
        &self,
        file_id: i32,
        start: u64,
        end: u64,
        local_path: PathBuf,
        approx_bytes: u64,
    ) -> Result<Vec<i32>, TgTrunkError> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| TgTrunkError::InvalidState("hydration broker lock poisoned".to_owned()))?;
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let seq = guard.next_seq;
        guard.ranges.insert(
            file_id,
            CachedRange {
                start,
                end,
                local_path,
                approx_bytes,
                last_used_seq: seq,
            },
        );
        let mut total: u64 = guard
            .ranges
            .values()
            .fold(0_u64, |acc, r| acc.saturating_add(r.approx_bytes));
        let mut evict_ids = Vec::new();
        while total > self.max_cache_bytes {
            let victim = guard
                .ranges
                .iter()
                .filter(|(id, _)| {
                    **id != file_id && guard.in_flight_readers.get(*id).copied().unwrap_or(0) == 0
                })
                .min_by_key(|(_, r)| r.last_used_seq)
                .map(|(&id, r)| (id, r.approx_bytes));
            let Some((victim_id, victim_bytes)) = victim else {
                break;
            };
            guard.ranges.remove(&victim_id);
            guard.file_locks.remove(&victim_id);
            guard.refreshed_files.retain(|_, id| *id != victim_id);
            total = total.saturating_sub(victim_bytes);
            evict_ids.push(victim_id);
        }
        Ok(evict_ids)
    }
}

fn is_expired_file_ref_error(err: &TgTrunkError) -> bool {
    let msg = err.to_string().to_ascii_uppercase();
    msg.contains("FILE_REFERENCE_EXPIRED") || msg.contains("FILE NOT FOUND")
}

fn read_slice_from_file(
    path: &PathBuf,
    offset: u64,
    dst: &mut [u8],
) -> Result<usize, TgTrunkError> {
    let mut file = File::open(path).map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
    let mut total_read = 0_usize;
    while total_read < dst.len() {
        let n = file
            .read(&mut dst[total_read..])
            .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
        if n == 0 {
            break;
        }
        total_read += n;
    }
    Ok(total_read)
}
