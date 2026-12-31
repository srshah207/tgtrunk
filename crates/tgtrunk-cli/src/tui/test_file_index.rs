//! GOAL: TDD tests for unified `WorkspaceFileIndex` projection (`Local ∪ Remote ∪ TransferStore`).
//! FLOW: `TempDir` scan + `merge_binding_files` -> Sidebar counts, Skipped filter, Folder click, Open action.
//! INVARIANT: Newly linked folders show real counts & files immediately, never `0` until scanned empty.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use tempfile::TempDir;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, DeviceId, FileEntry, NodeId, RelPath,
    Sha256Hex, SyncBinding, SyncMode, UiPreferences,
};

use super::actions::Action;
use super::file_index::{LocalFileMeta, merge_binding_files, scan_local_folder_meta};
use super::home_hitmap::HomeHitTarget;
use super::onboarding_port::RenderClock;
use super::os_path::HostOs;
use super::runtime::{UiViews, render_screen};
use super::settings::TechnicalPaths;
use super::state::{ActiveScreen, AppState, HitRegistry};
use super::theme::ThemeTokens;
use super::transfers::{
    ActiveTransfer, FileSyncStatus, TransferDirection, TransferPhase, resolve_file_status,
};
use super::workspace::{self, WorkspaceScope};

fn graphite() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn binding_status(bid: BindingId, cid: ChannelId, root: PathBuf, mode: SyncMode) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: cid,
            local_root: Some(root),
            remote_prefix: Some(RelPath::parse("AlgoExpert").unwrap()),
            sync_mode: mode,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 0,
        },
        channel_title: "Courses".to_owned(),
        checkpoint_msg_id: None,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 0,
        sync_in_flight: false,
        flood_wait_secs: None,
    }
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

#[test]
fn merged_file_index_shows_unsynced_local_files_immediately_instead_of_zero() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().join("AlgoExpert");
    fs::create_dir_all(&root).expect("mkdir");
    fs::write(root.join("a.mp4"), vec![1_u8; 1024]).expect("a.mp4");
    fs::write(root.join("b.mp4"), vec![2_u8; 2048]).expect("b.mp4");
    fs::write(root.join("temp.tgtrunk-part"), b"ignore").expect("part");

    let mut local = scan_local_folder_meta(&root);
    assert_eq!(local.len(), 2, "must ignore .tgtrunk-part");
    local.push((
        RelPath::parse("huge.zip").unwrap(),
        LocalFileMeta {
            size: tgtrunk_model::MAX_FILE_BYTES_FREE + 100,
            modified_at: 1_000,
            full_path: root.join("huge.zip"),
        },
    ));

    let bid = BindingId::new();
    let cid = ChannelId::new(-1_001);
    let bs = binding_status(bid, cid, root, SyncMode::Mirror);
    let rows = merge_binding_files(
        &bs,
        &local,
        &[],
        &HashSet::new(),
        &HashSet::new(),
        &[],
        HostOs::current(),
    );

    assert_eq!(rows.len(), 3);
    let a = rows.iter().find(|r| r.name == "a.mp4").expect("a.mp4");
    let b = rows.iter().find(|r| r.name == "b.mp4").expect("b.mp4");
    let huge = rows
        .iter()
        .find(|r| r.name == "huge.zip")
        .expect("huge.zip");
    assert_eq!(resolve_file_status(a, &[]), FileSyncStatus::Queued);
    assert_eq!(resolve_file_status(b, &[]), FileSyncStatus::Queued);
    assert_eq!(
        resolve_file_status(huge, &[]),
        FileSyncStatus::SkippedTooLarge
    );

    let mut s = AppState::new();
    s.bindings = vec![bs];
    s.file_rows = rows;
    let mut ws = workspace::WorkspaceState::new();
    ws.scope = WorkspaceScope::Skipped;
    let skipped = ws.filtered_files(&s);
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].name, "huge.zip");
}

