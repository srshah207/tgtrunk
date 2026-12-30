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
    assert_eq!(entries, []);
}

#[test]
fn published_index_diff_skips_unchanged_and_separates_updates_from_creates() {
    use tgtrunk_model::{BindingId, HydrationState, NodeId, RelPath, VirtualMountEntry};
    use tgtrunk_mount_windows::{PublishedIndex, diff_published_entries};

    let bid = BindingId::new();
    let n1 = NodeId::new();
    let n2 = NodeId::new();
    let e1 = VirtualMountEntry {
        binding_id: bid,
        node_id: n1,
        mount_rel_path: RelPath::parse("Courses/a.txt").expect("rel"),
        size_bytes: 100,
        modified_at: 10,
        is_dir: false,
        hydration_state: HydrationState::Cloud,
        channel_title: "Courses".to_owned(),
    };
    let mut index = PublishedIndex::default();
    let diff1 = diff_published_entries(&index, std::slice::from_ref(&e1));
    assert_eq!(diff1.to_create.len(), 1);
    assert_eq!(
        diff1.to_update,
        [] as [&tgtrunk_model::VirtualMountEntry; 0]
    );
    index.record(&e1);

    // Repeating identical entries must be a complete no-op (prevents Box::leak growth).
    let diff2 = diff_published_entries(&index, std::slice::from_ref(&e1));
    assert_eq!(
        diff2.to_create,
        [] as [&tgtrunk_model::VirtualMountEntry; 0]
    );
    assert_eq!(
        diff2.to_update,
        [] as [&tgtrunk_model::VirtualMountEntry; 0]
    );

    let mut e1_mod = e1.clone();
    e1_mod.size_bytes = 250;
    let e2 = VirtualMountEntry {
        node_id: n2,
        mount_rel_path: RelPath::parse("Courses/b.txt").expect("rel"),
        ..e1.clone()
    };
    let updated_batch = [e1_mod, e2];
    let diff3 = diff_published_entries(&index, &updated_batch);
    assert_eq!(diff3.to_create.len(), 1);
    assert_eq!(diff3.to_create[0].node_id, n2);
    assert_eq!(diff3.to_update.len(), 1);
    assert_eq!(diff3.to_update[0].node_id, n1);
}

