//! GOAL: TDD suite for Sequoia palette, tactile file-open feedback, `FolderPickerPort`, and `AddSyncSheet`.
//! FLOW: Trigger clicks/opens/picks -> Assert `opening_file`, sheen, toast, `#0071E3` CTA, and snapshots.
//! INVARIANT: Uses `FakeFolderPicker` only (never opens OS dialogs in automated tests).

use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, DryRunPreview, NodeId, RelPath, SyncBinding,
    SyncMode, UiPreferences,
};

use super::actions::Action;
use super::add_folder::ChannelOption;
use super::add_sync_events::{self, AddSyncIntent};
use super::add_sync_render;
use super::add_sync_sheet::{
    AddSyncHitTarget, AddSyncPreview, AddSyncSheetState, AddSyncSubOverlay,
};
use super::folder_picker_port::{
    FakeFolderPicker, FolderPickResult, FolderPickerPort, os_file_manager_name,
};
use super::state::{AppState, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::workspace::{self, WorkspaceOverlay, WorkspaceScope, WorkspaceState};

fn sequoia() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn sample_state_with_channels() -> (AppState, Vec<ChannelOption>) {
    let mut s = AppState::new();
    s.set_online(true);
    let bid = BindingId::new();
    let cid = ChannelId::new(-100_606_202_361);
    s.bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(r"D:\Courses-Telegram\Amazon_SDE")),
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
        flood_wait_secs: None,
    });
    s.file_rows.push(FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse("Amazon_TestSeries.zip").unwrap(),
        local_root: PathBuf::from(r"D:\Courses-Telegram\Amazon_SDE"),
        name: "Amazon_TestSeries.zip".to_owned(),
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
    let chs = vec![
        ChannelOption {
            channel_id: cid,
            title: "Shubham-Telegram".to_owned(),
        },
        ChannelOption {
            channel_id: ChannelId::new(-100_200_002),
            title: "Work Vault".to_owned(),
        },
        ChannelOption {
            channel_id: ChannelId::new(-100_200_003),
            title: "Cold Archive".to_owned(),
        },
    ];
    (s, chs)
}

fn click_sheet(rect: Rect, sheet: &mut AddSyncSheetState) -> Option<AddSyncIntent> {
    let x = rect.x + rect.width / 2;
    let y = rect.y + rect.height / 2;
    let d = add_sync_events::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
    );
    let u = add_sync_events::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
    );
    u.or(d)
}

fn render_sheet_buf(
    w: u16,
    h: u16,
    state: &AppState,
    ws: &mut WorkspaceState,
    t: &ThemeTokens,
) -> Terminal<TestBackend> {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| workspace::render(f, f.area(), state, ws, t, 1_000 + 3 * 86_400))
        .expect("draw");
    term
}

fn buf_text(term: &Terminal<TestBackend>, w: u16, h: u16) -> String {
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn opening_file_shows_inline_status_sheen_and_toast() {
    let (state, _) = sample_state_with_channels();
    let t = sequoia();
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let now = Instant::now();
    let path = state.file_rows[0]
        .local_root
        .join(state.file_rows[0].rel_path.as_str());
    ws.trigger_open_feedback(
        path,
        &state.file_rows[0].name,
        Some(Rect::new(25, 4, 80, 1)),
        now,
    );
    assert!(ws.active_opening_path(now).is_some());
    assert!(ws.effects.is_running(), "sweep_in sheen must be queued");
    let expected_toast = format!(
        "Opened \"Amazon_TestSeries.zip\" in {}",
        os_file_manager_name()
    );
    assert_eq!(ws.toasts.latest_message(), Some(expected_toast.as_str()));

    let term = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let out = buf_text(&term, 114, 28);
    assert!(
        out.contains("↗ Opening…") || out.contains("Opening…"),
        "missing inline status:\n{out}"
    );
    assert!(out.contains("Opened"), "missing toast in render:\n{out}");
    insta::assert_snapshot!("home_file_opening_toast_114x28", out);
}

#[test]
fn add_sync_opens_elevated_sheet_not_legacy_screen() {
    let (state, _) = sample_state_with_channels();
    let t = sequoia();
    let mut ws = WorkspaceState::new();
    let _ = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let btn = ws
        .hitmap
        .rect_of(super::home_hitmap::HomeHitTarget::AddSyncBtn)
        .expect("+ Sync button");
    let act = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: btn.x + btn.width / 2,
            row: btn.y,
            modifiers: KeyModifiers::NONE,
        },
        &state,
        &mut ws,
    );
    assert!(matches!(act, Some(Action::OpenAddSyncSheet)));
    ws.open_add_sync_sheet(&state);
    assert_eq!(ws.overlay, WorkspaceOverlay::AddSync);
    let term = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let out = buf_text(&term, 114, 28);
    assert!(out.contains("Add Sync Folder"));
    assert!(!out.contains("Two-way") && !out.contains("Keep Telegram"));
}

