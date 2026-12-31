//! GOAL: TDD suite covering all 6 Final Master upgrades (instant sync, per-file status, Live Sync, editable rules, Settings).
//! FLOW: Seed realistic multi-folder active-sync state -> Render/click controls -> Assert exact Apple behavior.
//! INVARIANT: Zero `"24 left"` on file rows, zero `(l)`/`[u]`/`(p)` in Settings, zero `U+26A0`, blue `+ Sync`.

use std::path::PathBuf;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, NodeId, RelPath, SyncBinding, SyncMode,
    ThemeBase, UiPreferences,
};

use super::actions::Action;
use super::add_folder::ChannelOption;
use super::add_sync_sheet::AddSyncPreview;
use super::home_hitmap::HomeHitTarget;
use super::onboarding_port::RenderClock;
use super::runtime::{UiViews, render_screen};
use super::settings::TechnicalPaths;
use super::settings_macos::{self, ALL_TABS, MacSettingsHits, MacSettingsTab, SettingsHitTarget};
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, HitRegistry};
use super::sync_settings_sheet::{self, SyncSettingsIntent, SyncSettingsTarget};
use super::theme::ThemeTokens;
use super::transfers::{ActiveTransfer, TransferDirection, TransferPhase};
use super::workspace::{self, WorkspaceScope, WorkspaceState};

fn graphite() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn seeded_syncing_app() -> (AppState, UiViews, BindingId, BindingId) {
    let mut s = AppState::new();
    s.set_online(true);
    let cid = ChannelId::new(-1_006_062_023_612);
    let b_amz = BindingId::new();
    let b_java = BindingId::new();
    s.bindings = vec![
        BindingStatus {
            binding: SyncBinding {
                binding_id: b_amz,
                channel_id: cid,
                local_root: Some(PathBuf::from(
                    r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG",
                )),
                remote_prefix: Some(RelPath::parse("Amazon_SDE_Test_Series_GFG").unwrap()),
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
        },
        BindingStatus {
            binding: SyncBinding {
                binding_id: b_java,
                channel_id: cid,
                local_root: Some(PathBuf::from(r"D:\Courses-Telegram\ABC_Java")),
                remote_prefix: Some(RelPath::parse("ABC_Java").unwrap()),
                sync_mode: SyncMode::Mirror,
                delete_policy: DeletePolicy::KeepRemote,
                paused: false,
                created_at: 1,
            },
            channel_title: "Shubham-TelegramDrive".to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 24,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 1,
            synced_count: 1,
            sync_in_flight: true,
            flood_wait_secs: None,
        },
    ];
    let mk_row = |bid, root: &str, name: &str, size, status| FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse(name).unwrap(),
        local_root: PathBuf::from(root),
        name: name.to_owned(),
        size,
        modified_unix: 1_000,
        primary_channel_title: "Shubham-TelegramDrive".to_owned(),
        channel_id: cid,
        other_channels: Vec::new(),
        status,
        msg_id: None,
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: None,
    };
    s.file_rows = vec![
        mk_row(
            b_java,
            r"D:\Courses-Telegram\ABC_Java",
            "lecture01.zip",
            1_500_000_000,
            FileStatusKind::Synced,
        ),
        mk_row(
            b_java,
            r"D:\Courses-Telegram\ABC_Java",
            "lecture02.zip",
            1_200_000_000,
            FileStatusKind::Pending(24),
        ),
        mk_row(
            b_amz,
            r"D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG",
            "complete.zip",
            229_000_000,
            FileStatusKind::Synced,
        ),
        mk_row(
            b_java,
            r"D:\Courses-Telegram\ABC_Java",
            "raw4k.mov",
            2_600_000_000,
            FileStatusKind::Skipped,
        ),
    ];
    s.transfers.record_progress(ActiveTransfer {
        id: ActiveTransfer::key(b_java, "lecture01.zip"),
        binding_id: b_java,
        file_name: "lecture01.zip".to_owned(),
        local_path: PathBuf::from(r"D:\Courses-Telegram\ABC_Java\lecture01.zip"),
        folder_name: "ABC_Java".to_owned(),
        channel_title: "Shubham-TelegramDrive".to_owned(),
        remote_subfolder: "/ABC_Java".to_owned(),
        direction: TransferDirection::Upload,
        phase: TransferPhase::Uploading,
        bytes_done: 510_000_000,
        bytes_total: 1_500_000_000,
        speed_bps: 14_800_000,
        eta_secs: Some(68),
        error_reason: None,
    });
    s.transfers.active.push(ActiveTransfer {
        id: ActiveTransfer::key(b_java, "lecture02.zip"),
        binding_id: b_java,
        file_name: "lecture02.zip".to_owned(),
        local_path: PathBuf::from(r"D:\Courses-Telegram\ABC_Java\lecture02.zip"),
        folder_name: "ABC_Java".to_owned(),
        channel_title: "Shubham-TelegramDrive".to_owned(),
        remote_subfolder: "/ABC_Java".to_owned(),
        direction: TransferDirection::Upload,
        phase: TransferPhase::Queued,
        bytes_done: 0,
        bytes_total: 1_200_000_000,
        speed_bps: 0,
        eta_secs: None,
        error_reason: None,
    });
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 2_097_152,
    };
    let mut views = UiViews::new(&s, tech);
    views.workspace.add_sync.sync_channels(vec![ChannelOption {
        channel_id: cid,
        title: "Shubham-TelegramDrive".to_owned(),
    }]);
    s.screen = ActiveScreen::Files;
    (s, views, b_amz, b_java)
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
        render_screen(
            f,
            s,
            v,
            t,
            &mut hits,
            1_000 + 3 * 86_400,
            RenderClock::default(),
        );
    })
    .expect("draw");
    term.backend().buffer().clone()
}