#[test]
fn merged_file_index_combines_synced_uploading_queued_and_cloud_only_files() {
    let bid = BindingId::new();
    let cid = ChannelId::new(-1_002);
    let root = PathBuf::from(r"D:\Courses\AlgoExpert");
    let bs = binding_status(bid, cid, root.clone(), SyncMode::OnDemand);
    let sha = Sha256Hex::parse(&"a".repeat(64)).unwrap();

    let local = vec![
        (
            RelPath::parse("synced.mp4").unwrap(),
            LocalFileMeta {
                size: 100,
                modified_at: 50,
                full_path: root.join("synced.mp4"),
            },
        ),
        (
            RelPath::parse("uploading.mp4").unwrap(),
            LocalFileMeta {
                size: 200,
                modified_at: 60,
                full_path: root.join("uploading.mp4"),
            },
        ),
        (
            RelPath::parse("queued.mp4").unwrap(),
            LocalFileMeta {
                size: 300,
                modified_at: 70,
                full_path: root.join("queued.mp4"),
            },
        ),
    ];
    let remote = vec![
        FileEntry {
            node_id: NodeId::new(),
            rel_path: RelPath::parse("synced.mp4").unwrap(),
            name: "synced.mp4".to_owned(),
            size: 100,
            mtime: 50,
            sha256: sha.clone(),
            msg_id: None,
            remote_file_id: None,
            device_id: DeviceId::new(),
        },
        FileEntry {
            node_id: NodeId::new(),
            rel_path: RelPath::parse("cloud.mp4").unwrap(),
            name: "cloud.mp4".to_owned(),
            size: 400,
            mtime: 80,
            sha256: sha,
            msg_id: None,
            remote_file_id: None,
            device_id: DeviceId::new(),
        },
    ];
    let transfers = vec![ActiveTransfer {
        id: ActiveTransfer::key(bid, "uploading.mp4"),
        binding_id: bid,
        file_name: "uploading.mp4".to_owned(),
        local_path: root.join("uploading.mp4"),
        folder_name: "AlgoExpert".to_owned(),
        channel_title: "Courses".to_owned(),
        remote_subfolder: "/AlgoExpert".to_owned(),
        direction: TransferDirection::Upload,
        phase: TransferPhase::Uploading,
        bytes_done: 84,
        bytes_total: 200,
        speed_bps: 1_000,
        eta_secs: Some(1),
        error_reason: None,
    }];
    let rows = merge_binding_files(
        &bs,
        &local,
        &remote,
        &HashSet::new(),
        &HashSet::new(),
        &transfers,
        HostOs::Windows,
    );
    assert_eq!(rows.len(), 4);
    let status_of = |name: &str| {
        let r = rows.iter().find(|r| r.name == name).unwrap();
        resolve_file_status(r, &transfers)
    };
    assert_eq!(status_of("synced.mp4"), FileSyncStatus::Synced);
    assert_eq!(
        status_of("uploading.mp4"),
        FileSyncStatus::Uploading { pct: 42 }
    );
    assert_eq!(status_of("queued.mp4"), FileSyncStatus::Queued);
    assert_eq!(status_of("cloud.mp4"), FileSyncStatus::CloudOnly);
}

