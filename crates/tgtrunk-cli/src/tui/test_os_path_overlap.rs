//! GOAL: TDD regression tests for cross-OS paths, smart channel defaults, conflict UX, CTA state, and zero `U+26A0`.
//! FLOW: Seed realistic multi-channel bindings -> Assert plain-English conflict, disabled CTA, and monochrome glyphs.
//! INVARIANT: Fails before fix; passes across Windows, macOS, and Linux semantics on every host OS.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, DryRunPreview, NodeId, RelPath, SyncBinding,
    SyncMode, UiPreferences,
};

use super::add_folder::ChannelOption;
use super::add_sync_events::{self, AddSyncIntent};
use super::add_sync_sheet::{AddSyncHitTarget, AddSyncPreview};
use super::onboarding_port::RenderClock;
use super::runtime::{UiViews, render_screen};
use super::settings::TechnicalPaths;
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, HitRegistry};
use super::theme::ThemeTokens;
use super::workspace::WorkspaceOverlay;

fn graphite() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn seeded_three_channel_app() -> (AppState, UiViews, ChannelId, ChannelId, ChannelId) {
    let mut s = AppState::new();
    s.set_online(true);
    let root_cid = ChannelId::new(-1_006_062_023_612);
    let courses_cid = ChannelId::new(-1_006_062_023_700);
    let drive_cid = ChannelId::new(-1_006_062_023_800);
    let bid = BindingId::new();
    s.bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: root_cid,
            local_root: Some(PathBuf::from(
                r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG",
            )),
            remote_prefix: None,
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
        synced_count: 1,
        sync_in_flight: false,
        flood_wait_secs: None,
    });
    s.file_rows.push(FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse("huge-archive.zip").unwrap(),
        local_root: PathBuf::from(r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG"),
        name: "huge-archive.zip".to_owned(),
        size: 2_500_000_000,
        modified_unix: 1_000,
        primary_channel_title: "Shubham-TelegramDrive".to_owned(),
        channel_id: root_cid,
        other_channels: Vec::new(),
        status: FileStatusKind::Skipped,
        msg_id: None,
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: Some("File exceeds 2 GB Telegram limit".to_owned()),
    });
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let mut views = UiViews::new(&s, tech);
    views.workspace.add_sync.sync_channels(vec![
        ChannelOption {
            channel_id: root_cid,
            title: "Shubham-TelegramDrive".to_owned(),
        },
        ChannelOption {
            channel_id: courses_cid,
            title: "Courses [TD]".to_owned(),
        },
        ChannelOption {
            channel_id: drive_cid,
            title: "Drive".to_owned(),
        },
    ]);
    s.screen = ActiveScreen::Files;
    (s, views, root_cid, courses_cid, drive_cid)
}

fn render_all(w: u16, h: u16, s: &AppState, v: &mut UiViews, t: &ThemeTokens) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    let mut hits = HitRegistry::default();
    term.draw(|f| {
        render_screen(
            f,
            s,
            v,
            t,
            &mut hits,
            1_000 + 3 * 86_400,
            RenderClock { elapsed_ms: 0 },
        );
    })
    .expect("draw");
    term.backend().buffer().clone()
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

#[test]
fn add_sync_auto_selects_first_non_root_bound_channel() {
    let (s, mut v, _root_cid, courses_cid, _drive_cid) = seeded_three_channel_app();
    v.workspace.open_add_sync_sheet(&s);
    assert_eq!(
        v.workspace.add_sync.selected_channel,
        Some(courses_cid),
        "must skip root-bound # Shubham-TelegramDrive and auto-select # Courses [TD]"
    );
}