#[test]
fn nested_subdir_blobs_never_fall_through_to_allow_on_rename_or_delete() {
    use std::sync::Arc;
    use tgtrunk_mount_windows::{
        DirDeleteCallback, DirRenameCallback, PlaceholderBlobKind, PlaceholderPolicyVerdict,
        classify_placeholder_blob, decide_delete_verdict, decide_rename_verdict,
    };

    assert_eq!(
        classify_placeholder_blob(b"Courses"),
        PlaceholderBlobKind::ChannelRootDir("Courses")
    );
    assert_eq!(
        classify_placeholder_blob(b"Courses/2026"),
        PlaceholderBlobKind::NestedSubdir("Courses/2026")
    );
    assert_eq!(
        classify_placeholder_blob(br"Courses\2026"),
        PlaceholderBlobKind::NestedSubdir(r"Courses\2026")
    );

    // Without dir callbacks, nested subdirs MUST fail closed instead of silently passing.
    assert_eq!(
        decide_rename_verdict(b"Courses/2026", true, r"X:\Other\2026", None, None),
        PlaceholderPolicyVerdict::DenyUnsupported
    );
    assert_eq!(
        decide_delete_verdict(b"Courses/2026", true, None, None),
        PlaceholderPolicyVerdict::DenyAccess
    );

    // With dir callbacks, decisions delegate strictly to the callback result.
    let dir_rename: DirRenameCallback = Arc::new(|src, dst| {
        if src == "Courses/2026" && dst.contains("Courses") {
            Ok(())
        } else {
            Err(tgtrunk_model::TgTrunkError::InvalidState(
                "cross".to_owned(),
            ))
        }
    });
    assert_eq!(
        decide_rename_verdict(
            b"Courses/2026",
            true,
            r"X:\TgTrunk\Courses\2027",
            None,
            Some(&dir_rename)
        ),
        PlaceholderPolicyVerdict::Allow
    );
    assert_eq!(
        decide_rename_verdict(
            b"Courses/2026",
            true,
            r"X:\TgTrunk\Photos\2026",
            None,
            Some(&dir_rename)
        ),
        PlaceholderPolicyVerdict::DenyUnsupported
    );

    let dir_delete: DirDeleteCallback = Arc::new(|_src| {
        Err(tgtrunk_model::TgTrunkError::InvalidState(
            "guard".to_owned(),
        ))
    });
    assert_eq!(
        decide_delete_verdict(b"Courses/2026", true, None, Some(&dir_delete)),
        PlaceholderPolicyVerdict::DenyAccess
    );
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

    struct UnregisterGuard {
        provider: std::sync::Arc<WindowsCfapiProvider>,
        active: bool,
    }
    impl Drop for UnregisterGuard {
        fn drop(&mut self) {
            if !self.active {
                return;
            }
            // Spawn a dedicated OS thread so unwinding inside Tokio block_on still unregisters cleanly.
            let provider = std::sync::Arc::clone(&self.provider);
            let _ = std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let _ = rt.block_on(provider.unregister_root());
                }
            })
            .join();
        }
    }

    if std::env::var_os("TGTRUNK_RUN_LIVE_CFAPI").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("TgTrunkSmoke");
    fs::create_dir_all(&root).expect("create root");
    // > 512 KiB payload exercises multiple 256 KiB aligned CFAPI transfer chunks.
    let payload: Vec<u8> = (0..(600 * 1024)).map(|i| (i % 251) as u8).collect();
    let payload_clone = payload.clone();

    let allow_delete = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let allow_delete_cb = std::sync::Arc::clone(&allow_delete);
    let root_for_rename = root.clone();
    let root_for_dir_rename = root.clone();
    let smoke_account = format!("smoke-{}", NodeId::new());
    let provider = std::sync::Arc::new(
        WindowsCfapiProvider::new()
            .with_account_name(smoke_account.clone())
            .with_hydration_callback(std::sync::Arc::new(move |_id, offset, dst| {
                let start = usize::try_from(offset)
                    .unwrap_or(payload_clone.len())
                    .min(payload_clone.len());
                let n = (payload_clone.len() - start).min(dst.len());
                dst[..n].copy_from_slice(&payload_clone[start..start + n]);
                Ok(n)
            }))
            .with_delete_callback(std::sync::Arc::new(move |_id| {
                if allow_delete_cb.load(std::sync::atomic::Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "blocked by smoke delete guard".to_owned(),
                    ))
                }
            }))
            .with_rename_callback(std::sync::Arc::new(move |_id, target| {
                let target_path = Path::new(target);
                let Ok(rel) = target_path.strip_prefix(&root_for_rename) else {
                    return Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "outside mount root".to_owned(),
                    ));
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let Some((folder, inner)) = rel_str.split_once('/') else {
                    return Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "channel root rename blocked".to_owned(),
                    ));
                };
                if !folder.eq_ignore_ascii_case("Courses") || inner.is_empty() {
                    return Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "cross-channel move blocked".to_owned(),
                    ));
                }
                Ok(())
            }))
            .with_dir_rename_callback(std::sync::Arc::new(move |_src_dir, target| {
                let target_path = Path::new(target);
                let Ok(rel) = target_path.strip_prefix(&root_for_dir_rename) else {
                    return Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "outside mount root".to_owned(),
                    ));
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let Some((folder, inner)) = rel_str.split_once('/') else {
                    return Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "channel root target blocked".to_owned(),
                    ));
                };
                if !folder.eq_ignore_ascii_case("Courses") || inner.is_empty() {
                    return Err(tgtrunk_model::TgTrunkError::InvalidState(
                        "cross-channel subdir move blocked".to_owned(),
                    ));
                }
                Ok(())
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
            mount_rel_path: RelPath::parse("Courses/2026/note.bin").expect("rel"),
            size_bytes: payload.len() as u64,
            modified_at: 100,
            is_dir: false,
            hydration_state: HydrationState::Cloud,
            channel_title: "Courses".to_owned(),
        };
        provider
            .publish_entries(std::slice::from_ref(&entry))
            .await
            .expect("publish");
        // Re-publishing identical snapshot must be a no-op (zero Box::leak churn).
        provider
            .publish_entries(std::slice::from_ref(&entry))
            .await
            .expect("idempotent publish");
        let placeholder = root.join("Courses").join("2026").join("note.bin");
        assert!(placeholder.exists());
        // Dynamic new file appears without restarting provider.
        let second = VirtualMountEntry {
            node_id: NodeId::new(),
            mount_rel_path: RelPath::parse("Courses/2026/second.bin").expect("rel"),
            ..entry.clone()
        };
        provider
            .publish_entries(&[entry, second])
            .await
            .expect("dynamic publish");
        assert!(
            root.join("Courses")
                .join("2026")
                .join("second.bin")
                .exists()
        );

        // Exercise M3.5b write-back conversion, NTFS IN_SYNC inspection, 0-byte drop, and cold-restart seed.
        let new_file = root.join("Courses").join("2026").join("local-new.txt");
        fs::write(&new_file, b"created locally").expect("write local-new");
        assert_eq!(
            tgtrunk_mount_windows::inspect_placeholder_state(&new_file).expect("regular state"),
            tgtrunk_mount_windows::PlaceholderDiskState::RegularFile
        );
        provider
            .convert_file_to_placeholder(&new_file, NodeId::new())
            .expect("convert regular file to placeholder");
        provider
            .mark_placeholder_in_sync(&new_file)
            .expect("mark placeholder in sync");
        assert_eq!(
            tgtrunk_mount_windows::inspect_placeholder_state(&new_file).expect("in-sync state"),
            tgtrunk_mount_windows::PlaceholderDiskState::PlaceholderInSync
        );
        let zero_file = root.join("Courses").join("2026").join("empty.txt");
        fs::write(&zero_file, b"").expect("write zero-byte file");
        let zero_id = NodeId::new();
        provider
            .convert_file_to_placeholder(&zero_file, zero_id)
            .expect("convert zero-byte file to placeholder");
        let seeded = provider
            .seed_published_index(&[VirtualMountEntry {
                binding_id: BindingId::new(),
                node_id: zero_id,
                mount_rel_path: RelPath::parse("Courses/2026/empty.txt").expect("rel"),
                size_bytes: 0,
                modified_at: 100,
                is_dir: false,
                hydration_state: HydrationState::Synced,
                channel_title: "Courses".to_owned(),
            }])
            .expect("seed published index");
        assert_eq!(seeded, 1);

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

        // Automated live NOTIFY_RENAME checks (same-channel ok, cross-channel & channel-root rejected).
        let other_dir = root.join("OtherChannel");
        fs::create_dir_all(&other_dir).expect("create other channel dir");
        let second_path = root.join("Courses").join("2026").join("second.bin");
        let renamed_path = root.join("Courses").join("2026").join("second-renamed.bin");
        let move_ok = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Move-Item -LiteralPath '{}' -Destination '{}' -Force",
                    second_path.display(),
                    renamed_path.display()
                ),
            ])
            .status()
            .expect("spawn same-channel Move-Item");
        assert!(move_ok.success(), "same-channel rename must succeed");
        assert!(renamed_path.exists() && !second_path.exists());

        let cross_dst = other_dir.join("moved.bin");
        let _move_cross = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Move-Item -LiteralPath '{}' -Destination '{}' -ErrorAction SilentlyContinue",
                    renamed_path.display(),
                    cross_dst.display()
                ),
            ])
            .status()
            .expect("spawn cross-channel Move-Item");
        assert!(
            renamed_path.exists() && !cross_dst.exists(),
            "cross-channel move must be rejected cleanly"
        );

        let root_rename_dst = root.join("CoursesRenamed");
        let _move_root = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Move-Item -LiteralPath '{}' -Destination '{}' -ErrorAction SilentlyContinue",
                    root.join("Courses").display(),
                    root_rename_dst.display()
                ),
            ])
            .status()
            .expect("spawn channel-root Move-Item");
        assert!(
            root.join("Courses").exists() && !root_rename_dst.exists(),
            "channel-root folder rename must be rejected cleanly"
        );

        let subdir_cross_dst = other_dir.join("2026");
        let _move_subdir_cross = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Move-Item -LiteralPath '{}' -Destination '{}' -ErrorAction SilentlyContinue",
                    root.join("Courses").join("2026").display(),
                    subdir_cross_dst.display()
                ),
            ])
            .status()
            .expect("spawn nested subdir cross-channel Move-Item");
        assert!(
            root.join("Courses").join("2026").exists() && !subdir_cross_dst.exists(),
            "nested subdir cross-channel move must be rejected cleanly"
        );

        // Automated live NOTIFY_DELETE checks (blocked by guard, then allowed via KeepRemote).
        let _del_blocked = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Remove-Item -LiteralPath '{}' -Force -ErrorAction SilentlyContinue",
                    renamed_path.display()
                ),
            ])
            .status()
            .expect("spawn blocked Remove-Item");
        assert!(
            renamed_path.exists(),
            "blocked NOTIFY_DELETE must preserve placeholder (AckDelete AccessDenied)"
        );

        allow_delete.store(true, std::sync::atomic::Ordering::SeqCst);
        let del_ok = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Remove-Item -LiteralPath '{}' -Force",
                    renamed_path.display()
                ),
            ])
            .status()
            .expect("spawn allowed Remove-Item");
        assert!(
            del_ok.success() && !renamed_path.exists(),
            "allowed NOTIFY_DELETE must remove placeholder cleanly without ERROR_INVALID_HANDLE"
        );

        provider.disconnect_callbacks().await.expect("disconnect");
        assert!(placeholder.exists());
        provider.unregister_root().await.expect("unregister");
        guard.active = false;

        // Hard proof: SyncRootManager must NOT retain this smoke key after unregister_root().
        let check = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "$k = @(Get-ChildItem 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\SyncRootManager' -ErrorAction SilentlyContinue | Where-Object {{ $_.PSChildName -like '*{smoke_account}*' }}); if ($k.Count -gt 0) {{ Write-Output ($k.PSChildName -join ','); exit 2 }} else {{ exit 0 }}"
                ),
            ])
            .output()
            .expect("verify SyncRootManager post-unregister");
        assert!(
            check.status.success(),
            "unregister_root() left key registered in SyncRootManager: {}",
            String::from_utf8_lossy(&check.stdout)
        );
    });
    drop(guard);
}