#[test]
fn add_sync_enables_start_syncing_immediately_before_async_preview_finishes() {
    let (s, mut v, _, _) = seeded_syncing_app();
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.folder_path = r"D:\Courses-Telegram\NewFolder".to_owned();
    v.workspace.add_sync.preview = AddSyncPreview::Computing;
    assert!(
        v.workspace.add_sync.can_submit(),
        "Start Syncing must stay enabled while metadata preview is Computing"
    );
}

#[test]
fn file_row_status_is_strictly_per_file_and_aggregate_counts_live_on_cards_sidebar_and_pill() {
    let t = graphite();
    let (s, mut v, _, _) = seeded_syncing_app();
    v.workspace.scope = WorkspaceScope::AllFiles;
    let all_txt = buf_text(&draw(120, 30, &s, &mut v, &t));
    let table_body: String = all_txt
        .lines()
        .filter(|l| {
            l.contains("lecture01")
                || l.contains("lecture02")
                || l.contains("complete.zip")
                || l.contains("raw4k")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(table_body.contains("↑ 34%"), "uploading row:\n{table_body}");
    assert!(table_body.contains("Queued"), "queued row:\n{table_body}");
    assert!(table_body.contains("✓"), "synced row:\n{table_body}");
    assert!(table_body.contains("! >2 GB"), "skipped row:\n{table_body}");
    assert!(
        !table_body.contains("24 left") && !table_body.contains("left"),
        "aggregate pending leaked onto file rows:\n{table_body}"
    );

    // Home Overview places aggregate count on folder card, sidebar badge, and bottom-left pill.
    v.workspace.scope = WorkspaceScope::Home;
    let home = buf_text(&draw(120, 30, &s, &mut v, &t));
    assert!(
        home.contains("24 syncing"),
        "folder card missing aggregate count:\n{home}"
    );
    assert!(
        home.contains("↑ 24") || home.contains("Live Sync"),
        "sidebar missing Live Sync:\n{home}"
    );
    // WHY: full-batch overall_pct is 510MB / (1.5GB active + 1.2GB queued) = 18%, not single-file 34%.
    assert!(
        home.contains("Syncing 18% · 24 left"),
        "footer pill missing progress:\n{home}"
    );
    assert!(
        !home.contains("All up to date"),
        "KPI contradicted active sync:\n{home}"
    );
}

#[test]
fn clicking_bottom_syncing_pill_and_sidebar_live_sync_opens_dedicated_page() {
    let t = graphite();
    let (s, mut v, _, _) = seeded_syncing_app();
    let _ = draw(120, 30, &s, &mut v, &t);

    let pill = v
        .workspace
        .hitmap
        .rect_of(HomeHitTarget::StatusSyncPill)
        .expect("status pill");
    let _ = workspace::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: pill.x + 2,
            row: pill.y,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut v.workspace,
    );
    assert_eq!(v.workspace.scope, WorkspaceScope::LiveSync);

    let live_120 = buf_text(&draw(120, 30, &s, &mut v, &t));
    assert!(live_120.contains("TRANSFER SPEED") && live_120.contains("IN PROGRESS (1)"));
    assert!(live_120.contains("34%") && live_120.contains("Pause") && live_120.contains("Cancel"));
    assert!(live_120.contains("QUEUED (1)") && live_120.contains("lecture02.zip"));

    let live_80 = buf_text(&draw(80, 24, &s, &mut v, &t));
    assert!(live_80.contains("Live Sync") && live_80.contains("34%"));
}

#[test]
fn sync_settings_sheet_edits_existing_binding_and_validates_conflicts() {
    let t = graphite();
    let (s, mut v, b_amz, _) = seeded_syncing_app();
    assert!(v.workspace.open_sync_settings_sheet(b_amz, &s));
    let _ = draw(120, 30, &s, &mut v, &t);

    let sheet = v.workspace.sync_settings.as_mut().expect("sheet open");
    assert!(
        !sheet.can_save(&s.bindings),
        "unchanged sheet disables Save Changes"
    );

    let keep_rect = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::DeleteKeep)
        .expect("keep radio");
    let _ = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: keep_rect.x + 2,
            row: keep_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
        &s.bindings,
    );
    assert!(sheet.can_save(&s.bindings));
    let (impact, _) = sheet.impact_line(&s.bindings, &t);
    assert!(
        impact.contains("stayed backed up") || impact.contains("stay backed up"),
        "{impact}"
    );

    let _ = draw(120, 30, &s, &mut v, &t);
    let sheet = v.workspace.sync_settings.as_mut().expect("sheet");
    let save_rect = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::Save)
        .expect("save btn");
    let out = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: save_rect.x + 2,
            row: save_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
        &s.bindings,
    );
    assert!(matches!(
        out,
        Some(SyncSettingsIntent::Save(upd))
            if upd.binding_id == b_amz && upd.delete_policy == DeletePolicy::KeepRemote
    ));

    // Sibling subfolder collision disables Save Changes.
    sheet.subfolder = "ABC_Java".to_owned();
    assert!(!sheet.can_save(&s.bindings));
    let (err, _) = sheet.impact_line(&s.bindings, &t);
    assert!(err.contains("already used") && !err.contains('\u{26A0}'));
}

