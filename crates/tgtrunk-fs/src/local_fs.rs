use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use tempfile::Builder;
use tgtrunk_model::{FileSystem, LocalScanEntry, RelPath, ScanResult, Sha256Hex, TgTrunkError};
use tokio::sync::mpsc;
use walkdir::WalkDir;

use crate::echo_guard::EchoGuard;
use crate::hash::{copy_and_hash_file, sha256_path, sha256_path_with_progress};
use crate::naming::validate_segment_for_current_os;

const EMPTY_FILE_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Local filesystem adapter implementing `tgtrunk_model::FileSystem`.
#[derive(Debug, Clone)]
pub struct LocalFs {
    root: PathBuf,
    echo_guard: Arc<EchoGuard>,
}

impl LocalFs {
    pub fn new(root: PathBuf, echo_guard: Arc<EchoGuard>) -> Self {
        Self { root, echo_guard }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn echo_guard(&self) -> &Arc<EchoGuard> {
        &self.echo_guard
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryDisposition {
    SkipSymlink,
    Ignore,
    Include,
}

pub(crate) fn classify_walk_entry(is_symlink: bool, file_name: &str) -> EntryDisposition {
    if is_symlink {
        EntryDisposition::SkipSymlink
    } else if is_ignored_file_name(file_name) {
        EntryDisposition::Ignore
    } else {
        EntryDisposition::Include
    }
}

fn is_ignored_file_name(name: &str) -> bool {
    name.ends_with(".tgtrunk-part") || matches!(name, ".DS_Store" | "desktop.ini" | "Thumbs.db")
}

fn stripped_to_rel_path(stripped: &Path) -> Option<RelPath> {
    let mut segments = Vec::new();
    for comp in stripped.components() {
        match comp {
            Component::Normal(seg) => segments.push(seg.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if segments.is_empty() {
        return None;
    }
    RelPath::parse(&segments.join("/")).ok()
}

fn path_to_rel_path(
    root: &Path,
    extra_roots: &[&Path],
    canonical_root: Option<&Path>,
    path: &Path,
) -> Option<RelPath> {
    if let Ok(stripped) = path.strip_prefix(root) {
        return stripped_to_rel_path(stripped);
    }
    for extra in extra_roots {
        if let Ok(stripped) = path.strip_prefix(extra) {
            return stripped_to_rel_path(stripped);
        }
    }
    let canonical_root = canonical_root?;
    if let Ok(stripped) = path.strip_prefix(canonical_root) {
        return stripped_to_rel_path(stripped);
    }
    let canonical_path = fs::canonicalize(path).ok()?;
    let stripped = canonical_path.strip_prefix(canonical_root).ok()?;
    stripped_to_rel_path(stripped)
}

fn modified_unix_secs(meta: &walkdir::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .and_then(|dur| i64::try_from(dur.as_secs()).ok())
        .unwrap_or(0)
}

fn fs_err(action: &str, path: &Path, err: impl std::fmt::Display) -> TgTrunkError {
    TgTrunkError::Filesystem(format!("{action} '{}': {err}", path.display()))
}

impl FileSystem for LocalFs {
    fn scan(&self) -> Result<ScanResult, TgTrunkError> {
        let mut result = ScanResult::default();
        let mut iter = WalkDir::new(&self.root).follow_links(false).into_iter();

        while let Some(entry_res) = iter.next() {
            let entry = entry_res.map_err(|err| {
                TgTrunkError::Filesystem(format!(
                    "directory walk error in '{}': {err}",
                    self.root.display()
                ))
            })?;

            if entry.depth() == 0 {
                continue;
            }

            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy();
            let rel_path_buf = path.strip_prefix(&self.root).unwrap_or(path).to_path_buf();

            match classify_walk_entry(entry.file_type().is_symlink(), &file_name) {
                EntryDisposition::SkipSymlink => {
                    result.skipped_symlinks.push(rel_path_buf);
                    if entry.file_type().is_dir() {
                        iter.skip_current_dir();
                    }
                    continue;
                }
                EntryDisposition::Ignore => {
                    result.ignored_paths.push(rel_path_buf);
                    if entry.file_type().is_dir() {
                        iter.skip_current_dir();
                    }
                    continue;
                }
                EntryDisposition::Include => {}
            }

            let Some(rel_path) = path_to_rel_path(&self.root, &[], None, path) else {
                result.ignored_paths.push(rel_path_buf);
                continue;
            };

            let meta = entry
                .metadata()
                .map_err(|err| fs_err("failed to read metadata", path, err))?;
            let is_dir = meta.is_dir();
            let size = if is_dir { 0 } else { meta.len() };
            let mtime = modified_unix_secs(&meta);

            result.entries.push(LocalScanEntry {
                rel_path,
                is_dir,
                size,
                mtime,
            });
        }

        Ok(result)
    }

    fn sha256_file(&self, rel_path: &RelPath) -> Result<Sha256Hex, TgTrunkError> {
        sha256_path(&self.absolute_path(rel_path))
    }

    fn sha256_file_with_progress(
        &self,
        rel_path: &RelPath,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<Sha256Hex, TgTrunkError> {
        sha256_path_with_progress(&self.absolute_path(rel_path), on_progress)
    }

    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError> {
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            commit_staged_file_desktop(
                &self.absolute_path(dest_rel),
                staged_path,
                dest_rel,
                expected_sha256,
                &self.echo_guard,
            )
        }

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
        {
            let _ = (staged_path, dest_rel, expected_sha256);
            Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "atomic file commit",
            })
        }
    }

    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            watch_desktop(&self.root, debounce, Arc::clone(&self.echo_guard))
        }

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
        {
            let _ = debounce;
            Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "filesystem watcher",
            })
        }
    }

