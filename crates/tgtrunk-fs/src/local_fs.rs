use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use tempfile::Builder;
use tgtrunk_model::{FileSystem, LocalScanEntry, RelPath, ScanResult, Sha256Hex, TgTrunkError};
use tokio::sync::mpsc;
use walkdir::WalkDir;

use crate::echo_guard::EchoGuard;
use crate::hash::{HASH_BUFFER_BYTES, sha256_path};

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

fn is_ignored_file_name(name: &str) -> bool {
    name.ends_with(".tgtrunk-part") || matches!(name, ".DS_Store" | "desktop.ini" | "Thumbs.db")
}

fn path_to_rel_path(root: &Path, path: &Path) -> Option<RelPath> {
    let stripped = path.strip_prefix(root).ok()?;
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

fn stream_copy_file(src: &Path, dst: &mut File) -> Result<(), TgTrunkError> {
    let mut reader =
        File::open(src).map_err(|err| fs_err("failed to open staged file", src, err))?;
    let mut buffer = vec![0u8; HASH_BUFFER_BYTES];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|err| fs_err("failed to read staged file", src, err))?;
        if read == 0 {
            break;
        }
        dst.write_all(&buffer[..read])
            .map_err(|err| TgTrunkError::Filesystem(format!("failed to write temp file: {err}")))?;
    }
    dst.flush()
        .map_err(|err| TgTrunkError::Filesystem(format!("failed to flush temp file: {err}")))?;
    Ok(())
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

            if entry.file_type().is_symlink() {
                result.skipped_symlinks.push(rel_path_buf);
                if entry.file_type().is_dir() {
                    iter.skip_current_dir();
                }
                continue;
            }

            if is_ignored_file_name(&file_name) {
                result.ignored_paths.push(rel_path_buf);
                if entry.file_type().is_dir() {
                    iter.skip_current_dir();
                }
                continue;
            }

            let Some(rel_path) = path_to_rel_path(&self.root, path) else {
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

    fn commit_staged_file(
        &self,
        staged_path: &Path,
        dest_rel: &RelPath,
        expected_sha256: &Sha256Hex,
    ) -> Result<(), TgTrunkError> {
        // Verify staged content before touching the destination so a corrupt download never clobbers local data.
        let actual = sha256_path(staged_path)?;
        if &actual != expected_sha256 {
            return Err(TgTrunkError::HashMismatch {
                rel_path: dest_rel.to_string(),
                expected: expected_sha256.to_string(),
                actual: actual.to_string(),
            });
        }

        let dest = self.absolute_path(dest_rel);
        let parent = dest.parent().ok_or_else(|| {
            TgTrunkError::Filesystem(format!("destination '{}' has no parent", dest.display()))
        })?;
        fs::create_dir_all(parent)
            .map_err(|err| fs_err("failed to create parent directory", parent, err))?;

        self.echo_guard
            .mark_in_flight(dest_rel, expected_sha256.clone());

        let mut temp = Builder::new()
            .prefix(".tgtrunk-")
            .suffix(".tgtrunk-part")
            .tempfile_in(parent)
            .map_err(|err| fs_err("failed to create temp file in", parent, err))?;

        if let Err(err) = stream_copy_file(staged_path, temp.as_file_mut()) {
            self.echo_guard.cancel(dest_rel);
            return Err(err);
        }

        match temp.persist(&dest) {
            Ok(_) => {
                self.echo_guard.finish(dest_rel);
                Ok(())
            }
            Err(persist_err) => {
                // Fallback for cross-device / special mount setups where persist cannot rename directly.
                if let Err(copy_err) = fs::copy(staged_path, &dest) {
                    self.echo_guard.cancel(dest_rel);
                    return Err(TgTrunkError::Filesystem(format!(
                        "failed to persist '{}' ({}); fallback copy also failed ({copy_err})",
                        dest.display(),
                        persist_err.error
                    )));
                }
                let copied_hash = match sha256_path(&dest) {
                    Ok(h) => h,
                    Err(err) => {
                        self.echo_guard.cancel(dest_rel);
                        return Err(err);
                    }
                };
                if &copied_hash != expected_sha256 {
                    self.echo_guard.cancel(dest_rel);
                    return Err(TgTrunkError::HashMismatch {
                        rel_path: dest_rel.to_string(),
                        expected: expected_sha256.to_string(),
                        actual: copied_hash.to_string(),
                    });
                }
                self.echo_guard.finish(dest_rel);
                Ok(())
            }
        }
    }

    fn watch(&self, debounce: Duration) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            watch_desktop(&self.root, debounce)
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

    fn absolute_path(&self, rel_path: &RelPath) -> PathBuf {
        let mut out = self.root.clone();
        for segment in rel_path.segments() {
            out.push(segment);
        }
        out
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn watch_desktop(
    root: &Path,
    debounce: Duration,
) -> Result<mpsc::Receiver<Vec<RelPath>>, TgTrunkError> {
    use notify_debouncer_full::notify::RecursiveMode;
    use notify_debouncer_full::{DebounceEventResult, new_debouncer};

    let (tx, rx) = mpsc::channel::<Vec<RelPath>>(64);
    let tx_events = tx.clone();
    let root_owned = root.to_path_buf();

    let mut debouncer = new_debouncer(debounce, None, move |res: DebounceEventResult| {
        let Ok(events) = res else {
            return;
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
                if let Some(rel) = path_to_rel_path(&root_owned, path)
                    && seen.insert(rel.clone())
                {
                    batch.push(rel);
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