#[test]
fn settings_all_six_tabs_use_mac_cards_and_real_buttons_with_zero_hotkey_parens() {
    let t = graphite();
    let (s, v, _, _) = seeded_syncing_app();
    for tab in ALL_TABS {
        let mut hits = MacSettingsHits::default();
        let mut term = Terminal::new(TestBackend::new(120, 30)).expect("term");
        term.draw(|f| {
            settings_macos::render(f, f.area(), &s, tab, &v.settings.tech, &mut hits, &t);
        })
        .expect("draw");
        let txt = buf_text(term.backend().buffer());
        for banned in ["(l)", "(p)", "[u]", "(t)", "(a)", "(d)", "(k)", "[c]"] {
            assert!(
                !txt.contains(banned),
                "legacy hint {banned} in {tab:?}:\n{txt}"
            );
        }
        assert!(!txt.contains('\u{26A0}'), "U+26A0 found in {tab:?}");
        assert!(txt.contains("← Back to Drive"));
        if tab == MacSettingsTab::SyncRules {
            assert!(txt.contains("+ Add Folder") && txt.contains("+ New Channel"));
            assert!(
                txt.contains("Open")
                    && txt.contains("Sync")
                    && txt.contains("Settings")
                    && txt.contains("Remove")
            );
            assert!(txt.contains("/ABC_Java"));
        }
        if tab == MacSettingsTab::General {
            let login_r = hits
                .rect_of(SettingsHitTarget::ToggleLogin)
                .expect("login toggle");
            let mut cur = tab;
            let act = settings_macos::handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: login_r.x + 1,
                    row: login_r.y,
                    modifiers: KeyModifiers::NONE,
                },
                &s,
                &mut cur,
                &hits,
            );
            assert!(
                matches!(act, Some(Action::UpdatePreferences(p)) if p.start_at_login != s.preferences.start_at_login)
            );
        }
        if tab == MacSettingsTab::Appearance {
            let paper_r = hits
                .rect_of(SettingsHitTarget::SetTheme(ThemeBase::Paper))
                .expect("paper pill");
            let mut cur = tab;
            let act = settings_macos::handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: paper_r.x + 1,
                    row: paper_r.y,
                    modifiers: KeyModifiers::NONE,
                },
                &s,
                &mut cur,
                &hits,
            );
            assert!(
                matches!(act, Some(Action::UpdatePreferences(p)) if p.theme == ThemeBase::Paper)
            );
        }
    }
}

