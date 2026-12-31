//! Regression tests for review fixes (sign-out auth stream, onboarding guards,
//! checkpoint preservation, preview debouncing, cached reload, cache clear safety).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, ChannelRecord, ChannelSummary, DeletePolicy, DeviceId,
    DryRunPreview, FileEntry, MessageId, NodeId, RelPath, Sha256Hex, SyncBinding, SyncMode,
    WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::actions::Action;
use super::actions_exec::dispatch_action;
use super::add_folder::ChannelOption;
use super::backend::RuntimeMsg;
use super::dispatch::{ensure_channel_row, handle_key_event, validate_step2_submit};
use super::messages::apply_runtime_msg;
use super::onboarding::AuthSubStep;
use super::runtime::{
    CachedSnapshot, LiveContext, UiViews, apply_cached_snapshot, build_file_rows,
};
use super::settings::TechnicalPaths;
use super::state::{ActiveScreen, AppState, FileStatusKind};
use super::theme::{ThemeTokens, detect_term_profile};

pub(super) fn test_harness(
    temp: &tempfile::TempDir,
) -> (AppState, UiViews, LiveContext, mpsc::Receiver<RuntimeMsg>) {
    let ws = Arc::new(SqliteWorkspaceStore::open_in_memory().expect("in-memory ws"));
    let (msg_tx, msg_rx) = mpsc::channel(32);
    let state = AppState::new();
    let tech = TechnicalPaths {
        data_dir: temp.path().to_path_buf(),
        db_path: temp.path().join("local.db"),
        log_path: temp.path().join("tgtrunk.log"),
        device_id: None,
        tdlib_cache_bytes: 0,
    };
    let views = UiViews::new(&state, tech);
    let theme = ThemeTokens::from_preferences(&state.preferences, detect_term_profile());
    let ctx = LiveContext {
        data_dir: temp.path().to_path_buf(),
        ws,
        transport: None,
        coordinator: None,
        watch_cancel: None,
        app_cancel: CancellationToken::new(),
        msg_tx,
        channels: Vec::new(),
        theme,
        signing_out: false,
        pending_add_after_channel: false,
        preview_generation: 0,
        last_preview_key: None,
        preview_cancel: None,
        reload_in_flight: false,
        reload_pending: false,
        current_version: "0.1.0",
    };
    (state, views, ctx, msg_rx)
}

fn seed_channel(ws: &SqliteWorkspaceStore, id: i64, title: &str, ck: Option<i64>) -> ChannelRecord {
    let rec = ChannelRecord {
        channel_id: ChannelId::new(id),
        title: title.to_owned(),
        checkpoint_msg_id: ck.map(MessageId::new),
        last_loro_vv: ck.map(|_| vec![1, 2, 3, 4]),
        last_snapshot_edit_date: if ck.is_some() { 42 } else { 0 },
        last_seen_at: Some(100),
    };
    ws.upsert_channel(&rec).expect("upsert channel");
    rec
}

fn mk_binding(channel_id: ChannelId, local_root: PathBuf, mode: SyncMode) -> SyncBinding {
    SyncBinding {
        binding_id: BindingId::new(),
        channel_id,
        local_root: Some(local_root),
        remote_prefix: None,
        sync_mode: mode,
        delete_policy: DeletePolicy::KeepRemote,
        paused: false,
        created_at: 100,
    }
}

fn mk_status(
    binding: SyncBinding,
    title: &str,
    ck: Option<MessageId>,
    in_flight: bool,
) -> BindingStatus {
    BindingStatus {
        binding,
        channel_title: title.to_owned(),
        checkpoint_msg_id: ck,
        pending_jobs: 0,
        blocked_deletes: 0,
        index_unavailable: false,
        active_transfers: 0,
        synced_count: 1,
        sync_in_flight: in_flight,
        flood_wait_secs: None,
    }
}

