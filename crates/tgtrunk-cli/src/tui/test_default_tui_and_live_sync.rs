//! GOAL: TDD tests proving zero split-brain between sidebar, footer, KPIs, `FileTable`, and Live Sync.
//! FLOW: Seed `TransferTracker` / `BindingStatus` -> Render at `120x32` -> Assert single source of truth.
//! INVARIANT: Pending > 0 must NEVER display `"All folders are up to date"` or `"Idle"`.

use std::path::PathBuf;
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingEvent, BindingId, BindingStatus, ChannelId, DeletePolicy, MessageId, NodeId, RelPath,
    SyncBinding, SyncEvent, SyncMode, UiPreferences,
};

use super::onboarding_port::RenderClock;
use super::runtime::{UiViews, render_screen};
use super::settings::TechnicalPaths;
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, HitRegistry};
use super::theme::ThemeTokens;
use super::transfers::{ActiveTransfer, TransferDirection, TransferPhase};
use super::workspace::WorkspaceScope;

fn graphite() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn app_with_binding(pending_jobs: usize, sync_in_flight: bool) -> (AppState, UiViews, BindingId) {
    let mut s = AppState::new();
    s.set_online(true);
    let cid = ChannelId::new(-1_006_062_023_612);
    let bid = BindingId::new();
    s.bindings = vec![BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(r"D:\Courses-Telegram\ABC_Java")),
            remote_prefix: Some(RelPath::parse("ABC_Java").unwrap()),
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 0,
        },
        channel_title: "Shubham-TelegramDrive".to_owned(),
        checkpoint_msg_id: None,
        pending_jobs,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: usize::from(sync_in_flight),
        synced_count: 1,
        sync_in_flight,
        flood_wait_secs: None,
    }];
    s.file_rows = vec![FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse("lecture01.zip").unwrap(),
        local_root: PathBuf::from(r"D:\Courses-Telegram\ABC_Java"),
        name: "lecture01.zip".to_owned(),
        size: 1_556_925_644,
        modified_unix: 1_000,
        primary_channel_title: "Shubham-TelegramDrive".to_owned(),
        channel_id: cid,
        other_channels: Vec::new(),
        status: FileStatusKind::Synced,
        msg_id: None,
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: None,
    }];
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let views = UiViews::new(&s, tech);
    s.screen = ActiveScreen::Files;
    (s, views, bid)
}

fn buf_text(buf: &Buffer) -> String {
    let a = buf.area();
    (0..a.height)
        .map(|y| {
            (0..a.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn draw(w: u16, h: u16, s: &AppState, v: &mut UiViews, t: &ThemeTokens) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    let mut hits = HitRegistry::default();
    term.draw(|f| {
        render_screen(f, s, v, t, &mut hits, 2_000, RenderClock::default());
    })
    .expect("draw");
    term.backend().buffer().clone()
}

fn mk_transfer(
    bid: BindingId,
    name: &str,
    phase: TransferPhase,
    done: u64,
    total: u64,
    speed_bps: u64,
    eta_secs: Option<u64>,
) -> ActiveTransfer {
    ActiveTransfer {
        id: ActiveTransfer::key(bid, name),
        binding_id: bid,
        file_name: name.to_owned(),
        local_path: PathBuf::from(format!(r"D:\Courses-Telegram\ABC_Java\{name}")),
        folder_name: "ABC_Java".to_owned(),
        channel_title: "Shubham-TelegramDrive".to_owned(),
        remote_subfolder: "/ABC_Java".to_owned(),
        direction: TransferDirection::Upload,
        phase,
        bytes_done: done,
        bytes_total: total,
        speed_bps,
        eta_secs,
        error_reason: None,
    }
}

#[test]
fn live_sync_never_renders_up_to_date_when_pending_transfers_exist() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(11, true);
    // 14.2 * 1_048_576 = 14_889_779 B/s
    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Uploading,
        418 * 1_048_576,
        1_484 * 1_048_576,
        14_889_779,
        Some(75),
    ));
    for i in 2..=11 {
        s.transfers.active.push(mk_transfer(
            bid,
            &format!("lecture{i:02}.zip"),
            TransferPhase::Queued,
            0,
            100 * 1_048_576,
            0,
            None,
        ));
    }

    v.workspace.scope = WorkspaceScope::LiveSync;
    let txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(txt.contains("Live Sync") && txt.contains("↑ 11"), "{txt}");
    assert!(txt.contains("Syncing") && txt.contains("11 left"), "{txt}");
    assert!(
        txt.contains("14.20 MiB/s") && !txt.contains("0 B/s") && !txt.contains("Idle"),
        "{txt}"
    );
    assert!(txt.contains("1 active · 10 queued"), "{txt}");
    assert!(txt.contains("IN PROGRESS (1)"), "{txt}");
    assert!(txt.contains("QUEUED (10)"), "{txt}");
    assert!(!txt.contains("All folders are up to date"), "{txt}");
}

