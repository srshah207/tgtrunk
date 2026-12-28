//! Pure virtual mount state-machine, naming, ownership-marker, and LRU eviction tests.

use std::fs;
use std::path::PathBuf;

use tgtrunk_engine::mount_state::{
    MountAction, MountBindingLabel, compute_mount_folder_names, ensure_owned_mount_root,
    plan_mount_delete, plan_mount_rename, select_lru_evictions, transition_hydration,
};
use tgtrunk_model::{
    BindingId, ChannelId, DeletePolicy, HydrationState, MOUNT_MARKER_FILE, MountNodeState, NodeId,
    RelPath,
};

#[test]
fn ensure_owned_mount_root_accepts_empty_or_marked_and_refuses_unowned() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("TgTrunk");
    ensure_owned_mount_root(&root).expect("non-existent root created and marked");
    assert!(root.join(MOUNT_MARKER_FILE).is_file());
    ensure_owned_mount_root(&root).expect("marked root accepted idempotently");

    let unowned = temp.path().join("Unowned");
    fs::create_dir_all(&unowned).expect("create unowned");
    fs::write(unowned.join("personal.txt"), b"keep").expect("seed file");
    let err = ensure_owned_mount_root(&unowned).expect_err("must refuse non-empty unowned dir");
    assert!(err.to_string().contains(MOUNT_MARKER_FILE));
    assert!(unowned.join("personal.txt").is_file());
}

#[test]
fn compute_mount_folder_names_disambiguates_without_numeric_channel_ids() {
    let b1 = BindingId::new();
    let b2 = BindingId::new();
    let b3 = BindingId::new();
    let b4 = BindingId::new();
    let names = compute_mount_folder_names(&[
        MountBindingLabel {
            binding_id: b1,
            channel_title: "Courses".to_owned(),
            remote_prefix: None,
        },
        MountBindingLabel {
            binding_id: b2,
            channel_title: "Courses".to_owned(),
            remote_prefix: Some(RelPath::parse("Math").expect("rel")),
        },
        MountBindingLabel {
            binding_id: b3,
            channel_title: "Courses".to_owned(),
            remote_prefix: None,
        },
        MountBindingLabel {
            binding_id: b4,
            channel_title: "   ".to_owned(),
            remote_prefix: None,
        },
    ]);
    assert_eq!(names[&b1].as_str(), "Courses");
    assert_eq!(names[&b2].as_str(), "Courses - Math");
    assert_eq!(names[&b3].as_str(), "Courses (2)");
    assert_eq!(names[&b4].as_str(), "Untitled channel");
}

#[test]
fn hydration_lifecycle_transitions_and_pin_dehydrate_rules() {
    use tgtrunk_engine::mount_state::HydrationEvent;
    let s = HydrationState::Cloud;
    let s = transition_hydration(s, HydrationEvent::StartHydrate).expect("hydrating");
    assert_eq!(s, HydrationState::Hydrating);
    let s = transition_hydration(s, HydrationEvent::FinishHydrate).expect("synced");
    assert_eq!(s, HydrationState::Synced);
    let s = transition_hydration(s, HydrationEvent::Pin).expect("pinned");
    assert_eq!(s, HydrationState::PinnedOffline);
    assert!(transition_hydration(s, HydrationEvent::Dehydrate).is_err());
    let s = transition_hydration(s, HydrationEvent::Unpin).expect("unpin");
    assert_eq!(s, HydrationState::Synced);
    let s = transition_hydration(s, HydrationEvent::Dehydrate).expect("dehydrate");
    assert_eq!(s, HydrationState::Cloud);
}

#[test]
fn mount_delete_and_rename_enforce_keep_remote_and_same_channel_boundary() {
    assert_eq!(
        plan_mount_delete(DeletePolicy::KeepRemote),
        MountAction::HideLocallyDismissed
    );
    assert_eq!(
        plan_mount_delete(DeletePolicy::Mirror),
        MountAction::EnqueueMirrorDelete
    );

    let ch1 = ChannelId::new(-1_001);
    let ch2 = ChannelId::new(-1_002);
    assert!(plan_mount_rename(ch1, ch1).is_ok());
    let err = plan_mount_rename(ch1, ch2).expect_err("cross-channel move blocked");
    assert!(err.to_string().to_ascii_lowercase().contains("channel"));
}

#[test]
fn lru_eviction_skips_pinned_and_dirty_and_evicts_oldest_clean_first() {
    let bid = BindingId::new();
    let old_clean = MountNodeState {
        binding_id: bid,
        node_id: NodeId::new(),
        hydration_state: HydrationState::Synced,
        pinned_offline: false,
        dirty_local: false,
        staged_path: Some(PathBuf::from("a")),
        size_bytes: 600,
        last_error: None,
        updated_at: 10,
    };
    let pinned = MountNodeState {
        node_id: NodeId::new(),
        hydration_state: HydrationState::PinnedOffline,
        pinned_offline: true,
        updated_at: 1,
        size_bytes: 900,
        ..old_clean.clone()
    };
    let dirty = MountNodeState {
        node_id: NodeId::new(),
        hydration_state: HydrationState::DirtyLocal,
        dirty_local: true,
        updated_at: 2,
        size_bytes: 800,
        ..old_clean.clone()
    };
    let newer_clean = MountNodeState {
        node_id: NodeId::new(),
        updated_at: 20,
        size_bytes: 500,
        ..old_clean.clone()
    };
    // Total = 2800; ceiling = 2200 must skip pinned(1)/dirty(2) and evict only old_clean(10).
    let evicted = select_lru_evictions(&[newer_clean, dirty, pinned, old_clean.clone()], 2200);
    assert_eq!(evicted, vec![(bid, old_clean.node_id)]);
}
