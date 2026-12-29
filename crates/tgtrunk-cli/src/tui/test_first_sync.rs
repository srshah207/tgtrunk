//! Headless TDD tests for single-source `brand` lockup and Pattern 3 Step 3 (`First Sync`).

use std::path::{Path, PathBuf};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use rat_widget::text::clipboard::LocalClipboard;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use termprofile::TermProfile;
use tgtrunk_model::{ChannelId, DeletePolicy, DryRunPreview, RelPath, SyncMode, UiPreferences};

use super::brand;
use super::first_sync::{
    MappingPreviewState, PendingMapping, Step3Overlay, auto_suggest_subfolder, format_middle_path,
    normalize_remote_prefix, suggested_channel_title, validate_against_pending,
};
use super::onboarding::{OnboardingChannel, OnboardingState};
use super::onboarding_port::{OnboardingIntent, PreviewStatus, RenderClock};
use super::theme::ThemeTokens;

fn theme(profile: TermProfile) -> ThemeTokens {
    ThemeTokens::from_preferences(&UiPreferences::default(), profile)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

fn render_buf(w: u16, h: u16, ui: &mut OnboardingState) -> ratatui::buffer::Buffer {
    let t = theme(TermProfile::TrueColor);
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
    term.draw(|f| super::onboarding::render(f, f.area(), ui, &t, RenderClock::default()))
        .expect("draw");
    term.backend().buffer().clone()
}

fn buf_text(buf: &ratatui::buffer::Buffer) -> String {
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn click(ui: &mut OnboardingState, rect: Rect) -> Option<OnboardingIntent> {
    let clip = LocalClipboard::new();
    let _ = ui.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), rect.x, rect.y),
        &clip,
    );
    ui.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), rect.x, rect.y),
        &clip,
    )
}

fn mk_preview(uploads: usize, upload_bytes: u64, skipped: usize) -> DryRunPreview {
    let skipped_too_large = (0..skipped)
        .map(|i| {
            (
                RelPath::parse(&format!("big-{i}.mov")).unwrap(),
                2_500_000_000,
            )
        })
        .collect();
    DryRunPreview {
        uploads,
        upload_bytes,
        downloads: 0,
        download_bytes: 0,
        cloud_only: 0,
        cloud_bytes: 0,
        skipped_too_large,
        skipped_os: Vec::new(),
        will_namespace_existing_root: None,
    }
}

fn mk_mapping(
    root: &str,
    ch: (i64, &str),
    prefix: Option<&str>,
    mode: SyncMode,
    policy: DeletePolicy,
    counts: (usize, u64),
) -> PendingMapping {
    PendingMapping {
        local_root: PathBuf::from(root),
        channel_id: ChannelId::new(ch.0),
        channel_title: ch.1.to_owned(),
        remote_prefix: prefix.map(|p| RelPath::parse(p).unwrap()),
        sync_mode: mode,
        delete_policy: policy,
        preview: MappingPreviewState::Ready(mk_preview(counts.0, counts.1, 0)),
    }
}

fn sample_inline_step3() -> OnboardingState {
    let mut ui = OnboardingState::new();
    ui.step = 3;
    ui.set_channels(vec![
        OnboardingChannel {
            channel_id: ChannelId::new(-100_111),
            title: "Work Vault".to_owned(),
        },
        OnboardingChannel {
            channel_id: ChannelId::new(-100_222),
            title: "Cold Archive".to_owned(),
        },
    ]);
    ui.folder_input.set_text(r"D:\Projects\Work");
    ui.preview_status = PreviewStatus::Ready(mk_preview(142, 1_095_216_660, 1));
    ui
}

fn sample_three_mappings() -> OnboardingState {
    let mut ui = sample_inline_step3();
    ui.mappings = vec![
        mk_mapping(
            r"D:\Projects\Work",
            (-100_111, "Work Vault"),
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
            (142, 1_095_216_660),
        ),
        mk_mapping(
            r"D:\Projects\Work",
            (-100_222, "Cold Archive"),
            Some("Work"),
            SyncMode::OnDemand,
            DeletePolicy::KeepRemote,
            (142, 1_095_216_660),
        ),
        mk_mapping(
            r"C:\Users\alex\Docs\Taxes",
            (-100_111, "Work Vault"),
            Some("Taxes"),
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
            (18, 14_680_064),
        ),
    ];
    ui.group_mappings();
    ui
}