#[test]
fn pending_scan_fallback_shows_preparing_not_up_to_date() {
    let t = graphite();
    let (s, mut v, _) = app_with_binding(11, true);
    v.workspace.scope = WorkspaceScope::LiveSync;
    let txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        (txt.contains("Scanning") || txt.contains("Preparing"))
            && !txt.contains("All folders are up to date")
            && !txt.contains("Idle"),
        "expected scanning/preparing fallback when pending_jobs=11:\n{txt}"
    );
}

#[test]
fn tdlib_update_file_stream_updates_bytes_speed_and_completion_in_transfer_store() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let total = 100 * 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Uploading,
        0,
        total,
        0,
        None,
    ));
    std::thread::sleep(Duration::from_millis(80));
    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Uploading,
        35 * 1_048_576,
        total,
        0,
        None,
    ));
    let active = &s.transfers.active[0];
    assert_eq!(active.bytes_done, 35 * 1_048_576);
    assert_eq!(active.pct(), 35);
    assert!(active.speed_bps > 0);
    assert!(active.eta_secs.is_some());

    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Uploading,
        total,
        total,
        0,
        None,
    ));
    s.apply_binding_event(
        &BindingEvent {
            binding_id: bid,
            channel_id: s.bindings[0].binding.channel_id,
            event: SyncEvent::Uploaded {
                rel_path: RelPath::parse("lecture01.zip").unwrap(),
                msg_id: MessageId::new(99),
            },
        },
        2_000,
    );
    assert_eq!(s.transfers.active, Vec::new());
    assert_eq!(s.transfers.completed.len(), 1);
    assert_eq!(s.transfers.completed[0].file_name, "lecture01.zip");
}

#[test]
fn hashing_phase_streams_live_progress_before_tdlib_upload_begins() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(1, true);
    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Hashing,
        400 * 1_048_576,
        1_000 * 1_048_576,
        0,
        None,
    ));
    v.workspace.scope = WorkspaceScope::LiveSync;
    let live_txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        s.transfers.in_progress_items().is_empty() && s.transfers.queued_items().len() == 1,
        "hashing must stay in QUEUED until upload starts"
    );
    assert!(
        live_txt.contains("QUEUED (1)")
            && live_txt.contains("Preparing…")
            && !live_txt.contains("IN PROGRESS")
            && !live_txt.contains("40%")
            && !live_txt.contains("Idle"),
        "expected Hashing inside QUEUED as Preparing… without % or IN PROGRESS:\n{live_txt}"
    );

    v.workspace.scope = WorkspaceScope::AllFiles;
    let table_txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        table_txt.contains("Preparing"),
        "expected Preparing in FileTable:\n{table_txt}"
    );
}

#[test]
fn hashing_100_to_uploading_0_switches_label_and_bytes_immediately() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(1, true);
    let total = 1_000 * 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Hashing,
        total,
        total,
        0,
        None,
    ));
    s.transfers.record_progress(mk_transfer(
        bid,
        "lecture01.zip",
        TransferPhase::Uploading,
        0,
        total,
        0,
        None,
    ));
    v.workspace.scope = WorkspaceScope::LiveSync;
    let live_txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        live_txt.contains("↑ lecture01.zip")
            && live_txt.contains("0%")
            && !live_txt.contains("Preparing (hashing)"),
        "expected upload handoff at 0% (not stuck on Preparing 100%):\n{live_txt}"
    );
}

