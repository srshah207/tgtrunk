//! `$0` Windows Cloud Filter API (`cfapi`) virtual mount adapter implementing `VirtualDriveProvider`.

mod context_menu;
mod desktop_ini;

pub use context_menu::build_hkcu_open_menu_entries;
pub use desktop_ini::write_root_desktop_ini;

#[cfg(target_os = "windows")]
mod imp {
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;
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
        HydrationState, MountRootConfig, NodeId, TgTrunkError, VirtualDriveProvider,
        VirtualMountEntry,
    };

    const PROVIDER_NAME: &str = "TgTrunk";
    const ACCOUNT_NAME: &str = "default";
    const CFAPI_CHUNK_BYTES: usize = 4096;

    /// Callback invoked synchronously by `cfapi` when Explorer opens a dehydrated placeholder.
    pub type HydrationCallback = Arc<dyn Fn(NodeId) -> Result<Vec<u8>, TgTrunkError> + Send + Sync>;

    struct CfSyncFilter {
        fetch: Option<HydrationCallback>,
        progress: Arc<Mutex<HashMap<NodeId, (u64, u64)>>>,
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
            let bytes = fetch(node_id).map_err(|_| CloudErrorKind::NetworkUnavailable)?;
            let total = bytes.len() as u64;
            let range = info.required_file_range();
            let start = usize::try_from(range.start).unwrap_or(0).min(bytes.len());
            let end = usize::try_from(range.end)
                .unwrap_or(bytes.len())
                .min(bytes.len());
            // CFAPI requires 4 KiB-aligned writes unless the chunk ends at EOF.
            let mut offset = (start / CFAPI_CHUNK_BYTES) * CFAPI_CHUNK_BYTES;
            while offset < end {
                let next = (offset + CFAPI_CHUNK_BYTES).min(bytes.len());
                ticket
                    .write_at(&bytes[offset..next], offset as u64)
                    .map_err(|_| CloudErrorKind::Unsuccessful)?;
                let completed = next as u64;
                let _ = ticket.report_progress(total, completed);
                if let Ok(mut map) = self.progress.lock() {
                    map.insert(node_id, (completed, total));
                }
                offset = next;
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

    struct ProviderState {
        mount_root: PathBuf,
        sync_root_id: SyncRootId,
        connection: Option<Connection<CfSyncFilter>>,
    }

    /// Windows Cloud Filter (`cfapi`) provider keeping Sync Root registered across daemon restarts.
    pub struct WindowsCfapiProvider {
        state: Mutex<Option<ProviderState>>,
        fetch: Option<HydrationCallback>,
        progress: Arc<Mutex<HashMap<NodeId, (u64, u64)>>>,
        provider_suffix: String,
    }

    impl WindowsCfapiProvider {
        pub fn new() -> Self {
            Self {
                state: Mutex::new(None),
                fetch: None,
                progress: Arc::new(Mutex::new(HashMap::new())),
                provider_suffix: ACCOUNT_NAME.to_owned(),
            }
        }

        /// Scopes the Windows Sync Root account ID (used by isolated temp-dir smoke tests).
        pub fn with_account_name(mut self, account_name: impl Into<String>) -> Self {
            self.provider_suffix = account_name.into();
            self
        }

        /// Attaches a hydration callback invoked when Explorer reads a dehydrated placeholder.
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

    #[async_trait]
    impl VirtualDriveProvider for WindowsCfapiProvider {
        async fn register_root(&self, cfg: &MountRootConfig) -> Result<(), TgTrunkError> {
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
                progress: Arc::clone(&self.progress),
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
            // Ensure parent directories exist before batch-creating placeholders.
            for entry in entries {
                if let Some(parent) = std::path::Path::new(entry.mount_rel_path.as_str()).parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(mount_root.join(parent))
                        .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
                }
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
            node_id: NodeId,
            done: u64,
            total: u64,
        ) -> Result<(), TgTrunkError> {
            if let Ok(mut map) = self.progress.lock() {
                map.insert(node_id, (done, total));
            }
            Ok(())
        }

        async fn notify_entry_changed(
            &self,
            entry: &VirtualMountEntry,
        ) -> Result<(), TgTrunkError> {
            let mut placeholder = [to_placeholder(entry).overwrite()];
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
