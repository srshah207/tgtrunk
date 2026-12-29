//! TDD tests for `M3.5b` write-back temp filtering, safe-save swap coalescing, pacing, and FloodWait.

use std::time::{Duration, Instant};

use tgtrunk_engine::writeback::{
    BATCH_QUIET_WINDOW, FloodWaitScheduler, MAX_BATCH_FILES, WRITEBACK_DEBOUNCE, WritebackAction,
    WritebackCoalescer, WritebackInput, check_writeback_size_limit, compute_flood_retry_at,
    is_ignored_temp_or_lock_path, parse_flood_wait_secs, should_flush_delta_batch,
};
use tgtrunk_model::{BindingId, ChannelId, NodeId, RelPath};
use tgtrunk_sync::{MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM};

#[test]
fn temp_and_lock_file_filter_blocks_editor_noise_and_allows_user_files() {
    for ignored in [
        "~$budget.docx",
        "Courses/~$notes.pptx",
        "draft.tmp",
        "download.part",
        "video.crdownload",
        ".report.swp",
        ".report.swx",
        ".DS_Store",
        "Thumbs.db",
        "Courses/desktop.ini",
        "desktop.ini",
        ".tgtrunk-mount",
        ".git/index.lock",
        ".git/HEAD.lock",
    ] {
        assert!(
            is_ignored_temp_or_lock_path(ignored),
            "expected ignored temp/lock path: {ignored}"
        );
    }
    for allowed in [
        "budget.docx",
        "Courses/lecture-01.pdf",
        "archive.tar.gz",
        "notes.md",
        "my.lock.notes.txt",
    ] {
        assert!(
            !is_ignored_temp_or_lock_path(allowed),
            "expected user file to pass filter: {allowed}"
        );
    }
}

#[test]
fn safe_save_rename_swap_coalesces_delete_and_create_preserving_node_id() {
    let bid = BindingId::new();
    let nid = NodeId::new();
    let path = RelPath::parse("Docs/report.docx").expect("rel");
    let t0 = Instant::now();
    let mut coalescer = WritebackCoalescer::new(WRITEBACK_DEBOUNCE);

    coalescer.push(
        WritebackInput::Delete {
            binding_id: bid,
            node_id: nid,
            rel_path: path.clone(),
        },
        t0,
    );
    // Word / VS Code swaps a new temp file onto the same path inside the 2.5s window.
    coalescer.push(
        WritebackInput::Upsert {
            binding_id: bid,
            rel_path: path.clone(),
        },
        t0 + Duration::from_millis(200),
    );
    assert!(
        coalescer
            .drain_ready(t0 + Duration::from_secs(1))
            .is_empty()
    );

    let ready = coalescer.drain_ready(t0 + Duration::from_millis(200) + WRITEBACK_DEBOUNCE);
    assert_eq!(ready.len(), 1);
    assert_eq!(
        ready[0],
        WritebackAction::UploadEdit {
            binding_id: bid,
            node_id: nid,
            rel_path: path,
        }
    );
}

#[test]
fn flood_wait_parser_backoff_and_per_channel_scheduler_isolate_channels() {
    assert_eq!(parse_flood_wait_secs("420 FLOOD_WAIT_42"), Some(42));
    assert_eq!(parse_flood_wait_secs("420 FLOOD_PREMIUM_WAIT_17"), Some(17));
    assert_eq!(parse_flood_wait_secs("FLOOD_WAIT 90"), Some(90));
    assert_eq!(parse_flood_wait_secs("network reset"), None);

    assert_eq!(compute_flood_retry_at(1000, 30, 0), 1031);
    assert_eq!(compute_flood_retry_at(1000, 30, 99), 1035);

    let mut sched = FloodWaitScheduler::default();
    let ch1 = ChannelId::new(-1001);
    let ch2 = ChannelId::new(-1002);
    sched.record_flood_wait(ch1, 1000, 60, 2);
    assert_eq!(sched.remaining_secs(ch1, 1010), Some(52));
    assert_eq!(sched.remaining_secs(ch2, 1010), None);
    assert!(!sched.can_write(ch1, 1010));
    assert!(sched.can_write(ch2, 1010));
    assert!(sched.can_write(ch1, 1062));
}

#[test]
fn size_limit_and_batch_delta_thresholds_match_policy() {
    assert!(check_writeback_size_limit(MAX_FILE_BYTES_FREE, false).is_ok());
    assert!(check_writeback_size_limit(MAX_FILE_BYTES_FREE + 1, false).is_err());
    assert!(check_writeback_size_limit(MAX_FILE_BYTES_PREMIUM, true).is_ok());
    assert!(check_writeback_size_limit(MAX_FILE_BYTES_PREMIUM + 1, true).is_err());

    assert!(!should_flush_delta_batch(0, Duration::from_secs(60)));
    assert!(!should_flush_delta_batch(3, Duration::from_secs(2)));
    assert!(should_flush_delta_batch(
        MAX_BATCH_FILES,
        Duration::from_millis(10)
    ));
    assert!(should_flush_delta_batch(1, BATCH_QUIET_WINDOW));
}