#[test]
fn onboarding_step2_holds_when_disconnected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, mut ctx, _rx) = test_harness(&temp);
    state.screen = ActiveScreen::Onboarding;
    (state.onboarding_step, views.onboarding.step) = (2, 2);
    views.onboarding.auth_step = AuthSubStep::Phone;
    views.onboarding.phone.set_text("+15550109999");

    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    let _ = handle_key_event(enter, &mut state, &mut views, &mut ctx);
    assert_eq!(
        (views.onboarding.step, views.onboarding.auth_step),
        (2, AuthSubStep::Phone)
    );
    assert!(views.onboarding.auth_error.is_some());

    views.onboarding.auth_step = AuthSubStep::Code;
    views.onboarding.code.set_text("12345");
    let _ = handle_key_event(enter, &mut state, &mut views, &mut ctx);
    assert_eq!(
        (views.onboarding.step, views.onboarding.auth_step),
        (2, AuthSubStep::Code)
    );
}

#[test]
fn step2_validation_rejects_disconnected_and_empty_inputs() {
    assert!(validate_step2_submit(false, AuthSubStep::Phone, "+1555").is_err());
    assert!(validate_step2_submit(true, AuthSubStep::Phone, "   ").is_err());
    assert!(validate_step2_submit(true, AuthSubStep::Code, "").is_err());
    assert!(validate_step2_submit(true, AuthSubStep::Password, "").is_err());
    assert!(validate_step2_submit(true, AuthSubStep::Phone, "+15550109999").is_ok());
}

#[test]
fn on_demand_file_flips_cloud_to_synced_when_present_locally() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (_state, _views, ctx, _rx) = test_harness(&temp);
    let ch = seed_channel(&ctx.ws, -100_123, "Docs", Some(10));
    let binding = mk_binding(ch.channel_id, temp.path().to_path_buf(), SyncMode::OnDemand);
    ctx.ws.create_binding(&binding).expect("create binding");
    let bs = ctx.ws.binding_store(binding.binding_id);
    bs.upsert_synced_file(&FileEntry {
        node_id: NodeId::new(),
        rel_path: RelPath::parse("notes.txt").expect("rel"),
        name: "notes.txt".to_owned(),
        size: 5,
        mtime: 100,
        sha256: Sha256Hex::parse(&"a".repeat(64)).expect("sha"),
        msg_id: Some(MessageId::new(7)),
        remote_file_id: Some("rf1".to_owned()),
        device_id: DeviceId::new(),
    })
    .expect("synced file");
    let status = mk_status(binding, &ch.title, ch.checkpoint_msg_id, false);

    let rows_missing = build_file_rows(&ctx.ws, std::slice::from_ref(&status));
    assert_eq!(rows_missing[0].status, FileStatusKind::Cloud);
    assert!(rows_missing[0].local_root.as_os_str().is_empty());

    fs::write(temp.path().join("notes.txt"), b"hello").expect("write");
    let rows_present = build_file_rows(&ctx.ws, &[status]);
    assert_eq!(rows_present[0].status, FileStatusKind::Synced);
    assert_eq!(rows_present[0].local_root, temp.path());
}

#[tokio::test]
async fn clear_cache_refuses_when_transfers_or_syncs_active() {
    let temp = tempfile::tempdir().expect("tempdir");
    let files_dir = temp.path().join("tdlib").join("files");
    fs::create_dir_all(&files_dir).expect("mkdir");
    let staged = files_dir.join("active.bin");
    fs::write(&staged, b"payload").expect("write staged");

    let (mut state, mut views, mut ctx, _rx) = test_harness(&temp);
    let bid = BindingId::new();
    state
        .transfers
        .record_progress(super::transfers::ActiveTransfer {
            id: super::transfers::ActiveTransfer::key(bid, "active.bin"),
            binding_id: bid,
            file_name: "active.bin".to_owned(),
            local_path: temp.path().join("active.bin"),
            folder_name: "Work".to_owned(),
            channel_title: "Work".to_owned(),
            remote_subfolder: "/".to_owned(),
            direction: tgtrunk_model::TransferDirection::Upload,
            phase: super::transfers::TransferPhase::Uploading,
            bytes_done: 1,
            bytes_total: 7,
            speed_bps: 0,
            eta_secs: None,
            error_reason: None,
        });
    dispatch_action(Action::ClearCache, &mut state, &mut views, &mut ctx).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(staged.exists() && !state.warnings.is_empty());

    let (mut state2, mut views2, mut ctx2, _rx2) = test_harness(&temp);
    let binding = mk_binding(
        ChannelId::new(-100_001),
        temp.path().to_path_buf(),
        SyncMode::Mirror,
    );
    state2.bindings.push(mk_status(binding, "Work", None, true));
    dispatch_action(Action::ClearCache, &mut state2, &mut views2, &mut ctx2).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(staged.exists() && !state2.warnings.is_empty());
}

