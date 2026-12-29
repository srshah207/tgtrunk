//! GOAL: TDD verification for real mouse interactivity, `HomeHitMap`, Spotlight, `.zip` Quick Look, and `Home` snapshots.
//! FLOW: Render Workspace/Spotlight/QuickLook -> Click exact hitmap centers -> Assert actions & state transitions.
//! INVARIANT: Zero clipped right-edge toolbar icons; zero stark white selection bars; zero numeric IDs on Home.

use std::io::Write;
use std::path::PathBuf;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, NodeId, RelPath, SyncBinding, SyncMode,
    UiPreferences,
};

use super::actions::Action;
use super::home_hitmap::HomeHitTarget;
use super::quick_look::{self, QuickLookContent};
use super::spotlight;
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind};
use super::theme::{ThemeTokens, wcag_contrast_ratio};
use super::workspace::{self, WorkspaceOverlay, WorkspaceScope, WorkspaceState};

fn theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn sample_drive() -> (AppState, BindingId, ChannelId) {
    let mut s = AppState::new();
    s.set_online(true);
    let bid = BindingId::new();
    let cid = ChannelId::new(-100_606_202_361);
    s.bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(
                r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG",
            )),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 0,
        },
        channel_title: "Shubham-Telegram".to_owned(),
        checkpoint_msg_id: None,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 1,
        sync_in_flight: false,
    });
    s.file_rows.push(FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse("Amazon_SDE_GFG_01_TestSeries_Complete.zip").unwrap(),
        local_root: PathBuf::from(r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG"),
        name: "Amazon_SDE_GFG_01_TestSeries_Complete.zip".to_owned(),
        size: 229_008_998,
        modified_unix: 1_000,
        primary_channel_title: "Shubham-Telegram".to_owned(),
        channel_id: cid,
        other_channels: Vec::new(),
        status: FileStatusKind::Synced,
        msg_id: None,
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: None,
    });
    (s, bid, cid)
}

fn draw_ws(w: u16, h: u16, state: &AppState, ws: &mut WorkspaceState, t: &ThemeTokens) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| workspace::render(f, f.area(), state, ws, t, 1_000 + 3 * 86_400))
        .expect("draw");
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn click_rect(
    rect: Rect,
    button: MouseButton,
    state: &AppState,
    ws: &mut WorkspaceState,
) -> Option<Action> {
    let x = rect.x + rect.width / 2;
    let y = rect.y + rect.height / 2;
    let down = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(button),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        state,
        ws,
    );
    let up = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(button),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        state,
        ws,
    );
    up.or(down)
}

#[test]
fn mouse_click_every_toolbar_and_sidebar_target_changes_state() {
    let (state, bid, cid) = sample_drive();
    let t = theme();
    let mut ws = WorkspaceState::new();
    let _ = draw_ws(120, 32, &state, &mut ws, &t);

    let r = ws
        .hitmap
        .rect_of(HomeHitTarget::SearchPill)
        .expect("search pill");
    assert!(matches!(
        click_rect(r, MouseButton::Left, &state, &mut ws),
        Some(Action::OpenSpotlight)
    ));

    let r = ws
        .hitmap
        .rect_of(HomeHitTarget::AddSyncBtn)
        .expect("add sync");
    assert!(matches!(
        click_rect(r, MouseButton::Left, &state, &mut ws),
        Some(Action::Navigate(ActiveScreen::AddFolder))
    ));

    let r = ws
        .hitmap
        .rect_of(HomeHitTarget::InspectorBtn)
        .expect("inspector");
    assert!(click_rect(r, MouseButton::Left, &state, &mut ws).is_none());
    assert!(ws.inspector_open);

    let r = ws
        .hitmap
        .rect_of(HomeHitTarget::SettingsBtn)
        .expect("settings");
    assert!(matches!(
        click_rect(r, MouseButton::Left, &state, &mut ws),
        Some(Action::OpenSettings(_))
    ));

    for scope in [
        WorkspaceScope::AllFiles,
        WorkspaceScope::Recent,
        WorkspaceScope::Skipped,
        WorkspaceScope::Folder(bid),
        WorkspaceScope::Channel(cid),
        WorkspaceScope::Home,
    ] {
        let r = ws
            .hitmap
            .rect_of(HomeHitTarget::SidebarScope(scope))
            .expect("sidebar item");
        let _ = click_rect(r, MouseButton::Left, &state, &mut ws);
        assert_eq!(ws.scope, scope);
    }

    let r = ws
        .hitmap
        .rect_of(HomeHitTarget::SidebarAddChannel)
        .expect("+ channel");
    assert!(matches!(
        click_rect(r, MouseButton::Left, &state, &mut ws),
        Some(Action::OpenCreateChannel)
    ));
}

#[test]
fn mouse_double_click_file_row_emits_open_local_intent() {
    let (state, _, _) = sample_drive();
    let t = theme();
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let _ = draw_ws(120, 32, &state, &mut ws, &t);

    let r = ws.hitmap.rect_of(HomeHitTarget::FileRow(0)).expect("row 0");
    assert!(click_rect(r, MouseButton::Left, &state, &mut ws).is_none());
    let second = click_rect(r, MouseButton::Left, &state, &mut ws);
    assert!(
        matches!(second, Some(Action::OpenExternal(ref p)) if p.contains("Amazon_SDE_GFG_01_TestSeries_Complete.zip")),
        "expected OpenExternal on double-click, got {second:?}"
    );
}