#[test]
fn clicking_unsynced_folder_in_sidebar_lists_files_and_allows_local_open() {
    let t = graphite();
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().join("AlgoExpert");
    fs::create_dir_all(&root).expect("mkdir");
    fs::write(root.join("a.mp4"), b"video-a").expect("a.mp4");
    fs::write(root.join("b.mp4"), b"video-b").expect("b.mp4");
    let mut local = scan_local_folder_meta(&root);
    local.push((
        RelPath::parse("huge.zip").unwrap(),
        LocalFileMeta {
            size: tgtrunk_model::MAX_FILE_BYTES_FREE + 1,
            modified_at: 100,
            full_path: root.join("huge.zip"),
        },
    ));

    let bid = BindingId::new();
    let cid = ChannelId::new(-1_003);
    let mut s = AppState::new();
    s.set_online(true);
    s.bindings = vec![binding_status(bid, cid, root, SyncMode::Mirror)];
    s.file_index.set_local_scan(bid, local);
    s.refresh_file_index_rows();

    let tech = TechnicalPaths {
        data_dir: dir.path().to_path_buf(),
        db_path: dir.path().join("local.db"),
        log_path: dir.path().join("tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let mut v = UiViews::new(&s, tech);
    s.screen = ActiveScreen::Files;

    let home = buf_text(&draw(120, 30, &s, &mut v, &t));
    assert!(
        home.contains("AlgoExpert") && home.contains('3'),
        "sidebar must show merged count 3:\n{home}"
    );

    let folder_btn = v
        .workspace
        .hitmap
        .rect_of(HomeHitTarget::SidebarScope(WorkspaceScope::Folder(bid)))
        .expect("AlgoExpert sidebar row");
    let _ = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: folder_btn.x + 2,
            row: folder_btn.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut v.workspace,
    );
    assert_eq!(v.workspace.scope, WorkspaceScope::Folder(bid));

    let folder_txt = buf_text(&draw(120, 30, &s, &mut v, &t));
    assert!(
        folder_txt.contains("a.mp4")
            && folder_txt.contains("b.mp4")
            && folder_txt.contains("huge.zip")
            && folder_txt.contains("Queued")
            && folder_txt.contains("! >2 GB"),
        "folder view must list all 3 unsynced files:\n{folder_txt}"
    );

    let row0 = v
        .workspace
        .hitmap
        .rect_of(HomeHitTarget::FileRow(0))
        .expect("first row");
    let _ = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row0.x + 2,
            row: row0.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut v.workspace,
    );
    let _ = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row0.x + 2,
            row: row0.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut v.workspace,
    );
    let _ = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row0.x + 2,
            row: row0.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut v.workspace,
    );
    let open_act = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row0.x + 2,
            row: row0.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut v.workspace,
    );
    assert!(
        matches!(open_act, Some(Action::OpenExternal(ref p)) if p.ends_with("a.mp4")),
        "expected OpenExternal for a.mp4, got {open_act:?}"
    );
    let _ = Instant::now();
}

