//! Inode-table and rename boundary tests for Linux FUSE 3 mount adapter (runs on every OS).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use tgtrunk_model::{BindingId, ChannelId, HydrationState, NodeId, RelPath, VirtualMountEntry};
use tgtrunk_mount_linux::VirtualInodeTable;

fn make_entry(binding_id: BindingId, rel: &str, is_dir: bool) -> VirtualMountEntry {
    VirtualMountEntry {
        binding_id,
        node_id: NodeId::new(),
        mount_rel_path: RelPath::parse(rel).expect("rel"),
        size_bytes: if is_dir { 0 } else { 1024 },
        modified_at: 100,
        is_dir,
        hydration_state: HydrationState::Cloud,
        channel_title: "Courses".to_owned(),
    }
}

#[test]
fn inode_table_maps_paths_deterministically_and_blocks_cross_channel_rename() {
    let mut table = VirtualInodeTable::new();
    let b1 = BindingId::new();
    let b2 = BindingId::new();
    let ch1 = ChannelId::new(-1_001);
    let ch2 = ChannelId::new(-1_002);

    table.register_binding_channel(b1, ch1);
    table.register_binding_channel(b2, ch2);
    let e1 = make_entry(b1, "Courses/Math.pdf", false);
    let e2 = make_entry(b2, "Work/Spec.pdf", false);
    let ino1 = table.upsert_entry(e1.clone());
    assert_eq!(
        table.upsert_entry(e1.clone()),
        ino1,
        "stable inode on update"
    );
    let ino2 = table.upsert_entry(e2);
    assert_ne!(ino1, ino2);
    assert_eq!(
        table
            .lookup_path(e1.mount_rel_path.as_str())
            .map(|e| e.node_id),
        Some(e1.node_id)
    );

    assert!(table.validate_rename(b1, b1).is_ok());
    assert!(table.validate_rename(b1, b2).is_err());

    let dir = make_entry(b1, "Courses/Sub", true);
    let child = make_entry(b1, "Courses/Sub/note.txt", false);
    let dir_ino = table.upsert_entry(dir);
    let child_ino = table.upsert_entry(child);
    assert_eq!(table.parent_inode_of(child_ino), dir_ino);
    table
        .rename_subtree("Courses/Sub", "Courses/Renamed")
        .expect("subtree rename");
    assert!(table.lookup_path("Courses/Renamed/note.txt").is_some());
    assert!(table.lookup_path("Courses/Sub/note.txt").is_none());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "mounts a real Linux FUSE 3 filesystem in a temp directory"]
fn smoke_linux_fuser_mount_and_unmount() {
    use tgtrunk_model::{MountRootConfig, VirtualDriveProvider};
    use tgtrunk_mount_linux::LinuxFuseProvider;

    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("TgTrunkFuse");
    std::fs::create_dir_all(&root).expect("create root");
    let provider = LinuxFuseProvider::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        provider
            .register_root(&MountRootConfig {
                mount_root: root,
                display_name: "TgTrunk".to_owned(),
                max_cache_bytes: 1024 * 1024,
            })
            .await
            .expect("mount");
        provider.disconnect_callbacks().await.expect("unmount");
    });
}