    fn create_dir_all(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        let abs = self.absolute_path(rel_path);
        fs::create_dir_all(&abs).map_err(|err| fs_err("failed to create directory", &abs, err))
    }

    fn write_empty_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        let abs = self.absolute_path(rel_path);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| fs_err("failed to create parent directory", parent, err))?;
        }
        let empty_hash = Sha256Hex::parse(EMPTY_FILE_SHA256)?;
        self.echo_guard.mark_in_flight(rel_path, empty_hash);

        let res = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&abs)
            .map(|_| ());
        match res {
            Ok(()) => {
                self.echo_guard.finish(rel_path);
                Ok(())
            }
            Err(err) => {
                self.echo_guard.cancel(rel_path);
                Err(fs_err("failed to write empty file", &abs, err))
            }
        }
    }

    fn rename_file(&self, from: &RelPath, to: &RelPath) -> Result<(), TgTrunkError> {
        let from_abs = self.absolute_path(from);
        let to_abs = self.absolute_path(to);
        if let Some(parent) = to_abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| fs_err("failed to create parent directory", parent, err))?;
        }
        fs::rename(&from_abs, &to_abs).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "failed to rename '{}' to '{}': {err}",
                from_abs.display(),
                to_abs.display()
            ))
        })
    }

    fn remove_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        let abs = self.absolute_path(rel_path);
        match fs::remove_file(&abs) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(fs_err("failed to remove file", &abs, err)),
        }
    }

    fn evict_file(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        // FLOW: Register suppression BEFORE unlink so async `notify` Remove events never trigger deletes.
        self.echo_guard.mark_evicting(rel_path);
        self.remove_file(rel_path)
    }

    fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError> {
        for segment in rel_path.segments() {
            validate_segment_for_current_os(segment)?;
        }
        Ok(())
    }

    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        let mut out = self.root.clone();
        for segment in rel_path.segments() {
            out.push(segment);
        }
        out
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn commit_staged_file_desktop(
    dest: &Path,
    staged_path: &Path,
    dest_rel: &RelPath,
    expected_sha256: &Sha256Hex,
    echo_guard: &EchoGuard,
) -> Result<(), TgTrunkError> {
    let parent = dest.parent().ok_or_else(|| {
        TgTrunkError::Filesystem(format!("destination '{}' has no parent", dest.display()))
    })?;
    fs::create_dir_all(parent)
        .map_err(|err| fs_err("failed to create parent directory", parent, err))?;

    let mut temp = Builder::new()
        .prefix(".tgtrunk-")
        .suffix(".tgtrunk-part")
        .tempfile_in(parent)
        .map_err(|err| fs_err("failed to create temp file in", parent, err))?;

    // Stream and hash in one pass before touching dest or marking echo_guard in-flight.
    let actual = copy_and_hash_file(staged_path, temp.as_file_mut())?;
    if &actual != expected_sha256 {
        return Err(TgTrunkError::HashMismatch {
            rel_path: dest_rel.to_string(),
            expected: expected_sha256.to_string(),
            actual: actual.to_string(),
        });
    }

    temp.as_file()
        .sync_all()
        .map_err(|err| fs_err("failed to sync temp file", temp.path(), err))?;

    echo_guard.mark_in_flight(dest_rel, expected_sha256.clone());

    match temp.persist(dest) {
        Ok(_) => {
            echo_guard.finish(dest_rel);
            Ok(())
        }
        Err(persist_err) => {
            echo_guard.cancel(dest_rel);
            Err(TgTrunkError::Filesystem(format!(
                "failed to atomically persist '{}': {}",
                dest.display(),
                persist_err.error
            )))
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn watch_desktop(
    root: &Path,
    debounce: Duration,
    echo_guard: Arc<EchoGuard>,
) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
    use notify_debouncer_full::notify::RecursiveMode;
    use notify_debouncer_full::{DebounceEventResult, new_debouncer};

    let (tx, rx) = mpsc::channel::<Vec<RelPath>>(64);
    let tx_events = tx.clone();
    let root_owned = root.to_path_buf();
    let abs_root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| abs_root.clone());

    let mut debouncer = new_debouncer(debounce, None, move |res: DebounceEventResult| {
        let events = match res {
            Ok(events) => events,
            Err(errors) => {
                for err in errors {
                    tracing::warn!(error = %err, "filesystem watcher error");
                }
                return;
            }
        };
        let mut seen = HashSet::new();
        let mut batch = Vec::new();
        for event in events {
            for path in &event.paths {
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_ignored_file_name)
                {
                    continue;
                }
                if let Some(rel) = path_to_rel_path(
                    &root_owned,
                    &[abs_root.as_path()],
                    Some(&canonical_root),
                    path,
                ) {
                    // Anti-delete-loop guard: ignore Remove events from safe local evictions.
                    if echo_guard.is_evicting(&rel) {
                        continue;
                    }
                    // Hash only when an echo entry is active so normal edits stay unlocked and zero-overhead.
                    if echo_guard.has_active_entry(&rel)
                        && let Ok(hash) = sha256_path(path)
                        && echo_guard.should_suppress(&rel, &hash)
                    {
                        continue;
                    }
                    if seen.insert(rel.clone()) {
                        batch.push(rel);
                    }
                }
            }
        }
        if !batch.is_empty() {
            let _ = tx_events.blocking_send(batch);
        }
    })
    .map_err(|err| TgTrunkError::Filesystem(format!("failed to start watcher: {err}")))?;

    debouncer
        .watch(root, RecursiveMode::Recursive)
        .map_err(|err| {
            TgTrunkError::Filesystem(format!("failed to watch '{}': {err}", root.display()))
        })?;

    // Keep the debouncer alive until the receiver is dropped, without requiring an active Tokio runtime.
    std::thread::spawn(move || {
        while !tx.is_closed() {
            std::thread::sleep(Duration::from_millis(250));
        }
        drop(debouncer);
    });

    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rel_path_checks_every_segment_for_current_os() {
        let fs_adapter = LocalFs::new(PathBuf::from("root"), Arc::new(EchoGuard::new()));

        #[cfg(target_os = "windows")]
        {
            for bad in ["dir/CON.txt", "bad:name/a.txt", "trail /a.txt"] {
                let rel = RelPath::parse(bad).expect("valid RelPath");
                assert!(
                    fs_adapter.validate_rel_path(&rel).is_err(),
                    "expected {bad:?} to be rejected on Windows"
                );
            }
            let ok = RelPath::parse("ok/file.zip").expect("valid RelPath");
            assert!(fs_adapter.validate_rel_path(&ok).is_ok());
        }

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            for ok in ["a:b/file.txt", "ok/file.zip"] {
                let rel = RelPath::parse(ok).expect("valid RelPath");
                assert!(
                    fs_adapter.validate_rel_path(&rel).is_ok(),
                    "expected {ok:?} to be accepted on Unix"
                );
            }
        }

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
        {
            let ok = RelPath::parse("ok/file.zip").expect("valid RelPath");
            assert!(matches!(
                fs_adapter.validate_rel_path(&ok),
                Err(TgTrunkError::UnsupportedOs { .. })
            ));
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    #[test]
    fn watcher_ignores_remove_event_for_evicted_path() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("mkdir");
        let rel = RelPath::parse("course.zip").expect("rel");
        fs::write(root.join("course.zip"), b"remote-backed").expect("write");
        let guard = Arc::new(EchoGuard::with_ttl(Duration::from_secs(3)));
        let fs_adapter = LocalFs::new(root.clone(), guard);
        let mut rx = fs_adapter.watch(Duration::from_millis(40)).expect("watch");
        std::thread::sleep(Duration::from_millis(80));
        fs_adapter.evict_file(&rel).expect("evict");
        assert!(!root.join("course.zip").exists());
        assert!(root.is_dir(), "local_root must remain intact");
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        while std::time::Instant::now() < deadline {
            if let Ok(batch) = rx.try_recv() {
                assert!(
                    !batch.iter().any(|p| p == &rel),
                    "watcher must ignore remove event for evicted path, got {batch:?}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
