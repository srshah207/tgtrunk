//! GOAL: Headless TDD tests for Phase 3 6-tab System Settings and Phase 4 Quick Look / Spotlight.
//! FLOW: Render Settings tabs, Quick Look capped text/cloud, Spotlight queries -> Assert clean behavior.
//! INVARIANT: Numeric `channel_id` appears ONLY inside `Technical Info` tab.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, NodeId, RelPath, SyncBinding, SyncMode,
    UiPreferences,
};

use super::actions::Action;
use super::quick_look::{self, QuickLookContent};
use super::settings::TechnicalPaths;
use super::settings_macos::{self, MacSettingsTab};
use super::spotlight;
use super::state::{AppState, FileRow, FileStatusKind};
use super::theme::ThemeTokens;

fn theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn sample_state() -> AppState {
    let mut s = AppState::new();
    let bid = BindingId::new();
    s.bindings.push(BindingStatus {
        binding: SyncBinding {
            binding_id: bid,
            channel_id: ChannelId::new(-100_999_888),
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
        active_transfers: 0,
        synced_count: 1,
        sync_in_flight: false,
        flood_wait_secs: None,
    });
    s.file_rows.push(FileRow {
        node_id: NodeId::new(),
        binding_id: bid,
        rel_path: RelPath::parse("notes.md").unwrap(),
        local_root: PathBuf::from(r"D:\Projects\Work"),
        name: "notes.md".to_owned(),
        size: 120,
        modified_unix: 100,
        primary_channel_title: "Work Vault".to_owned(),
        channel_id: ChannelId::new(-100_999_888),
        other_channels: Vec::new(),
        status: FileStatusKind::Cloud,
        msg_id: None,
        sha256: None,
        checkpoint_msg_id: None,
        skip_reason: None,
    });
    s
}

#[test]
fn mac_settings_tabs_isolate_numeric_ids_to_technical_info_and_persist_login() {
    let s = sample_state();
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 1_048_576,
    };
    let t = theme();
    for tab in [
        MacSettingsTab::General,
        MacSettingsTab::SyncRules,
        MacSettingsTab::Account,
        MacSettingsTab::Appearance,
        MacSettingsTab::StorageAndLimits,
    ] {
        let mut hits = settings_macos::MacSettingsHits::default();
        let mut term = Terminal::new(TestBackend::new(100, 26)).expect("term");
        term.draw(|f| settings_macos::render(f, f.area(), &s, tab, &tech, &mut hits, &t))
            .expect("draw");
        let txt: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(!txt.contains("-100999888"), "numeric id leaked in {tab:?}");
    }
    let mut hits = settings_macos::MacSettingsHits::default();
    let mut term = Terminal::new(TestBackend::new(100, 26)).expect("term");
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::TechnicalInfo,
            &tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw");
    let tech_txt: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(tech_txt.contains("-100999888") && tech_txt.contains("local.db"));

    // Pressing Space in General toggles start_at_login preference immediately.
    let mut tab = MacSettingsTab::General;
    let act = settings_macos::handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &s,
        &mut tab,
    );
    assert!(
        matches!(act, Some(Action::UpdatePreferences(p)) if p.start_at_login != s.preferences.start_at_login)
    );
}

#[test]
fn sync_rules_keep_old_versions_toggle_updates_ui_preferences_ssot() {
    let s = sample_state();
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let t = theme();
    let mut hits = settings_macos::MacSettingsHits::default();
    let mut term = Terminal::new(TestBackend::new(100, 26)).expect("term");
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::SyncRules,
            &tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw");
    let txt: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(txt.contains("Keep old versions in Telegram (global)"));

    let mut tab = MacSettingsTab::SyncRules;
    let act = settings_macos::handle_mouse(
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: hits_col(
                &hits,
                settings_macos::SettingsHitTarget::ToggleKeepOldVersions,
            ),
            row: hits_row(
                &hits,
                settings_macos::SettingsHitTarget::ToggleKeepOldVersions,
            ),
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut tab,
        &hits,
    );
    assert!(
        matches!(act, Some(Action::UpdatePreferences(p)) if !p.keep_old_versions),
        "clicking ToggleKeepOldVersions must flip UiPreferences.keep_old_versions from true -> false"
    );
}

fn hits_col(
    hits: &settings_macos::MacSettingsHits,
    target: settings_macos::SettingsHitTarget,
) -> u16 {
    for row in 0..26 {
        for col in 0..100 {
            if hits.hit_test(col, row) == Some(target) {
                return col;
            }
        }
    }
    panic!("hit target {target:?} not registered");
}

