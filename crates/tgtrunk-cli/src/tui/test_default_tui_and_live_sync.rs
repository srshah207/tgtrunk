//! GOAL: TDD tests proving zero split-brain between sidebar, footer, KPIs, `FileTable`, and Live Sync.
//! FLOW: Seed `TransferTracker` / `BindingStatus` -> Render at `120x32` -> Assert single source of truth.
//! INVARIANT: Pending > 0 must NEVER display `"All folders are up to date"` or `"Idle"`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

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
    let now = Instant::now();
    // 14.2 * 1_048_576 = 14_889_779 B/s
    s.transfers.record_progress(
        mk_transfer(
            bid,
            "lecture01.zip",
            TransferPhase::Uploading,
            418 * 1_048_576,
            1_484 * 1_048_576,
            14_889_779,
            Some(75),
        ),
        now,
    );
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
        txt.contains("14.2 MB/s") && !txt.contains("0 KB/s") && !txt.contains("Idle"),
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
    let base = Instant::now();
    let total = 100 * 1_048_576_u64;
    s.transfers.record_progress(
        mk_transfer(
            bid,
            "lecture01.zip",
            TransferPhase::Uploading,
            0,
            total,
            0,
            None,
        ),
        base,
    );
    s.transfers.record_progress(
        mk_transfer(
            bid,
            "lecture01.zip",
            TransferPhase::Uploading,
            35 * 1_048_576,
            total,
            0,
            None,
        ),
        base + Duration::from_secs(2),
    );
    let active = &s.transfers.active[0];
    assert_eq!(active.bytes_done, 35 * 1_048_576);
    assert_eq!(active.pct(), 35);
    assert!(active.speed_bps > 0);
    assert!(active.eta_secs.is_some());

    s.transfers.record_progress(
        mk_transfer(
            bid,
            "lecture01.zip",
            TransferPhase::Uploading,
            total,
            total,
            0,
            None,
        ),
        base + Duration::from_secs(4),
    );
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
    let now = Instant::now();
    s.transfers.record_progress(
        mk_transfer(
            bid,
            "lecture01.zip",
            TransferPhase::Hashing,
            400 * 1_048_576,
            1_000 * 1_048_576,
            0,
            None,
        ),
        now,
    );
    v.workspace.scope = WorkspaceScope::LiveSync;
    let live_txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        live_txt.contains("Preparing") && live_txt.contains("40%") && !live_txt.contains("Idle"),
        "expected Preparing + 40% (never Idle) on Live Sync:\n{live_txt}"
    );

    v.workspace.scope = WorkspaceScope::AllFiles;
    let table_txt = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(
        table_txt.contains("Preparing"),
        "expected Preparing in FileTable:\n{table_txt}"
    );
}