#[test]
fn add_sync_sheet_enables_blue_start_syncing_for_second_folder_on_same_channel() {
    let t = graphite();
    let (s, mut v, root_cid, _courses_cid, _drive_cid) = seeded_three_channel_app();
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.folder_path = r"D:\Courses-Telegram\ABC_Java".to_owned();
    v.workspace.add_sync.selected_channel = Some(root_cid);
    v.workspace.add_sync.preview = AddSyncPreview::Ready(DryRunPreview {
        uploads: 2,
        upload_bytes: 1_024,
        downloads: 0,
        download_bytes: 0,
        cloud_only: 0,
        cloud_bytes: 0,
        skipped_too_large: vec![],
        skipped_os: vec![],
        will_namespace_existing_root: Some((
            "Amazon_SDE_Test_Series_GFG".to_owned(),
            "ABC_Java".to_owned(),
        )),
    });
    v.workspace.add_sync.subfolder = "ABC_Java".to_owned();

    let buf = render_all(114, 28, &s, &mut v, &t);
    let txt = buf_text(&buf);
    assert!(
        !txt.contains("already syncs") && !txt.contains("invalid state"),
        "must not block disjoint N:1 folder on root-bound channel:\n{txt}"
    );
    assert!(
        txt.contains("/ABC_Java") && txt.contains("no re-upload"),
        "expected /ABC_Java summary and zero-reupload note:\n{txt}"
    );
    assert!(
        !txt.contains("1 folder (Root)") && txt.contains("1 folder"),
        "expected clean '1 folder' label without '(Root)' lock:\n{txt}"
    );

    let cta = v
        .workspace
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::StartSyncingBtn)
        .expect("CTA rect");
    let cell = &buf[(cta.x + cta.width / 2, cta.y)];
    assert_eq!(cell.bg, Color::Rgb(0x00, 0x71, 0xE3));
    assert_eq!(cell.fg, Color::Rgb(0xFF, 0xFF, 0xFF));
    assert!(cell.modifier.contains(Modifier::BOLD));
}

#[test]
fn root_bound_channel_conflict_shows_plain_english_and_disables_start_syncing() {
    let t = graphite();
    let (s, mut v, root_cid, _courses_cid, _drive_cid) = seeded_three_channel_app();
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.folder_path = r"D:\Courses-Telegram\ABC_Java".to_owned();
    v.workspace.add_sync.selected_channel = Some(root_cid);
    v.workspace.add_sync.error =
        Some("invalid state: channel subtree '/' overlaps existing binding subtree '/'".to_owned());
    v.workspace.add_sync.preview = AddSyncPreview::Ready(DryRunPreview {
        uploads: 2,
        upload_bytes: 1_024,
        downloads: 0,
        download_bytes: 0,
        cloud_only: 0,
        cloud_bytes: 0,
        skipped_too_large: vec![],
        skipped_os: vec![],
        will_namespace_existing_root: None,
    });
    assert!(
        !v.workspace.add_sync.can_submit(),
        "Start Syncing must stay disabled while a conflict error is active"
    );

    let buf = render_all(114, 28, &s, &mut v, &t);
    let txt = buf_text(&buf);
    assert!(
        !txt.contains("invalid state") && !txt.contains("subtree '/'"),
        "raw backend error leaked into sheet:\n{txt}"
    );
    assert!(
        txt.contains("Shubham-TelegramDrive") && txt.contains("Courses [TD]"),
        "expected plain-English conflict naming bound channel and empty alternative:\n{txt}"
    );
    assert!(
        txt.contains("1 folder") && !txt.contains("1 folder (Root)"),
        "expected clean '1 folder' label without '(Root)' lock:\n{txt}"
    );

    let cta = v
        .workspace
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::StartSyncingBtn)
        .expect("CTA rect");
    let cell = &buf[(cta.x + cta.width / 2, cta.y)];
    assert_eq!(cell.bg, Color::Rgb(0x34, 0x34, 0x38));

    let click_down = add_sync_events::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: cta.x + cta.width / 2,
            row: cta.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut v.workspace.add_sync,
    );
    let click_up = add_sync_events::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: cta.x + cta.width / 2,
            row: cta.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut v.workspace.add_sync,
    );
    let enter = add_sync_events::handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut v.workspace.add_sync,
    );
    assert_ne!(click_down, Some(AddSyncIntent::Commit));
    assert_ne!(click_up, Some(AddSyncIntent::Commit));
    assert_ne!(enter, Some(AddSyncIntent::Commit));
}