#[test]
fn newly_added_unsynced_folder_appears_in_live_sync_queued_while_peer_uploads() {
    let t = graphite();
    let (mut s, mut v, busy_bid) = app_with_binding(1, true);
    let cid = s.bindings[0].binding.channel_id;
    let dsa_bid = BindingId::new();
    let paused_bid = BindingId::new();
    s.transfers.record_progress(mk_transfer(
        busy_bid,
        "lecture01.zip",
        TransferPhase::Uploading,
        100 * 1_048_576,
        1_000 * 1_048_576,
        5 * 1_048_576,
        Some(180),
    ));
    let mut bindings = s.bindings.clone();
    bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: dsa_bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(r"D:\Courses-Telegram\Udacity_DSA_v1.0.0")),
            remote_prefix: Some(RelPath::parse("Udacity_DSA_v1.0.0").unwrap()),
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 0,
        },
        channel_title: "Shubham-TelegramDrive".to_owned(),
        checkpoint_msg_id: None,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 0,
        sync_in_flight: false,
        flood_wait_secs: None,
    });
    bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: paused_bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(r"D:\Courses-Telegram\Paused_Folder")),
            remote_prefix: Some(RelPath::parse("Paused_Folder").unwrap()),
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: true,
            created_at: 0,
        },
        channel_title: "Shubham-TelegramDrive".to_owned(),
        checkpoint_msg_id: None,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 0,
        sync_in_flight: false,
        flood_wait_secs: None,
    });
    let mut local_scans = std::collections::HashMap::new();
    local_scans.insert(
        dsa_bid,
        vec![
            (
                RelPath::parse("Udacity_DSA_01.zip").unwrap(),
                super::file_index::LocalFileMeta {
                    size: 100 * 1_048_576,
                    modified_at: 1_000,
                    full_path: PathBuf::from(
                        r"D:\Courses-Telegram\Udacity_DSA_v1.0.0\Udacity_DSA_01.zip",
                    ),
                },
            ),
            (
                RelPath::parse("Udacity_DSA_02.zip").unwrap(),
                super::file_index::LocalFileMeta {
                    size: 50 * 1_048_576,
                    modified_at: 1_000,
                    full_path: PathBuf::from(
                        r"D:\Courses-Telegram\Udacity_DSA_v1.0.0\Udacity_DSA_02.zip",
                    ),
                },
            ),
        ],
    );
    local_scans.insert(
        paused_bid,
        vec![(
            RelPath::parse("paused.zip").unwrap(),
            super::file_index::LocalFileMeta {
                size: 10 * 1_048_576,
                modified_at: 1_000,
                full_path: PathBuf::from(r"D:\Courses-Telegram\Paused_Folder\paused.zip"),
            },
        )],
    );
    super::runtime::apply_cached_snapshot(
        super::runtime::CachedSnapshot {
            bindings,
            remote_files: std::collections::HashMap::new(),
            os_skipped: std::collections::HashMap::new(),
            local_dismissed: std::collections::HashMap::new(),
            local_scans,
            pending_queue_items: Vec::new(),
            dismissed_counts: std::collections::HashMap::new(),
            paused_delete_files: std::collections::HashMap::new(),
        },
        &mut s,
        &mut v,
    );
    v.workspace.scope = WorkspaceScope::LiveSync;
    let txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        txt.contains("QUEUED (2)")
            && txt.contains("Udacity_DSA_01.zip")
            && txt.contains("Udacity_DSA_02.zip")
            && !txt.contains("paused.zip"),
        "expected unsynced non-paused folder files queued immediately:\n{txt}"
    );
}