#[test]
fn brand_lockup_uses_single_source_and_ascii_fallback_on_no_color() {
    let tc = theme(TermProfile::TrueColor);
    let nc = theme(TermProfile::NoColor);
    assert_eq!(brand::APP_NAME, "TgTrunk");
    assert_eq!(brand::logo_symbol(&tc), brand::LOGO_GLYPH);
    assert_eq!(brand::logo_symbol(&nc), brand::LOGO_ASCII_FALLBACK);
    let lockup: String = brand::lockup_spans(&tc)
        .into_iter()
        .map(|s| s.content.into_owned())
        .collect();
    assert!(lockup.contains(brand::LOGO_GLYPH) && lockup.contains(brand::APP_NAME));
}

#[test]
fn path_prefix_and_suggested_channel_helpers_behave_cleanly() {
    assert_eq!(normalize_remote_prefix(r" \Work\\2026\ "), "Work/2026");
    assert_eq!(normalize_remote_prefix("///"), "");
    assert_eq!(
        suggested_channel_title(r"D:\Projects\Photos"),
        "TgTrunk — Photos"
    );
    assert_eq!(suggested_channel_title("   "), "TgTrunk Vault");
    let mid = format_middle_path(Path::new("/Users/alex/Documents/2026/Taxes/Receipts"), 24);
    assert!(mid.contains('…') && mid.ends_with("Receipts") && mid.chars().count() <= 24);
}

#[test]
fn single_inline_draft_commits_without_opening_modal() {
    let mut ui = sample_inline_step3();
    let _ = render_buf(80, 24, &mut ui);
    assert_eq!(ui.overlay, Step3Overlay::None);
    let fin = ui.finish_btn.area;
    match click(&mut ui, fin) {
        Some(OnboardingIntent::Finish {
            mappings,
            start_at_login: true,
        }) => {
            assert_eq!(mappings.len(), 1);
            assert_eq!(mappings[0].channel_id, ChannelId::new(-100_111));
            assert_eq!(mappings[0].sync_mode, SyncMode::Mirror);
            assert_eq!(mappings[0].delete_policy, DeletePolicy::KeepRemote);
        }
        other => panic!("expected 1-row Finish, got {other:?}"),
    }
}

#[test]
fn add_another_promotes_draft_into_grouped_list_and_opens_add_sheet() {
    let mut ui = sample_inline_step3();
    let _ = render_buf(80, 24, &mut ui);
    let add_rect = ui.add_folder_btn.area;
    let _ = click(&mut ui, add_rect);
    assert_eq!(ui.mappings.len(), 1);
    assert_eq!(ui.overlay, Step3Overlay::AddFolderSheet);
}

#[test]
fn fan_out_1_to_2_groups_and_fan_in_2_to_1_auto_suggests_leaf_subfolder() {
    let ui = sample_three_mappings();
    // Both `D:\Projects\Work` mappings sit consecutively for `├─ same folder` (`C:\` sorts before `D:\`).
    assert_eq!(ui.mappings[1].local_root, ui.mappings[2].local_root);
    let suggested = auto_suggest_subfolder(
        Path::new(r"D:\Photos\Family"),
        ChannelId::new(-100_111),
        &ui.mappings,
    );
    assert_eq!(suggested.as_ref().map(RelPath::as_str), Some("Family"));
    let first_on_new = auto_suggest_subfolder(
        Path::new(r"D:\Photos\Family"),
        ChannelId::new(-100_999),
        &ui.mappings,
    );
    assert!(first_on_new.is_none());
}

#[test]
fn overlap_same_channel_blocks_ancestor_or_descendant_in_staging() {
    let existing = vec![mk_mapping(
        r"D:\Projects\Work",
        (-100_111, "Work Vault"),
        None,
        SyncMode::Mirror,
        DeletePolicy::KeepRemote,
        (10, 100),
    )];
    let sub_err = validate_against_pending(
        Path::new(r"D:\Projects\Work\Sub"),
        ChannelId::new(-100_111),
        "Work Vault",
        &existing,
    )
    .expect_err("descendant overlap must fail");
    assert!(
        sub_err.contains("Already synced to # Work Vault")
            && !sub_err.contains("local_root")
            && !sub_err.contains("channel_id")
    );
    // Same folder to a DIFFERENT channel is allowed (1->2 fan-out).
    assert!(
        validate_against_pending(
            Path::new(r"D:\Projects\Work"),
            ChannelId::new(-100_222),
            "Cold Archive",
            &existing,
        )
        .is_ok()
    );
}

