//! GOAL: Headless TDD tests for Phase 2 macOS Home Workspace, Inspector, Transfers, Context Menu, and Toasts.
//! FLOW: Build sample bindings/files -> Render at 80x24 & 102x28 & 120x32 -> Verify chrome, scopes, overlays.
//! INVARIANT: Zero numeric IDs or color emoji in default views; zero `Instant::now()` inside render.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, MessageId, NodeId, RelPath, Sha256Hex,
    SyncBinding, SyncMode, UiPreferences,
};

use super::state::{AppState, ConnectionStatus, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::toast::{TOAST_TTL, ToastStack, ToastTone};
use super::widgets::pluralize;
use super::workspace::{self, WorkspaceOverlay, WorkspaceScope, WorkspaceState};

fn theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn sample_app() -> AppState {
    let mut s = AppState::new();
    s.set_online(true);
    let b1 = BindingId::new();
    let b2 = BindingId::new();
    s.bindings = vec![
        BindingStatus {
            binding: SyncBinding {
                binding_id: b1,
                channel_id: ChannelId::new(-100_111),
                local_root: Some(PathBuf::from(r"D:\Projects\Work")),
                remote_prefix: None,
                sync_mode: SyncMode::Mirror,
                delete_policy: DeletePolicy::KeepRemote,
                paused: false,
                created_at: 0,
            },
            channel_title: "Work Vault".to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 1,
            synced_count: 2,
            sync_in_flight: true,
            flood_wait_secs: None,
        },
        BindingStatus {
            binding: SyncBinding {
                binding_id: b2,
                channel_id: ChannelId::new(-100_222),
                local_root: Some(PathBuf::from(r"D:\Photos")),
                remote_prefix: None,
                sync_mode: SyncMode::OnDemand,
                delete_policy: DeletePolicy::KeepRemote,
                paused: false,
                created_at: 0,
            },
            channel_title: "Family Photos".to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 1,
            sync_in_flight: false,
            flood_wait_secs: None,
        },
    ];
    s.file_rows = vec![
        FileRow {
            node_id: NodeId::new(),
            binding_id: b1,
            rel_path: RelPath::parse("Q4-Roadmap.pdf").unwrap(),
            local_root: PathBuf::from(r"D:\Projects\Work"),
            name: "Q4-Roadmap.pdf".to_owned(),
            size: 4_404_019,
            modified_unix: 1000,
            primary_channel_title: "Work Vault".to_owned(),
            channel_id: ChannelId::new(-100_111),
            other_channels: vec!["Cold Archive".to_owned()],
            status: FileStatusKind::Synced,
            msg_id: Some(MessageId::new(42)),
            sha256: Some(Sha256Hex::parse(&"a".repeat(64)).unwrap()),
            checkpoint_msg_id: Some(MessageId::new(50)),
            skip_reason: None,
        },
        FileRow {
            node_id: NodeId::new(),
            binding_id: b1,
            rel_path: RelPath::parse("Raw-Cut.mov").unwrap(),
            local_root: PathBuf::from(r"D:\Projects\Work"),
            name: "Raw-Cut.mov".to_owned(),
            size: 2_500_000_000,
            modified_unix: 900,
            primary_channel_title: "Work Vault".to_owned(),
            channel_id: ChannelId::new(-100_111),
            other_channels: Vec::new(),
            status: FileStatusKind::Skipped,
            msg_id: None,
            sha256: None,
            checkpoint_msg_id: None,
            skip_reason: Some("Exceeds 2 GB limit".to_owned()),
        },
    ];
    s.transfers
        .record_progress(super::transfers::ActiveTransfer {
            id: super::transfers::ActiveTransfer::key(b1, "Mockup-v3.png"),
            binding_id: b1,
            file_name: "Mockup-v3.png".to_owned(),
            local_path: PathBuf::from(r"D:\Projects\Work\Mockup-v3.png"),
            folder_name: "Work".to_owned(),
            channel_title: "Work Vault".to_owned(),
            remote_subfolder: "/".to_owned(),
            direction: tgtrunk_model::TransferDirection::Upload,
            phase: super::transfers::TransferPhase::Uploading,
            bytes_done: 12_000_000,
            bytes_total: 18_000_000,
            speed_bps: 0,
            eta_secs: None,
            error_reason: None,
        });
    s
}

fn render_ws(w: u16, h: u16, state: &AppState, ws: &mut WorkspaceState) -> String {
    let t = theme();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| workspace::render(f, f.area(), state, ws, &t, 1_100))
        .expect("draw");
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn toast_stack_caps_three_pauses_on_hover_and_dismisses_on_click() {
    let t0 = Instant::now();
    let mut stack = ToastStack::default();
    for i in 0..5 {
        stack.push(format!("Synced {i}"), ToastTone::Ok, t0);
    }
    assert_eq!(stack.visible_count(), 3);
    stack.hovered = true;
    stack.prune_expired(t0 + TOAST_TTL + Duration::from_secs(1));
    assert_eq!(stack.visible_count(), 3);
    stack.hovered = false;
    stack.prune_expired(t0 + TOAST_TTL + Duration::from_secs(1));
    assert_eq!(stack.visible_count(), 0);

    stack.push("Click me", ToastTone::Warn, t0);
    let t = theme();
    let mut term = Terminal::new(TestBackend::new(100, 28)).expect("term");
    term.draw(|f| stack.render(f, f.area(), &t)).expect("draw");
    let hit = stack.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 85,
        row: 24,
        modifiers: KeyModifiers::NONE,
    });
    assert!(hit);
    assert_eq!(stack.visible_count(), 0);
}

