//! `$0` Windows Cloud Filter API (`cfapi`) virtual mount adapter implementing `VirtualDriveProvider`.

mod context_menu;
mod desktop_ini;

pub use context_menu::build_hkcu_open_menu_entries;
pub use desktop_ini::write_root_desktop_ini;

use std::collections::HashMap;
use std::sync::Arc;
use tgtrunk_model::{HydrationState, NodeId, RelPath, TgTrunkError, VirtualMountEntry};

/// Streams one bounded chunk at `offset` into `dst` (never buffers whole files in RAM).
pub type HydrationCallback =
    Arc<dyn Fn(NodeId, u64, &mut [u8]) -> Result<usize, TgTrunkError> + Send + Sync>;

/// Notified when Explorer cancels an in-flight `FETCH_DATA` request for `node_id`.
pub type CancelCallback = Arc<dyn Fn(NodeId) + Send + Sync>;

/// Policy gate invoked synchronously before Explorer deletes a file placeholder.
pub type DeleteCallback = Arc<dyn Fn(NodeId) -> Result<(), TgTrunkError> + Send + Sync>;

/// Policy gate invoked synchronously before Explorer deletes a nested directory placeholder.
pub type DirDeleteCallback = Arc<dyn Fn(&str) -> Result<(), TgTrunkError> + Send + Sync>;

/// Policy gate invoked synchronously before Explorer renames/moves a file placeholder.
pub type RenameCallback = Arc<dyn Fn(NodeId, &str) -> Result<(), TgTrunkError> + Send + Sync>;

/// Policy gate invoked synchronously before Explorer renames/moves a nested directory placeholder.
pub type DirRenameCallback = Arc<dyn Fn(&str, &str) -> Result<(), TgTrunkError> + Send + Sync>;

/// Classification of a CFAPI `file_blob` so directory placeholders never bypass policy callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceholderBlobKind<'a> {
    FileNode(NodeId),
    ChannelRootDir(&'a str),
    NestedSubdir(&'a str),
    Unknown,
}

/// Cross-OS verdict for CFAPI delete/rename policy checks (unit-testable on every OS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceholderPolicyVerdict {
    Allow,
    DenyAccess,
    DenyUnsupported,
}

/// Classifies a placeholder blob as a file `NodeId`, channel-root directory, nested subdir, or unknown.
pub fn classify_placeholder_blob(blob: &[u8]) -> PlaceholderBlobKind<'_> {
    let Ok(raw) = std::str::from_utf8(blob) else {
        return PlaceholderBlobKind::Unknown;
    };
    if raw.is_empty() {
        return PlaceholderBlobKind::Unknown;
    }
    if let Ok(node_id) = raw.parse::<NodeId>() {
        return PlaceholderBlobKind::FileNode(node_id);
    }
    if raw.contains('/') || raw.contains('\\') {
        PlaceholderBlobKind::NestedSubdir(raw)
    } else {
        PlaceholderBlobKind::ChannelRootDir(raw)
    }
}

/// Evaluates delete policy for both file and directory placeholder blobs (fails closed on subdirs).
pub fn decide_delete_verdict(
    blob: &[u8],
    is_dir: bool,
    on_file: Option<&DeleteCallback>,
    on_dir: Option<&DirDeleteCallback>,
) -> PlaceholderPolicyVerdict {
    match classify_placeholder_blob(blob) {
        PlaceholderBlobKind::FileNode(node_id) => match on_file {
            Some(cb) if cb(node_id).is_err() => PlaceholderPolicyVerdict::DenyAccess,
            _ => PlaceholderPolicyVerdict::Allow,
        },
        PlaceholderBlobKind::ChannelRootDir(_) => PlaceholderPolicyVerdict::DenyAccess,
        PlaceholderBlobKind::NestedSubdir(rel_dir) => match on_dir {
            Some(cb) if cb(rel_dir).is_ok() => PlaceholderPolicyVerdict::Allow,
            _ => PlaceholderPolicyVerdict::DenyAccess,
        },
        PlaceholderBlobKind::Unknown if is_dir => PlaceholderPolicyVerdict::DenyAccess,
        PlaceholderBlobKind::Unknown => PlaceholderPolicyVerdict::Allow,
    }
}