fn hits_row(
    hits: &settings_macos::MacSettingsHits,
    target: settings_macos::SettingsHitTarget,
) -> u16 {
    for row in 0..26 {
        for col in 0..100 {
            if hits.hit_test(col, row) == Some(target) {
                return row;
            }
        }
    }
    panic!("hit target {target:?} not registered");
}

#[test]
fn quick_look_cloud_and_spotlight_search_return_clean_results() {
    let s = sample_state();
    let t = theme();
    assert_eq!(
        quick_look::load_preview_content(&s.file_rows[0]),
        QuickLookContent::CloudOnly
    );
    let mut ql_hits = quick_look::QuickLookHits::default();
    let mut term = Terminal::new(TestBackend::new(100, 28)).expect("term");
    term.draw(|f| {
        quick_look::render(
            f,
            f.area(),
            &s.file_rows[0],
            &QuickLookContent::CloudOnly,
            0,
            1,
            &mut ql_hits,
            &t,
        );
    })
    .expect("draw");
    let ql: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(ql.contains("notes.md") && ql.contains("Telegram only"));

    let hits = spotlight::search(&s, "work");
    assert!(
        hits.iter()
            .any(|h| h.group == "CHANNELS" && h.label == "# Work Vault")
    );
    let mut sp_hits = spotlight::SpotlightHits::default();
    let mut term2 = Terminal::new(TestBackend::new(100, 28)).expect("term");
    term2
        .draw(|f| {
            spotlight::render(
                f,
                f.area(),
                "work",
                &hits,
                0,
                &mut sp_hits,
                false,
                100 + 7 * 86_400,
                &t,
            );
        })
        .expect("draw");
    let sp: String = term2
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(sp.contains("Spotlight") && sp.contains("Work Vault") && !sp.contains("-100999888"));
    let file_hits = spotlight::search(&s, "notes");
    let mut sp_hits2 = spotlight::SpotlightHits::default();
    let mut term3 = Terminal::new(TestBackend::new(100, 28)).expect("term");
    term3
        .draw(|f| {
            spotlight::render(
                f,
                f.area(),
                "notes",
                &file_hits,
                0,
                &mut sp_hits2,
                false,
                s.file_rows[0].modified_unix + 7 * 86_400,
                &t,
            );
        })
        .expect("draw");
    let sp_file: String = term3
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(
        sp_file.contains("Modified: 7d ago"),
        "Spotlight must use real modified age, got:\n{sp_file}"
    );
}

#[test]
fn settings_remove_binding_requests_confirmation_instead_of_deleting() {
    let s = sample_state();
    let bid = s.bindings[0].binding.binding_id;
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let t = theme();
    let mut hits = settings_macos::MacSettingsHits::default();
    let mut term = Terminal::new(TestBackend::new(110, 28)).expect("term");
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::SyncRules,
            &tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw");
    let col = hits_col(&hits, settings_macos::SettingsHitTarget::BindingRemove(bid));
    let row = hits_row(&hits, settings_macos::SettingsHitTarget::BindingRemove(bid));
    let mut tab = MacSettingsTab::SyncRules;
    let act = settings_macos::handle_mouse(
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut tab,
        &hits,
    );
    assert!(
        !matches!(act, Some(Action::ConfirmRemoveBinding(_))),
        "Settings Remove button must NOT delete immediately without confirmation, got {act:?}"
    );
}