#[test]
fn fast_progress_ticks_still_compute_speed_and_eta() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let total = 100 * 1_048_576_u64;
    for step in 0..=4_u64 {
        if step > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        s.transfers.record_progress(mk_transfer(
            bid,
            "lecture01.zip",
            TransferPhase::Uploading,
            step * 1_048_576,
            total,
            0,
            None,
        ));
    }
    let active = &s.transfers.active[0];
    assert!(
        active.speed_bps > 0 && active.eta_secs.is_some(),
        "ticks spaced 20ms apart must still accumulate dt>=50ms and compute speed (got {} bps)",
        active.speed_bps
    );
}

#[test]
fn live_sync_renders_all_four_in_progress_items_without_clipping() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(4, true);
    for i in 1_u64..=4 {
        s.transfers.record_progress(mk_transfer(
            bid,
            &format!("video{i}.zip"),
            TransferPhase::Uploading,
            i * 10 * 1_048_576,
            100 * 1_048_576,
            5 * 1_048_576,
            Some(20),
        ));
    }
    v.workspace.scope = WorkspaceScope::LiveSync;
    let txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    for expected in [
        "IN PROGRESS (4)",
        "video1.zip",
        "video2.zip",
        "video3.zip",
        "video4.zip",
    ] {
        assert!(
            txt.contains(expected),
            "expected '{expected}' visible without clipping:\n{txt}"
        );
    }
}

#[test]
fn network_speed_and_overall_pct_exclude_hashing_disk_reads() {
    let (mut s, _, bid) = app_with_binding(2, true);
    let total = 1_000 * 1_048_576_u64;
    // NVMe SSD hashing speed (1916 MB/s at 100%) must NEVER pollute Telegram upload speed or pct.
    s.transfers.record_progress(mk_transfer(
        bid,
        "dsa.zip",
        TransferPhase::Hashing,
        total,
        total,
        1_916 * 1_048_576,
        Some(0),
    ));
    s.transfers.record_progress(mk_transfer(
        bid,
        "java.zip",
        TransferPhase::Uploading,
        100 * 1_048_576,
        total,
        4 * 1_048_576,
        Some(225),
    ));
    let snap = super::transfers::compute_sync_progress(&s.bindings, &s.transfers);
    assert_eq!(
        snap.speed_bps,
        4 * 1_048_576,
        "network speed must exclude local SSD hashing"
    );
    assert_eq!(
        snap.overall_pct,
        Some(5),
        "overall pct must measure full batch (100 / 2000 MiB = 5%), never blending Hashing 100% done"
    );
}

#[test]
fn waiting_for_slot_moves_hashed_item_back_to_queued_and_clears_disk_speed() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let cid = s.bindings[0].binding.channel_id;
    let total = 500 * 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "dsa.zip",
        TransferPhase::Hashing,
        total,
        total,
        1_916 * 1_048_576,
        Some(0),
    ));
    s.apply_binding_event(
        &BindingEvent {
            binding_id: bid,
            channel_id: cid,
            event: SyncEvent::WaitingForSlot {
                rel_path: RelPath::parse("dsa.zip").unwrap(),
                total,
                direction: TransferDirection::Upload,
            },
        },
        2_000,
    );
    assert_eq!(s.transfers.in_progress_items().len(), 0);
    let queued = s.transfers.queued_items();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].bytes_done, 0);
    assert_eq!(queued[0].speed_bps, 0);
}

#[test]
fn pure_hashing_has_none_overall_pct_and_zero_network_bytes_summary() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let total = 1_000 * 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "dsa.zip",
        TransferPhase::Hashing,
        total,
        total,
        1_916 * 1_048_576,
        Some(0),
    ));
    let snap = super::transfers::compute_sync_progress(&s.bindings, &s.transfers);
    assert_eq!(snap.overall_pct, None, "hashing alone must not report 100%");
    assert_eq!(snap.speed_bps, 0);
    assert_eq!(snap.bytes_done, 0);
    assert_eq!(snap.bytes_total, total);
}

