//! `TestBackend` tests for `4B` Add folder, `5A` Activity, and `6A` Settings screens.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, MessageId, SyncBinding, SyncMode, UiDensity,
    UiPreferences,
};
use tui_input::Input;

use super::actions::{Action, HitRegistry};
use super::state::{ActiveScreen, AppState, TimelineEntry, TimelineTone};
use super::theme::ThemeTokens;
use super::{activity, add_folder};

pub(super) fn render_buf(
    w: u16,
    h: u16,
    draw: impl FnOnce(&mut ratatui::Frame<'_>, &mut HitRegistry),
) -> (ratatui::buffer::Buffer, HitRegistry) {
    let mut hits = HitRegistry::default();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| draw(f, &mut hits)).expect("draw");
    (term.backend().buffer().clone(), hits)
}

pub(super) fn render_text(
    w: u16,
    h: u16,
    draw: impl FnOnce(&mut ratatui::Frame<'_>, &mut HitRegistry),
) -> String {
    let (buf, _) = render_buf(w, h, draw);
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .concat()
}

pub(super) fn has_all(out: &str, items: &[&str], ctx: &str) {
    for s in items {
        assert!(out.contains(s), "{ctx} missing {s}");
    }
}

pub(super) fn default_theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

pub(super) fn airy_theme() -> ThemeTokens {
    let prefs = UiPreferences {
        density: UiDensity::Airy,
        ..UiPreferences::default()
    };
    ThemeTokens::from_preferences(&prefs, TermProfile::TrueColor)
}

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub(super) fn mk_binding(
    title: &str,
    root: &str,
    ch_id: i64,
    blocked_deletes: usize,
) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id: BindingId::new(),
            channel_id: ChannelId::new(ch_id),
            local_root: Some(PathBuf::from(root)),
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
        flood_wait_secs: None,
    }
}

#[test]
fn add_folder_sheet_shows_five_rows_dry_run_cloud_and_explorer_toggle() {
    let (compact, airy) = (default_theme(), airy_theme());
    let state = AppState {
        screen: ActiveScreen::AddFolder,
        connection_status: super::state::ConnectionStatus::Synced,
        ..AppState::new()
    };
    let mut ui = add_folder::AddFolderState::from_preferences(&state.preferences);
    ui.folder_input = Input::new(r"D:\Photos".to_owned());
    ui.channels.push(add_folder::ChannelOption {
        channel_id: ChannelId::new(-1_006_062_023_612),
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
        "Keep on both",
        "Keep Backup",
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
            add_folder::render(f, f.area(), &state, &ui, theme, hits);
        });
        has_all(&out, &expected, &format!("4B {w}x{h}"));
        assert!(!out.contains("-1006062023612") && !out.contains('!') && !out.contains("Cloud"));
    }

    ui.sync_mode = SyncMode::OnDemand;
    let on_demand = render_text(80, 24, |f, hits| {
        add_folder::render(f, f.area(), &state, &ui, &compact, hits);
    });
    has_all(&on_demand, &["Cloud only", "Cloud"], "4B OnDemand");

    ui.focused = add_folder::AddFolderField::ComputerFolder;
    let tmp = tempfile::tempdir().expect("tempdir");
    ui.folder_input = Input::new(tmp.path().display().to_string());
    assert!(add_folder::handle_key(key(KeyCode::Enter), &mut ui, &compact).is_none());
    assert!(ui.explorer_open && ui.explorer.is_some());
    let exp_out = render_text(80, 24, |f, hits| {
        add_folder::render(f, f.area(), &state, &ui, &compact, hits);
    });
    assert!(exp_out.contains("Choose folder") && !exp_out.contains('!'));
    assert!(
        add_folder::handle_key(key(KeyCode::Esc), &mut ui, &compact).is_none() && !ui.explorer_open
    );

    let (buf, hits) = render_buf(80, 24, |f, h| {
        add_folder::render(f, f.area(), &state, &ui, &compact, h);
    });
    let cta_y = (0..24)
        .find(|&y| {
            (0..80)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .contains("Start syncing")
        })
        .expect("cta row");
    assert_eq!(
        hits.hit_test(20, cta_y),
        Some(&super::actions::HitTarget::Action("add_folder_start"))
    );

    // Long folder input scrolls to show cursor tail when focused.
    ui.focused = add_folder::AddFolderField::ComputerFolder;
    let long_dir = format!("/very/deep/nested/{}/end_marker", "segment/".repeat(8));
    ui.folder_input = Input::new(long_dir);
    let long_out = render_text(80, 24, |f, hits| {
        add_folder::render(f, f.area(), &state, &ui, &compact, hits);
    });
    assert!(long_out.contains("end_marker") && long_out.contains('▏'));

    // Empty channels + Enter enters creating_channel; Tab/BackTab traverse fields.
    let mut empty = add_folder::AddFolderState::from_preferences(&state.preferences);
    empty.focused = add_folder::AddFolderField::TelegramChannel;
    assert!(add_folder::handle_key(key(KeyCode::Enter), &mut empty, &compact).is_none());
    assert!(empty.creating_channel);
    empty.new_channel_title = Input::new("KeepMe".into());
    add_folder::handle_key(key(KeyCode::Tab), &mut empty, &compact);
    assert_eq!(empty.focused, add_folder::AddFolderField::Subfolder);
    assert!(matches!(
        add_folder::handle_key(key(KeyCode::Esc), &mut empty, &compact),
        Some(Action::Back)
    ));
    assert_eq!(empty.new_channel_title.value(), "KeepMe");
    add_folder::handle_key(key(KeyCode::BackTab), &mut empty, &compact);
    assert_eq!(empty.focused, add_folder::AddFolderField::TelegramChannel);

    // SyncStyle and OnLocalDelete toggle via Space.
    empty.focused = add_folder::AddFolderField::SyncStyle;
    add_folder::handle_key(key(KeyCode::Char(' ')), &mut empty, &compact);
    assert_eq!(empty.sync_mode, SyncMode::OnDemand);
    empty.focused = add_folder::AddFolderField::OnLocalDelete;
    add_folder::handle_key(key(KeyCode::Char(' ')), &mut empty, &compact);
    assert_eq!(empty.delete_policy, DeletePolicy::Mirror);

    // Confirming a folder inside ratatui-explorer updates folder_input and closes picker.
    ui.focused = add_folder::AddFolderField::ComputerFolder;
    let tmp = tempfile::tempdir().expect("tempdir");
    ui.folder_input = Input::new(tmp.path().display().to_string());
    assert!(add_folder::handle_key(key(KeyCode::Enter), &mut ui, &compact).is_none());
    assert!(ui.explorer_open && ui.explorer.is_some());
    assert!(add_folder::handle_key(key(KeyCode::Enter), &mut ui, &compact).is_none());
    assert!(!ui.explorer_open && !ui.folder_input.value().is_empty());

    // Ctrl+s ignored; Esc on creating_channel exits entry before closing sheet.
    ui.focused = add_folder::AddFolderField::StartSyncing;
    let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(add_folder::handle_key(ctrl_s, &mut ui, &compact).is_none());
    assert!(matches!(
        add_folder::handle_key(key(KeyCode::Enter), &mut ui, &compact),
        Some(Action::SubmitAddFolder)
    ));
    ui.focused = add_folder::AddFolderField::TelegramChannel;
    ui.creating_channel = true;
    ui.new_channel_title = Input::new("Work".to_owned());
    add_folder::handle_key(key(KeyCode::Left), &mut ui, &compact);
    assert!(ui.creating_channel && ui.new_channel_title.cursor() == 3);
    assert!(add_folder::handle_key(key(KeyCode::Esc), &mut ui, &compact).is_none());
    assert!(!ui.creating_channel && ui.new_channel_title.value().is_empty());
    assert!(matches!(
        add_folder::handle_key(key(KeyCode::Esc), &mut ui, &compact),
        Some(Action::Back)
    ));
}

