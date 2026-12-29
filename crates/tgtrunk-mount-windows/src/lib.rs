//! `$0` Windows Cloud Filter API (`cfapi`) virtual mount adapter implementing `VirtualDriveProvider`.

mod context_menu;
mod desktop_ini;

pub use context_menu::build_hkcu_open_menu_entries;
pub use desktop_ini::write_root_desktop_ini;

#[cfg(target_os = "windows")]
mod imp {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use cloud_filter::error::{CResult, CloudErrorKind};
    use cloud_filter::filter::{Request, SyncFilter, info, ticket};
    use cloud_filter::metadata::Metadata;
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
    const CFAPI_CHUNK_BYTES: usize = 4096;

    /// Streams one bounded chunk at `offset` into `dst` (never buffers whole files in RAM).
    pub type HydrationCallback =
        Arc<dyn Fn(NodeId, u64, &mut [u8]) -> Result<usize, TgTrunkError> + Send + Sync>;

    struct CfSyncFilter {
        fetch: Option<HydrationCallback>,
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
            let range = info.required_file_range();
            let end = range.end.min(total);
            // CFAPI requires 4 KiB-aligned writes unless the chunk ends at EOF.
            let mut offset = (range.start / CFAPI_CHUNK_BYTES as u64) * CFAPI_CHUNK_BYTES as u64;
            let mut buf = [0_u8; CFAPI_CHUNK_BYTES];
            while offset < end {
                let want = usize::try_from((total - offset).min(CFAPI_CHUNK_BYTES as u64))
                    .unwrap_or(CFAPI_CHUNK_BYTES);
                let n = fetch(node_id, offset, &mut buf[..want]).map_err(map_hydration_err)?;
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
            _request: Request,
            ticket: ticket::Delete,
            _info: info::Delete,
        ) -> CResult<()> {
            ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
        }

        fn rename(
            &self,
            _request: Request,
            ticket: ticket::Rename,
            _info: info::Rename,
        ) -> CResult<()> {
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
    }

    /// Windows Cloud Filter (`cfapi`) provider keeping Sync Root registered across daemon restarts.
    pub struct WindowsCfapiProvider {
        state: Mutex<Option<ProviderState>>,
        fetch: Option<HydrationCallback>,
        provider_suffix: String,
    }

    impl WindowsCfapiProvider {
        pub fn new() -> Self {
            Self {
                state: Mutex::new(None),
                fetch: None,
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

    fn win_err(err: impl std::fmt::Display) -> TgTrunkError {
        TgTrunkError::Filesystem(format!("windows cfapi error: {err}"))
    }

    fn to_placeholder(entry: &VirtualMountEntry) -> PlaceholderFile {
        let meta = if entry.is_dir {
            Metadata::directory()
        } else {
            Metadata::file().size(entry.size_bytes)
        };
        let mut ph = PlaceholderFile::new(entry.mount_rel_path.as_str())
            .metadata(meta)
            .mark_in_sync()
            .blob(entry.node_id.to_string().into_bytes());
        if !entry.is_dir && entry.hydration_state == HydrationState::PinnedOffline {
            ph = ph.block_dehydration();
        }
        ph
    }

    fn ensure_parent_dirs(mount_root: &Path, rel_path: &str) -> Result<(), TgTrunkError> {
        if let Some(parent) = Path::new(rel_path).parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(mount_root.join(parent))
                .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
        }
        Ok(())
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
                guard.take().map(|mut st| {
                    st.connection.take();
                    st.sync_root_id
                })
            };
            if let Some(id) = sync_root_id
                && id.is_registered().map_err(win_err)?
            {
                id.unregister().map_err(win_err)?;
            }
            Ok(())
        }

        async fn publish_entries(&self, entries: &[VirtualMountEntry]) -> Result<(), TgTrunkError> {
            let mount_root = {
                let guard = self.state.lock().map_err(|_| {
                    TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned())
                })?;
                guard
                    .as_ref()
                    .ok_or_else(|| {
                        TgTrunkError::InvalidState("sync root not registered".to_owned())
                    })?
                    .mount_root
                    .clone()
            };
            if entries.is_empty() {
                return Ok(());
            }
            for entry in entries {
                ensure_parent_dirs(&mount_root, entry.mount_rel_path.as_str())?;
            }
            let mut placeholders: Vec<PlaceholderFile> =
                entries.iter().map(to_placeholder).collect();
            placeholders
                .as_mut_slice()
                .create(&mount_root)
                .map_err(win_err)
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
            let mount_root = {
                let guard = self.state.lock().map_err(|_| {
                    TgTrunkError::InvalidState("cfapi state lock poisoned".to_owned())
                })?;
                guard
                    .as_ref()
                    .ok_or_else(|| {
                        TgTrunkError::InvalidState("sync root not registered".to_owned())
                    })?
                    .mount_root
                    .clone()
            };
            ensure_parent_dirs(&mount_root, entry.mount_rel_path.as_str())?;
            let mut placeholder = [to_placeholder(entry).overwrite()];
            placeholder
                .as_mut_slice()
                .create(&mount_root)
                .map_err(win_err)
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

#[cfg(target_os = "windows")]
pub use imp::HydrationCallback;
pub use imp::WindowsCfapiProvider;
