//! GOAL: TDD tests for safe local eviction UX (`SyncSettingsSheet`, Context Menu, `Storage & Limits`).
//! FLOW: Render sheet/menu/settings -> Click eviction actions -> Assert intents, default check, and toast.
//! INVARIANT: Unsynced files are never evicted; `Mirror -> OnDemand` defaults `evict_synced_local_now = true`.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, MessageId, NodeId, RelPath, SyncBinding,
    SyncMode, UiPreferences,
};

use super::actions::Action;
use super::settings::TechnicalPaths;
use super::settings_macos::{self, MacSettingsHits, MacSettingsTab, SettingsHitTarget};
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, HitRegistry};
use super::sync_settings_sheet::{
    self, SyncSettingsIntent, SyncSettingsSheetState, SyncSettingsTarget,
};
use super::theme::ThemeTokens;
use super::workspace::{self, WorkspaceOverlay, WorkspaceState};

fn graphite() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn mirror_binding(bid: BindingId, cid: ChannelId) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: cid,
            local_root: Some(PathBuf::from(r"D:\Courses\ABC_Java")),
            remote_prefix: Some(RelPath::parse("ABC_Java").unwrap()),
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
        synced_count: 28,
        sync_in_flight: false,
        flood_wait_secs: None,
    }
}

#[test]
fn sync_settings_switching_to_cloud_only_shows_default_checked_evict_option_and_emits_update() {
    let t = graphite();
    let bid = BindingId::new();
    let cid = ChannelId::new(-1_001);
    let bs = mirror_binding(bid, cid);
    let mut sheet = SyncSettingsSheetState::from_binding_with_evictable(&bs, 28, 39_100_000_000);
    let bindings = vec![bs];
    let mut term = Terminal::new(TestBackend::new(100, 30)).expect("term");
    term.draw(|f| {
        let _ = sync_settings_sheet::render(f, f.area(), &mut sheet, &bindings, false, &t);
    })
    .expect("draw");

    let on_demand = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::ModeOnDemand)
        .expect("on demand radio");
    let _ = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: on_demand.x + 2,
            row: on_demand.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut sheet,
        &bindings,
    );
    assert_eq!(sheet.sync_mode, SyncMode::OnDemand);
    assert!(
        sheet.evict_synced_local_now,
        "switching Mirror -> OnDemand must default evict_synced_local_now = true"
    );

    term.draw(|f| {
        let _ = sync_settings_sheet::render(f, f.area(), &mut sheet, &bindings, false, &t);
    })
    .expect("redraw");
    let buf = term.backend().buffer();
    let txt = (0..buf.area().height)
        .map(|y| {
            (0..buf.area().width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        txt.contains("[✓] Remove local copies of synced files now") && txt.contains("28 files"),
        "expected checked eviction checkbox:\n{txt}"
    );
    assert!(
        sheet
            .hitmap
            .rect_of(SyncSettingsTarget::EvictNowToggle)
            .is_some()
    );

    let save = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::Save)
        .expect("save btn");
    let intent = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: save.x + 2,
            row: save.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut sheet,
        &bindings,
    );
    assert!(matches!(
        intent,
        Some(SyncSettingsIntent::Save(upd))
            if upd.binding_id == bid
                && upd.sync_mode == SyncMode::OnDemand
                && upd.evict_synced_local_now
    ));
}

#[test]
fn free_space_action_on_context_menu_and_storage_settings_evicts_and_toasts() {
    let t = graphite();
    let bid = BindingId::new();
    let cid = ChannelId::new(-1_002);
    let mut bs = mirror_binding(bid, cid);
    bs.binding.sync_mode = SyncMode::OnDemand;

    let mut s = AppState::new();
    s.bindings = vec![bs];
    s.file_rows = vec![FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse("synced.mp4").unwrap(),
        local_root: PathBuf::from(r"D:\Courses\ABC_Java"),
        name: "synced.mp4".to_owned(),
        size: 1024,
        modified_unix: 10,
        primary_channel_title: "Shubham-TelegramDrive".to_owned(),
        channel_id: cid,
        other_channels: Vec::new(),
        status: FileStatusKind::Synced,
        msg_id: Some(MessageId::new(10)),
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: None,
    }];
    s.screen = ActiveScreen::Files;

    // Context menu index 5 is "Free Up Local Space".
    let mut ws = WorkspaceState::new();
    ws.overlay = WorkspaceOverlay::ContextMenu;
    ws.menu_idx = 5;
    ws.menu_target_row = Some(0);
    let act = workspace::handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &s,
        &mut ws,
    );
    assert!(matches!(
        act,
        Some(Action::EvictSingleFile { binding_id, rel_path })
            if binding_id == bid && rel_path.as_str() == "synced.mp4"
    ));

    // Settings -> Storage & Limits exposes "Evict Unused…" wired to EvictAllCloudOnly.
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let mut hits = MacSettingsHits::default();
    let mut term = Terminal::new(TestBackend::new(120, 30)).expect("term");
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::StorageAndLimits,
            &tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw storage");
    let ev_btn = hits
        .rect_of(SettingsHitTarget::EvictUnused)
        .expect("Evict Unused button");
    let mut tab = MacSettingsTab::StorageAndLimits;
    let ev_act = settings_macos::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: ev_btn.x + 2,
            row: ev_btn.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut tab,
        &hits,
    );
    assert!(matches!(ev_act, Some(Action::EvictAllCloudOnly)));

    // Verify toast copy for unsynced-only eviction vs partial eviction.
    assert!(
        super::actions::format_eviction_toast(0, 0, 2)
            .contains("waiting for Telegram backup to finish")
    );
    let ok_msg = super::actions::format_eviction_toast(1, 2048, 3);
    assert!(ok_msg.contains("Freed") && ok_msg.contains("3 unsynced files kept locally"));
    let _ = HitRegistry::default();
}