#[test]
fn home_plus_sync_is_apple_blue_even_on_ink_theme() {
    let ink = ThemeTokens::from_preferences(
        &UiPreferences {
            theme: ThemeBase::Ink,
            accent: tgtrunk_model::ThemeAccent::Mono,
            ..UiPreferences::default()
        },
        TermProfile::TrueColor,
    );
    let (s, mut v, _, _) = seeded_syncing_app();
    let buf = draw(120, 30, &s, &mut v, &ink);
    let btn = v
        .workspace
        .hitmap
        .rect_of(HomeHitTarget::AddSyncBtn)
        .expect("+ Sync");
    let cell = &buf[(btn.x + btn.width / 2, btn.y)];
    assert_eq!(cell.bg, Color::Rgb(0x00, 0x71, 0xE3));
    assert_eq!(cell.fg, Color::Rgb(0xFF, 0xFF, 0xFF));
    assert!(cell.modifier.contains(Modifier::BOLD));
    let _ = WorkspaceState::new;
}

#[test]
fn technical_info_developer_mode_controls_parallel_transfers_default_two_clamped_one_to_four() {
    let t = graphite();
    let (mut s, v, _, _) = seeded_syncing_app();
    assert!(!s.preferences.developer_mode);
    assert_eq!(s.preferences.parallel_transfers, 2);

    let mut hits = MacSettingsHits::default();
    let mut term = Terminal::new(TestBackend::new(120, 30)).expect("term");
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::TechnicalInfo,
            &v.settings.tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw");
    let txt = buf_text(term.backend().buffer());
    assert!(
        txt.contains("DEVELOPER")
            && txt.contains("Developer mode")
            && txt.contains("Parallel transfers")
            && txt.contains("1–4")
            && txt.contains('2'),
        "{txt}"
    );

    // Clicking + while Developer mode is OFF does nothing.
    let inc_r = hits
        .rect_of(SettingsHitTarget::ParallelTransfersInc)
        .expect("+ button");
    let mut cur = MacSettingsTab::TechnicalInfo;
    assert!(
        settings_macos::handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inc_r.x + 1,
                row: inc_r.y,
                modifiers: KeyModifiers::NONE,
            },
            &s,
            &mut cur,
            &hits,
        )
        .is_none()
    );

    // Toggle Developer mode ON, then verify inc/dec emit clamped 1..=4 actions.
    let dev_r = hits
        .rect_of(SettingsHitTarget::ToggleDeveloperMode)
        .expect("dev toggle");
    assert!(matches!(
        settings_macos::handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: dev_r.x + 1,
                row: dev_r.y,
                modifiers: KeyModifiers::NONE,
            },
            &s,
            &mut cur,
            &hits,
        ),
        Some(Action::UpdatePreferences(p)) if p.developer_mode
    ));
    s.preferences.developer_mode = true;
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::TechnicalInfo,
            &v.settings.tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw dev on");
    let inc_r = hits
        .rect_of(SettingsHitTarget::ParallelTransfersInc)
        .expect("+ button");
    assert!(matches!(
        settings_macos::handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inc_r.x + 1,
                row: inc_r.y,
                modifiers: KeyModifiers::NONE,
            },
            &s,
            &mut cur,
            &hits,
        ),
        Some(Action::UpdatePreferences(p)) if p.parallel_transfers == 3
    ));
    let dec_r = hits
        .rect_of(SettingsHitTarget::ParallelTransfersDec)
        .expect("- button");
    assert!(matches!(
        settings_macos::handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: dec_r.x + 1,
                row: dec_r.y,
                modifiers: KeyModifiers::NONE,
            },
            &s,
            &mut cur,
            &hits,
        ),
        Some(Action::UpdatePreferences(p)) if p.parallel_transfers == 1
    ));
}