#[test]
fn global_defaults_and_remove_row_and_scroll_clamp_work() {
    let mut ui = sample_three_mappings();
    // Global defaults change does NOT overwrite existing per-row overrides.
    ui.default_sync_mode = SyncMode::OnDemand;
    ui.default_delete_policy = DeletePolicy::Mirror;
    assert_eq!(ui.mappings[0].sync_mode, SyncMode::Mirror);
    assert_eq!(ui.mappings[0].delete_policy, DeletePolicy::KeepRemote);

    // Removing down to 0 returns cleanly to inline 1-row composer.
    ui.remove_mapping_at(0);
    ui.remove_mapping_at(0);
    ui.remove_mapping_at(0);
    assert_eq!(ui.mappings.len(), 0);

    // 15 mappings clamp scroll cleanly for 80x24 (4 visible) and 110x32 (7 visible).
    for i in 0..15 {
        ui.mappings.push(mk_mapping(
            &format!(r"D:\Folder{i}"),
            (-100_111 - i64::from(i), &format!("Channel {i}")),
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
            (1, 100),
        ));
    }
    ui.clamp_scroll(4);
    ui.scroll_list_by(50, 4);
    assert_eq!(ui.list_scroll, 11);
    ui.scroll_list_by(50, 7);
    assert_eq!(ui.list_scroll, 8);
}

#[test]
fn interaction_parity_settings_remove_alt_s_and_esc() {
    let mut ui = sample_three_mappings();
    let clip = LocalClipboard::new();
    let _ = render_buf(80, 24, &mut ui);

    // Enter on selected row opens SyncSettingsRow(0); Esc cancels without losing mappings.
    let _ = ui.handle_event(&key(KeyCode::Enter, KeyModifiers::NONE), &clip);
    assert_eq!(ui.overlay, Step3Overlay::SyncSettingsRow(0));
    let _ = ui.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE), &clip);
    assert_eq!(ui.overlay, Step3Overlay::None);
    assert_eq!(ui.mappings.len(), 3);

    // Alt+S opens SyncSettingsGlobal; Esc closes.
    let _ = ui.handle_event(&key(KeyCode::Char('s'), KeyModifiers::ALT), &clip);
    assert_eq!(ui.overlay, Step3Overlay::SyncSettingsGlobal);
    let _ = ui.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE), &clip);
    assert_eq!(ui.overlay, Step3Overlay::None);

    // Delete removes selected row cleanly.
    let _ = ui.handle_event(&key(KeyCode::Delete, KeyModifiers::NONE), &clip);
    assert_eq!(ui.mappings.len(), 2);

    // Mouse wheel scrolls 15-mapping list.
    for i in 0..13 {
        ui.mappings.push(mk_mapping(
            &format!(r"D:\Extra{i}"),
            (-100_500 - i64::from(i), &format!("Extra {i}")),
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
            (1, 10),
        ));
    }
    let _ = render_buf(80, 24, &mut ui);
    let _ = ui.handle_event(&mouse(MouseEventKind::ScrollDown, 20, 8), &clip);
    assert!(ui.list_scroll >= 1);
}