#[test]
fn activity_screen_shows_pause_banner_both_sides_confirm_modal_and_quiet_idle() {
    let (compact, airy) = (default_theme(), airy_theme());
    let mut state = AppState {
        screen: ActiveScreen::Activity,
        connection_status: super::state::ConnectionStatus::Synced,
        ..AppState::new()
    };
    let mut view = activity::ActivityViewState::new();

    let idle = render_text(80, 24, |f, hits| {
        activity::render(f, f.area(), &state, &mut view, &compact, hits, 1_000);
    });
    has_all(&idle, &["Idle", "[p] Pause folder"], "5A idle");
    assert!(!idle.contains("x Cancel") && !idle.contains('!'));

    let b = mk_binding("Courses / Math", r"D:\Math", -1_006_062_023_612, 3);
    let bid = b.binding.binding_id;
    state.bindings.push(b);
    state
        .transfers
        .record_progress(super::transfers::ActiveTransfer {
            id: super::transfers::ActiveTransfer::key(bid, "beach.jpg"),
            binding_id: bid,
            file_name: "beach.jpg".to_owned(),
            local_path: PathBuf::from(r"D:\Math\beach.jpg"),
            folder_name: "Math".to_owned(),
            channel_title: "Courses / Math".to_owned(),
            remote_subfolder: "/".to_owned(),
            direction: tgtrunk_model::TransferDirection::Upload,
            phase: super::transfers::TransferPhase::Uploading,
            bytes_done: 42,
            bytes_total: 100,
            speed_bps: 0,
            eta_secs: None,
            error_reason: None,
        });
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
            activity::render(f, f.area(), &state, &mut view, theme, hits, 1_000);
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
        activity::render(f, f.area(), &state, &mut view, &compact, hits, 1_000);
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
    // Cancelling confirm dialog clears pending_confirm_binding.
    assert!(activity::handle_key(key(KeyCode::Char('r')), &state, &mut view).is_none());
    assert_eq!(view.pending_confirm_binding, Some(bid));
    assert!(activity::handle_key(key(KeyCode::Char('n')), &state, &mut view).is_none());
    assert!(view.pending_confirm_binding.is_none() && !view.confirm_deletes.is_opened());

    // j/k scrolls Today timeline so selected entry stays visible at 80x24.
    state.timeline.clear();
    for i in 0..30 {
        state.timeline.push_back(TimelineEntry {
            timestamp_unix: 1_000 - i * 10,
            message: format!("event-{i:02}"),
            tone: TimelineTone::Ok,
        });
    }
    for _ in 0..25 {
        activity::handle_key(key(KeyCode::Char('j')), &state, &mut view);
    }
    assert_eq!(view.selected_timeline, 25);
    let scrolled = render_text(80, 24, |f, hits| {
        activity::render(f, f.area(), &state, &mut view, &compact, hits, 1_000);
    });
    assert!(scrolled.contains("event-04"));
    activity::handle_key(key(KeyCode::Char('k')), &state, &mut view);
    assert_eq!(view.selected_timeline, 24);

    state.bindings[0].blocked_deletes = 1;
    let one = render_text(80, 24, |f, hits| {
        activity::render(f, f.area(), &state, &mut view, &compact, hits, 1_000);
    });
    assert!(one.contains("1 delete paused") && !one.contains("1 deletes paused"));
}