#[test]
fn mouse_right_click_file_row_opens_context_menu_at_cursor() {
    let (state, _, _) = sample_drive();
    let t = theme();
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let _ = draw_ws(120, 32, &state, &mut ws, &t);

    let r = ws.hitmap.rect_of(HomeHitTarget::FileRow(0)).expect("row 0");
    let _ = click_rect(r, MouseButton::Right, &state, &mut ws);
    assert_eq!(ws.overlay, WorkspaceOverlay::ContextMenu);
    assert_eq!(
        ws.menu_anchor,
        Some((r.x + r.width / 2, r.y + r.height / 2))
    );
}

#[test]
fn toolbar_rightmost_button_never_clips_at_80x24_and_120x32() {
    let (state, _, _) = sample_drive();
    let t = theme();
    for (w, h) in [(80_u16, 24_u16), (114, 28), (120, 32)] {
        let mut ws = WorkspaceState::new();
        let out = draw_ws(w, h, &state, &mut ws, &t);
        let btn = ws
            .hitmap
            .rect_of(HomeHitTarget::SettingsBtn)
            .expect("settings btn");
        assert!(btn.right() < w, "settings btn clipped at {w}x{h}: {btn:?}");
        let row0 = out.lines().next().expect("row 0");
        assert!(row0.contains("⚙"), "row 0 missing ⚙ at {w}x{h}: {row0:?}");
        assert!(!row0.contains("[⚙"), "raw bracket in {row0:?}");
        assert!(
            ws.hitmap.rect_of(HomeHitTarget::TransfersBtn).is_none(),
            "↑ hidden when 0 active"
        );
    }
}

#[test]
fn selected_row_uses_apple_blue_not_white_and_graphite_surfaces_accurate() {
    let (state, _, _) = sample_drive();
    let t = theme();
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let mut term = Terminal::new(TestBackend::new(120, 32)).expect("term");
    term.draw(|f| workspace::render(f, f.area(), &state, &mut ws, &t, 1_000 + 3 * 86_400))
        .expect("draw");
    let buf = term.backend().buffer();
    assert_eq!(buf[(2, 1)].bg, Color::Rgb(0x1B, 0x1B, 0x1E));
    assert_eq!(buf[(30, 12)].bg, Color::Rgb(0x23, 0x23, 0x26));
    let r = ws.hitmap.rect_of(HomeHitTarget::FileRow(0)).expect("row 0");
    for x in r.left()..r.right() {
        let cell = &buf[(x, r.y)];
        assert_eq!(cell.bg, Color::Rgb(0x00, 0x66, 0xCC));
        if !cell.symbol().trim().is_empty() {
            assert!(wcag_contrast_ratio(cell.fg, cell.bg) >= 4.5);
        }
    }
}

#[test]
fn spotlight_search_finds_files_folders_channels_and_commands() {
    let (state, _, _) = sample_drive();
    let amz = spotlight::search(&state, "amazon");
    assert!(amz.iter().any(|h| {
        h.label
            .contains("Amazon_SDE_GFG_01_TestSeries_Complete.zip")
    }));
    let set = spotlight::search(&state, "settings");
    assert!(
        set.iter()
            .any(|h| h.group == "COMMANDS" && h.label == "Open Settings")
    );
    let cmd = spotlight::search(&state, "insptr");
    assert!(cmd.iter().any(|h| h.label == "Toggle Inspector"));
}

#[test]
fn quick_look_inspects_real_zip_archive_entries_safely() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let zip_path = dir.path().join("sample.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create zip");
        let mut zw = zip::ZipWriter::new(file);
        zw.start_file(
            "module-1/README.md",
            zip::write::SimpleFileOptions::default(),
        )
        .expect("start file");
        zw.write_all(b"hello zip").expect("write zip entry");
        zw.finish().expect("finish zip");
    }
    let row = FileRow {
        node_id: NodeId::new(),
        binding_id: BindingId::new(),
        rel_path: RelPath::parse("sample.zip").unwrap(),
        local_root: dir.path().to_path_buf(),
        name: "sample.zip".to_owned(),
        size: 128,
        modified_unix: 0,
        primary_channel_title: "Work".to_owned(),
        channel_id: ChannelId::new(-1_001),
        other_channels: Vec::new(),
        status: FileStatusKind::Synced,
        msg_id: None,
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: None,
    };
    match quick_look::load_preview_content(&row) {
        QuickLookContent::ArchiveSummary {
            entry_count,
            entries,
            ..
        } => {
            assert_eq!(entry_count, 1);
            assert_eq!(entries[0].0, "module-1/README.md");
        }
        other => panic!("expected ArchiveSummary, got {other:?}"),
    }
}

#[test]
fn home_overview_renders_kpi_cards_folder_cards_and_recent_files_cleanly() {
    let (state, _, _) = sample_drive();
    let t = theme();
    for (w, h, snap_name) in [
        (80_u16, 24_u16, "home_overview_80x24"),
        (114, 28, "home_overview_114x28"),
        (140, 38, "home_overview_140x38"),
    ] {
        let mut ws = WorkspaceState::new();
        let out = draw_ws(w, h, &state, &mut ws, &t);
        assert!(out.contains("STORAGE") && out.contains("FOLDERS") && out.contains("CHANNELS"));
        if w >= 114 {
            assert!(out.contains("SYNCED STORAGE"));
            assert!(out.contains("SYNCED FOLDERS"));
            assert!(out.contains("TELEGRAM CHANNELS"));
        }
        assert!(out.contains("YOUR SYNCED FOLDERS"));
        assert!(out.contains("RECENT FILES"));
        insta::assert_snapshot!(snap_name, out);
    }
}