/// Evaluates rename policy for both file and directory placeholder blobs (fails closed on subdirs).
pub fn decide_rename_verdict(
    blob: &[u8],
    is_dir: bool,
    target: &str,
    on_file: Option<&RenameCallback>,
    on_dir: Option<&DirRenameCallback>,
) -> PlaceholderPolicyVerdict {
    match classify_placeholder_blob(blob) {
        PlaceholderBlobKind::FileNode(node_id) => match on_file {
            Some(cb) if cb(node_id, target).is_err() => PlaceholderPolicyVerdict::DenyUnsupported,
            _ => PlaceholderPolicyVerdict::Allow,
        },
        PlaceholderBlobKind::ChannelRootDir(_) => PlaceholderPolicyVerdict::DenyUnsupported,
        PlaceholderBlobKind::NestedSubdir(rel_dir) => match on_dir {
            Some(cb) if cb(rel_dir, target).is_ok() => PlaceholderPolicyVerdict::Allow,
            _ => PlaceholderPolicyVerdict::DenyUnsupported,
        },
        PlaceholderBlobKind::Unknown if is_dir => PlaceholderPolicyVerdict::DenyUnsupported,
        PlaceholderBlobKind::Unknown => PlaceholderPolicyVerdict::Allow,
    }
}

/// Snapshot of one published placeholder used to skip unchanged entries and avoid `Box::leak`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedEntryMeta {
    pub mount_rel_path: RelPath,
    pub size_bytes: u64,
    pub modified_at: i64,
    pub is_dir: bool,
    pub hydration_state: HydrationState,
}

/// On-disk NTFS placeholder classification used as race-free echo-suppression ground truth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceholderDiskState {
    Missing,
    RegularFile,
    PlaceholderInSync,
    PlaceholderDirty,
}

impl From<&VirtualMountEntry> for PublishedEntryMeta {
    fn from(entry: &VirtualMountEntry) -> Self {
        Self {
            mount_rel_path: entry.mount_rel_path.clone(),
            size_bytes: entry.size_bytes,
            modified_at: entry.modified_at,
            is_dir: entry.is_dir,
            hydration_state: entry.hydration_state,
        }
    }
}

/// In-memory index of placeholders already materialized under `mount_root`.
#[derive(Debug, Default)]
pub struct PublishedIndex {
    entries: HashMap<NodeId, PublishedEntryMeta>,
}

impl PublishedIndex {
    pub fn record(&mut self, entry: &VirtualMountEntry) {
        self.entries
            .insert(entry.node_id, PublishedEntryMeta::from(entry));
    }

    pub fn get(&self, node_id: &NodeId) -> Option<&PublishedEntryMeta> {
        self.entries.get(node_id)
    }

    pub fn remove(&mut self, node_id: &NodeId) {
        self.entries.remove(node_id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Result of diffing desired mount entries against [`PublishedIndex`].
#[derive(Debug, Default)]
pub struct PublishedDiff<'a> {
    pub to_create: Vec<&'a VirtualMountEntry>,
    pub to_update: Vec<&'a VirtualMountEntry>,
}

/// Splits incoming mount entries into creates vs in-place updates; identical nodes are skipped.
pub fn diff_published_entries<'a>(
    index: &PublishedIndex,
    entries: &'a [VirtualMountEntry],
) -> PublishedDiff<'a> {
    let mut diff = PublishedDiff::default();
    for entry in entries {
        match index.get(&entry.node_id) {
            None => diff.to_create.push(entry),
            Some(prev) if *prev != PublishedEntryMeta::from(entry) => diff.to_update.push(entry),
            Some(_) => {}
        }
    }
    diff
}

#[cfg(target_os = "windows")]
mod imp {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use async_trait::async_trait;
    use cloud_filter::error::{CResult, CloudErrorKind};
    use cloud_filter::filter::{Request, SyncFilter, info, ticket};
    use cloud_filter::metadata::Metadata;
    use cloud_filter::placeholder::{ConvertOptions, OpenOptions, UpdateOptions};
    use cloud_filter::placeholder_file::{BatchCreate, PlaceholderFile};
    use cloud_filter::root::{
        Connection, HydrationPolicy, HydrationType, PopulationType, ProtectionMode, SecurityId,
        Session, SyncRootId, SyncRootIdBuilder, SyncRootInfo,
    };
    use cloud_filter::utility::WriteAt;
    use tgtrunk_model::{
        HydrationState, MOUNT_MARKER_FILE, MountRootConfig, NodeId, TgTrunkError,
        VirtualDriveProvider, VirtualMountEntry,
    };