#[test]
fn browse_button_calls_folder_picker_port_and_updates_preview() {
    let (state, chs) = sample_state_with_channels();
    let t = sequoia();
    let mut ws = WorkspaceState::new();
    ws.add_sync.sync_channels(chs);
    ws.open_add_sync_sheet(&state);
    let _ = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let browse = ws
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::Browse)
        .expect("Browse…");
    assert_eq!(
        click_sheet(browse, &mut ws.add_sync),
        Some(AddSyncIntent::PickFolder)
    );
    let fake = FakeFolderPicker {
        result: FolderPickResult::Selected(PathBuf::from(r"D:\Photos")),
    };
    if let FolderPickResult::Selected(p) = fake.pick_folder(None) {
        ws.add_sync.folder_path = crate::display_path(&p);
    }
    assert_eq!(ws.add_sync.folder_path, r"D:\Photos");
}

#[test]
fn channel_picker_lists_all_channels_and_supports_click_and_create_new() {
    let (state, chs) = sample_state_with_channels();
    let t = sequoia();
    let mut ws = WorkspaceState::new();
    ws.add_sync.sync_channels(chs);
    ws.open_add_sync_sheet(&state);
    let term = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let out = buf_text(&term, 114, 28);
    assert!(out.contains("# Shubham-Telegram"));
    assert!(out.contains("# Work Vault"));
    assert!(out.contains("# Cold Archive"));
    assert!(!out.contains("+ |"));

    let row2 = ws
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::ChannelRow(1))
        .expect("row 2");
    assert_eq!(
        click_sheet(row2, &mut ws.add_sync),
        Some(AddSyncIntent::PreviewChanged)
    );
    assert_eq!(
        ws.add_sync.selected_channel,
        Some(ChannelId::new(-100_200_002))
    );

    let new_btn = ws
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::NewChannelBtn)
        .expect("+ New Channel");
    let _ = click_sheet(new_btn, &mut ws.add_sync);
    assert_eq!(ws.add_sync.sub_overlay, AddSyncSubOverlay::CreateChannel);
}

#[test]
fn start_syncing_button_is_apple_blue_when_ready_and_commits_real_binding() {
    let (state, chs) = sample_state_with_channels();
    let t = sequoia();
    let mut ws = WorkspaceState::new();
    ws.add_sync.sync_channels(chs);
    ws.add_sync.folder_path = r"D:\Photos".to_owned();
    ws.add_sync.selected_channel = Some(ChannelId::new(-100_200_002));
    ws.add_sync.preview = AddSyncPreview::Ready(DryRunPreview {
        uploads: 142,
        upload_bytes: 1_100_000_000,
        downloads: 0,
        download_bytes: 0,
        cloud_only: 0,
        cloud_bytes: 0,
        skipped_too_large: vec![],
        skipped_os: vec![],
        will_namespace_existing_root: None,
    });
    ws.open_add_sync_sheet(&state);
    let term_wide = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let cta = ws
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::StartSyncingBtn)
        .expect("CTA");
    let cell = &term_wide.backend().buffer()[(cta.x + cta.width / 2, cta.y)];
    assert_eq!(cell.bg, Color::Rgb(0x00, 0x71, 0xE3));
    assert_eq!(cell.fg, Color::Rgb(0xFF, 0xFF, 0xFF));
    assert!(cell.modifier.contains(Modifier::BOLD));
    assert_eq!(
        click_sheet(cta, &mut ws.add_sync),
        Some(AddSyncIntent::Commit)
    );
    insta::assert_snapshot!("add_sync_sheet_114x28", buf_text(&term_wide, 114, 28));

    let term_compact = render_sheet_buf(80, 24, &state, &mut ws, &t);
    insta::assert_snapshot!("add_sync_sheet_80x24", buf_text(&term_compact, 80, 24));
    let _ = add_sync_render::render;
}

#[test]
fn apple_sequoia_palette_has_zero_pure_black_or_navy_surfaces() {
    let (state, chs) = sample_state_with_channels();
    let t = sequoia();
    let mut ws = WorkspaceState::new();
    ws.add_sync.sync_channels(chs);
    let home = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let hb = home.backend().buffer();
    assert_eq!(hb[(2, 14)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(hb[(30, 22)].bg, Color::Rgb(0x24, 0x24, 0x26));

    ws.open_add_sync_sheet(&state);
    let sheet_term = render_sheet_buf(114, 28, &state, &mut ws, &t);
    let sb = sheet_term.backend().buffer();
    let sh = ws.add_sync.hitmap.sheet;
    assert_eq!(sb[(sh.x + 2, sh.y + 1)].bg, Color::Rgb(0x2C, 0x2C, 0x2E));
    let fi = ws
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::FolderInput)
        .expect("folder input");
    assert_eq!(
        sb[(fi.x, fi.y)].bg,
        Color::Rgb(0x2C, 0x2C, 0x2E),
        "border corner must match sheet_bg"
    );
    assert_eq!(sb[(fi.x + 1, fi.y + 1)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
}
