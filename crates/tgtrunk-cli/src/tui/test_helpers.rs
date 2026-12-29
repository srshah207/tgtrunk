//! Shared `TestBackend` helper and focused tests for `1B`, `2A`, and `3A` screens.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termprofile::TermProfile;
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, DeletePolicy, MessageId, NodeId, RelPath, Sha256Hex,
    SyncBinding, SyncMode, UiDensity, UiPreferences,
};
use tui_input::Input;

use super::actions::{Action, HitRegistry, HitTarget};
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind, FolderGroupBy};
use super::theme::ThemeTokens;
use super::{files, folders, onboarding};

fn buffer_lines(
    w: u16,
    h: u16,
    draw: impl FnOnce(&mut ratatui::Frame<'_>, &mut HitRegistry),
) -> (Vec<String>, HitRegistry) {
    let mut hits = HitRegistry::default();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| draw(f, &mut hits)).expect("draw");
    let buf = term.backend().buffer();
    let lines = (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect();
    (lines, hits)
}

fn render_text(
    w: u16,
    h: u16,
    draw: impl FnOnce(&mut ratatui::Frame<'_>, &mut HitRegistry),
) -> (String, HitRegistry) {
    let (lines, hits) = buffer_lines(w, h, draw);
    (lines.concat(), hits)
}

fn default_theme() -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor)
}

fn airy_theme() -> ThemeTokens {
    ThemeTokens::from_preferences(
        &UiPreferences {
            density: UiDensity::Airy,
            ..UiPreferences::default()
        },
        TermProfile::TrueColor,
    )
}

fn mk_row(ch: &str, id: i64, root: &str, path: &str, status: FileStatusKind) -> FileRow {
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    FileRow {
        node_id: NodeId::new(),
        binding_id: BindingId::new(),
        rel_path: RelPath::parse(path).expect("path"),
        local_root: PathBuf::from(root),
        name,
        size: 524_288,
        modified_unix: 1_000,
        primary_channel_title: ch.to_owned(),
        channel_id: ChannelId::new(id),
        other_channels: Vec::new(),
        status,
        msg_id: Some(MessageId::new(42)),
        sha256: Some(Sha256Hex::parse(&"a".repeat(64)).expect("sha")),
        checkpoint_msg_id: Some(MessageId::new(50)),
        skip_reason: None,
    }
}

fn mk_binding(
    title: &str,
    root: &str,
    mode: SyncMode,
    policy: DeletePolicy,
    paused: bool,
) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id: BindingId::new(),
            channel_id: ChannelId::new(-1006062023612),
            local_root: Some(PathBuf::from(root)),
            remote_prefix: None,
            sync_mode: mode,
            delete_policy: policy,
            paused,
            created_at: 0,
        },
        channel_title: title.to_owned(),
        checkpoint_msg_id: None,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 10,
        sync_in_flight: false,
        flood_wait_secs: None,
    }
}

