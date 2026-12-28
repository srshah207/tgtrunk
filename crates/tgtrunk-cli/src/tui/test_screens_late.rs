//! `TestBackend` tests for `4B` Add folder, `5A` Activity, and `6A` Settings screens.

use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termprofile::TermProfile;
use tgtrunk_model::{
    AccountInfo, BindingId, BindingStatus, ChannelId, DeletePolicy, MessageId, RelPath,
    SyncBinding, SyncMode, ThemeAccent, ThemeBase, UiDensity, UiPreferences,
};
use tui_input::Input;

use crate::release_updater::AvailableRelease;

use super::actions::{Action, HitRegistry};
use super::state::{
    ActiveScreen, ActivityItem, AppState, SettingsCategory, TimelineEntry, TimelineTone,
    UpdateViewState,
};
use super::theme::ThemeTokens;
use super::{activity, add_folder, settings};

fn render_text(
    w: u16,
    h: u16,
    draw: impl FnOnce(&mut ratatui::Frame<'_>, &mut HitRegistry),
) -> String {
    let mut hits = HitRegistry::default();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| draw(f, &mut hits)).expect("draw");
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .concat()
}

fn has_all(out: &str, items: &[&str], ctx: &str) {
    for s in items {
        assert!(out.contains(s), "{ctx} missing {s}");
    }
}

fn default_theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn airy_theme() -> ThemeTokens {
    let prefs = UiPreferences {
        density: UiDensity::Airy,
        ..UiPreferences::default()
    };
    ThemeTokens::from_preferences(&prefs, TermProfile::TrueColor)
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn mk_binding(title: &str, root: &str, ch_id: i64, blocked_deletes: usize) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id: BindingId::new(),
            channel_id: ChannelId::new(ch_id),
            local_root: PathBuf::from(root),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: false,
            created_at: 0,
        },
        channel_title: title.to_owned(),
        checkpoint_msg_id: Some(MessageId::new(99)),
        pending_jobs: 0,
        blocked_deletes,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 10,
        sync_in_flight: false,
    }
}

#[test]
fn add_folder_sheet_shows_five_rows_dry_run_cloud_and_explorer_toggle() {
    let (compact, airy) = (default_theme(), airy_theme());
    let state = AppState {
        screen: ActiveScreen::AddFolder,
        online: true,
        ..AppState::new()
    };
    let mut ui = add_folder::AddFolderState::from_preferences(&state.preferences);
    ui.folder_input = Input::new(r"D:\Photos".to_owned());
    ui.channels.push(add_folder::ChannelOption {
        channel_id: ChannelId::new(-1006062023612),
        title: "Personal".to_owned(),
    });
    ui.preview = add_folder::DryRunCounts {
        upload: 12,
        download: 4,
        skipped_over_limit: 1,
        cloud: 7,
    };
    let expected = [
        "Computer folder",
        "Telegram channel",
        "Subfolder",
        "Sync style",
        "On local delete",
        "Two-way",
        "Keep Telegram",
        "Personal",
        "Upload",
        "12",
        "Download",
        "Skipped over 2 GB",
        "Nothing changed yet",
        "Start syncing",
    ];
    for (w, h, theme) in [(80, 24, &compact), (80, 24, &airy), (120, 36, &compact)] {
        let out = render_text(w, h, |f, hits| {
            add_folder::render(f, f.area(), &state, &ui, theme, hits)
        });
        has_all(&out, &expected, &format!("4B {w}x{h}"));
        assert!(!out.contains("-1006062023612") && !out.contains('!') && !out.contains("Cloud"));
    }

    ui.sync_mode = SyncMode::OnDemand;
    let on_demand = render_text(80, 24, |f, hits| {
        add_folder::render(f, f.area(), &state, &ui, &compact, hits)
    });
    has_all(&on_demand, &["Browse only", "Cloud"], "4B OnDemand");

    ui.focused = add_folder::AddFolderField::ComputerFolder;
    let tmp = tempfile::tempdir().expect("tempdir");
    ui.folder_input = Input::new(tmp.path().display().to_string());
    assert!(add_folder::handle_key(key(KeyCode::Enter), &mut ui, &compact).is_none());
    assert!(ui.explorer_open && ui.explorer.is_some());
    let exp_out = render_text(80, 24, |f, hits| {
        add_folder::render(f, f.area(), &state, &ui, &compact, hits)
    });
    assert!(exp_out.contains("Choose folder") && !exp_out.contains('!'));
    assert!(
        add_folder::handle_key(key(KeyCode::Esc), &mut ui, &compact).is_none() && !ui.explorer_open
    );

    ui.focused = add_folder::AddFolderField::StartSyncing;
    let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(add_folder::handle_key(ctrl_s, &mut ui, &compact).is_none());
    assert!(matches!(
        add_folder::handle_key(key(KeyCode::Enter), &mut ui, &compact),
        Some(Action::SubmitAddFolder)
    ));
}