#[test]
fn general_updates_card_renders_all_states_and_action_buttons() {
    use super::state::UpdateViewState;
    use crate::release_updater::AvailableRelease;

    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let t = theme();
    let draw_general = |state: &AppState| -> String {
        let mut hits = settings_macos::MacSettingsHits::default();
        let mut term = Terminal::new(TestBackend::new(105, 28)).expect("term");
        term.draw(|f| {
            settings_macos::render(
                f,
                f.area(),
                state,
                MacSettingsTab::General,
                &tech,
                &mut hits,
                &t,
            );
        })
        .expect("draw");
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    };

    let mut s = sample_state();
    s.update_state = UpdateViewState::Available(AvailableRelease {
        version: "0.2.0".to_owned(),
        tag: "v0.2.0".to_owned(),
        asset_name: "tgtrunk.zip".to_owned(),
        download_url: "https://example.invalid/app.zip".to_owned(),
        checksums_url: "https://example.invalid/SHA256SUMS.txt".to_owned(),
        checksums_sig_url: "https://example.invalid/SHA256SUMS.txt.minisig".to_owned(),
        release_notes: "Fixes".to_owned(),
    });
    let avail = draw_general(&s);
    assert!(
        avail.contains("Update v0.2.0 available") && avail.contains("Update Now"),
        "Available must show Update Now button:\n{avail}"
    );

    s.update_state = UpdateViewState::Updating;
    let updating = draw_general(&s);
    assert!(
        updating.contains("Updating") || updating.contains("Downloading"),
        "Updating must not show Up to date:\n{updating}"
    );
    assert!(!updating.contains("Up to date"));

    s.update_state = UpdateViewState::AfterUpdate {
        version: "0.2.0".to_owned(),
        notes: "Fixes".to_owned(),
        previous_version: Some("0.1.0".to_owned()),
    };
    let after = draw_general(&s);
    assert!(
        after.contains("0.2.0") && after.contains("Roll Back"),
        "AfterUpdate must show version and Roll Back button:\n{after}"
    );

    s.update_state = UpdateViewState::Error("network down".to_owned());
    let err = draw_general(&s);
    assert!(
        err.contains("network down") && err.contains("Retry"),
        "Error must show error message and Retry button:\n{err}"
    );
}

#[test]
fn open_add_sync_sheet_uses_saved_default_sync_mode() {
    let mut s = sample_state();
    s.preferences.default_sync_mode = SyncMode::OnDemand;
    let mut ws = super::workspace::WorkspaceState::new();
    ws.open_add_sync_sheet(&s);
    assert_eq!(
        ws.add_sync.sync_mode,
        SyncMode::OnDemand,
        "Add Sync sheet must initialize sync_mode from saved preferences"
    );
}

#[test]
fn general_notifications_renders_three_state_selector_updating_ssot() {
    use tgtrunk_model::DesktopNotifyMode;

    let s = sample_state();
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let t = theme();
    let mut hits = settings_macos::MacSettingsHits::default();
    let mut term = Terminal::new(TestBackend::new(100, 26)).expect("term");
    term.draw(|f| {
        settings_macos::render(
            f,
            f.area(),
            &s,
            MacSettingsTab::General,
            &tech,
            &mut hits,
            &t,
        );
    })
    .expect("draw");
    let txt: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(
        txt.contains("Off") && txt.contains("Silent") && txt.contains("Sound"),
        "expected Off | Silent | Sound buttons:\n{txt}"
    );
    assert!(
        !txt.contains("metered") && !txt.contains("exceed 2 GB"),
        "dead toggles must be removed:\n{txt}"
    );

    let mut tab = MacSettingsTab::General;
    let act = settings_macos::handle_mouse(
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: hits_col(
                &hits,
                settings_macos::SettingsHitTarget::SetNotifyMode(DesktopNotifyMode::Sound),
            ),
            row: hits_row(
                &hits,
                settings_macos::SettingsHitTarget::SetNotifyMode(DesktopNotifyMode::Sound),
            ),
            modifiers: KeyModifiers::NONE,
        },
        &s,
        &mut tab,
        &hits,
    );
    assert!(
        matches!(act, Some(Action::UpdatePreferences(p)) if p.desktop_notify_mode == DesktopNotifyMode::Sound)
    );
}

#[test]
fn settings_screen_renders_active_toasts() {
    let mut s = sample_state();
    s.screen = super::state::ActiveScreen::Settings;
    let t = theme();
    let tech = TechnicalPaths {
        data_dir: PathBuf::from(r"C:\data"),
        db_path: PathBuf::from(r"C:\data\local.db"),
        log_path: PathBuf::from(r"C:\data\tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let mut views = super::runtime::UiViews::new(&s, tech);
    views.mac_settings_tab = MacSettingsTab::SyncRules;
    views.workspace.toasts.push(
        "Updated sync settings for \"Photos\" · Freed 1 file (77 B)",
        super::toast::ToastTone::Ok,
        std::time::Instant::now(),
    );
    let mut hits = super::actions::HitRegistry::default();
    let mut term = Terminal::new(TestBackend::new(114, 38)).expect("term");
    term.draw(|f| {
        super::runtime::render_screen(
            f,
            &s,
            &mut views,
            &t,
            &mut hits,
            100,
            super::onboarding_port::RenderClock::default(),
        );
    })
    .expect("draw");
    let txt: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(
        txt.contains("Freed 1 file (77 B)"),
        "Settings screen must render active toast messages:\n{txt}"
    );
}
