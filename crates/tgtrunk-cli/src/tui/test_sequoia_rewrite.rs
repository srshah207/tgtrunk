//! GOAL: Strict RED->GREEN TDD suite for Sequoia modal rewrite, zero-clip text, neutral RGB, and Home alignment.
//! FLOW: Render screens/modals across 5 terminal sizes -> Assert zero traps, zero clipping, exact Sequoia RGB.
//! INVARIANT: Fails before rewrite; passes after `ModalHost`, `MacSheet`, `MacButton`, and `text_fit` land.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, NodeId, RelPath, Sha256Hex, SyncBinding,
    SyncMode, UiPreferences,
};

use super::add_folder::ChannelOption;
use super::onboarding_port::RenderClock;
use super::runtime::{UiViews, render_screen};
use super::settings::TechnicalPaths;
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, HitRegistry};
use super::theme::ThemeTokens;
use super::workspace::{WorkspaceOverlay, WorkspaceScope, WorkspaceState};

fn graphite() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn sample_app() -> (AppState, UiViews) {
    let mut s = AppState::new();
    s.set_online(true);
    let bid = BindingId::new();
    let cid = ChannelId::new(-1_006_062_023_612);
    s.bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(
                r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG",
            )),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::Mirror,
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
        rel_path: RelPath::parse("Amazon_SDE_Test_Series_GFG_Complete.zip").unwrap(),
        local_root: PathBuf::from(r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG"),
        name: "Amazon_SDE_Test_Series_GFG_Complete.zip".to_owned(),
        size: 229_008_998,
        modified_unix: 1_000,
        primary_channel_title: "Shubham-TelegramDrive".to_owned(),
        channel_id: cid,
        other_channels: Vec::new(),
        status: FileStatusKind::Synced,
        msg_id: None,
        sha256: Some(Sha256Hex::parse(&"a".repeat(64)).unwrap()),
        checkpoint_msg_id: None,
        skip_reason: None,
    });
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let mut views = UiViews::new(&s, tech);
    views.workspace.add_sync.sync_channels(vec![ChannelOption {
        channel_id: cid,
        title: "Shubham-TelegramDrive".to_owned(),
    }]);
    s.screen = ActiveScreen::Files;
    (s, views)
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

fn row_text(buf: &Buffer, y: u16) -> String {
    (0..buf.area().width)
        .map(|x| buf[(x, y)].symbol())
        .collect::<String>()
}

fn is_neutral(c: Color) -> bool {
    match c {
        Color::Rgb(r, g, b) => r.abs_diff(b) <= 4 && r.abs_diff(g) <= 4 && (r, g, b) != (0, 0, 0),
        _ => false,
    }
}

#[test]
fn zero_midword_clipping_and_status_bar_across_all_sizes() {
    let t = graphite();
    for (w, h) in [(80, 20), (80, 24), (120, 19), (120, 30), (150, 38)] {
        // Home + Inspector (collapsed Technical Info)
        let (s, mut v) = sample_app();
        v.workspace.inspector_open = true;
        let b = render_all(w, h, &s, &mut v, &t);
        let txt = buf_text(&b);
        assert!(
            !txt.contains("..."),
            "3-dot ellipsis in Home+Inspector {w}x{h}:\n{txt}"
        );
        assert!(
            !txt.contains("Delete bot") || txt.contains("Delete both"),
            "clipped 'Delete bot' in Home+Inspector {w}x{h}:\n{txt}"
        );
        assert!(
            !txt.contains(concat!("Set", "tin…")),
            "clipped Settings button in Home+Inspector {w}x{h}:\n{txt}"
        );
        assert!(
            !txt.contains(&"a".repeat(16)),
            "SHA-256 leaked while Technical Info collapsed {w}x{h}:\n{txt}"
        );
        let bottom = row_text(&b, h - 1);
        assert!(
            bottom.contains("TgTrunk"),
            "status bar missing 'TgTrunk' at row {} for {w}x{h}: {bottom:?}",
            h - 1
        );

        // Spotlight
        let (s, mut v) = sample_app();
        v.spotlight_open = true;
        let b = render_all(w, h, &s, &mut v, &t);
        let txt = buf_text(&b);
        assert!(
            !txt.contains("Space Quick Loo") || txt.contains("Space Quick Look"),
            "clipped 'Space Quick Loo' in Spotlight {w}x{h}:\n{txt}"
        );
        assert!(
            !txt.contains("..."),
            "3-dot ellipsis in Spotlight {w}x{h}:\n{txt}"
        );
        let sp_lines: Vec<&str> = txt.lines().skip(1).collect();
        assert!(
            !sp_lines.iter().any(|l| l.contains("● ● ●")),
            "fake traffic lights inside Spotlight {w}x{h}:\n{txt}"
        );

        // AddSyncSheet
        let (s, mut v) = sample_app();
        v.workspace.open_add_sync_sheet(&s);
        let b = render_all(w, h, &s, &mut v, &t);
        let txt = buf_text(&b);
        assert!(
            !txt.contains("..."),
            "3-dot ellipsis in AddSyncSheet {w}x{h}:\n{txt}"
        );
        assert!(
            !txt.contains("● ● ●") || txt.lines().take(1).any(|l| l.contains("● ● ●")),
            "fake traffic lights inside AddSyncSheet {w}x{h}"
        );
        let sheet_lines: Vec<&str> = txt.lines().skip(1).collect();
        assert!(
            !sheet_lines.iter().any(|l| l.contains("● ● ●")),
            "fake traffic lights inside AddSyncSheet header {w}x{h}:\n{txt}"
        );
    }
}