#[tokio::test]
async fn leaving_add_folder_clears_pending_add_after_channel() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, mut ctx, _rx) = test_harness(&temp);
    (state.screen, state.previous_screen) = (ActiveScreen::AddFolder, ActiveScreen::Files);
    ctx.pending_add_after_channel = true;
    ctx.channels.push(ChannelOption {
        channel_id: ChannelId::new(-100_005),
        title: "Existing".to_owned(),
    });

    dispatch_action(Action::Back, &mut state, &mut views, &mut ctx).await;
    assert!(!ctx.pending_add_after_channel);

    state.screen = ActiveScreen::AddFolder;
    ctx.pending_add_after_channel = true;
    dispatch_action(
        Action::Navigate(ActiveScreen::Folders),
        &mut state,
        &mut views,
        &mut ctx,
    )
    .await;
    assert!(!ctx.pending_add_after_channel);

    apply_runtime_msg(
        RuntimeMsg::ChannelCreated {
            channel: ChannelSummary {
                id: ChannelId::new(-100_007),
                title: "Later".to_owned(),
            },
            target_screen: ActiveScreen::AddFolder,
            submit_after_create: true,
        },
        &mut state,
        &mut views,
        &mut ctx,
    );
    assert!(views.add_folder.error.is_none());
}

#[test]
fn ensure_channel_row_preserves_existing_checkpoint_metadata() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (_state, _views, ctx, _rx) = test_harness(&temp);
    let existing = seed_channel(&ctx.ws, -100_555, "Old Title", Some(99));
    ensure_channel_row(&ctx.ws, existing.channel_id, "New Title", 200).expect("ensure");

    let after = ctx
        .ws
        .get_channel(existing.channel_id)
        .expect("get")
        .expect("present");
    assert_eq!(after.title, "New Title");
    assert_eq!(after.checkpoint_msg_id, Some(MessageId::new(99)));
    assert_eq!(after.last_loro_vv, Some(vec![1, 2, 3, 4]));
    assert_eq!(
        (after.last_snapshot_edit_date, after.last_seen_at),
        (42, Some(200))
    );

    let new_id = ChannelId::new(-100_556);
    ensure_channel_row(&ctx.ws, new_id, "Fresh", 201).expect("insert");
    let inserted = ctx.ws.get_channel(new_id).expect("get").expect("present");
    assert_eq!(
        (inserted.title.as_str(), inserted.checkpoint_msg_id),
        ("Fresh", None)
    );
}

#[test]
fn paused_delete_files_clears_stale_entries_on_snapshot_apply() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, _ctx, _rx) = test_harness(&temp);
    let (cleared_bid, kept_bid) = (BindingId::new(), BindingId::new());
    views
        .activity
        .paused_delete_files
        .insert(cleared_bid, vec!["old.txt".to_owned()]);
    views
        .activity
        .paused_delete_files
        .insert(kept_bid, vec!["keep.txt".to_owned()]);

    let snap = CachedSnapshot {
        bindings: Vec::new(),
        remote_files: std::collections::HashMap::default(),
        os_skipped: std::collections::HashMap::default(),
        local_dismissed: std::collections::HashMap::default(),
        local_scans: std::collections::HashMap::default(),
        pending_queue_items: Vec::new(),
        dismissed_counts: std::collections::HashMap::default(),
        paused_delete_files: [(kept_bid, vec!["keep.txt".to_owned()])]
            .into_iter()
            .collect(),
    };
    apply_cached_snapshot(snap, &mut state, &mut views);
    assert!(
        !views
            .activity
            .paused_delete_files
            .contains_key(&cleared_bid)
    );
    assert_eq!(
        views.activity.paused_delete_files.get(&kept_bid),
        Some(&vec!["keep.txt".to_owned()])
    );
}