#[test]
fn activity_screen_shows_pause_banner_both_sides_confirm_modal_and_quiet_idle() {
    let (compact, airy) = (default_theme(), airy_theme());
    let mut state = AppState {
        screen: ActiveScreen::Activity,
        online: true,
        ..AppState::new()
    };
    let mut view = activity::ActivityViewState::new();

    let idle = render_text(80, 24, |f, hits| {
        activity::render(f, f.area(), &state, &mut view, &compact, hits, 1_000)
    });
    has_all(&idle, &["Idle", "[p] Pause folder"], "5A idle");
    assert!(!idle.contains("x Cancel") && !idle.contains('!'));

    let b = mk_binding("Courses / Math", r"D:\Math", -1006062023612, 3);
    let bid = b.binding.binding_id;
    state.bindings.push(b);
    state.active_transfers.insert(
        (bid, "beach.jpg".to_owned()),
        ActivityItem {
            binding_id: bid,
            channel_title: "Courses / Math".to_owned(),
            local_root: PathBuf::from(r"D:\Math"),
            rel_path: RelPath::parse("beach.jpg").expect("rel"),
            done: 42,
            total: 100,
            started_at: Instant::now(),
        },
    );
    state.timeline.push_back(TimelineEntry {
        timestamp_unix: 1_000 - 120,
        message: "uploaded notes.pdf".to_owned(),
        tone: TimelineTone::Ok,
    });
    view.paused_delete_files
        .insert(bid, vec!["a.pdf".into(), "b.pdf".into(), "c.pdf".into()]);

    let expected = [
        "3 deletes paused",
        r"D:\Math",
        "Courses / Math",
        "[r] Review",
        "Now",
        "beach.jpg",
        "42%",
        "Today",
        "2m ago",
        "[p] Pause folder",
        "[Enter] Details",
    ];
    for (w, h, theme) in [(80, 24, &compact), (80, 24, &airy), (120, 36, &compact)] {
        let out = render_text(w, h, |f, hits| {
            activity::render(f, f.area(), &state, &mut view, theme, hits, 1_000)
        });
        has_all(&out, &expected, &format!("5A {w}x{h}"));
        assert_eq!(out.matches("r] Review").count(), 1, "duplicate r Review");
        assert!(!out.contains("-1006062023612") && !out.contains("x Cancel") && !out.contains('!'));
    }

    assert!(matches!(
        activity::handle_key(key(KeyCode::Char('p')), &state, &mut view),
        Some(Action::TogglePauseBinding(id)) if id == bid
    ));
    assert!(activity::handle_key(key(KeyCode::Char('r')), &state, &mut view).is_none());
    let modal = render_text(80, 24, |f, hits| {
        activity::render(f, f.area(), &state, &mut view, &compact, hits, 1_000)
    });
    has_all(
        &modal,
        &["Confirm delete", "Keep files", "a.pdf"],
        "5A confirm",
    );
    assert!(!modal.contains('!'));
    assert!(matches!(
        activity::handle_key(key(KeyCode::Char('y')), &state, &mut view),
        Some(Action::ConfirmBlockedDeletes(id)) if id == bid
    ));
}

