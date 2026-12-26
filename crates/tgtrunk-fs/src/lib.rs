pub mod echo_guard;
pub mod hash;
pub mod local_fs;
pub mod naming;

pub use echo_guard::EchoGuard;
pub use hash::sha256_path;
pub use local_fs::LocalFs;
pub use naming::{is_windows_invalid_segment, validate_segment_for_current_os};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::sync::Arc;

    use tempfile::TempDir;
    use tgtrunk_model::{FileSystem, RelPath, Sha256Hex, TgTrunkError};

    use super::*;

    #[test]
    fn scan_skips_symlinks_and_records_zero_byte_files() {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path();

        let empty_file = root.join("empty.txt");
        fs::write(&empty_file, b"").expect("write empty file");

        let target_file = root.join("real.txt");
        fs::write(&target_file, b"hello").expect("write real file");

        let symlink_path = root.join("link.txt");
        #[cfg(windows)]
        let symlink_created =
            std::os::windows::fs::symlink_file(&target_file, &symlink_path).is_ok();
        #[cfg(not(windows))]
        let symlink_created = std::os::unix::fs::symlink(&target_file, &symlink_path).is_ok();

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
    fn sha256_matches_known_vector_streaming() {
        let dir = TempDir::new().expect("temp dir");
        let file_path = dir.path().join("large.bin");

        // Write > 512 KiB (600 KiB of 'a') to exercise multi-chunk streaming.
        let total_bytes = 600 * 1024;
        {
            let mut f = fs::File::create(&file_path).expect("create file");
            let chunk = vec![b'a'; 64 * 1024];
            let mut remaining = total_bytes;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                f.write_all(&chunk[..n]).expect("write chunk");
                remaining -= n;
            }
        }

        // Known SHA-256 of 614400 bytes of 0x61 ('a').
        let expected = {
            use sha2::Digest;
            let mut hasher = sha2::Sha256::new();
            hasher.update(vec![b'a'; total_bytes]);
            hex::encode(hasher.finalize())
        };

        let actual = sha256_path(&file_path).expect("sha256_path should succeed");
        assert_eq!(actual.as_str(), expected);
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
        fs::create_dir_all(&root).expect("create root");

        let dest_rel = RelPath::parse("sub/report.bin").expect("valid relpath");
        let staged = dir.path().join("staged.bin");
        let payload = b"new synced payload";
        fs::write(&staged, payload).expect("write staged");
        let expected_hash = sha256_path(&staged).expect("hash staged");

        let echo_guard = Arc::new(EchoGuard::new());
        let fs_adapter = LocalFs::new(root.clone(), Arc::clone(&echo_guard));

        fs_adapter
            .commit_staged_file(&staged, &dest_rel, &expected_hash)
            .expect("commit should succeed");

        let dest_abs = root.join("sub").join("report.bin");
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
}