#[test]
fn workspace_renders_full_height_sidebar_channel_view_empty_and_offline() {
    let state = sample_app();
    let mut ws = WorkspaceState::new();
    let out = render_ws(102, 28, &state, &mut ws);
    assert!(out.contains("All Files") && out.contains("FOLDERS") && out.contains("CHANNELS"));
    assert!(out.contains("# Work Vault") && out.contains("Q4-Roadmap.pdf"));
    assert!(!out.contains("-100111") && !out.contains("📁") && !out.contains("📄"));

    // Channel view switches columns to show Local Folder for 2->1 fan-in.
    ws.scope = WorkspaceScope::Channel(ChannelId::new(-100_111));
    let ch_out = render_ws(102, 28, &state, &mut ws);
    assert!(ch_out.contains("Local Folder") && ch_out.contains("Work Vault"));

    // Offline banner renders when disconnected.
    let mut off = sample_app();
    off.set_online(false);
    let off_out = render_ws(102, 28, &off, &mut ws);
    assert!(off_out.contains("Offline") && off_out.contains("Retry"));
    assert!(!off_out.contains("Synced"));

    // Booting session shows Connecting… — never contradictory Offline/Synced badges.
    let mut booting = sample_app();
    booting.connection_status = ConnectionStatus::Connecting;
    let boot_out = render_ws(102, 28, &booting, &mut ws);
    assert!(boot_out.contains("Connecting…"));
    assert!(!boot_out.contains("Offline"));
    assert!(!boot_out.contains("● Synced"));

    // Empty state renders calm explainer with CTA when 0 bindings exist.
    let empty = AppState::new();
    let empty_out = render_ws(102, 28, &empty, &mut ws);
    assert!(
        empty_out.contains("No folders synced yet") && empty_out.contains("Add Your First Folder")
    );
}

#[test]
fn workspace_inspector_transfers_context_menu_and_shortcuts_work() {
    let state = sample_app();
    let mut ws = WorkspaceState::new();
    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL),
        &state,
        &mut ws,
    );
    assert!(ws.inspector_open);
    let insp = render_ws(120, 32, &state, &mut ws);
    assert!(insp.contains("INFORMATION") && insp.contains("TELEGRAM CHANNELS"));
    assert!(
        !insp.contains("aaaa"),
        "Technical Info collapsed hides SHA-256"
    );

    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &state,
        &mut ws,
    );
    assert_eq!(ws.scope, WorkspaceScope::LiveSync);
    let xfer = render_ws(120, 32, &state, &mut ws);
    assert!(xfer.contains("Live Sync") && xfer.contains("Sync All"));
    ws.push_scope(WorkspaceScope::Home);

    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE),
        &state,
        &mut ws,
    );
    assert_eq!(ws.overlay, WorkspaceOverlay::ContextMenu);
    let menu = render_ws(120, 32, &state, &mut ws);
    let expected_reveal = format!(
        "Reveal in {}",
        super::folder_picker_port::os_file_manager_name()
    );
    assert!(menu.contains("Quick Look") && menu.contains(&expected_reveal));

    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &state,
        &mut ws,
    );
    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
        &state,
        &mut ws,
    );
    assert_eq!(ws.overlay, WorkspaceOverlay::Shortcuts);
    let hud = render_ws(120, 32, &state, &mut ws);
    assert!(hud.contains("Ctrl+K") && hud.contains("Ctrl+T"));
    assert!(
        hud.contains("Live Sync") && hud.contains("Ctrl+Q"),
        "HUD must match real Ctrl+T/Ctrl+Q bindings:\n{hud}"
    );

    ws.menu_target_row = None;
    ws.menu_target_binding = Some(state.bindings[0].binding.binding_id);
    ws.overlay = WorkspaceOverlay::ContextMenu;
    let folder_menu = render_ws(120, 32, &state, &mut ws);
    assert!(
        !folder_menu.contains("Quick Look") && !folder_menu.contains("Copy Path"),
        "Folder context menu must hide file-only items:\n{folder_menu}"
    );

    // Narrow 80x24 stage routes Ctrl+I to floating InspectorSheet overlay.
    ws.overlay = WorkspaceOverlay::None;
    let _ = render_ws(80, 24, &state, &mut ws);
    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL),
        &state,
        &mut ws,
    );
    assert_eq!(ws.overlay, WorkspaceOverlay::InspectorSheet);
    let sheet = render_ws(80, 24, &state, &mut ws);
    assert!(sheet.contains("Size:") && sheet.contains("Channel: # Work Vault"));
}