#[test]
fn step3_snapshots_cover_single_three_fifteen_settings_and_overlap() {
    let mut single = sample_inline_step3();
    let s1 = buf_text(&render_buf(80, 24, &mut single));
    assert!(s1.contains("Choose folders to sync with Telegram"));
    assert!(s1.contains("Sync settings") && s1.contains("Add another folder"));
    assert!(!s1.contains("remote_prefix") && !s1.contains("-100111"));
    insta::assert_snapshot!("step3_single_mapping_80x24", s1);

    let mut three = sample_three_mappings();
    let s3_80 = buf_text(&render_buf(80, 24, &mut three));
    assert!(s3_80.contains("same folder") && s3_80.contains("shared"));
    assert!(s3_80.contains("Showing 1–3 of 3"));
    insta::assert_snapshot!("step3_three_mappings_1to2_and_2to1_80x24", s3_80);

    let s3_110 = buf_text(&render_buf(110, 32, &mut three));
    assert!(s3_110.contains("3. First Sync") && s3_110.contains("same folder"));
    insta::assert_snapshot!("step3_three_mappings_1to2_and_2to1_110x32", s3_110);

    let mut fifteen = sample_three_mappings();
    for i in 3..15 {
        fifteen.mappings.push(mk_mapping(
            &format!(r"D:\Folder{i}"),
            (-100_300 - i64::from(i), &format!("Channel {i}")),
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
            (2, 2048),
        ));
    }
    let s15 = buf_text(&render_buf(80, 24, &mut fifteen));
    assert!(s15.contains(&format!("Showing 1–{} of 15", fifteen.last_visible_slots)));
    insta::assert_snapshot!("step3_fifteen_mappings_scrolled_80x24", s15);

    let mut settings = sample_three_mappings();
    settings.open_row_settings(0);
    let ss = buf_text(&render_buf(80, 24, &mut settings));
    assert!(ss.contains("HOW FILES ARE STORED") && ss.contains("offline access"));
    assert!(ss.contains("WHEN YOU DELETE A FILE LOCALLY") && ss.contains("Cannot undo"));
    insta::assert_snapshot!("step3_sync_settings_sheet_80x24", ss);

    let mut overlap = sample_inline_step3();
    overlap.preview_status = PreviewStatus::Blocked(
        "Already synced to # Work Vault (D:\\Projects). Pick another folder/channel.".to_owned(),
    );
    let ov = buf_text(&render_buf(80, 24, &mut overlap));
    assert!(ov.contains("Already synced to # Work Vault"));
    insta::assert_snapshot!("step3_overlap_error_inline_80x24", ov);
}

#[test]
fn fullscreen_shell_fills_100_percent_of_frame_area() {
    use ratatui::style::Color;
    for (w, h) in [(80, 24), (110, 32), (160, 45)] {
        let mut ui = OnboardingState::new();
        let buf = render_buf(w, h, &mut ui);
        assert_eq!(buf[(0, 0)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
        assert_eq!(buf[(0, h - 1)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
        assert_eq!(buf[(w - 1, h - 1)].bg, Color::Rgb(0x1C, 0x1C, 0x1E));
        let top_right_expected = if w >= 96 {
            Color::Rgb(0x24, 0x24, 0x26)
        } else {
            Color::Rgb(0x1C, 0x1C, 0x1E)
        };
        assert_eq!(buf[(w - 1, 0)].bg, top_right_expected);
        assert_eq!(buf[(w - 1, 4)].bg, Color::Rgb(0x24, 0x24, 0x26));
        assert!(
            !buf.content()
                .iter()
                .any(|c| c.bg == Color::Rgb(0x16, 0x16, 0x18)),
            "zero outer margin cells allowed at {w}x{h}"
        );
    }
}

#[test]
fn step3_list_viewport_grows_dynamically_on_resize() {
    let mut ui = sample_three_mappings();
    for i in 3..18 {
        ui.mappings.push(mk_mapping(
            &format!(r"D:\Folder{i}"),
            (-100_300 - i64::from(i), &format!("Channel {i}")),
            None,
            SyncMode::Mirror,
            DeletePolicy::KeepRemote,
            (1, 1024),
        ));
    }
    let _ = render_buf(80, 24, &mut ui);
    let slots_80 = ui.last_visible_slots;
    let _ = render_buf(110, 32, &mut ui);
    let slots_110 = ui.last_visible_slots;
    let _ = render_buf(160, 45, &mut ui);
    let slots_160 = ui.last_visible_slots;
    assert!(slots_80 >= 4);
    assert!(slots_110 > slots_80);
    assert!(slots_160 > slots_110);

    // Wide 140x36 snapshot confirms full-bleed fluid expansion.
    let wide = buf_text(&render_buf(140, 36, &mut ui));
    insta::assert_snapshot!("step3_mappings_140x36", wide);

    // Shrinking back clamps list_scroll cleanly.
    ui.list_scroll = 15;
    let _ = render_buf(80, 24, &mut ui);
    assert!(ui.list_scroll <= ui.mappings.len().saturating_sub(ui.last_visible_slots));
}

#[test]
fn modal_overlay_still_renders_as_floating_rounded_sheet_over_fullscreen_body() {
    let mut ui = sample_three_mappings();
    ui.open_row_settings(0);
    let text = buf_text(&render_buf(110, 32, &mut ui));
    assert!(text.contains("╭") && text.contains("╯"));
    assert!(text.contains("Sync settings — Taxes → # Work Vault"));
}