#[test]
fn preview_ready_discards_stale_generation_and_applies_current() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, mut ctx, _rx) = test_harness(&temp);
    ctx.preview_generation = 5;
    let mk_preview = |uploads, downloads, cloud_only, skipped_too_large| DryRunPreview {
        uploads,
        downloads,
        cloud_only,
        upload_bytes: 0,
        download_bytes: 0,
        cloud_bytes: 0,
        skipped_too_large,
        skipped_os: Vec::new(),
        will_namespace_existing_root: None,
    };
    apply_runtime_msg(
        RuntimeMsg::PreviewReady {
            generation: 4,
            preview: mk_preview(99, 88, 0, Vec::new()),
        },
        &mut state,
        &mut views,
        &mut ctx,
    );
    assert_eq!(
        (
            views.add_folder.preview.upload,
            views.add_folder.preview.download
        ),
        (0, 0)
    );

    let skipped = vec![(RelPath::parse("big.iso").expect("rel"), 3_000_000_000)];
    apply_runtime_msg(
        RuntimeMsg::PreviewReady {
            generation: 5,
            preview: mk_preview(3, 2, 1, skipped),
        },
        &mut state,
        &mut views,
        &mut ctx,
    );
    assert_eq!(views.add_folder.preview.upload, 3);
    assert_eq!(views.add_folder.preview.download, 2);
    assert_eq!(views.add_folder.preview.cloud, 1);
    assert_eq!(views.add_folder.preview.skipped_over_limit, 1);
}

#[test]
fn binding_open_target_uses_real_mount_root_not_display_label() {
    let target = crate::binding_open_target(None).expect("mount root should resolve");
    assert_ne!(target, "TgTrunk mount");
    assert!(
        target.ends_with(tgtrunk_model::DEFAULT_MOUNT_DIR_NAME),
        "expected real mount path ending with {}, got {target}",
        tgtrunk_model::DEFAULT_MOUNT_DIR_NAME
    );
}

#[test]
fn update_binding_notice_includes_eviction_counts_when_present() {
    let ev = tgtrunk_model::EvictionSummary {
        binding_id: BindingId::new(),
        evicted_files: 2,
        freed_bytes: 2048,
        kept_unsynced_files: 0,
    };
    let with_ev = super::backend_tasks::format_update_binding_notice("Photos", Some(&ev));
    assert!(with_ev.contains("Photos"), "got {with_ev}");
    assert!(with_ev.contains("2 files"), "got {with_ev}");

    let without_ev = super::backend_tasks::format_update_binding_notice("Photos", None);
    assert_eq!(without_ev, "Updated sync settings for \"Photos\"");
}

#[test]
fn onboarding_finish_helper_keeps_valid_mappings_and_reports_errors() {
    let temp = tempfile::tempdir().expect("tempdir");
    let valid_dir = temp.path().join("Photos");
    fs::create_dir_all(&valid_dir).expect("mkdir");
    let missing_dir = temp.path().join("Missing");
    let mount_root = temp.path().join("TgTrunk");
    let inside_mount = mount_root.join("Sub");
    fs::create_dir_all(&inside_mount).expect("mkdir mount sub");
    let mk_draft = |p: PathBuf| super::onboarding_port::FirstSyncDraft {
        local_root: p,
        channel_id: ChannelId::new(-1_001),
        channel_title: "Main".to_owned(),
        remote_prefix: None,
        sync_mode: SyncMode::Mirror,
        delete_policy: DeletePolicy::KeepRemote,
    };
    let (valid, errors) = super::dispatch::partition_onboarding_mappings(
        vec![
            mk_draft(valid_dir),
            mk_draft(missing_dir),
            mk_draft(inside_mount),
        ],
        Some(&mount_root),
    );
    assert_eq!(valid.len(), 1);
    assert_eq!(errors.len(), 2);
    assert!(
        errors[0].contains("Folder does not exist"),
        "got {errors:?}"
    );
    assert!(errors[1].contains("virtual cloud drive"), "got {errors:?}");
}