#[test]
fn selected_file_row_has_wcag_aa_contrast_in_every_column() {
    use ratatui::style::Color;
    use tgtrunk_model::{ThemeAccent, ThemeBase};

    use super::theme::wcag_contrast_ratio;

    let mut state = sample_app();
    state.file_rows[0].size = 229_008_998; // ~218.40 MiB
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let t = theme();
    let mut term = Terminal::new(TestBackend::new(120, 32)).expect("term");
    term.draw(|f| workspace::render(f, f.area(), &state, &mut ws, &t, 1_000 + 3 * 86_400))
        .expect("draw");
    let buf = term.backend().buffer();
    let row_y = (0..32_u16)
        .find(|&y| {
            let s: String = (25..120).map(|x| buf[(x, y)].symbol()).collect();
            s.contains("Q4-Roadmap.pdf")
        })
        .expect("row 0 with Q4-Roadmap.pdf");
    for x in 25..120 {
        let cell = &buf[(x, row_y)];
        assert_eq!(
            cell.bg,
            Color::Rgb(0x00, 0x71, 0xE3),
            "focused selected cell ({x}, {row_y}) bg mismatch: {:?}",
            cell.bg
        );
        if !cell.symbol().trim().is_empty() {
            let ratio = wcag_contrast_ratio(cell.fg, cell.bg);
            assert!(
                ratio >= 4.5,
                "cell ({x}, {row_y}) {:?} fg={:?} bg={:?} contrast={ratio:.2}",
                cell.symbol(),
                cell.fg,
                cell.bg
            );
        }
    }

    // Unfocused selected row uses calm `#2C2C30` fill with WCAG AA contrast.
    ws.file_list_focused = false;
    term.draw(|f| workspace::render(f, f.area(), &state, &mut ws, &t, 1_000 + 3 * 86_400))
        .expect("draw unfocused");
    let buf = term.backend().buffer();
    for x in 25..120 {
        let cell = &buf[(x, row_y)];
        assert_eq!(cell.bg, Color::Rgb(0x2C, 0x2C, 0x2E));
        if !cell.symbol().trim().is_empty() {
            assert!(wcag_contrast_ratio(cell.fg, cell.bg) >= 4.5);
        }
    }

    // Ink+Mono theme (user's saved local.db preset) must use Apple Blue #0066CC, NEVER stark white.
    ws.file_list_focused = true;
    let ink = ThemeTokens::from_preferences(
        &UiPreferences {
            theme: ThemeBase::Ink,
            accent: ThemeAccent::Mono,
            ..UiPreferences::default()
        },
        TermProfile::TrueColor,
    );
    term.draw(|f| workspace::render(f, f.area(), &state, &mut ws, &ink, 1_000 + 3 * 86_400))
        .expect("draw ink");
    let buf = term.backend().buffer();
    for x in 25..120 {
        let cell = &buf[(x, row_y)];
        assert_eq!(cell.bg, Color::Rgb(0x00, 0x71, 0xE3));
        if !cell.symbol().trim().is_empty() {
            assert!(wcag_contrast_ratio(cell.fg, cell.bg) >= 4.5);
        }
    }
}

