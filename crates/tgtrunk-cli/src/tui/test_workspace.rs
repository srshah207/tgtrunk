//! GOAL: Headless TDD tests for Phase 2 macOS Home Workspace, Inspector, Transfers, Context Menu, and Toasts.
//! FLOW: Build sample bindings/files -> Render at 80x24 & 102x28 & 120x32 -> Verify chrome, scopes, overlays.
//! INVARIANT: Zero numeric IDs or color emoji in default views; zero Instant::now() inside render.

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

use super::state::{ActivityItem, AppState, FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::toast::{TOAST_TTL, ToastStack, ToastTone};
use super::workspace::{self, WorkspaceOverlay, WorkspaceScope, WorkspaceState};

fn theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn sample_app() -> AppState {
    let mut s = AppState::new();
    s.online = true;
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
    s.active_transfers.insert(
        (b1, "Mockup-v3.png".to_owned()),
        ActivityItem {
            binding_id: b1,
            channel_title: "Work Vault".to_owned(),
            local_root: PathBuf::from(r"D:\Projects\Work"),
            rel_path: RelPath::parse("Mockup-v3.png").unwrap(),
            done: 12_000_000,
            total: 18_000_000,
            started_at: Instant::now(),
        },
    );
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
        column: 70,
        row: 3,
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
    off.online = false;
    let off_out = render_ws(102, 28, &off, &mut ws);
    assert!(off_out.contains("Offline") && off_out.contains("Retry"));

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
    assert_eq!(ws.overlay, WorkspaceOverlay::Transfers);
    let xfer = render_ws(120, 32, &state, &mut ws);
    assert!(
        xfer.contains("Transfers") && xfer.contains("Mockup-v3.png") && xfer.contains("Pause All")
    );

    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE),
        &state,
        &mut ws,
    );
    assert_eq!(ws.overlay, WorkspaceOverlay::ContextMenu);
    let menu = render_ws(120, 32, &state, &mut ws);
    assert!(menu.contains("Quick Look") && menu.contains("Reveal in File Explorer"));

    let _ = workspace::handle_key(
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
        &state,
        &mut ws,
    );
    assert_eq!(ws.overlay, WorkspaceOverlay::Shortcuts);
    let hud = render_ws(120, 32, &state, &mut ws);
    assert!(hud.contains("Ctrl+K") && hud.contains("Ctrl+T"));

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