#[test]
fn ctrl_c_copies_selected_file_path_instead_of_quitting() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, mut ctx, _rx) = test_harness(&temp);
    state.screen = ActiveScreen::Files;
    views.workspace.scope = super::workspace::WorkspaceScope::AllFiles;
    let bid = BindingId::new();
    state.file_rows.push(super::state::FileRow {
        binding_id: bid,
        node_id: NodeId::new(),
        name: "notes.txt".to_owned(),
        rel_path: RelPath::parse("notes.txt").expect("rel"),
        local_root: temp.path().to_path_buf(),
        size: 10,
        modified_unix: 100,
        status: FileStatusKind::Synced,
        primary_channel_title: "Main".to_owned(),
        channel_id: ChannelId::new(-1_001),
        other_channels: Vec::new(),
        checkpoint_msg_id: None,
        msg_id: Some(MessageId::new(1)),
        sha256: None,
        skip_reason: None,
    });
    let act = handle_key_event(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &mut state,
        &mut views,
        &mut ctx,
    );
    assert!(
        matches!(act, Some(Action::CopyPath(ref p)) if p.ends_with("notes.txt")),
        "Ctrl+C on selected file must copy path, got {act:?}"
    );
}

#[tokio::test]
async fn disconnected_coordinator_actions_show_warning_toast() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, mut ctx, _rx) = test_harness(&temp);
    let bid = BindingId::new();
    let actions = vec![
        Action::TriggerSyncBinding(bid),
        Action::FetchNode {
            binding_id: bid,
            node_id: NodeId::new(),
        },
        Action::ConfirmBlockedDeletes(bid),
        Action::ClearDismissedNodes(bid),
        Action::EvictAllCloudOnly,
    ];
    for act in actions {
        state.warnings.clear();
        let before = views.workspace.toasts.visible_count();
        dispatch_action(act, &mut state, &mut views, &mut ctx).await;
        assert!(
            !state.warnings.is_empty() || views.workspace.toasts.visible_count() > before,
            "disconnected action must surface warning instead of silent no-op"
        );
    }
}

#[test]
fn spotlight_file_selection_maps_through_filtered_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (mut state, mut views, _ctx, _rx) = test_harness(&temp);
    let bid_a = BindingId::new();
    let bid_b = BindingId::new();
    let mk_row = |bid, name: &str| super::state::FileRow {
        binding_id: bid,
        node_id: NodeId::new(),
        name: name.to_owned(),
        rel_path: RelPath::parse(name).expect("rel"),
        local_root: temp.path().to_path_buf(),
        size: 10,
        modified_unix: 100,
        status: FileStatusKind::Synced,
        primary_channel_title: "Main".to_owned(),
        channel_id: ChannelId::new(-1_001),
        other_channels: Vec::new(),
        checkpoint_msg_id: None,
        msg_id: Some(MessageId::new(1)),
        sha256: None,
        skip_reason: None,
    };
    state.file_rows.push(mk_row(bid_a, "alpha.txt"));
    state.file_rows.push(mk_row(bid_b, "beta.txt"));
    views.workspace.scope = super::workspace::WorkspaceScope::Folder(bid_b);
    views.spotlight_query = "beta".to_owned();
    let hits = super::spotlight::search(&state, &views.spotlight_query);
    let sel_idx = hits
        .iter()
        .position(|h| h.label == "beta.txt")
        .expect("beta hit");
    let _ = super::dispatch::execute_spotlight_hit(sel_idx, &mut state, &mut views);
    assert_eq!(
        views.workspace.selected_row, 0,
        "selected_row must match index inside filtered_files, not raw file_rows"
    );
}