#[test]
fn bytes_summary_matches_network_overall_pct_when_hashing_and_queued_coexist() {
    let (mut s, _, bid) = app_with_binding(3, true);
    let mib = 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "java.zip",
        TransferPhase::Uploading,
        100 * mib,
        1_000 * mib,
        4 * mib,
        Some(225),
    ));
    s.transfers.record_progress(mk_transfer(
        bid,
        "dsa1.zip",
        TransferPhase::Hashing,
        500 * mib,
        500 * mib,
        1_900 * mib,
        Some(0),
    ));
    s.transfers.active.push(mk_transfer(
        bid,
        "dsa2.zip",
        TransferPhase::Queued,
        0,
        200 * mib,
        0,
        None,
    ));
    let snap = super::transfers::compute_sync_progress(&s.bindings, &s.transfers);
    assert_eq!(snap.bytes_done, 100 * mib);
    assert_eq!(snap.bytes_total, 1_700 * mib);
    assert_eq!(snap.overall_pct, Some(5));
    assert_eq!(snap.speed_bps, 4 * mib);
}

#[test]
fn pause_and_resume_during_hashing_resets_bytes_and_speed_instead_of_showing_100() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let key = ActiveTransfer::key(bid, "java.zip");
    let total = 500 * 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "java.zip",
        TransferPhase::Hashing,
        total,
        total,
        1_500 * 1_048_576,
        Some(0),
    ));
    s.transfers.toggle_pause_item(&key);
    s.transfers.toggle_pause_item(&key);
    let item = &s.transfers.active[0];
    assert_eq!(item.phase, TransferPhase::Uploading);
    assert_eq!(item.bytes_done, 0);
    assert_eq!(item.pct(), 0);
    assert_eq!(item.speed_bps, 0);
    assert_eq!(item.eta_secs, None);
}

#[test]
fn pause_during_uploading_preserves_uploaded_bytes_and_zeroes_speed() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let key = ActiveTransfer::key(bid, "java.zip");
    let mib = 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "java.zip",
        TransferPhase::Uploading,
        250 * mib,
        1_000 * mib,
        4 * mib,
        Some(187),
    ));
    s.transfers.toggle_pause_item(&key);
    let item = &s.transfers.active[0];
    assert_eq!(item.phase, TransferPhase::Paused);
    assert_eq!(item.bytes_done, 250 * mib);
    assert_eq!(item.speed_bps, 0);
    assert_eq!(item.eta_secs, None);
}

#[test]
fn file_index_counts_all_in_flight_and_paused_phases_as_pending() {
    let (mut s, _, bid) = app_with_binding(0, true);
    let cid = s.bindings[0].binding.channel_id;
    let mib = 1_048_576_u64;
    let local: Vec<(RelPath, super::file_index::LocalFileMeta)> =
        ["h.zip", "p.zip", "d.zip", "f.zip"]
            .into_iter()
            .map(|name| {
                (
                    RelPath::parse(name).unwrap(),
                    super::file_index::LocalFileMeta {
                        size: 10 * mib,
                        modified_at: 1_000,
                        full_path: PathBuf::from(format!(r"D:\Courses-Telegram\ABC_Java\{name}")),
                    },
                )
            })
            .collect();
    let xfers = vec![
        mk_transfer(
            bid,
            "h.zip",
            TransferPhase::Hashing,
            5 * mib,
            10 * mib,
            0,
            None,
        ),
        mk_transfer(
            bid,
            "p.zip",
            TransferPhase::Paused,
            2 * mib,
            10 * mib,
            0,
            None,
        ),
        mk_transfer(
            bid,
            "d.zip",
            TransferPhase::Downloading,
            3 * mib,
            10 * mib,
            0,
            None,
        ),
        mk_transfer(bid, "f.zip", TransferPhase::Failed, 0, 10 * mib, 0, None),
    ];
    let rows = super::file_index::merge_binding_files(
        &s.bindings[0],
        &local,
        &[],
        &std::collections::HashSet::new(),
        &std::collections::HashSet::new(),
        &xfers,
        super::os_path::HostOs::Windows,
    );
    let status_of = |n: &str| rows.iter().find(|r| r.name == n).unwrap().status;
    assert_eq!(status_of("d.zip"), FileStatusKind::Transferring(30));
    assert_eq!(status_of("h.zip"), FileStatusKind::Pending(0));
    assert_eq!(status_of("p.zip"), FileStatusKind::Pending(0));
    assert_eq!(status_of("f.zip"), FileStatusKind::Pending(0));
    let _ = cid;
    let _ = &mut s;
}