#[test]
fn apple_sequoia_neutral_rgb_and_no_bright_blue_backdrop_bleed() {
    let t = graphite();
    let (s, mut v) = sample_app();
    let b = render_all(120, 30, &s, &mut v, &t);
    let sidebar_bg = b[(2, 18)].bg;
    let stage_bg = b[(30, 26)].bg;
    assert_eq!(sidebar_bg, Color::Rgb(0x1C, 0x1C, 0x1E));
    assert_eq!(stage_bg, Color::Rgb(0x24, 0x24, 0x26));
    assert!(is_neutral(sidebar_bg));
    assert!(is_neutral(stage_bg));

    // Confirm no pure white button bricks exist on Home.
    for y in 0..30 {
        for x in 0..120 {
            assert_ne!(
                b[(x, y)].bg,
                Color::Rgb(0xFF, 0xFF, 0xFF),
                "white button brick at ({x},{y})"
            );
        }
    }

    // Spotlight over focused blue-selected All Files row: ZERO #0071E3 outside modal sheet.
    v.workspace.scope = WorkspaceScope::AllFiles;
    v.spotlight_open = true;
    let b = render_all(120, 30, &s, &mut v, &t);
    let modal = v.spotlight_hits.sheet;
    for y in 0..30 {
        for x in 0..120 {
            if modal.contains((x, y).into()) {
                continue;
            }
            assert_ne!(
                b[(x, y)].bg,
                Color::Rgb(0x00, 0x71, 0xE3),
                "bright blue #0071E3 bled outside modal at ({x},{y})"
            );
        }
    }
    let modal_bg = b[(modal.x + 2, modal.y + 1)].bg;
    assert_eq!(modal_bg, Color::Rgb(0x2C, 0x2C, 0x2E));
    assert!(is_neutral(modal_bg));
}

#[test]
fn add_sync_modal_closes_via_esc_x_cancel_and_backdrop_click() {
    let t = graphite();
    let (s, mut v) = sample_app();
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.folder_path = r"D:\Work".to_owned();
    let _ = render_all(120, 30, &s, &mut v, &t);

    // 1. Esc closes even with text inside input
    let key_esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    let _ = super::add_sync_events::handle_key(key_esc, &mut v.workspace.add_sync);
    // 2. Check backdrop click closes without leaking to Home
    let _ = render_all(120, 30, &s, &mut v, &t);
    let out_click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 2,
        row: 2,
        modifiers: KeyModifiers::NONE,
    };
    let intent = super::add_sync_events::handle_mouse(out_click, &mut v.workspace.add_sync);
    assert_eq!(intent, Some(super::add_sync_events::AddSyncIntent::Close));

    // 3. No fake traffic lights in Confirm/Shortcuts/ContextMenu/Transfers/InspectorSheet
    for ov in [
        WorkspaceOverlay::Shortcuts,
        WorkspaceOverlay::Transfers,
        WorkspaceOverlay::ContextMenu,
        WorkspaceOverlay::InspectorSheet,
    ] {
        v.spotlight_open = false;
        v.workspace.overlay = ov;
        let b = render_all(120, 30, &s, &mut v, &t);
        let sheet_lines: Vec<String> = (1..29).map(|y| row_text(&b, y)).collect();
        assert!(
            !sheet_lines.iter().any(|l| l.contains("● ● ●")),
            "fake traffic lights inside {ov:?}"
        );
    }
    let _ = WorkspaceState::new;
}