    const PROVIDER_NAME: &str = "TgTrunk";
    const ACCOUNT_NAME: &str = "default";
    // CFAPI requires 4 KiB alignment for non-EOF offsets; 256 KiB chunks cut kernel round-trips 64x.
    const CFAPI_ALIGN_BYTES: u64 = 4096;
    const CFAPI_CHUNK_BYTES: usize = 256 * 1024;
    const PROGRESS_HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(8);

    use super::{
        CancelCallback, DeleteCallback, DirDeleteCallback, DirRenameCallback, HydrationCallback,
        PlaceholderPolicyVerdict, RenameCallback, decide_delete_verdict, decide_rename_verdict,
    };

    struct CfSyncFilter {
        fetch: Option<HydrationCallback>,
        cancel: Option<CancelCallback>,
        delete: Option<DeleteCallback>,
        dir_delete: Option<DirDeleteCallback>,
        rename: Option<RenameCallback>,
        dir_rename: Option<DirRenameCallback>,
    }

    impl SyncFilter for CfSyncFilter {
        fn fetch_data(
            &self,
            request: Request,
            ticket: ticket::FetchData,
            info: info::FetchData,
        ) -> CResult<()> {
            let Some(fetch) = &self.fetch else {
                return Err(CloudErrorKind::NotSupported);
            };
            let node_id =
                parse_node_blob(request.file_blob()).ok_or(CloudErrorKind::InvalidRequest)?;
            let total = request.file_size();
            if total == 0 {
                return Ok(());
            }
            let range = info.required_file_range();
            let end = range.end.min(total);
            let mut offset = (range.start / CFAPI_ALIGN_BYTES) * CFAPI_ALIGN_BYTES;
            let mut buf = vec![0_u8; CFAPI_CHUNK_BYTES];
            while offset < end {
                let want = usize::try_from((total - offset).min(CFAPI_CHUNK_BYTES as u64))
                    .unwrap_or(CFAPI_CHUNK_BYTES);
                // Periodic CfReportProviderProgress resets CFAPI's 60-second FETCH_DATA callback timeout.
                let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
                let fetch_res = std::thread::scope(|scope| {
                    let ticket_ref = &ticket;
                    let completed = offset.min(total);
                    let hb = scope.spawn(move || {
                        loop {
                            match stop_rx.recv_timeout(PROGRESS_HEARTBEAT_INTERVAL) {
                                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                    break;
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                    let _ = ticket_ref.report_progress(total, completed);
                                }
                            }
                        }
                    });
                    let res = fetch(node_id, offset, &mut buf[..want]);
                    let _ = stop_tx.send(());
                    let _ = hb.join();
                    res
                });
                let n = fetch_res.map_err(map_hydration_err)?.min(want);
                if n == 0 {
                    break;
                }
                ticket
                    .write_at(&buf[..n], offset)
                    .map_err(|_| CloudErrorKind::Unsuccessful)?;
                offset = offset.saturating_add(n as u64);
                let _ = ticket.report_progress(total, offset.min(total));
            }
            Ok(())
        }

        fn cancel_fetch_data(&self, request: Request, _info: info::CancelFetchData) {
            if let (Some(cancel), Some(node_id)) =
                (&self.cancel, parse_node_blob(request.file_blob()))
            {
                cancel(node_id);
            }
        }

        fn dehydrate(
            &self,
            _request: Request,
            ticket: ticket::Dehydrate,
            _info: info::Dehydrate,
        ) -> CResult<()> {
            ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
        }

        fn delete(
            &self,
            request: Request,
            ticket: ticket::Delete,
            info: info::Delete,
        ) -> CResult<()> {
            if decide_delete_verdict(
                request.file_blob(),
                info.is_directory(),
                self.delete.as_ref(),
                self.dir_delete.as_ref(),
            ) != PlaceholderPolicyVerdict::Allow
            {
                // Return Err without ticket.pass() so cloud-filter sends AckDelete(AccessDenied).
                return Err(CloudErrorKind::AccessDenied);
            }
            ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
        }

