//! Unit tests for `TdlibHydrationBroker` range-prefetch, single-flight, retry, cancel, and LRU eviction.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tgtrunk_model::{ChannelId, MessageId, TgTrunkError};
use tgtrunk_transport_tdlib::hydration_broker::{
    HydrationRequest, PREFETCH_WINDOW_BYTES, RangeFetcher, TdlibHydrationBroker,
};
use tokio_util::sync::CancellationToken;

struct FakeFetcher {
    dir: tempfile::TempDir,
    data: Mutex<HashMap<i32, Vec<u8>>>,
    remote_map: Mutex<HashMap<String, i32>>,
    download_calls: AtomicUsize,
    refresh_calls: AtomicUsize,
    cancel_calls: AtomicUsize,
    active_downloads: AtomicUsize,
    max_active_downloads: AtomicUsize,
    fail_first_expired: Mutex<bool>,
    deleted: Mutex<Vec<i32>>,
}

impl FakeFetcher {
    fn new(payload: Vec<u8>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut data = HashMap::new();
        data.insert(1, payload);
        let mut remote_map = HashMap::new();
        remote_map.insert("rf-1".to_owned(), 1);
        Self {
            dir,
            data: Mutex::new(data),
            remote_map: Mutex::new(remote_map),
            download_calls: AtomicUsize::new(0),
            refresh_calls: AtomicUsize::new(0),
            cancel_calls: AtomicUsize::new(0),
            active_downloads: AtomicUsize::new(0),
            max_active_downloads: AtomicUsize::new(0),
            fail_first_expired: Mutex::new(false),
            deleted: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl RangeFetcher for FakeFetcher {
    async fn resolve_file_id(&self, remote_file_id: &str) -> Result<i32, TgTrunkError> {
        self.remote_map
            .lock()
            .expect("lock")
            .get(remote_file_id)
            .copied()
            .ok_or_else(|| TgTrunkError::NotFound(remote_file_id.to_owned()))
    }

    async fn refresh_file_id(
        &self,
        _channel_id: ChannelId,
        _msg_id: MessageId,
    ) -> Result<String, TgTrunkError> {
        self.refresh_calls.fetch_add(1, Ordering::SeqCst);
        let payload = self.data.lock().expect("lock")[&1].clone();
        self.data.lock().expect("lock").insert(2, payload);
        self.remote_map
            .lock()
            .expect("lock")
            .insert("rf-2".to_owned(), 2);
        Ok("rf-2".to_owned())
    }

    async fn download_range(
        &self,
        file_id: i32,
        _offset: u64,
        _limit: u64,
        cancel: CancellationToken,
    ) -> Result<PathBuf, TgTrunkError> {
        if cancel.is_cancelled() {
            self.cancel_calls.fetch_add(1, Ordering::SeqCst);
            return Err(TgTrunkError::Transport("download cancelled".to_owned()));
        }
        let cur = self.active_downloads.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active_downloads.fetch_max(cur, Ordering::SeqCst);
        self.download_calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        self.active_downloads.fetch_sub(1, Ordering::SeqCst);

        let mut fail = self.fail_first_expired.lock().expect("lock");
        if *fail {
            *fail = false;
            return Err(TgTrunkError::Transport(
                "400 FILE_REFERENCE_EXPIRED".to_owned(),
            ));
        }
        drop(fail);

        let bytes = self
            .data
            .lock()
            .expect("lock")
            .get(&file_id)
            .cloned()
            .ok_or_else(|| TgTrunkError::NotFound("file missing".to_owned()))?;
        let path = self.dir.path().join(format!("file-{file_id}.bin"));
        fs::write(&path, bytes).expect("write fake temp");
        Ok(path)
    }

    async fn delete_cached_file(&self, file_id: i32) -> Result<(), TgTrunkError> {
        self.deleted.lock().expect("lock").push(file_id);
        Ok(())
    }
}

#[tokio::test]
async fn zero_byte_file_short_circuits_without_touching_fetcher() {
    let fetcher = Arc::new(FakeFetcher::new(Vec::new()));
    let broker = TdlibHydrationBroker::new(Arc::clone(&fetcher), 1024 * 1024);
    let mut dst = [0_u8; 64];
    let n = broker
        .read_chunk(
            &HydrationRequest {
                channel_id: ChannelId::new(-1),
                msg_id: None,
                remote_file_id: None,
                total_size: 0,
            },
            0,
            &mut dst,
            CancellationToken::new(),
        )
        .await
        .expect("zero-byte read");
    assert_eq!(n, 0);
    assert_eq!(fetcher.download_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn sequential_reads_reuse_prefetch_window_and_retry_expired_file_ref() {
    let payload: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
    let fetcher = Arc::new(FakeFetcher::new(payload.clone()));
    *fetcher.fail_first_expired.lock().expect("lock") = true;
    let broker = TdlibHydrationBroker::new(Arc::clone(&fetcher), 2 * 1024 * 1024);
    let req = HydrationRequest {
        channel_id: ChannelId::new(-100),
        msg_id: Some(MessageId::new(7)),
        remote_file_id: Some("rf-1".to_owned()),
        total_size: payload.len() as u64,
    };

    let mut first = vec![0_u8; 256 * 1024];
    let n1 = broker
        .read_chunk(&req, 0, &mut first, CancellationToken::new())
        .await
        .expect("first chunk");
    assert_eq!(n1, 256 * 1024);
    assert_eq!(&first[..], &payload[..256 * 1024]);
    assert_eq!(fetcher.refresh_calls.load(Ordering::SeqCst), 1);

    let mut second = vec![0_u8; 256 * 1024];
    let n2 = broker
        .read_chunk(&req, 256 * 1024, &mut second, CancellationToken::new())
        .await
        .expect("second chunk");
    assert_eq!(n2, 256 * 1024);
    assert_eq!(&second[..], &payload[256 * 1024..]);
    // 1 expired attempt + 1 retry fetched the full 4 MiB prefetch window covering both chunks.
    const { assert!(PREFETCH_WINDOW_BYTES >= 4 * 1024 * 1024) };
    assert_eq!(fetcher.download_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cancel_token_and_lru_eviction_are_enforced() {
    let fetcher = Arc::new(FakeFetcher::new(vec![42_u8; 1024]));
    fetcher
        .data
        .lock()
        .expect("lock")
        .insert(10, vec![1_u8; 600]);
    fetcher
        .data
        .lock()
        .expect("lock")
        .insert(11, vec![2_u8; 600]);
    fetcher
        .remote_map
        .lock()
        .expect("lock")
        .insert("rf-10".to_owned(), 10);
    fetcher
        .remote_map
        .lock()
        .expect("lock")
        .insert("rf-11".to_owned(), 11);

    // Budget 1000 bytes: reading rf-10 (600) then rf-11 (600) must evict file_id 10.
    let broker = TdlibHydrationBroker::new(Arc::clone(&fetcher), 1000);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut dst = [0_u8; 64];
    assert!(
        broker
            .read_chunk(
                &HydrationRequest {
                    channel_id: ChannelId::new(-1),
                    msg_id: Some(MessageId::new(1)),
                    remote_file_id: Some("rf-10".to_owned()),
                    total_size: 600,
                },
                0,
                &mut dst,
                cancelled,
            )
            .await
            .is_err()
    );

    broker
        .read_chunk(
            &HydrationRequest {
                channel_id: ChannelId::new(-1),
                msg_id: Some(MessageId::new(1)),
                remote_file_id: Some("rf-10".to_owned()),
                total_size: 600,
            },
            0,
            &mut dst,
            CancellationToken::new(),
        )
        .await
        .expect("read rf-10");
    broker
        .read_chunk(
            &HydrationRequest {
                channel_id: ChannelId::new(-1),
                msg_id: Some(MessageId::new(2)),
                remote_file_id: Some("rf-11".to_owned()),
                total_size: 600,
            },
            0,
            &mut dst,
            CancellationToken::new(),
        )
        .await
        .expect("read rf-11");
    assert_eq!(*fetcher.deleted.lock().expect("lock"), vec![10]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn global_semaphore_caps_parallel_hydrations_at_two() {
    let fetcher = Arc::new(FakeFetcher::new(vec![9_u8; 1024]));
    for id in 20..25 {
        fetcher
            .data
            .lock()
            .expect("lock")
            .insert(id, vec![id as u8; 128]);
        fetcher
            .remote_map
            .lock()
            .expect("lock")
            .insert(format!("rf-{id}"), id);
    }
    let broker = Arc::new(TdlibHydrationBroker::new(Arc::clone(&fetcher), 1024 * 1024));
    let mut handles = Vec::new();
    for id in 20..25 {
        let b = Arc::clone(&broker);
        handles.push(tokio::spawn(async move {
            let mut buf = [0_u8; 64];
            b.read_chunk(
                &HydrationRequest {
                    channel_id: ChannelId::new(-1),
                    msg_id: Some(MessageId::new(i64::from(id))),
                    remote_file_id: Some(format!("rf-{id}")),
                    total_size: 128,
                },
                0,
                &mut buf,
                CancellationToken::new(),
            )
            .await
            .expect("read ok");
        }));
    }
    for h in handles {
        h.await.expect("join");
    }
    assert!(fetcher.max_active_downloads.load(Ordering::SeqCst) <= 2);
}

#[tokio::test]
async fn notify_wakes_poll_immediately_and_stall_timeout_resets_on_progress() {
    use std::time::Duration;
    use tgtrunk_transport_tdlib::hydration_broker::poll_range_until_covered;

    let notify = Arc::new(tokio::sync::Notify::new());
    let notify_tx = Arc::clone(&notify);
    let prefix = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let prefix_tx = Arc::clone(&prefix);
    tokio::spawn(async move {
        for val in [30_u64, 60, 100] {
            tokio::time::sleep(Duration::from_millis(25)).await;
            prefix_tx.store(val, Ordering::SeqCst);
            notify_tx.notify_waiters();
        }
    });

    let start = std::time::Instant::now();
    // Stall timeout (50ms) < total runtime (75ms), so only progress-resetting timeout succeeds.
    poll_range_until_covered(
        100,
        notify,
        CancellationToken::new(),
        Duration::from_millis(50),
        Duration::from_secs(5),
        || {
            let p = std::sync::Arc::clone(&prefix);
            async move { Ok((p.load(Ordering::SeqCst), false)) }
        },
    )
    .await
    .expect("progress resets stall timeout");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "Notify must wake immediately instead of sleeping for 5s fallback tick"
    );
}

#[tokio::test]
async fn lru_eviction_skips_file_with_active_reader_lease() {
    let fetcher = Arc::new(FakeFetcher::new(vec![1_u8; 600]));
    fetcher
        .data
        .lock()
        .expect("lock")
        .insert(10, vec![1_u8; 600]);
    fetcher
        .data
        .lock()
        .expect("lock")
        .insert(11, vec![2_u8; 600]);
    fetcher
        .data
        .lock()
        .expect("lock")
        .insert(12, vec![3_u8; 600]);
    for id in [10, 11, 12] {
        fetcher
            .remote_map
            .lock()
            .expect("lock")
            .insert(format!("rf-{id}"), id);
    }
    let broker = TdlibHydrationBroker::new(Arc::clone(&fetcher), 1000);
    let lease = broker.acquire_reader_lease(10).expect("lease 10");
    let mut dst = [0_u8; 64];
    for id in [10, 11] {
        broker
            .read_chunk(
                &HydrationRequest {
                    channel_id: ChannelId::new(-1),
                    msg_id: Some(MessageId::new(i64::from(id))),
                    remote_file_id: Some(format!("rf-{id}")),
                    total_size: 600,
                },
                0,
                &mut dst,
                CancellationToken::new(),
            )
            .await
            .expect("read ok");
    }
    assert!(
        fetcher.deleted.lock().expect("lock").is_empty(),
        "must not evict file 10 while active reader lease is held"
    );
    drop(lease);
    broker
        .read_chunk(
            &HydrationRequest {
                channel_id: ChannelId::new(-1),
                msg_id: Some(MessageId::new(12)),
                remote_file_id: Some("rf-12".to_owned()),
                total_size: 600,
            },
            0,
            &mut dst,
            CancellationToken::new(),
        )
        .await
        .expect("read 12");
    assert!(fetcher.deleted.lock().expect("lock").contains(&10));
}