#[test]
fn enabled_start_syncing_uses_white_bold_on_apple_blue() {
    let t = graphite();
    let (s, mut v, _root_cid, courses_cid, _drive_cid) = seeded_three_channel_app();
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.folder_path = r"D:\Courses-Telegram\ABC_Java".to_owned();
    v.workspace.add_sync.selected_channel = Some(courses_cid);
    v.workspace.add_sync.preview = AddSyncPreview::Ready(DryRunPreview {
        uploads: 4,
        upload_bytes: 4_096,
        downloads: 0,
        download_bytes: 0,
        cloud_only: 0,
        cloud_bytes: 0,
        skipped_too_large: vec![],
        skipped_os: vec![],
        will_namespace_existing_root: None,
    });
    assert!(v.workspace.add_sync.can_submit());
    let buf = render_all(114, 28, &s, &mut v, &t);
    let cta = v
        .workspace
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::StartSyncingBtn)
        .expect("CTA rect");
    let cell = &buf[(cta.x + cta.width / 2, cta.y)];
    assert_eq!(cell.bg, Color::Rgb(0x00, 0x71, 0xE3));
    assert_eq!(cell.fg, Color::Rgb(0xFF, 0xFF, 0xFF));
    assert!(cell.modifier.contains(Modifier::BOLD));
}

#[test]
fn zero_color_emoji_warning_sign_anywhere_in_rendered_ui() {
    let t = graphite();
    let (mut s, mut v, root_cid, _courses_cid, _drive_cid) = seeded_three_channel_app();

    // Home (with skipped >2 GB file + Offline banner)
    s.set_online(false);
    let home = buf_text(&render_all(114, 28, &s, &mut v, &t));
    assert!(!home.contains('\u{26A0}'), "U+26A0 found in Home:\n{home}");

    // AllFiles (skipped file status column)
    v.workspace.scope = super::workspace::WorkspaceScope::AllFiles;
    let all_files = buf_text(&render_all(114, 28, &s, &mut v, &t));
    assert!(
        !all_files.contains('\u{26A0}'),
        "U+26A0 found in AllFiles:\n{all_files}"
    );

    // AddSyncSheet in conflict state
    s.set_online(true);
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.selected_channel = Some(root_cid);
    v.workspace.add_sync.error = Some("Conflict".to_owned());
    let sheet = buf_text(&render_all(114, 28, &s, &mut v, &t));
    assert!(
        !sheet.contains('\u{26A0}'),
        "U+26A0 found in AddSyncSheet:\n{sheet}"
    );

    // Spotlight
    v.workspace.set_overlay(WorkspaceOverlay::None);
    v.spotlight_open = true;
    let spot = buf_text(&render_all(114, 28, &s, &mut v, &t));
    assert!(
        !spot.contains('\u{26A0}'),
        "U+26A0 found in Spotlight:\n{spot}"
    );

    // TransfersPopover
    v.spotlight_open = false;
    v.workspace.set_overlay(WorkspaceOverlay::Transfers);
    let xfer = buf_text(&render_all(114, 28, &s, &mut v, &t));
    assert!(
        !xfer.contains('\u{26A0}'),
        "U+26A0 found in TransfersPopover:\n{xfer}"
    );

    // Settings
    v.workspace.set_overlay(WorkspaceOverlay::None);
    s.screen = ActiveScreen::Settings;
    let set = buf_text(&render_all(114, 28, &s, &mut v, &t));
    assert!(
        !set.contains('\u{26A0}'),
        "U+26A0 found in Settings:\n{set}"
    );
}