#[test]
fn onboarding_steps_validation_and_browser_shortcut() {
    let t = default_theme();
    let mut ui = onboarding::OnboardingState {
        api_id: Input::new("12345678".into()),
        api_hash: Input::new("0123456789abcdef".into()),
        ..onboarding::OnboardingState::new()
    };
    let keys = [
        "Connect Telegram",
        "Step 1 of 3",
        "my.telegram.org/apps",
        crate::os_keychain_name(),
        "16/32",
        "✓",
        "Continue",
    ];
    for (w, h) in [(80, 24), (120, 36)] {
        let (out, _) = render_text(w, h, |f, hits| {
            onboarding::render(f, f.area(), &ui, &t, hits)
        });
        assert!(keys.iter().all(|s| out.contains(s)), "{w}x{h} missing copy");
        assert!(!out.contains('!') && !out.contains("0123456789abcdef"));
    }
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    onboarding::handle_key(enter, &mut ui);
    assert_eq!(ui.step, 1);
    assert!(ui.auth_error.is_some());
    ui.api_hash = Input::new("a".repeat(32));
    onboarding::handle_key(enter, &mut ui);
    assert_eq!(ui.step, 2);
    ui.step = 1;
    let o_key = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE);
    assert!(matches!(
        onboarding::handle_key(o_key, &mut ui),
        Some(Action::OpenExternal(url)) if url == "https://my.telegram.org/apps"
    ));
    let airy = airy_theme();
    let (s1_lines, s1_hits) = buffer_lines(80, 24, |f, hits| {
        onboarding::render(f, f.area(), &ui, &airy, hits)
    });
    let btn_y = s1_lines
        .iter()
        .position(|l| l.contains("Continue") && !l.contains("Enter"))
        .expect("continue button row") as u16;
    assert_eq!(
        s1_hits.hit_test(55, btn_y),
        Some(&HitTarget::Action("onboarding_continue"))
    );
    (ui.step, ui.auth_step, ui.auth_attempts) = (2, onboarding::AuthSubStep::Code, 1);
    let (s2, _) = render_text(80, 24, |f, hits| {
        onboarding::render(f, f.area(), &ui, &t, hits)
    });
    assert!(s2.contains("Step 2 of 3") && s2.contains("1/3") && !s2.contains('!'));
    ui.step = 3;
    ui.channels.push(onboarding::OnboardingChannel {
        channel_id: ChannelId::new(-1006062023612),
        title: "Personal".into(),
    });
    let (s3_lines, s3_hits) = buffer_lines(80, 24, |f, hits| {
        onboarding::render(f, f.area(), &ui, &airy, hits)
    });
    let s3 = s3_lines.concat();
    assert!(
        s3.contains("Step 3 of 3")
            && s3.contains("Personal")
            && !s3.contains("-1006062023612")
            && !s3.contains('!')
    );
    let ch_y = s3_lines
        .iter()
        .position(|l| l.contains("Personal"))
        .expect("channel row") as u16;
    assert_eq!(s3_hits.hit_test(10, ch_y), Some(&HitTarget::FolderItem(0)));
    assert!(matches!(
        onboarding::handle_key(enter, &mut ui),
        Some(Action::Navigate(ActiveScreen::AddFolder))
    ));
}

#[test]
fn files_screen_dedups_peek_hittest_cloud_relpath_and_airy_drawer() {
    let (mut state, mut view, t) = (
        AppState {
            screen: ActiveScreen::Files,
            online: true,
            ..AppState::new()
        },
        files::FilesViewState::default(),
        default_theme(),
    );
    state.file_rows = vec![
        mk_row(
            "Personal",
            -1006062023612,
            r"D:\Photos",
            "Trips/beach.jpg",
            FileStatusKind::Synced,
        ),
        mk_row(
            "Family",
            -1009999888877,
            r"D:\Photos",
            "Trips/beach.jpg",
            FileStatusKind::Synced,
        ),
        mk_row(
            "Work",
            -1006062023612,
            "",
            "Archive/plan.pdf",
            FileStatusKind::Cloud,
        ),
    ];
    for (w, h) in [(80, 24), (120, 36)] {
        let (out, hits) = render_text(w, h, |f, h| {
            files::render(f, f.area(), &state, &mut view, &t, h, 1_120)
        });
        for s in [
            "TgTrunk",
            "Personal +1",
            "Cloud",
            "Technical info",
            "Search",
            "Also in Family",
        ] {
            assert!(out.contains(s), "{w}x{h} missing {s}");
        }
        assert!(
            !out.contains("-1006062023612") && !out.contains('!') && !out.contains("+ Add folder")
        );
        // Row 0 sits at top_bar(1) + search(1) + border(1) + header(1) = y=4.
        assert_eq!(hits.hit_test(20, 4), Some(&HitTarget::FileRow(0)));
    }
    state.selected_file = 1;
    let (cloud_out, _) = render_text(80, 24, |f, h| {
        files::render(f, f.area(), &state, &mut view, &t, h, 1_120)
    });
    assert!(cloud_out.contains("[d] Download"));
    let i_key = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE);
    assert!(matches!(
        files::handle_key(i_key, &mut state, &mut view),
        Some(Action::ToggleTechnicalInfo)
    ));
    state.show_technical_info = true;
    let airy = airy_theme();
    let sha_hex = "a".repeat(64);
    for (w, h, theme) in [(80, 24, &t), (120, 36, &airy)] {
        let (lines, _) = buffer_lines(w, h, |f, h| {
            files::render(f, f.area(), &state, &mut view, theme, h, 1_120)
        });
        let joined: String = lines
            .iter()
            .map(|l| l.trim().trim_matches('│').trim())
            .collect();
        let raw = lines.concat();
        for s in [
            "Technical info",
            "-1006062023612",
            "Archive/plan.pdf",
            "Skip reason: none",
        ] {
            assert!(raw.contains(s), "{w}x{h} drawer missing {s}");
        }
        assert!(joined.contains(&sha_hex), "{w}x{h} drawer clipped SHA-256");
    }
}