#[test]
fn resumed_tdlib_jump_resets_speed_instead_of_spiking_to_hundreds_of_mbps() {
    let (mut s, _, bid) = app_with_binding(1, true);
    let mib = 1_048_576_u64;
    let total = 1_545 * mib;
    s.transfers.record_progress(mk_transfer(
        bid,
        "java2.zip",
        TransferPhase::Uploading,
        0,
        total,
        0,
        None,
    ));
    std::thread::sleep(Duration::from_millis(60));
    // Simulate TDLib reporting 422 MiB already uploaded from persistent db.sqlite on first tick.
    s.transfers.record_progress(mk_transfer(
        bid,
        "java2.zip",
        TransferPhase::Uploading,
        422 * mib,
        total,
        0,
        None,
    ));
    assert_eq!(
        s.transfers.active[0].speed_bps, 0,
        "resumed 422 MiB jump must re-anchor baseline instead of spiking speed"
    );
    assert_eq!(s.transfers.active[0].pct(), 27);
}

#[test]
fn live_sync_never_panics_when_in_progress_exceeds_viewport_height() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(11, true);
    let mib = 1_048_576_u64;
    for i in 0..11 {
        s.transfers.record_progress(mk_transfer(
            bid,
            &format!("algo_{i:02}.mp4"),
            TransferPhase::Uploading,
            (i as u64 + 1) * mib,
            20 * mib,
            0,
            None,
        ));
    }
    v.workspace.scope = WorkspaceScope::LiveSync;
    // Exact terminal dimensions from live panic log (156x44) plus compact 80x24.
    let wide = buf_text(&draw(156, 44, &s, &mut v, &t));
    assert!(wide.contains("IN PROGRESS (11)") && wide.contains("algo_00.mp4"));
    let _ = draw(80, 24, &s, &mut v, &t);
}

#[test]
fn finalizing_label_shown_at_100_percent_while_waiting_for_commit() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(1, true);
    let total = 1_600 * 1_048_576_u64;
    s.transfers.record_progress(mk_transfer(
        bid,
        "java2.zip",
        TransferPhase::Uploading,
        total,
        total,
        0,
        None,
    ));
    v.workspace.scope = WorkspaceScope::LiveSync;
    let txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        txt.contains("Finalizing on Telegram…") && !txt.contains("calculating…"),
        "100% upload awaiting MessageSendSucceeded must show Finalizing label:\n{txt}"
    );
}

#[test]
fn overall_pct_tracks_full_batch_bytes_smoothly_across_completed_and_queued() {
    let (mut s, _, bid) = app_with_binding(2, true);
    let mib = 1_048_576_u64;
    s.transfers.seed_queue(vec![
        mk_transfer(
            bid,
            "done.zip",
            TransferPhase::Queued,
            0,
            100 * mib,
            0,
            None,
        ),
        mk_transfer(bid, "up.zip", TransferPhase::Queued, 0, 100 * mib, 0, None),
        mk_transfer(bid, "q.zip", TransferPhase::Queued, 0, 200 * mib, 0, None),
    ]);
    s.transfers
        .mark_completed(&ActiveTransfer::key(bid, "done.zip"));
    s.transfers.record_progress(mk_transfer(
        bid,
        "up.zip",
        TransferPhase::Uploading,
        50 * mib,
        100 * mib,
        4 * mib,
        Some(12),
    ));
    let snap = super::transfers::compute_sync_progress(&s.bindings, &s.transfers);
    assert_eq!(
        snap.overall_pct,
        Some(37),
        "150 MiB / 400 MiB full batch must report 37%, not active-only 50%"
    );
    assert_eq!(snap.bytes_done, 150 * mib);
    assert_eq!(snap.bytes_total, 400 * mib);
}