#[test]
fn switching_keep_backup_to_delete_both_requires_confirmation_in_both_sheets() {
    use super::add_sync_events;
    use super::add_sync_sheet::{AddSyncHitTarget, AddSyncSubOverlay};
    use super::sync_settings_sheet::SyncSettingsTarget;
    use crossterm::event::{KeyCode, KeyEvent};

    let t = graphite();
    let (s, mut v, _, b_java) = seeded_syncing_app();

    // 1. Existing folder SyncSettingsSheet (starts on KeepRemote).
    assert!(v.workspace.open_sync_settings_sheet(b_java, &s));
    let _ = draw(120, 30, &s, &mut v, &t);
    let sheet = v.workspace.sync_settings.as_mut().expect("sheet");
    let del_r = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::DeleteMirror)
        .expect("delete mirror radio");
    let _ = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: del_r.x + 2,
            row: del_r.y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
        &s.bindings,
    );
    assert_eq!(sheet.delete_policy, DeletePolicy::KeepRemote);
    assert!(sheet.confirm_delete_both);

    let txt = buf_text(&draw(120, 30, &s, &mut v, &t));
    assert!(txt.contains("Delete from both places?"), "{txt}");
    assert!(txt.contains("Enable Delete Both"), "{txt}");

    // Esc cancels only the confirmation prompt, leaving KeepRemote intact.
    let sheet = v.workspace.sync_settings.as_mut().expect("sheet");
    assert!(
        sync_settings_sheet::handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            sheet,
            &s.bindings,
        )
        .is_none()
    );
    assert!(!sheet.confirm_delete_both);
    assert_eq!(sheet.delete_policy, DeletePolicy::KeepRemote);

    // Re-open confirm and accept.
    let _ = draw(120, 30, &s, &mut v, &t);
    let sheet = v.workspace.sync_settings.as_mut().expect("sheet");
    let del_r = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::DeleteMirror)
        .expect("delete mirror radio");
    let _ = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: del_r.x + 2,
            row: del_r.y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
        &s.bindings,
    );
    let _ = draw(120, 30, &s, &mut v, &t);
    let sheet = v.workspace.sync_settings.as_mut().expect("sheet");
    let accept_r = sheet
        .hitmap
        .rect_of(SyncSettingsTarget::ConfirmDeleteAccept)
        .expect("accept btn");
    let _ = sync_settings_sheet::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: accept_r.x + 2,
            row: accept_r.y,
            modifiers: KeyModifiers::NONE,
        },
        sheet,
        &s.bindings,
    );
    assert!(!sheet.confirm_delete_both);
    assert_eq!(sheet.delete_policy, DeletePolicy::Mirror);

    // 2. AddSyncSheet -> SyncSettings sub-overlay (starts on KeepRemote).
    v.workspace.sync_settings = None;
    v.workspace.modals.clear();
    v.workspace.open_add_sync_sheet(&s);
    v.workspace.add_sync.delete_policy = DeletePolicy::KeepRemote;
    v.workspace.add_sync.sub_overlay = AddSyncSubOverlay::SyncSettings;
    v.workspace
        .modals
        .push(super::modal_host::ModalKind::SyncSettingsGlobal);
    v.workspace.sync_overlay_from_modals();
    let _ = draw(120, 30, &s, &mut v, &t);
    let del_r = v
        .workspace
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::DeleteMirror)
        .expect("add sync delete mirror");
    let _ = add_sync_events::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: del_r.x + 2,
            row: del_r.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut v.workspace.add_sync,
    );
    assert_eq!(v.workspace.add_sync.delete_policy, DeletePolicy::KeepRemote);
    assert!(v.workspace.add_sync.confirm_delete_both);
    let txt = buf_text(&draw(120, 30, &s, &mut v, &t));
    assert!(txt.contains("Delete from both places?"), "{txt}");
    let accept_r = v
        .workspace
        .add_sync
        .hitmap
        .rect_of(AddSyncHitTarget::ConfirmDeleteAccept)
        .expect("accept add sync");
    let _ = add_sync_events::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: accept_r.x + 2,
            row: accept_r.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut v.workspace.add_sync,
    );
    assert!(!v.workspace.add_sync.confirm_delete_both);
    assert_eq!(v.workspace.add_sync.delete_policy, DeletePolicy::Mirror);
}