        fn rename(
            &self,
            request: Request,
            ticket: ticket::Rename,
            info: info::Rename,
        ) -> CResult<()> {
            let target_path = info.target_path();
            let target = target_path.to_string_lossy();
            if decide_rename_verdict(
                request.file_blob(),
                info.is_directory(),
                &target,
                self.rename.as_ref(),
                self.dir_rename.as_ref(),
            ) != PlaceholderPolicyVerdict::Allow
            {
                return Err(CloudErrorKind::NotSupported);
            }
            ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "used directly in Result::map_err callbacks"
    )]
    fn map_hydration_err(err: TgTrunkError) -> CloudErrorKind {
        match err {
            TgTrunkError::NotFound(_) => CloudErrorKind::InvalidRequest,
            TgTrunkError::UnsupportedOs { .. } => CloudErrorKind::NotSupported,
            _ => CloudErrorKind::NetworkUnavailable,
        }
    }

    struct ProviderState {
        mount_root: PathBuf,
        sync_root_id: SyncRootId,
        connection: Option<Connection<CfSyncFilter>>,
        published: super::PublishedIndex,
        converted_dirs: std::collections::HashSet<PathBuf>,
    }

    /// Windows Cloud Filter (`cfapi`) provider keeping Sync Root registered across daemon restarts.
    pub struct WindowsCfapiProvider {
        state: Mutex<Option<ProviderState>>,
        fetch: Option<HydrationCallback>,
        cancel: Option<CancelCallback>,
        delete: Option<DeleteCallback>,
        dir_delete: Option<DirDeleteCallback>,
        rename: Option<RenameCallback>,
        dir_rename: Option<DirRenameCallback>,
        provider_suffix: String,
    }

    impl WindowsCfapiProvider {
        pub fn new() -> Self {
            Self {
                state: Mutex::new(None),
                fetch: None,
                cancel: None,
                delete: None,
                dir_delete: None,
                rename: None,
                dir_rename: None,
                provider_suffix: ACCOUNT_NAME.to_owned(),
            }
        }

        /// Scopes the Windows Sync Root account ID (used by isolated temp-dir smoke tests).
        pub fn with_account_name(mut self, account_name: impl Into<String>) -> Self {
            self.provider_suffix = account_name.into();
            self
        }

        /// Attaches a bounded-chunk hydration callback invoked when Explorer reads a placeholder.
        pub fn with_hydration_callback(mut self, fetch: HydrationCallback) -> Self {
            self.fetch = Some(fetch);
            self
        }

        /// Attaches a cancel callback invoked when Explorer aborts an active `FETCH_DATA` request.
        pub fn with_cancel_callback(mut self, cancel: CancelCallback) -> Self {
            self.cancel = Some(cancel);
            self
        }

        /// Attaches a policy gate invoked on file placeholder delete (`KeepRemote` / `Mirror`).
        pub fn with_delete_callback(mut self, delete: DeleteCallback) -> Self {
            self.delete = Some(delete);
            self
        }

        /// Attaches a policy gate invoked on nested directory placeholder delete.
        pub fn with_dir_delete_callback(mut self, dir_delete: DirDeleteCallback) -> Self {
            self.dir_delete = Some(dir_delete);
            self
        }

        /// Attaches a policy gate invoked on file placeholder rename/move.
        pub fn with_rename_callback(mut self, rename: RenameCallback) -> Self {
            self.rename = Some(rename);
            self
        }

        /// Attaches a policy gate invoked on nested directory placeholder rename/move.
        pub fn with_dir_rename_callback(mut self, dir_rename: DirRenameCallback) -> Self {
            self.dir_rename = Some(dir_rename);
            self
        }

        /// Converts a newly created regular file under `mount_root` into an in-sync placeholder.
        pub fn convert_file_to_placeholder(
            &self,
            full_path: &Path,
            node_id: NodeId,
        ) -> Result<(), TgTrunkError> {
            let mut ph = OpenOptions::new()
                .write_access()
                .exclusive()
                .open(full_path)
                .map_err(win_err)?;
            ph.convert_to_placeholder(
                ConvertOptions::default()
                    .mark_in_sync()
                    .blob(node_id.to_string().into_bytes()),
                None,
            )
            .map_err(win_err)?;
            Ok(())
        }

        /// Marks an edited placeholder back in sync after write-back upload commits.
        pub fn mark_placeholder_in_sync(&self, full_path: &Path) -> Result<(), TgTrunkError> {
            let mut ph = OpenOptions::new()
                .write_access()
                .exclusive()
                .open(full_path)
                .map_err(win_err)?;
            ph.mark_in_sync(true, None).map_err(win_err)?;
            Ok(())
        }

        /// Seeds `PublishedIndex` on cold restart from on-disk placeholders to bound `Box::leak`
        /// and prevent overwriting `DirtyLocal` or `PinnedOffline` state.
        pub fn seed_published_index(
            &self,
            entries: &[VirtualMountEntry],
        ) -> Result<usize, TgTrunkError> {
            let mount_root = {
                let guard = self.state.lock().map_err(|_| {
                    TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned())
                })?;
                let st = guard.as_ref().ok_or_else(|| {
                    TgTrunkError::InvalidState("sync root not registered".to_owned())
                })?;
                st.mount_root.clone()
            };
            let mut seeded = Vec::new();
            for entry in entries {
                let (parent_dir, leaf) = split_parent_and_leaf(&mount_root, entry)?;
                let full_path = parent_dir.join(leaf);
                match inspect_placeholder_state(&full_path) {
                    Ok(
                        super::PlaceholderDiskState::PlaceholderInSync
                        | super::PlaceholderDiskState::PlaceholderDirty,
                    ) => {
                        seeded.push(entry.clone());
                    }
                    Ok(
                        super::PlaceholderDiskState::Missing
                        | super::PlaceholderDiskState::RegularFile,
                    )
                    | Err(_) => {}
                }
            }
            let count = seeded.len();
            let mut guard = self
                .state
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned()))?;
            if let Some(st) = guard.as_mut() {
                for entry in &seeded {
                    st.published.record(entry);
                }
            }
            Ok(count)
        }

        fn build_sync_root_id(&self) -> Result<SyncRootId, TgTrunkError> {
            let sid = SecurityId::current_user().map_err(win_err)?;
            Ok(SyncRootIdBuilder::new(PROVIDER_NAME)
                .user_security_id(sid)
                .account_name(&self.provider_suffix)
                .build())
        }
    }

    impl Default for WindowsCfapiProvider {
        fn default() -> Self {
            Self::new()
        }
    }

    fn ensure_owned_dir(root: &Path) -> Result<(), TgTrunkError> {
        let marker = root.join(MOUNT_MARKER_FILE);
        if !root.exists() {
            fs::create_dir_all(root).map_err(|e| TgTrunkError::Filesystem(e.to_string()))?;
            return fs::write(&marker, b"tgtrunk-mount\n")
                .map_err(|e| TgTrunkError::Filesystem(e.to_string()));
        }
        if !root.is_dir() {
            return Err(TgTrunkError::InvalidState(format!(
                "mount root '{}' exists but is not a directory",
                root.display()
            )));
        }
        if marker.is_file() {
            return Ok(());
        }
        if marker.exists() {
            return Err(TgTrunkError::InvalidState(format!(
                "ownership marker '{}' is not a regular file",
                marker.display()
            )));
        }
        let is_empty = fs::read_dir(root)
            .map_err(|e| TgTrunkError::Filesystem(e.to_string()))?
            .next()
            .is_none();
        if !is_empty {
            return Err(TgTrunkError::InvalidState(format!(
                "refusing to mount over non-empty directory '{}' lacking {MOUNT_MARKER_FILE}",
                root.display()
            )));
        }
        fs::write(&marker, b"tgtrunk-mount\n").map_err(|e| TgTrunkError::Filesystem(e.to_string()))
    }

    fn parse_node_blob(blob: &[u8]) -> Option<NodeId> {
        let raw = std::str::from_utf8(blob).ok()?;
        raw.parse::<NodeId>().ok()
    }

    fn is_not_found_win_err(err: &impl std::fmt::Display) -> bool {
        let lower = err.to_string().to_ascii_lowercase();
        lower.contains("0x80070490") || lower.contains("element not found")
    }

    fn win_err(err: impl std::fmt::Display) -> TgTrunkError {
        TgTrunkError::Filesystem(format!("windows cfapi error: {err}"))
    }

    /// Reads NTFS placeholder + `IN_SYNC` state directly from the Cloud Filter kernel driver.
    pub fn inspect_placeholder_state(
        full_path: &Path,
    ) -> Result<super::PlaceholderDiskState, TgTrunkError> {
        if !full_path.exists() {
            return Ok(super::PlaceholderDiskState::Missing);
        }
        let ph = OpenOptions::new()
            .open(full_path)
            .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
        match ph.info() {
            Ok(Some(info)) if info.is_in_sync() => {
                Ok(super::PlaceholderDiskState::PlaceholderInSync)
            }
            Ok(Some(_)) => Ok(super::PlaceholderDiskState::PlaceholderDirty),
            Ok(None) => Ok(super::PlaceholderDiskState::RegularFile),
            Err(err) => Err(win_err(err)),
        }
    }

    fn split_parent_and_leaf(
        mount_root: &Path,
        entry: &VirtualMountEntry,
    ) -> Result<(PathBuf, String), TgTrunkError> {
        let rel = entry.mount_rel_path.as_str();
        let (parent_rel, leaf) = match rel.rsplit_once('/') {
            Some((p, l)) => (Some(p), l),
            None => (None, rel),
        };
        let parent_dir = match parent_rel {
            Some(p) => mount_root.join(p.replace('/', "\\")),
            None => mount_root.to_path_buf(),
        };
        Ok((parent_dir, leaf.to_owned()))
    }

    fn to_placeholder(entry: &VirtualMountEntry, leaf_name: &str) -> PlaceholderFile {
        let meta = if entry.is_dir {
            Metadata::directory()
        } else {
            Metadata::file().size(entry.size_bytes)
        };
        // Win32 CfCreatePlaceholders requires parent directory + single leaf name (no path separators).
        let mut ph = PlaceholderFile::new(leaf_name)
            .metadata(meta)
            .mark_in_sync()
            .blob(entry.node_id.to_string().into_bytes());
        if !entry.is_dir && entry.hydration_state == HydrationState::PinnedOffline {
            ph = ph.block_dehydration();
        }
        ph
    }

    fn ensure_parent_dirs(
        mount_root: &Path,
        rel_path: &str,
        converted_dirs: &mut std::collections::HashSet<PathBuf>,
    ) -> Result<(), TgTrunkError> {
        let Some((parent, _)) = rel_path.rsplit_once('/') else {
            return Ok(());
        };
        if parent.is_empty() {
            return Ok(());
        }
        // Convert each child directory under mount_root (never mount_root itself) to an in-sync placeholder dir.
        let mut current = mount_root.to_path_buf();
        for segment in parent.split('/').filter(|s| !s.is_empty()) {
            current.push(segment);
            if !current.exists() {
                fs::create_dir(&current)
                    .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
            }
            if converted_dirs.contains(&current) {
                continue;
            }
            let blob = current
                .strip_prefix(mount_root)
                .unwrap_or(&current)
                .to_string_lossy()
                .replace('\\', "/");
            if let Ok(mut ph) = OpenOptions::new().write_access().exclusive().open(&current)
                && matches!(ph.info(), Ok(None))
                && let Err(err) = ph.convert_to_placeholder(
                    ConvertOptions::default()
                        .mark_in_sync()
                        .blob(blob.into_bytes()),
                    None,
                )
            {
                tracing::warn!(
                    "failed converting directory '{}' to CFAPI placeholder: {err}",
                    current.display()
                );
            }
            converted_dirs.insert(current.clone());
        }
        Ok(())
    }

    fn update_placeholder_in_place(
        mount_root: &Path,
        entry: &VirtualMountEntry,
    ) -> Result<bool, TgTrunkError> {
        let (parent_dir, leaf) = split_parent_and_leaf(mount_root, entry)?;
        let full_path = parent_dir.join(leaf);
        if !full_path.exists() {
            return Ok(false);
        }
        let meta = if entry.is_dir {
            Metadata::directory()
        } else {
            Metadata::file().size(entry.size_bytes)
        };
        let blob = entry.node_id.to_string();
        // Borrow blob slice via UpdateOptions to avoid cloud-filter 0.0.6 PlaceholderFile::blob() Box::leak.
        let mut ph = OpenOptions::new()
            .write_access()
            .exclusive()
            .open(&full_path)
            .map_err(win_err)?;
        ph.update(
            UpdateOptions::default()
                .metadata(meta)
                .mark_in_sync()
                .blob(blob.as_bytes()),
            None,
        )
        .map_err(win_err)?;
        Ok(true)
    }

    #[async_trait]
    impl VirtualDriveProvider for WindowsCfapiProvider {
        async fn register_root(&self, cfg: &MountRootConfig) -> Result<(), TgTrunkError> {
            ensure_owned_dir(&cfg.mount_root)?;
            let sync_root_id = self.build_sync_root_id()?;
            if !sync_root_id.is_registered().map_err(win_err)? {
                let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("tgtrunk.exe"));
                let icon = format!("{},0", exe.display());
                let info = SyncRootInfo::default()
                    .with_display_name(&cfg.display_name)
                    .with_icon(icon)
                    .with_version(env!("CARGO_PKG_VERSION"))
                    .with_path(&cfg.mount_root)
                    .map_err(win_err)?
                    .with_allow_pinning(true)
                    .with_hydration_type(HydrationType::Full)
                    .with_hydration_policy(HydrationPolicy::AutoDehydrationAllowed)
                    .with_population_type(PopulationType::AlwaysFull)
                    .with_protection_mode(ProtectionMode::Personal);
                sync_root_id.register(info).map_err(win_err)?;
            }

            let filter = CfSyncFilter {
                fetch: self.fetch.clone(),
                cancel: self.cancel.clone(),
                delete: self.delete.clone(),
                dir_delete: self.dir_delete.clone(),
                rename: self.rename.clone(),
                dir_rename: self.dir_rename.clone(),
            };
            let connection = Session::new()
                .block_implicit_hydration()
                .connect(&cfg.mount_root, filter)
                .map_err(win_err)?;

            let mut guard = self
                .state
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned()))?;
            *guard = Some(ProviderState {
                mount_root: cfg.mount_root.clone(),
                sync_root_id,
                connection: Some(connection),
                published: super::PublishedIndex::default(),
                converted_dirs: std::collections::HashSet::new(),
            });
            Ok(())
        }

        async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError> {
            // Drop `Connection` only — never unregister the Sync Root or delete pinned files.
            let mut guard = self
                .state
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned()))?;
            if let Some(state) = guard.as_mut() {
                state.connection.take();
            }
            Ok(())
        }

        async fn unregister_root(&self) -> Result<(), TgTrunkError> {
            let sync_root_id = {
                let mut guard = self.state.lock().map_err(|_| {
                    TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned())
                })?;
                match guard.take() {
                    Some(mut st) => {
                        st.connection.take();
                        st.sync_root_id
                    }
                    None => self.build_sync_root_id()?,
                }
            };
            // Always call Unregister directly so a false is_registered() check cannot silently no-op.
            match sync_root_id.unregister() {
                Ok(()) => Ok(()),
                Err(err) if is_not_found_win_err(&err) => Ok(()),
                Err(err) => Err(win_err(err)),
            }
        }

        async fn publish_entries(&self, entries: &[VirtualMountEntry]) -> Result<(), TgTrunkError> {
            if entries.is_empty() {
                return Ok(());
            }
            let (mount_root, diff_create, diff_update, mut converted_dirs) = {
                let guard = self.state.lock().map_err(|_| {
                    TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned())
                })?;
                let st = guard.as_ref().ok_or_else(|| {
                    TgTrunkError::InvalidState("sync root not registered".to_owned())
                })?;
                let diff = super::diff_published_entries(&st.published, entries);
                (
                    st.mount_root.clone(),
                    diff.to_create.into_iter().cloned().collect::<Vec<_>>(),
                    diff.to_update.into_iter().cloned().collect::<Vec<_>>(),
                    st.converted_dirs.clone(),
                )
            };
            if diff_create.is_empty() && diff_update.is_empty() {
                return Ok(());
            }
            let mut recorded = Vec::with_capacity(diff_create.len() + diff_update.len());
            let mut by_parent: std::collections::BTreeMap<PathBuf, Vec<PlaceholderFile>> =
                std::collections::BTreeMap::new();
            for entry in diff_create {
                ensure_parent_dirs(
                    &mount_root,
                    entry.mount_rel_path.as_str(),
                    &mut converted_dirs,
                )?;
                let (parent_dir, leaf) = split_parent_and_leaf(&mount_root, &entry)?;
                by_parent
                    .entry(parent_dir)
                    .or_default()
                    .push(to_placeholder(&entry, &leaf));
                recorded.push(entry);
            }
            for entry in diff_update {
                ensure_parent_dirs(
                    &mount_root,
                    entry.mount_rel_path.as_str(),
                    &mut converted_dirs,
                )?;
                if !update_placeholder_in_place(&mount_root, &entry)? {
                    let (parent_dir, leaf) = split_parent_and_leaf(&mount_root, &entry)?;
                    by_parent
                        .entry(parent_dir)
                        .or_default()
                        .push(to_placeholder(&entry, &leaf));
                }
                recorded.push(entry);
            }
            for (parent_dir, mut placeholders) in by_parent {
                placeholders
                    .as_mut_slice()
                    .create(&parent_dir)
                    .map_err(win_err)?;
            }
            let mut guard = self
                .state
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned()))?;
            if let Some(st) = guard.as_mut() {
                st.converted_dirs = converted_dirs;
                for entry in &recorded {
                    st.published.record(entry);
                }
            }
            Ok(())
        }

        async fn report_hydration_progress(
            &self,
            _node_id: NodeId,
            _done: u64,
            _total: u64,
        ) -> Result<(), TgTrunkError> {
            Ok(())
        }

        async fn notify_entry_changed(
            &self,
            entry: &VirtualMountEntry,
        ) -> Result<(), TgTrunkError> {
            let (mount_root, already_published, mut converted_dirs) = {
                let guard = self.state.lock().map_err(|_| {
                    TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned())
                })?;
                let st = guard.as_ref().ok_or_else(|| {
                    TgTrunkError::InvalidState("sync root not registered".to_owned())
                })?;
                (
                    st.mount_root.clone(),
                    st.published.get(&entry.node_id).is_some(),
                    st.converted_dirs.clone(),
                )
            };
            ensure_parent_dirs(
                &mount_root,
                entry.mount_rel_path.as_str(),
                &mut converted_dirs,
            )?;
            let updated = already_published && update_placeholder_in_place(&mount_root, entry)?;
            if !updated {
                let (parent_dir, leaf) = split_parent_and_leaf(&mount_root, entry)?;
                let mut placeholder = [to_placeholder(entry, &leaf).overwrite()];
                placeholder
                    .as_mut_slice()
                    .create(&parent_dir)
                    .map_err(win_err)?;
            }
            let mut guard = self
                .state
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned()))?;
            if let Some(st) = guard.as_mut() {
                st.converted_dirs = converted_dirs;
                st.published.record(entry);
            }
            Ok(())
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use async_trait::async_trait;
    use tgtrunk_model::{
        MountRootConfig, NodeId, TgTrunkError, VirtualDriveProvider, VirtualMountEntry,
    };

    /// Stub on non-Windows targets; Windows `cfapi` activates strictly on `target_os = "windows"`.
    #[derive(Debug, Default)]
    pub struct WindowsCfapiProvider;

    impl WindowsCfapiProvider {
        pub fn new() -> Self {
            Self
        }
    }

    fn unsupported() -> TgTrunkError {
        TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "Windows Cloud Filter mount",
        }
    }

    #[async_trait]
    impl VirtualDriveProvider for WindowsCfapiProvider {
        async fn register_root(&self, _cfg: &MountRootConfig) -> Result<(), TgTrunkError> {
            Err(unsupported())
        }
        async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError> {
            Err(unsupported())
        }
        async fn unregister_root(&self) -> Result<(), TgTrunkError> {
            Err(unsupported())
        }
        async fn publish_entries(
            &self,
            _entries: &[VirtualMountEntry],
        ) -> Result<(), TgTrunkError> {
            Err(unsupported())
        }
        async fn report_hydration_progress(
            &self,
            _node_id: NodeId,
            _done: u64,
            _total: u64,
        ) -> Result<(), TgTrunkError> {
            Err(unsupported())
        }
        async fn notify_entry_changed(
            &self,
            _entry: &VirtualMountEntry,
        ) -> Result<(), TgTrunkError> {
            Err(unsupported())
        }
    }
}

pub use imp::WindowsCfapiProvider;
#[cfg(target_os = "windows")]
pub use imp::inspect_placeholder_state;