#[test]
fn live_sync_distinguishes_upload_and_download_direction_and_colors() {
    let t = graphite();
    let (mut s, mut v, bid) = app_with_binding(2, true);
    let mib = 1_048_576_u64;
    let mut dl = mk_transfer(
        bid,
        "amazon.zip",
        TransferPhase::Downloading,
        50 * mib,
        100 * mib,
        5 * mib,
        Some(10),
    );
    dl.direction = TransferDirection::Download;
    let mut q_dl = mk_transfer(
        bid,
        "next_dl.zip",
        TransferPhase::Queued,
        0,
        80 * mib,
        0,
        None,
    );
    q_dl.direction = TransferDirection::Download;
    s.transfers.record_progress(mk_transfer(
        bid,
        "up.zip",
        TransferPhase::Uploading,
        25 * mib,
        100 * mib,
        2 * mib,
        Some(38),
    ));
    s.transfers.record_progress(dl);
    s.transfers.active.push(q_dl);
    v.workspace.scope = WorkspaceScope::LiveSync;
    let buf = draw(120, 34, &s, &mut v, &t);
    let txt = buf_text(&buf);
    assert!(txt.contains("↑ up.zip"), "{txt}");
    assert!(txt.contains("↓ amazon.zip"), "{txt}");
    assert!(txt.contains("→ # "), "{txt}");
    assert!(txt.contains("# ") && txt.contains(" → "), "{txt}");
    assert!(txt.contains("↓ next_dl.zip"), "{txt}");
    assert!(txt.contains("↑ 1  ↓ 1"), "{txt}");
    assert!(txt.contains("↑↓ Syncing both ways"), "{txt}");
    let has_blue = buf
        .content()
        .iter()
        .any(|c| c.symbol() == "─" && c.fg == ratatui::style::Color::Rgb(0x00, 0x71, 0xE3));
    let has_green = buf
        .content()
        .iter()
        .any(|c| c.symbol() == "─" && c.fg == t.ok);
    assert!(
        has_blue && has_green,
        "upload gauge must use blue and download gauge green"
    );
}