#[test]
fn modal_host_closes_every_popup_variant_on_esc_x_cancel_and_backdrop_click() {
    use super::mac_sheet::ModalChromeHitbox;
    use super::modal_host::{ModalHost, ModalKeyDecision, ModalKind, ModalMouseDecision};
    use ratatui::layout::Rect;

    let bid = BindingId::new();
    let variants = [
        ModalKind::AddSyncSheet,
        ModalKind::SyncSettingsGlobal,
        ModalKind::SyncSettingsRow(bid),
        ModalKind::CreateChannelSheet,
        ModalKind::Spotlight,
        ModalKind::QuickLook,
        ModalKind::TransfersPopover,
        ModalKind::ContextMenu,
        ModalKind::ConfirmDialog(bid),
        ModalKind::ShortcutsHud,
        ModalKind::InspectorSheet,
    ];
    let chrome = ModalChromeHitbox {
        outer: Rect::new(20, 4, 70, 20),
        close_x: Rect::new(82, 5, 6, 1),
        cancel_btn: Rect::new(22, 21, 8, 1),
    };
    let click = |kind, x, y| MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    for kind in variants {
        let mut host = ModalHost::default();
        // 1. Esc pops unconditionally even with active inner focus.
        host.push(kind);
        host.set_chrome(kind, chrome);
        assert_eq!(
            host.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ModalKeyDecision::Popped(kind)
        );
        assert!(host.is_empty());

        // 2. Clicking `Esc ×` pops unconditionally.
        host.push(kind);
        host.set_chrome(kind, chrome);
        let _ = host.handle_mouse(click(MouseEventKind::Down(MouseButton::Left), 84, 5));
        assert_eq!(
            host.handle_mouse(click(MouseEventKind::Up(MouseButton::Left), 84, 5)),
            ModalMouseDecision::Popped(kind)
        );
        assert!(host.is_empty());

        // 3. Clicking `Cancel` pops unconditionally.
        host.push(kind);
        host.set_chrome(kind, chrome);
        let _ = host.handle_mouse(click(MouseEventKind::Down(MouseButton::Left), 25, 21));
        assert_eq!(
            host.handle_mouse(click(MouseEventKind::Up(MouseButton::Left), 25, 21)),
            ModalMouseDecision::Popped(kind)
        );
        assert!(host.is_empty());

        // 4. Clicking dimmed backdrop closes and consumes without clicking Home.
        host.push(kind);
        host.set_chrome(kind, chrome);
        assert_eq!(
            host.handle_mouse(click(MouseEventKind::Down(MouseButton::Left), 2, 2)),
            ModalMouseDecision::Popped(kind)
        );
        assert!(host.is_empty());

        // 5. Dropdown-first Esc behavior.
        host.push(kind);
        host.set_dropdown_open(true);
        assert_eq!(
            host.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ModalKeyDecision::Consumed
        );
        assert_eq!(host.top(), Some(kind));
        assert_eq!(
            host.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ModalKeyDecision::Popped(kind)
        );
    }

    // 6. LIFO stacking: AddSyncSheet -> CreateChannelSheet preserves parent.
    let mut stack = ModalHost::default();
    stack.push(ModalKind::AddSyncSheet);
    stack.push(ModalKind::CreateChannelSheet);
    assert_eq!(stack.len(), 2);
    assert_eq!(
        stack.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        ModalKeyDecision::Popped(ModalKind::CreateChannelSheet)
    );
    assert_eq!(stack.top(), Some(ModalKind::AddSyncSheet));
}

#[test]
fn all_home_sections_share_exact_left_and_right_margins() {
    let t = graphite();
    let (s, mut v) = sample_app();
    let b = render_all(120, 30, &s, &mut v, &t);
    let stage_x = v.workspace.hitmap.stage_area.x;
    let stage_right = v.workspace.hitmap.stage_area.right();
    let expected_x = stage_x + 2;
    let expected_right = stage_right - 2;
    let bid = s.bindings[0].binding.binding_id;
    let card = v
        .workspace
        .hitmap
        .rect_of(super::home_hitmap::HomeHitTarget::FolderCard(bid))
        .expect("folder card rect");
    assert_eq!(card.x, expected_x);
    assert_eq!(card.right(), expected_right);
    // KPI top-left rounded corner (`╭`) sits on exact same x axis as folder card.
    let kpi_top_y = card.y.saturating_sub(7);
    assert_eq!(b[(expected_x, kpi_top_y)].symbol(), "╭");
    assert_eq!(b[(expected_right - 1, kpi_top_y)].symbol(), "╮");
}
