//! Tests for `$0` Windows CFAPI mount helpers (root-only `desktop.ini`, `HKCU` menu entries).

use std::fs;
use std::path::Path;

use tgtrunk_mount_windows::{build_hkcu_open_menu_entries, write_root_desktop_ini};

#[test]
fn desktop_ini_is_written_only_at_mount_root_never_subfolders() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("TgTrunk");
    let sub = root.join("Courses");
    fs::create_dir_all(&sub).expect("create subfolder");

    write_root_desktop_ini(&root, Path::new(r"C:\Apps\TgTrunk\tgtrunk.exe"))
        .expect("write root desktop.ini");

    let raw = fs::read(root.join("desktop.ini")).expect("read desktop.ini");
    assert_eq!(
        &raw[..2],
        &[0xFF, 0xFE],
        "desktop.ini must start with UTF-16 LE BOM"
    );
    let units: Vec<u16> = raw[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let ini = String::from_utf16(&units).expect("valid utf-16 desktop.ini");
    assert!(ini.contains("InfoTip=TgTrunk"));
    assert!(ini.contains("IconResource="));
    assert!(
        !sub.join("desktop.ini").exists(),
        "subfolders must never contain desktop.ini"
    );
}

#[test]
fn hkcu_context_menu_targets_current_user_only_without_admin_or_paid_cert() {
    let entries = build_hkcu_open_menu_entries(Path::new(r"C:\Apps\TgTrunk\tgtrunk.exe"));
    assert_ne!(
        entries,
        [] as [(std::string::String, std::string::String); 0]
    );
    for (key, _) in &entries {
        assert!(
            key.starts_with(r"HKCU\Software\Classes\"),
            "menu entry must live strictly under HKCU: {key}"
        );
    }
    assert!(
        entries
            .iter()
            .any(|(_, val)| val.contains("Open in TgTrunk"))
    );
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "registers a real Windows CFAPI sync root in a temp directory"]
fn smoke_register_placeholder_and_disconnect_keeps_placeholder() {
    use tgtrunk_model::{
        BindingId, HydrationState, MountRootConfig, NodeId, RelPath, VirtualDriveProvider,
        VirtualMountEntry,
    };
    use tgtrunk_mount_windows::WindowsCfapiProvider;

    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("TgTrunkSmoke");
    fs::create_dir_all(&root).expect("create root");
    let payload = b"hello cfapi byte-for-byte".to_vec();
    let payload_clone = payload.clone();
    let provider = WindowsCfapiProvider::new()
        .with_account_name(format!("smoke-{}", NodeId::new()))
        .with_hydration_callback(std::sync::Arc::new(move |_id, offset, dst| {
            let start = usize::try_from(offset)
                .unwrap_or(payload_clone.len())
                .min(payload_clone.len());
            let n = (payload_clone.len() - start).min(dst.len());
            dst[..n].copy_from_slice(&payload_clone[start..start + n]);
            Ok(n)
        }));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        provider
            .register_root(&MountRootConfig {
                mount_root: root.clone(),
                display_name: "TgTrunk Smoke".to_owned(),
                max_cache_bytes: 1024 * 1024,
            })
            .await
            .expect("register root");
        let entry = VirtualMountEntry {
            binding_id: BindingId::new(),
            node_id: NodeId::new(),
            mount_rel_path: RelPath::parse("Courses/note.txt").expect("rel"),
            size_bytes: payload.len() as u64,
            modified_at: 100,
            is_dir: false,
            hydration_state: HydrationState::Cloud,
            channel_title: "Courses".to_owned(),
        };
        provider.publish_entries(&[entry]).await.expect("publish");
        provider.disconnect_callbacks().await.expect("disconnect");
        assert!(root.join("Courses").join("note.txt").exists());
        provider.unregister_root().await.expect("unregister");
    });
}