#[test]
fn live_sync_badge_and_topbar_show_upload_download_both_and_unknown_scan() {
    let t = graphite();
    let mib = 1_048_576_u64;
    let render_home =
        |pending_jobs: usize, items: Vec<(String, TransferDirection, TransferPhase)>| {
            let (mut s, mut v, bid) = app_with_binding(pending_jobs, true);
            for (name, dir, phase) in items {
                let mut item =
                    mk_transfer(bid, &name, phase, 25 * mib, 100 * mib, 2 * mib, Some(38));
                item.direction = dir;
                s.transfers.active.push(item);
            }
            v.workspace.scope = WorkspaceScope::Home;
            draw(120, 32, &s, &mut v, &t)
        };
    let row_text = |buf: &ratatui::buffer::Buffer, y: u16| -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    };
    let sidebar_live_row = |buf: &ratatui::buffer::Buffer| -> (u16, String) {
        (0..buf.area.height)
            .find_map(|y| {
                let line = row_text(buf, y);
                line.contains("Live Sync").then_some((y, line))
            })
            .expect("sidebar must render Live Sync row")
    };

    // Upload only
    let up_buf = render_home(
        2,
        vec![
            (
                "u1.zip".to_owned(),
                TransferDirection::Upload,
                TransferPhase::Uploading,
            ),
            (
                "u2.zip".to_owned(),
                TransferDirection::Upload,
                TransferPhase::Queued,
            ),
        ],
    );
    let (up_y, up_line) = sidebar_live_row(&up_buf);
    let up_top = row_text(&up_buf, 0);
    assert!(up_line.contains("↑ 2"), "sidebar upload: {up_line}");
    assert!(up_top.contains("↑ 1"), "topbar upload: {up_top}");
    assert!(
        (0..24)
            .any(|x| up_buf[(x, up_y)].symbol() == "↑" && up_buf[(x, up_y)].fg == t.accent_hover),
        "sidebar upload arrow must be blue"
    );

    // Download only
    let dn_buf = render_home(
        2,
        vec![
            (
                "d1.zip".to_owned(),
                TransferDirection::Download,
                TransferPhase::Downloading,
            ),
            (
                "d2.zip".to_owned(),
                TransferDirection::Download,
                TransferPhase::Queued,
            ),
        ],
    );
    let (dn_y, dn_line) = sidebar_live_row(&dn_buf);
    let dn_top = row_text(&dn_buf, 0);
    assert!(dn_line.contains("↓ 2"), "sidebar download: {dn_line}");
    assert!(
        !dn_line.contains('↑'),
        "sidebar download must not show ↑: {dn_line}"
    );
    assert!(dn_top.contains("↓ 1"), "topbar download: {dn_top}");
    assert!(
        (0..24).any(|x| dn_buf[(x, dn_y)].symbol() == "↓" && dn_buf[(x, dn_y)].fg == t.ok),
        "sidebar download arrow must be green"
    );

    // Both uploading and downloading
    let both_buf = render_home(
        2,
        vec![
            (
                "u1.zip".to_owned(),
                TransferDirection::Upload,
                TransferPhase::Uploading,
            ),
            (
                "d1.zip".to_owned(),
                TransferDirection::Download,
                TransferPhase::Downloading,
            ),
        ],
    );
    let (both_y, both_line) = sidebar_live_row(&both_buf);
    let both_top = row_text(&both_buf, 0);
    assert!(both_line.contains("↑1 ↓1"), "sidebar both: {both_line}");
    assert!(both_top.contains("↑1 ↓1"), "topbar both: {both_top}");
    assert!(
        (0..24)
            .any(|x| both_buf[(x, both_y)].symbol() == "↑"
                && both_buf[(x, both_y)].fg == t.accent_hover),
        "both upload arrow must be blue"
    );
    assert!(
        (0..24).any(|x| both_buf[(x, both_y)].symbol() == "↓" && both_buf[(x, both_y)].fg == t.ok),
        "both download arrow must be green"
    );

    // Pending count known from DB before queue items populate (direction unknown)
    let unk_buf = render_home(2, Vec::new());
    let (_, unk_line) = sidebar_live_row(&unk_buf);
    assert!(unk_line.contains(" 2 "), "sidebar unknown: {unk_line}");
    assert!(
        !unk_line.contains('↑') && !unk_line.contains('↓'),
        "unknown direction must never guess an arrow: {unk_line}"
    );

    // Partial seed (DB reports 5 pending, only 1 upload seeded so far): show full 5, never ↑ 1
    let partial_buf = render_home(
        5,
        vec![(
            "u1.zip".to_owned(),
            TransferDirection::Upload,
            TransferPhase::Uploading,
        )],
    );
    let (_, partial_line) = sidebar_live_row(&partial_buf);
    assert!(
        partial_line.contains(" 5 "),
        "sidebar partial: {partial_line}"
    );
    assert!(
        !partial_line.contains('↑') && !partial_line.contains('↓'),
        "partial seed must not undercount or guess direction: {partial_line}"
    );
}

#[test]
fn home_cards_and_add_sync_use_single_source_keep_backup_and_delete_both_labels() {
    let t = graphite();
    let (mut s, mut v, _bid) = app_with_binding(0, false);
    s.bindings[0].binding.sync_mode = SyncMode::OnDemand;
    s.bindings[0].binding.delete_policy = DeletePolicy::KeepRemote;
    v.workspace.scope = WorkspaceScope::Home;
    let buf = draw(120, 32, &s, &mut v, &t);
    let txt = buf_text(&buf);
    assert!(
        txt.contains("Cloud only · Keep Backup"),
        "expected unified pill on Home card: {txt}"
    );
    assert!(
        !txt.contains("Keep in Telegram"),
        "Home card must not collide with OnDemand wording: {txt}"
    );
    let mut sheet = super::add_sync_sheet::AddSyncSheetState::new(DeletePolicy::KeepRemote);
    sheet.sync_mode = SyncMode::OnDemand;
    sheet.delete_policy = DeletePolicy::KeepRemote;
    assert_eq!(sheet.behavior_summary(), "Cloud only · Keep Backup · Root");
    sheet.delete_policy = DeletePolicy::Mirror;
    assert_eq!(sheet.behavior_summary(), "Cloud only · Delete Both · Root");
}