#[test]
fn folders_tree_selection_rules_actions_confirm_and_airy_disclosure() {
    let (m, d, t) = (SyncMode::Mirror, DeletePolicy::KeepRemote, default_theme());
    let mut state = AppState {
        screen: ActiveScreen::Folders,
        ..AppState::new()
    };
    state.bindings = vec![
        mk_binding("Personal", r"D:\Photos", m, d, false),
        mk_binding("Family", r"D:\Photos", m, DeletePolicy::Mirror, true),
        mk_binding(
            "Long Personal Courses Archive",
            r"D:\Archive",
            SyncMode::OnDemand,
            d,
            false,
        ),
    ];
    let mut view = folders::FoldersViewState::new();
    for (w, h) in [(80, 24), (120, 36)] {
        let (out, _) = render_text(w, h, |f, hits| {
            folders::render(f, f.area(), &state, &mut view, &t, hits)
        });
        for s in [
            "Folders",
            "By channel",
            "Keep Telegram",
            "Delete both",
            "Browse only",
            "Paused",
        ] {
            assert!(out.contains(s), "{w}x{h} missing {s}");
        }
        assert!(!out.contains("-1006062023612") && !out.contains('!'));
    }
    let archive_id = state.bindings[2].binding.binding_id;
    view.tree_state
        .select(vec!["group:D:\\Archive".into(), archive_id.to_string()]);
    assert_eq!(view.selected_binding_id(&state), Some(archive_id));
    let k = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    assert!(matches!(
        folders::handle_key(k('g'), &mut state, &mut view),
        Some(Action::ToggleFolderGroupBy)
    ));
    state.folder_group_by = FolderGroupBy::ByChannel;
    let (flipped, _) = render_text(80, 24, |f, hits| {
        folders::render(f, f.area(), &state, &mut view, &t, hits)
    });
    assert!(flipped.contains("By folder"));

    assert!(matches!(
        folders::handle_key(k('o'), &mut state, &mut view),
        Some(Action::OpenExternal(p)) if p.contains("Archive")
    ));
    let personal_group = vec!["group:Personal".to_owned()];
    assert!(view.tree_state.close(&personal_group));
    render_text(80, 24, |f, hits| {
        folders::render(f, f.area(), &state, &mut view, &t, hits)
    });
    assert!(
        !view.tree_state.opened().contains(&personal_group),
        "render forced collapsed group back open"
    );
    assert!(folders::handle_key(k('e'), &mut state, &mut view).is_none() && view.rules_open);
    assert!(folders::handle_key(k('r'), &mut state, &mut view).is_none());
    view.dismissed_counts.insert(archive_id, 4);
    assert!(matches!(
        folders::handle_key(k('m'), &mut state, &mut view),
        Some(Action::ToggleBindingSyncMode(id)) if id == archive_id
    ));
    assert!(matches!(
        folders::handle_key(k('d'), &mut state, &mut view),
        Some(Action::ToggleBindingDeletePolicy(id)) if id == archive_id
    ));
    assert!(matches!(
        folders::handle_key(k('r'), &mut state, &mut view),
        Some(Action::ClearDismissedNodes(id)) if id == archive_id
    ));
    let airy = airy_theme();
    for (w, h, theme) in [(80, 24, &t), (120, 36, &airy)] {
        let (rules_out, _) = render_text(w, h, |f, hits| {
            folders::render(f, f.area(), &state, &mut view, theme, hits)
        });
        assert!(
            rules_out.contains("4 previously removed files stay kept in Telegram")
                && rules_out.contains("[r] Re-sync dismissed")
                && rules_out.contains("[x] Remove link"),
            "{w}x{h} rules sheet clipped"
        );
    }

    folders::handle_key(k('x'), &mut state, &mut view);
    for (w, h) in [(80, 24), (120, 36)] {
        let (modal, _) = render_text(w, h, |f, hits| {
            folders::render(f, f.area(), &state, &mut view, &t, hits)
        });
        assert!(
            modal.contains("Local files and Telegram messages stay untouched")
                && !modal.contains('!'),
            "{w}x{h} confirm modal missing text"
        );
    }
    assert!(
        folders::handle_key(k('n'), &mut state, &mut view).is_none()
            && view.pending_remove_binding.is_none()
    );
    folders::handle_key(k('x'), &mut state, &mut view);
    assert!(matches!(
        folders::handle_key(k('y'), &mut state, &mut view),
        Some(Action::ConfirmRemoveBinding(id)) if id == archive_id
    ));
}