#[test]
fn table_header_and_row_columns_share_exact_x_bounds() {
    use ratatui::layout::{Layout, Rect};

    use super::file_table::{FILE_TABLE_COL_SPACING, file_table_widths};

    let mut state = sample_app();
    state.file_rows[0].size = 229_008_998;
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let out = render_ws(120, 32, &state, &mut ws);
    let lines: Vec<&str> = out.lines().collect();
    let hdr_idx = lines
        .iter()
        .position(|l| l.contains("Modified") && l.contains("Status"))
        .expect("header row");
    let data_idx = lines
        .iter()
        .position(|l| l.contains("Q4-Roadmap.pdf"))
        .expect("row 0");
    let stage_x = 25_u16;
    let stage_w = 120 - stage_x;
    let col_rects = Layout::horizontal(file_table_widths(stage_w, false))
        .spacing(FILE_TABLE_COL_SPACING)
        .split(Rect::new(stage_x, 0, stage_w, 1));
    let char_x = |line: &str, needle: &str| {
        let byte_idx = line.find(needle).expect(needle);
        line[..byte_idx].chars().count() as u16
    };
    let in_col = |x: u16, c: usize, label: &str| {
        assert!(
            x >= col_rects[c].left() && x < col_rects[c].right(),
            "{label} x={x} outside col {c} ({}..{})",
            col_rects[c].left(),
            col_rects[c].right()
        );
    };
    in_col(char_x(lines[hdr_idx], "Name"), 0, "hdr Name");
    in_col(char_x(lines[data_idx], "Q4-Roadmap.pdf"), 0, "row Name");
    in_col(char_x(lines[hdr_idx], "Modified"), 1, "hdr Modified");
    in_col(char_x(lines[data_idx], "ago"), 1, "row Modified");
    in_col(char_x(lines[hdr_idx], "Size"), 2, "hdr Size");
    in_col(char_x(lines[data_idx], "MiB"), 2, "row Size");
    in_col(char_x(lines[hdr_idx], "Status"), 3, "hdr Status");
    in_col(char_x(lines[data_idx], "✓"), 3, "row Status");

    // Compact 80x24 stage hides Modified and aligns Name | Size | Status.
    let c_out = render_ws(80, 24, &state, &mut ws);
    assert!(!c_out.contains("Modified"));
    assert!(c_out.contains("Size") && c_out.contains("Status"));
}

#[test]
fn workspace_surfaces_use_graphite_with_single_vertical_hairline() {
    use ratatui::style::Color;

    let state = sample_app();
    let mut ws = WorkspaceState::new();
    ws.scope = WorkspaceScope::AllFiles;
    let t = theme();
    let mut term = Terminal::new(TestBackend::new(120, 32)).expect("term");
    term.draw(|f| workspace::render(f, f.area(), &state, &mut ws, &t, 1_100))
        .expect("draw");
    let buf = term.backend().buffer();
    assert_eq!(buf[(2, 1)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(2, 18)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(buf[(2, 3)].bg, Color::Rgb(0x1E, 0x32, 0x4A));
    assert_eq!(buf[(30, 10)].bg, Color::Rgb(0x24, 0x24, 0x26));
    for y in 0..32 {
        assert_eq!(buf[(24, y)].symbol(), "│");
        assert_eq!(buf[(24, y)].fg, Color::Rgb(0x3A, 0x3A, 0x3E));
        assert_eq!(buf[(24, y)].bg, Color::Rgb(0x24, 0x24, 0x26));
        assert_ne!(buf[(23, y)].symbol(), "│");
        assert_ne!(buf[(25, y)].symbol(), "│");
    }
}

#[test]
fn workspace_topbar_and_sidebar_visible_at_row_zero() {
    let state = sample_app();
    let mut ws = WorkspaceState::new();
    let out = render_ws(120, 32, &state, &mut ws);
    let row0 = out.lines().next().expect("row 0");
    assert!(
        row0.contains("● ● ●"),
        "row 0 missing traffic lights: {row0:?}"
    );
    for tok in ["+ Sync", "◨", "⚙"] {
        assert!(row0.contains(tok), "row 0 missing {tok}: {row0:?}");
    }
    assert!(!row0.contains("[⚙") && !row0.contains("[◨]"));
}

#[test]
fn footer_pluralization_handles_zero_one_many() {
    assert_eq!(pluralize(0, "folder", "folders"), "0 folders");
    assert_eq!(pluralize(1, "folder", "folders"), "1 folder");
    assert_eq!(pluralize(2, "folder", "folders"), "2 folders");
    assert_eq!(pluralize(0, "item", "items"), "0 items");
    assert_eq!(pluralize(1, "item", "items"), "1 item");
    assert_eq!(pluralize(5, "item", "items"), "5 items");

    let mut state = sample_app();
    state.bindings.truncate(1);
    state.file_rows.truncate(1);
    let mut ws = WorkspaceState::new();
    let out = render_ws(120, 32, &state, &mut ws);
    assert!(
        out.contains("1 folder · 1 item ·"),
        "expected singular footer, got:\n{}",
        out.lines().last().unwrap_or("")
    );
    state.file_rows.clear();
    let out_zero = render_ws(120, 32, &state, &mut ws);
    assert!(out_zero.contains("1 folder · 0 items ·"));
}
