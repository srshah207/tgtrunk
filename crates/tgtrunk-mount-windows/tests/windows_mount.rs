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
    assert!(ini.contains("ConfirmFileOp=0"));
    assert!(
        !sub.join("desktop.ini").exists(),
        "subfolders must never contain desktop.ini"
    );
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const READONLY: u32 = 0x1;
        const HIDDEN: u32 = 0x2;
        const SYSTEM: u32 = 0x4;
        let root_attrs = fs::metadata(&root).expect("root meta").file_attributes();
        let ini_attrs = fs::metadata(root.join("desktop.ini"))
            .expect("ini meta")
            .file_attributes();
        assert_ne!(root_attrs & READONLY, 0, "mount_root must be READONLY");
        assert_ne!(ini_attrs & HIDDEN, 0, "desktop.ini must be HIDDEN");
        assert_ne!(ini_attrs & SYSTEM, 0, "desktop.ini must be SYSTEM");
    }
}

#[test]
fn hkcu_context_menu_omits_unscoped_global_shell_verbs() {
    let entries = build_hkcu_open_menu_entries(Path::new(r"C:\Apps\TgTrunk\tgtrunk.exe"));
    for (key, _) in &entries {
        assert!(
            key.starts_with(r"HKCU\Software\Classes\"),
            "menu entry must live strictly under HKCU: {key}"
        );
        assert!(
            !key.contains(r"\*\shell\") && !key.contains(r"\Directory\shell\"),
            "unscoped global shell verb must not be registered: {key}"
        );
    }
    assert!(entries.is_empty());
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "registers a real Windows CFAPI sync root in a temp directory; set TGTRUNK_RUN_LIVE_CFAPI=1"]
fn smoke_register_placeholder_and_disconnect_keeps_placeholder() {
    use std::process::Command;
    use tgtrunk_model::{
        BindingId, HydrationState, MountRootConfig, NodeId, RelPath, VirtualDriveProvider,
        VirtualMountEntry,
    };
    use tgtrunk_mount_windows::WindowsCfapiProvider;

    if std::env::var_os("TGTRUNK_RUN_LIVE_CFAPI").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("TgTrunkSmoke");
    fs::create_dir_all(&root).expect("create root");
    // > 512 KiB payload exercises multiple 256 KiB aligned CFAPI transfer chunks.
    let payload: Vec<u8> = (0..(600 * 1024)).map(|i| (i % 251) as u8).collect();
    let payload_clone = payload.clone();
    struct UnregisterGuard {
        provider: std::sync::Arc<WindowsCfapiProvider>,
        active: bool,
    }
    impl Drop for UnregisterGuard {
        fn drop(&mut self) {
            if !self.active {
                return;
            }
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let _ = rt.block_on(self.provider.unregister_root());
            }
        }
    }

    let provider = std::sync::Arc::new(
        WindowsCfapiProvider::new()
            .with_account_name(format!("smoke-{}", NodeId::new()))
            .with_hydration_callback(std::sync::Arc::new(move |_id, offset, dst| {
                let start = usize::try_from(offset)
                    .unwrap_or(payload_clone.len())
                    .min(payload_clone.len());
                let n = (payload_clone.len() - start).min(dst.len());
                dst[..n].copy_from_slice(&payload_clone[start..start + n]);
                Ok(n)
            })),
    );
    let mut guard = UnregisterGuard {
        provider: std::sync::Arc::clone(&provider),
        active: true,
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        provider
            .register_root(&MountRootConfig {
                mount_root: root.clone(),
                display_name: "TgTrunk Smoke".to_owned(),
                max_cache_bytes: 2 * 1024 * 1024,
            })
            .await
            .expect("register root");
        write_root_desktop_ini(&root, Path::new(r"C:\Windows\System32\shell32.dll"))
            .expect("write desktop.ini");
        let entry = VirtualMountEntry {
            binding_id: BindingId::new(),
            node_id: NodeId::new(),
            mount_rel_path: RelPath::parse("Courses/note.bin").expect("rel"),
            size_bytes: payload.len() as u64,
            modified_at: 100,
            is_dir: false,
            hydration_state: HydrationState::Cloud,
            channel_title: "Courses".to_owned(),
        };
        provider.publish_entries(&[entry]).await.expect("publish");
        let placeholder = root.join("Courses").join("note.bin");
        assert!(placeholder.exists());

        // Read from a child process so block_implicit_hydration() permits third-party hydration.
        let copy_dst = temp.path().join("hydrated.bin");
        let ps_cmd = format!(
            "Copy-Item -LiteralPath '{}' -Destination '{}' -Force",
            placeholder.display(),
            copy_dst.display()
        );
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
            .status()
            .expect("spawn child reader");
        assert!(status.success(), "child process hydration read failed");
        let read_back = fs::read(&copy_dst).expect("read hydrated copy");
        assert_eq!(read_back.len(), payload.len());
        assert_eq!(read_back, payload);

        provider.disconnect_callbacks().await.expect("disconnect");
        assert!(placeholder.exists());
        provider.unregister_root().await.expect("unregister");
        guard.active = false;
    });
    drop(guard);
}