#[test]
fn merged_file_index_and_folder_cards_show_real_local_counts_never_zero() {
    let t = graphite();
    let dir = TempDir::new().expect("temp dir");
    let mk_local = |folder: &str, count: usize| {
        let root = dir.path().join(folder);
        fs::create_dir_all(&root).expect("mkdir");
        let mut entries = Vec::new();
        for i in 0..count {
            let name = format!("f{i:02}.mp4");
            fs::write(root.join(&name), b"x").expect("write");
            entries.push((
                RelPath::parse(&name).unwrap(),
                LocalFileMeta {
                    size: 100,
                    modified_at: 10,
                    full_path: root.join(&name),
                },
            ));
        }
        (root, entries)
    };
    let (r_algo, e_algo) = mk_local("AlgoExpert", 11);
    let (r_dsa, mut e_dsa) = mk_local("Udacity_DSA_v1.0.0", 41);
    e_dsa.push((
        RelPath::parse("huge.zip").unwrap(),
        LocalFileMeta {
            size: tgtrunk_model::MAX_FILE_BYTES_FREE + 5,
            modified_at: 10,
            full_path: r_dsa.join("huge.zip"),
        },
    ));
    let (r_empty, e_empty) = mk_local("EmptyDir", 0);

    let cid = ChannelId::new(-1_009);
    let (b_algo, b_dsa, b_empty) = (BindingId::new(), BindingId::new(), BindingId::new());
    let mut bs_algo = binding_status(b_algo, cid, r_algo, SyncMode::Mirror);
    bs_algo.sync_in_flight = true;
    bs_algo.pending_jobs = 11;
    let bs_dsa = binding_status(b_dsa, cid, r_dsa, SyncMode::Mirror);
    let bs_empty = binding_status(b_empty, cid, r_empty, SyncMode::Mirror);

    let mut s = AppState::new();
    s.set_online(true);
    s.bindings = vec![bs_algo, bs_dsa, bs_empty];
    s.file_index.set_local_scan(b_algo, e_algo);
    s.file_index.set_local_scan(b_dsa, e_dsa);
    s.file_index.set_local_scan(b_empty, e_empty);
    s.refresh_file_index_rows();

    let agg = s.file_index.aggregate_stats(&s.bindings);
    assert_eq!(agg.total_items, 53);
    assert_eq!(agg.skipped_items, 1);

    let tech = TechnicalPaths {
        data_dir: dir.path().to_path_buf(),
        db_path: dir.path().join("local.db"),
        log_path: dir.path().join("tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let mut v = UiViews::new(&s, tech);
    s.screen = ActiveScreen::Files;
    let home = buf_text(&draw(120, 32, &s, &mut v, &t));
    assert!(home.contains("AlgoExpert") && home.contains("11"), "{home}");
    assert!(
        home.contains("Udacity_DSA_v1…") && home.contains("42"),
        "{home}"
    );
    assert!(
        home.contains("EmptyDir") && home.contains("0 items"),
        "{home}"
    );
    assert!(home.contains("11 items (11 syncing)"), "{home}");
    assert!(home.contains("42 items (41 queued)"), "{home}");
    assert!(home.contains("53 items"), "{home}");
    assert!(!home.contains("...."), "{home}");
}

#[test]
fn switching_to_mirror_keeps_remote_file_visible_as_queued_then_downloading() {
    let bid = BindingId::new();
    let cid = ChannelId::new(-1_006_062_023_612);
    let bs = binding_status(
        bid,
        cid,
        PathBuf::from(r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG"),
        SyncMode::Mirror,
    );
    let remote = vec![FileEntry {
        node_id: NodeId::new(),
        rel_path: RelPath::parse("amazon.zip").unwrap(),
        name: "amazon.zip".to_owned(),
        size: 1_000,
        mtime: 1_700_000_000,
        sha256: Sha256Hex::parse(&"a".repeat(64)).unwrap(),
        msg_id: None,
        remote_file_id: Some("rf1".to_owned()),
        device_id: DeviceId::new(),
    }];

    // Even when synced_files was cleared on OnDemand -> Mirror switch, LoroTree remote row keeps it visible.
    let merged = super::runtime::merge_synced_and_remote_files(Vec::new(), remote);
    let rows = merge_binding_files(
        &bs,
        &[],
        &merged,
        &HashSet::new(),
        &HashSet::new(),
        &[],
        HostOs::Windows,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "amazon.zip");
    assert_eq!(rows[0].status, super::state::FileStatusKind::Pending(0));

    let dl = vec![ActiveTransfer {
        id: ActiveTransfer::key(bid, "amazon.zip"),
        binding_id: bid,
        file_name: "amazon.zip".to_owned(),
        local_path: PathBuf::new(),
        folder_name: "Amazon_SDE_Test_Series_GFG".to_owned(),
        channel_title: "Drive".to_owned(),
        remote_subfolder: "/Amazon_SDE_Test_Series_GFG".to_owned(),
        direction: TransferDirection::Download,
        phase: TransferPhase::Downloading,
        bytes_done: 500,
        bytes_total: 1_000,
        speed_bps: 500,
        eta_secs: Some(1),
        error_reason: None,
    }];
    let rows_dl = merge_binding_files(
        &bs,
        &[],
        &merged,
        &HashSet::new(),
        &HashSet::new(),
        &dl,
        HostOs::Windows,
    );
    assert_eq!(
        rows_dl[0].status,
        super::state::FileStatusKind::Transferring(50)
    );
}

#[test]
fn file_index_uses_exact_telegram_2000_mib_free_limit() {
    let dir = TempDir::new().expect("dir");
    let bid = BindingId::new();
    let cid = ChannelId::new(-1_009);
    let bs = binding_status(bid, cid, dir.path().to_path_buf(), SyncMode::Mirror);
    let local = vec![(
        RelPath::parse("over-2000-mib.bin").unwrap(),
        LocalFileMeta {
            size: tgtrunk_model::MAX_FILE_BYTES_FREE + 1,
            modified_at: 1_000,
            full_path: dir.path().join("over-2000-mib.bin"),
        },
    )];
    let rows = merge_binding_files(
        &bs,
        &local,
        &[],
        &HashSet::new(),
        &HashSet::new(),
        &[],
        HostOs::current(),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(
        resolve_file_status(&rows[0], &[]),
        FileSyncStatus::SkippedTooLarge,
        "2,000 MiB + 1 byte must be marked SkippedTooLarge (not 2,048 MiB)"
    );
}