#[test]
fn settings_appearance_swatches_updates_account_signout_and_technical_isolation() {
    let (compact, airy) = (default_theme(), airy_theme());
    let mut state = AppState {
        screen: ActiveScreen::Settings,
        settings_category: SettingsCategory::Appearance,
        online: true,
        account_info: Some(AccountInfo {
            display_name: "Alice".into(),
            phone_hint: Some("+1 ••• ••99".into()),
            username: Some("alice".into()),
            is_premium: false,
        }),
        ..AppState::new()
    };
    state
        .bindings
        .push(mk_binding("Personal", r"D:\Photos", -1006062023612, 0));
    let mut view = settings::SettingsViewState::new();
    view.tech = settings::TechnicalPaths {
        data_dir: PathBuf::from(r"C:\tgtrunk\data"),
        db_path: PathBuf::from(r"C:\tgtrunk\data\local.db"),
        log_path: PathBuf::from(r"C:\tgtrunk\logs\tgtrunk.log"),
        device_id: "dev-1234".into(),
        tdlib_cache_bytes: 12 * 1024 * 1024,
    };

    let app_keys = [
        "Account",
        "Sync defaults",
        "Appearance",
        "Storage",
        "Updates",
        "Technical",
        "Recommended",
        "Graphite",
        "Blue",
        "Crimson",
        "Teal",
        "Amber",
        "Sage",
        "Mono",
    ];
    for (w, h, theme) in [(80, 24, &compact), (80, 24, &airy), (120, 36, &compact)] {
        let out = render_text(w, h, |f, hits| {
            settings::render(f, f.area(), &state, &mut view, theme, hits)
        });
        has_all(&out, &app_keys, &format!("6A {w}x{h}"));
        assert!(!out.contains("-1006062023612") && !out.contains('!'));
    }

    state.preferences.theme = ThemeBase::Paper;
    state.preferences.accent = ThemeAccent::Sage;
    let custom = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    has_all(&custom, &["Custom", "Reset"], "6A custom");
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('r')), &state, &mut view),
        Some(Action::ResetAppearance)
    ));

    state.settings_category = SettingsCategory::Updates;
    state.update_state = UpdateViewState::Available(AvailableRelease {
        version: "0.9.0".into(),
        tag: "v0.9.0".into(),
        asset_name: "tgtrunk.zip".into(),
        download_url: "https://example.invalid/tgtrunk.zip".into(),
        checksums_url: "https://example.invalid/SHA256SUMS.txt".into(),
        release_notes: "Faster sync".into(),
    });
    let avail = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    has_all(
        &avail,
        &["v0.9.0 ready", env!("CARGO_PKG_VERSION"), "Update"],
        "6A avail",
    );
    assert!(!avail.contains('!'));
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('u')), &state, &mut view),
        Some(Action::StartUpdate)
    ));

    state.update_state = UpdateViewState::AfterUpdate {
        version: "0.9.0".into(),
        notes: "Cleaner layout".into(),
        previous_version: Some("0.8.0".into()),
    };
    let after = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    let after_keys = [
        "Updated to v0.9.0",
        "Up to date",
        "What changed",
        "Kept safe",
        "Rollback",
        "Recommended defaults stay active",
    ];
    has_all(&after, &after_keys, "6A after update");
    assert!(!after.contains('!'));

    state.settings_category = SettingsCategory::Storage;
    let storage = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    has_all(&storage, &["Clear cache", "Open data folder"], "6A storage");
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('o')), &state, &mut view),
        Some(Action::OpenExternal(p)) if p.contains("tgtrunk")
    ));

    state.settings_category = SettingsCategory::Account;
    let acct = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    has_all(&acct, &["Alice", crate::os_keychain_name()], "6A account");
    assert!(!acct.contains("-1006062023612"));
    assert!(settings::handle_key(key(KeyCode::Char('s')), &state, &mut view).is_none());
    let so = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    has_all(&so, &["API keys", "Sign out"], "6A sign out modal");
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('y')), &state, &mut view),
        Some(Action::SignOut)
    ));

    state.settings_category = SettingsCategory::Technical;
    let tech = render_text(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &compact, hits)
    });
    has_all(
        &tech,
        &["-1006062023612", "local.db", "dev-1234"],
        "6A tech",
    );
}
