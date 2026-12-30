pub mod echo_guard;
pub mod hash;
pub mod local_fs;
pub mod naming;

pub use echo_guard::EchoGuard;
pub use hash::{copy_and_hash_file, sha256_path, sha256_path_with_progress};
pub use local_fs::LocalFs;
pub use naming::{is_windows_invalid_segment, validate_segment_for_current_os};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;
    use tgtrunk_model::{FileSystem, RelPath, Sha256Hex, TgTrunkError};

    use super::*;
    use crate::local_fs::{EntryDisposition, classify_walk_entry};

    #[test]
    fn scan_skips_symlinks_and_records_zero_byte_files() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path();

        let empty_file = root.join("empty.txt");
        fs::write(&empty_file, b"").expect("write empty file");

        let target_file = root.join("real.txt");
        fs::write(&target_file, b"hello").expect("write real file");

        let symlink_path = root.join("link.txt");
        #[cfg(target_os = "windows")]
        let symlink_created = match std::os::windows::fs::symlink_file(&target_file, &symlink_path)
        {
            Ok(()) => true,
            Err(err) => {
                eprintln!("skipping live Windows symlink assertion (privilege required): {err}");
                false
            }
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let symlink_created = {
            std::os::unix::fs::symlink(&target_file, &symlink_path).expect("create symlink");
            true
        };
        #[cfg(any(
            target_os = "android",
            target_os = "ios",
            not(any(
                target_os = "windows",
                target_os = "macos",
                target_os = "linux",
                target_os = "android",
                target_os = "ios"
            ))
        ))]
        let symlink_created = false;

        let fs_adapter = LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new()));
        let result = fs_adapter.scan().expect("scan should succeed");

        let empty_rel = RelPath::parse("empty.txt").expect("valid relpath");
        let empty_entry = result
            .entries
            .iter()
            .find(|e| e.rel_path == empty_rel)
            .expect("empty.txt should be recorded");
        assert_eq!(empty_entry.size, 0);
        assert!(!empty_entry.is_dir);

        if symlink_created {
            assert!(
                !result.skipped_symlinks.is_empty(),
                "symlink should be recorded in skipped_symlinks"
            );
            assert!(
                !result
                    .entries
                    .iter()
                    .any(|e| e.rel_path.as_str() == "link.txt"),
                "symlink must not appear in scan entries"
            );
        }
    }

    #[test]
    fn classify_walk_entry_skips_symlinks_and_ignored_files() {
        assert_eq!(
            classify_walk_entry(true, "normal.txt"),
            EntryDisposition::SkipSymlink
        );
        for ignored in [
            "partial.tgtrunk-part",
            ".DS_Store",
            "desktop.ini",
            "Thumbs.db",
        ] {
            assert_eq!(
                classify_walk_entry(false, ignored),
                EntryDisposition::Ignore,
                "expected {ignored:?} to be ignored"
            );
        }
        assert_eq!(
            classify_walk_entry(false, "report.pdf"),
            EntryDisposition::Include
        );
    }

    #[test]
    fn scan_ignores_temp_and_os_junk_files() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path();

        for name in [
            "download.tgtrunk-part",
            ".DS_Store",
            "desktop.ini",
            "Thumbs.db",
            "keep.txt",
        ] {
            fs::write(root.join(name), b"x").expect("write file");
        }

        let fs_adapter = LocalFs::new(root.to_path_buf(), Arc::new(EchoGuard::new()));
        let result = fs_adapter.scan().expect("scan should succeed");

        assert_eq!(result.entries.len(), 1);
        assert_eq!(result.entries[0].rel_path.as_str(), "keep.txt");
        assert_eq!(result.ignored_paths.len(), 4);
    }

    #[test]
    fn sha256_matches_known_vector_streaming() {
        let dir = TempDir::new().expect("temp dir");

        let abc_path = dir.path().join("abc.txt");
        fs::write(&abc_path, b"abc").expect("write abc");
        let abc_digest = sha256_path(&abc_path).expect("hash abc");
        assert_eq!(
            abc_digest.as_str(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // NIST FIPS 180-4 known-answer vector for 1,000,000 'a' bytes (> 512 KiB streaming).
        let million_a_path = dir.path().join("million_a.bin");
        {
            let mut f = fs::File::create(&million_a_path).expect("create file");
            let chunk = vec![b'a'; 64 * 1024];
            let mut remaining = 1_000_000;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                f.write_all(&chunk[..n]).expect("write chunk");
                remaining -= n;
            }
        }

        let actual = sha256_path(&million_a_path).expect("sha256_path should succeed");
        assert_eq!(
            actual.as_str(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn commit_staged_file_rejects_hash_mismatch_without_clobbering_dest() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("create root");

        let dest_rel = RelPath::parse("doc.txt").expect("valid relpath");
        let dest_abs = root.join("doc.txt");
        fs::write(&dest_abs, b"original content").expect("write dest");

        let staged = dir.path().join("staged.bin");
        fs::write(&staged, b"corrupted staged bytes").expect("write staged");

        let wrong_hash = Sha256Hex::parse(&"0".repeat(64)).expect("valid hex");
        let fs_adapter = LocalFs::new(root, Arc::new(EchoGuard::new()));

        let err = fs_adapter
            .commit_staged_file(&staged, &dest_rel, &wrong_hash)
            .expect_err("hash mismatch must fail");
        assert!(matches!(err, TgTrunkError::HashMismatch { .. }));

        let after = fs::read(&dest_abs).expect("read dest");
        assert_eq!(after, b"original content");
    }

    #[test]
    fn commit_staged_file_replaces_atomically_and_suppresses_echo() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("sub")).expect("create sub");

        let dest_rel = RelPath::parse("sub/report.bin").expect("valid relpath");
        let dest_abs = root.join("sub").join("report.bin");
        fs::write(&dest_abs, b"old content").expect("write existing dest");

        let staged = dir.path().join("staged.bin");
        let payload = b"new synced payload";
        fs::write(&staged, payload).expect("write staged");
        let expected_hash = sha256_path(&staged).expect("hash staged");

        let echo_guard = Arc::new(EchoGuard::new());
        let fs_adapter = LocalFs::new(root, Arc::clone(&echo_guard));

        fs_adapter
            .commit_staged_file(&staged, &dest_rel, &expected_hash)
            .expect("commit should succeed");

        assert_eq!(fs::read(&dest_abs).expect("read dest"), payload);
        assert!(
            echo_guard.should_suppress(&dest_rel, &expected_hash),
            "echo_guard must suppress matching hash immediately after commit"
        );

        let edited_hash = Sha256Hex::parse(&"f".repeat(64)).expect("valid hex");
        assert!(
            !echo_guard.should_suppress(&dest_rel, &edited_hash),
            "echo_guard must not suppress a different hash after user edit"
        );
    }

    #[test]
    fn echo_guard_preserves_in_flight_on_mismatch_and_clears_finished_on_mismatch() {
        let guard = EchoGuard::new();
        let path = RelPath::parse("notes.md").expect("valid relpath");
        let expected = Sha256Hex::parse(&"a".repeat(64)).expect("valid hex");
        let other = Sha256Hex::parse(&"b".repeat(64)).expect("valid hex");

        guard.mark_in_flight(&path, expected.clone());
        assert!(!guard.should_suppress(&path, &other));

        guard.finish(&path);
        assert!(
            guard.should_suppress(&path, &expected),
            "in-flight entry must survive a pre-finish mismatch"
        );

        assert!(!guard.should_suppress(&path, &other));
        assert!(
            !guard.should_suppress(&path, &expected),
            "finished entry must be cleared after observing a different hash"
        );
    }

    #[test]
    fn windows_invalid_segment_catches_reserved_and_bad_chars() {
        for bad in ["CON", "con.txt", "bad:name", "trail.", "trail ", "a<b>c"] {
            assert!(
                is_windows_invalid_segment(bad),
                "expected {bad:?} to be invalid on Windows"
            );
        }
        for good in ["report-2026.pdf", "console.txt", "my.file.name"] {
            assert!(
                !is_windows_invalid_segment(good),
                "expected {good:?} to be valid on Windows"
            );
        }
    }

    #[test]
    fn validate_segment_for_current_os_enforces_platform_rules() {
        assert!(validate_segment_for_current_os("valid-name.txt").is_ok());
        assert!(validate_segment_for_current_os("").is_err());
        assert!(validate_segment_for_current_os("bad/name").is_err());

        #[cfg(target_os = "windows")]
        assert!(validate_segment_for_current_os("CON.txt").is_err());
    }

    #[test]
    fn echo_guard_expires_suppression_after_ttl() {
        let guard = EchoGuard::with_ttl(Duration::from_millis(20));
        let path = RelPath::parse("ephemeral.txt").expect("valid relpath");
        let hash = Sha256Hex::parse(&"c".repeat(64)).expect("valid hex");

        guard.mark_in_flight(&path, hash.clone());
        guard.finish(&path);
        assert!(guard.should_suppress(&path, &hash));

        std::thread::sleep(Duration::from_millis(35));
        assert!(
            !guard.should_suppress(&path, &hash),
            "echo_guard suppression must expire after TTL"
        );
    }

    #[test]
    fn watch_emits_created_file_and_ignores_part_files() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().to_path_buf();
        let fs_adapter = LocalFs::new(root.clone(), Arc::new(EchoGuard::new()));

        let mut rx = fs_adapter
            .watch(Duration::from_millis(50))
            .expect("watch should start");

        fs::write(root.join("temp.tgtrunk-part"), b"partial").expect("write part file");
        fs::write(root.join("hello.txt"), b"hello").expect("write real file");

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_hello = false;
        let mut saw_part = false;

        while Instant::now() < deadline && !saw_hello {
            match rx.try_recv() {
                Ok(batch) => {
                    for rel in batch {
                        if rel.as_str() == "hello.txt" {
                            saw_hello = true;
                        }
                        if rel.as_str().ends_with(".tgtrunk-part") {
                            saw_part = true;
                        }
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }

        drop(rx);
        assert!(saw_hello, "watcher should emit created hello.txt");
        assert!(!saw_part, "watcher must ignore .tgtrunk-part files");
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    #[test]
    fn watch_suppresses_committed_echo_and_emits_subsequent_edit() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("create root");
        let staged = dir.path().join("staged.bin");
        fs::write(&staged, b"synced bytes").expect("write staged");
        let expected_hash = sha256_path(&staged).expect("hash staged");

        let fs_adapter = LocalFs::new(root.clone(), Arc::new(EchoGuard::new()));
        let mut rx = fs_adapter
            .watch(Duration::from_millis(50))
            .expect("watch should start");

        // Let the OS watcher finish subscribing before committing.
        std::thread::sleep(Duration::from_millis(100));
        let rel = RelPath::parse("echo.txt").expect("valid relpath");
        fs_adapter
            .commit_staged_file(&staged, &rel, &expected_hash)
            .expect("commit_staged_file");

        let echo_deadline = Instant::now() + Duration::from_millis(350);
        while Instant::now() < echo_deadline {
            match rx.try_recv() {
                Ok(batch) => assert!(
                    !batch.iter().any(|p| p == &rel),
                    "watcher must suppress echo for committed echo.txt, got {batch:?}"
                ),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }

        fs::write(root.join("echo.txt"), b"user edited bytes").expect("overwrite echo.txt");
        let edit_deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_edit = false;
        while Instant::now() < edit_deadline && !saw_edit {
            match rx.try_recv() {
                Ok(batch) => {
                    if batch.iter().any(|p| p == &rel) {
                        saw_edit = true;
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }

        drop(rx);
        assert!(
            saw_edit,
            "watcher must emit event after different content overwrites file"
        );
    }

    #[test]
    fn dir_empty_file_rename_and_remove_work_end_to_end() {
        let dir = TempDir::new().expect("temp dir");
        let fs_adapter = LocalFs::new(dir.path().to_path_buf(), Arc::new(EchoGuard::new()));

        let nested_dir = RelPath::parse("a/b").expect("valid dir");
        fs_adapter
            .create_dir_all(&nested_dir)
            .expect("create_dir_all");
        assert!(fs_adapter.absolute_path(&nested_dir).is_dir());

        let empty_rel = RelPath::parse("a/b/.gitkeep").expect("valid file");
        fs_adapter
            .write_empty_file(&empty_rel)
            .expect("write_empty_file");
        assert_eq!(
            fs::metadata(fs_adapter.absolute_path(&empty_rel))
                .expect("metadata")
                .len(),
            0
        );

        let moved_rel = RelPath::parse("c/moved.txt").expect("valid dest");
        fs_adapter
            .rename_file(&empty_rel, &moved_rel)
            .expect("rename_file");
        assert!(!fs_adapter.absolute_path(&empty_rel).exists());
        assert!(fs_adapter.absolute_path(&moved_rel).exists());

        fs_adapter.remove_file(&moved_rel).expect("remove_file");
        assert!(!fs_adapter.absolute_path(&moved_rel).exists());
        fs_adapter
            .remove_file(&moved_rel)
            .expect("remove_file is idempotent on missing files");
    }
}
