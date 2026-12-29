//! `$0` Linux FUSE 3 (`fuser`) virtual mount adapter and cross-OS deterministic inode table.

use std::collections::HashMap;

use tgtrunk_model::{BindingId, ChannelId, TgTrunkError, VirtualMountEntry};

const ROOT_INODE: u64 = 1;

/// Deterministic inode table shared by Linux FUSE callbacks and cross-OS unit tests.
#[derive(Debug, Clone)]
pub struct VirtualInodeTable {
    next_inode: u64,
    node_to_inode: HashMap<tgtrunk_model::NodeId, u64>,
    path_to_inode: HashMap<String, u64>,
    entries: HashMap<u64, VirtualMountEntry>,
    binding_channels: HashMap<BindingId, ChannelId>,
}

impl Default for VirtualInodeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualInodeTable {
    pub fn new() -> Self {
        Self {
            next_inode: ROOT_INODE + 1,
            node_to_inode: HashMap::new(),
            path_to_inode: HashMap::new(),
            entries: HashMap::new(),
            binding_channels: HashMap::new(),
        }
    }

    pub fn register_binding_channel(&mut self, binding_id: BindingId, channel_id: ChannelId) {
        self.binding_channels.insert(binding_id, channel_id);
    }

    /// Inserts or updates `entry`, keeping its inode stable across refreshes and renames.
    pub fn upsert_entry(&mut self, entry: VirtualMountEntry) -> u64 {
        let ino = if let Some(&existing_ino) = self.node_to_inode.get(&entry.node_id) {
            if let Some(prev) = self.entries.get(&existing_ino)
                && prev.mount_rel_path != entry.mount_rel_path
            {
                self.path_to_inode.remove(prev.mount_rel_path.as_str());
            }
            existing_ino
        } else {
            let assigned = self.next_inode;
            self.next_inode += 1;
            self.node_to_inode.insert(entry.node_id, assigned);
            assigned
        };
        self.path_to_inode
            .insert(entry.mount_rel_path.as_str().to_owned(), ino);
        self.entries.insert(ino, entry);
        ino
    }

    pub fn lookup_path(&self, rel_path: &str) -> Option<&VirtualMountEntry> {
        let ino = self.path_to_inode.get(rel_path)?;
        self.entries.get(ino)
    }

    pub fn lookup_inode_by_path(&self, rel_path: &str) -> Option<u64> {
        self.path_to_inode.get(rel_path).copied()
    }

    pub fn get_by_inode(&self, ino: u64) -> Option<&VirtualMountEntry> {
        self.entries.get(&ino)
    }

    /// Returns the parent directory inode (`ROOT_INODE` for top-level entries).
    pub fn parent_inode_of(&self, ino: u64) -> u64 {
        if ino == ROOT_INODE {
            return ROOT_INODE;
        }
        let Some(entry) = self.entries.get(&ino) else {
            return ROOT_INODE;
        };
        let parent_rel = parent_of(entry.mount_rel_path.as_str());
        if parent_rel.is_empty() {
            ROOT_INODE
        } else {
            self.path_to_inode
                .get(parent_rel)
                .copied()
                .unwrap_or(ROOT_INODE)
        }
    }

    /// Rewrites `old_prefix` and every descendant entry path after a directory rename.
    pub fn rename_subtree(
        &mut self,
        old_prefix: &str,
        new_prefix: &str,
    ) -> Result<(), TgTrunkError> {
        let child_prefix = format!("{old_prefix}/");
        let to_update: Vec<(u64, String)> = self
            .entries
            .iter()
            .filter_map(|(&ino, entry)| {
                let rel = entry.mount_rel_path.as_str();
                if rel == old_prefix {
                    Some((ino, new_prefix.to_owned()))
                } else {
                    rel.strip_prefix(&child_prefix)
                        .map(|rest| (ino, format!("{new_prefix}/{rest}")))
                }
            })
            .collect();
        for (ino, next_path) in to_update {
            let parsed = tgtrunk_model::RelPath::parse(&next_path)?;
            if let Some(entry) = self.entries.get_mut(&ino) {
                self.path_to_inode.remove(entry.mount_rel_path.as_str());
                entry.mount_rel_path = parsed;
                self.path_to_inode.insert(next_path, ino);
            }
        }
        Ok(())
    }

    pub fn remove_by_path(&mut self, rel_path: &str) -> Option<VirtualMountEntry> {
        let ino = self.path_to_inode.remove(rel_path)?;
        let entry = self.entries.remove(&ino)?;
        self.node_to_inode.remove(&entry.node_id);
        Some(entry)
    }

    /// Lists direct children under `parent_rel` (`""` for mount root).
    pub fn children_of(&self, parent_rel: &str) -> Vec<(u64, &VirtualMountEntry)> {
        let mut children: Vec<(u64, &VirtualMountEntry)> = self
            .entries
            .iter()
            .filter(|(_, entry)| parent_of(entry.mount_rel_path.as_str()) == parent_rel)
            .map(|(&ino, entry)| (ino, entry))
            .collect();
        children.sort_by(|a, b| a.1.mount_rel_path.as_str().cmp(b.1.mount_rel_path.as_str()));
        children
    }

    /// Allows same-channel moves and rejects cross-channel moves (distinct Loro histories).
    pub fn validate_rename(
        &self,
        from_binding: BindingId,
        to_binding: BindingId,
    ) -> Result<(), TgTrunkError> {
        let from_ch = self
            .binding_channels
            .get(&from_binding)
            .ok_or_else(|| TgTrunkError::NotFound("source binding not registered".to_owned()))?;
        let to_ch = self
            .binding_channels
            .get(&to_binding)
            .ok_or_else(|| TgTrunkError::NotFound("target binding not registered".to_owned()))?;
        if from_ch != to_ch {
            return Err(TgTrunkError::InvalidState(
                "cross-channel moves are not supported; copy between channel folders instead"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

fn parent_of(rel_path: &str) -> &str {
    match rel_path.rfind('/') {
        Some(idx) => &rel_path[..idx],
        None => "",
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::OsStr;
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, UNIX_EPOCH};

    use async_trait::async_trait;
    use fuser::{
        BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
        INodeNo, MountOption, OpenFlags, RenameFlags, ReplyAttr, ReplyData, ReplyDirectory,
        ReplyEmpty, ReplyEntry, ReplyOpen, Request, Session,
    };
    use tgtrunk_model::{
        BindingId, ChannelId, MOUNT_MARKER_FILE, MountRootConfig, NodeId, TgTrunkError,
        VirtualDriveProvider, VirtualMountEntry,
    };

    use super::{ROOT_INODE, VirtualInodeTable};

    const TTL: Duration = Duration::from_secs(1);
    const MAX_READ_CHUNK_BYTES: usize = 1024 * 1024;

    /// Streams one bounded range at `offset` into `dst` (never buffers whole files in RAM).
    pub type HydrationCallback =
        Arc<dyn Fn(NodeId, u64, &mut [u8]) -> Result<usize, TgTrunkError> + Send + Sync>;

    /// Routes FUSE `unlink` through daemon delete policy (`KeepRemote` / `Mirror` + mass-delete guard).
    pub type UnlinkCallback =
        Arc<dyn Fn(BindingId, NodeId) -> Result<(), TgTrunkError> + Send + Sync>;

    struct TgTrunkFuseFs {
        table: Arc<Mutex<VirtualInodeTable>>,
        fetch: Option<HydrationCallback>,
        unlink: Option<UnlinkCallback>,
    }

    impl TgTrunkFuseFs {
        fn make_attr(
            req: &Request,
            ino: u64,
            size: u64,
            is_dir: bool,
            mtime_unix: i64,
        ) -> FileAttr {
            let ts = if mtime_unix >= 0 {
                UNIX_EPOCH + Duration::from_secs(mtime_unix as u64)
            } else {
                UNIX_EPOCH
            };
            FileAttr {
                ino: INodeNo(ino),
                size,
                blocks: size.div_ceil(512),
                atime: ts,
                mtime: ts,
                ctime: ts,
                crtime: ts,
                kind: if is_dir {
                    FileType::Directory
                } else {
                    FileType::RegularFile
                },
                perm: if is_dir { 0o755 } else { 0o644 },
                nlink: if is_dir { 2 } else { 1 },
                uid: req.uid().unwrap_or(0),
                gid: req.gid().unwrap_or(0),
                rdev: 0,
                blksize: 4096,
                flags: 0,
            }
        }
    }

    impl Filesystem for TgTrunkFuseFs {
        fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
            let Some(name_str) = name.to_str() else {
                reply.error(Errno::ENOENT);
                return;
            };
            let Ok(table) = self.table.lock() else {
                reply.error(Errno::EIO);
                return;
            };
            let Some(child_rel) = compose_child_path(&table, parent.0, name_str) else {
                reply.error(Errno::ENOENT);
                return;
            };
            if let Some(ino) = table.lookup_inode_by_path(&child_rel)
                && let Some(entry) = table.get_by_inode(ino)
            {
                let attr =
                    Self::make_attr(req, ino, entry.size_bytes, entry.is_dir, entry.modified_at);
                reply.entry(&TTL, &attr, fuser::Generation(0));
            } else {
                reply.error(Errno::ENOENT);
            }
        }

        fn getattr(&self, req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
            if ino.0 == ROOT_INODE {
                reply.attr(&TTL, &Self::make_attr(req, ROOT_INODE, 0, true, 0));
                return;
            }
            let Ok(table) = self.table.lock() else {
                reply.error(Errno::EIO);
                return;
            };
            if let Some(entry) = table.get_by_inode(ino.0) {
                reply.attr(
                    &TTL,
                    &Self::make_attr(
                        req,
                        ino.0,
                        entry.size_bytes,
                        entry.is_dir,
                        entry.modified_at,
                    ),
                );
            } else {
                reply.error(Errno::ENOENT);
            }
        }

        fn readdir(
            &self,
            _req: &Request,
            ino: INodeNo,
            _fh: FileHandle,
            offset: u64,
            mut reply: ReplyDirectory,
        ) {
            let Ok(table) = self.table.lock() else {
                reply.error(Errno::EIO);
                return;
            };
            let parent_rel = if ino.0 == ROOT_INODE {
                ""
            } else if let Some(entry) = table.get_by_inode(ino.0) {
                entry.mount_rel_path.as_str()
            } else {
                reply.error(Errno::ENOENT);
                return;
            };
            let dotdot_ino = table.parent_inode_of(ino.0);
            let mut items: Vec<(u64, FileType, String)> = vec![
                (ino.0, FileType::Directory, ".".to_owned()),
                (dotdot_ino, FileType::Directory, "..".to_owned()),
            ];
            for (child_ino, entry) in table.children_of(parent_rel) {
                let name = entry
                    .mount_rel_path
                    .as_str()
                    .rsplit('/')
                    .next()
                    .unwrap_or(entry.mount_rel_path.as_str())
                    .to_owned();
                let kind = if entry.is_dir {
                    FileType::Directory
                } else {
                    FileType::RegularFile
                };
                items.push((child_ino, kind, name));
            }
            for (idx, (child_ino, kind, name)) in
                items.into_iter().enumerate().skip(offset as usize)
            {
                if reply.add(INodeNo(child_ino), (idx + 1) as u64, kind, name) {
                    break;
                }
            }
            reply.ok();
        }

        fn open(
            &self,
            _req: &Request,
            ino: INodeNo,
            _flags: OpenFlags,
            _kill_suid_gid: bool,
            reply: ReplyOpen,
        ) {
            let exists = ino.0 == ROOT_INODE
                || self
                    .table
                    .lock()
                    .ok()
                    .is_some_and(|t| t.get_by_inode(ino.0).is_some());
            if exists {
                reply.opened(FileHandle(ino.0), FopenFlags::empty());
            } else {
                reply.error(Errno::ENOENT);
            }
        }

        fn read(
            &self,
            _req: &Request,
            ino: INodeNo,
            _fh: FileHandle,
            offset: u64,
            size: u32,
            _flags: OpenFlags,
            _lock_owner: Option<fuser::LockOwner>,
            reply: ReplyData,
        ) {
            let node_id = {
                let Ok(table) = self.table.lock() else {
                    reply.error(Errno::EIO);
                    return;
                };
                match table.get_by_inode(ino.0) {
                    Some(entry) if !entry.is_dir => entry.node_id,
                    _ => {
                        reply.error(Errno::ENOENT);
                        return;
                    }
                }
            };
            let Some(fetch) = &self.fetch else {
                reply.error(Errno::ENOSYS);
                return;
            };
            let cap = (size as usize).min(MAX_READ_CHUNK_BYTES);
            let mut buf = vec![0_u8; cap];
            match fetch(node_id, offset, &mut buf) {
                Ok(n) => reply.data(&buf[..n.min(buf.len())]),
                Err(_) => reply.error(Errno::EIO),
            }
        }

        fn rename(
            &self,
            _req: &Request,
            parent: INodeNo,
            name: &OsStr,
            newparent: INodeNo,
            newname: &OsStr,
            _flags: RenameFlags,
            _owner: Option<fuser::Owner>,
            reply: ReplyEmpty,
        ) {
            if newparent.0 == ROOT_INODE {
                reply.error(Errno::EXDEV);
                return;
            }
            let (Some(name_str), Some(new_str)) = (name.to_str(), newname.to_str()) else {
                reply.error(Errno::EINVAL);
                return;
            };
            let Ok(mut table) = self.table.lock() else {
                reply.error(Errno::EIO);
                return;
            };
            let Some(old_rel) = compose_child_path(&table, parent.0, name_str) else {
                reply.error(Errno::ENOENT);
                return;
            };
            let Some(new_rel) = compose_child_path(&table, newparent.0, new_str) else {
                reply.error(Errno::ENOENT);
                return;
            };
            let Some(from_entry) = table.lookup_path(&old_rel).cloned() else {
                reply.error(Errno::ENOENT);
                return;
            };
            let Some(dst) = table.get_by_inode(newparent.0) else {
                reply.error(Errno::ENOENT);
                return;
            };
            if table
                .validate_rename(from_entry.binding_id, dst.binding_id)
                .is_err()
            {
                reply.error(Errno::EXDEV);
                return;
            }
            match table.rename_subtree(&old_rel, &new_rel) {
                Ok(()) => reply.ok(),
                Err(_) => reply.error(Errno::EINVAL),
            }
        }

        fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
            let Some(unlink_cb) = &self.unlink else {
                // Never mutate only the in-memory table bypassing KeepRemote / mass-delete guard.
                reply.error(Errno::EROFS);
                return;
            };
            let Some(name_str) = name.to_str() else {
                reply.error(Errno::EINVAL);
                return;
            };
            let (rel, binding_id, node_id) = {
                let Ok(table) = self.table.lock() else {
                    reply.error(Errno::EIO);
                    return;
                };
                let Some(rel) = compose_child_path(&table, parent.0, name_str) else {
                    reply.error(Errno::ENOENT);
                    return;
                };
                let Some(entry) = table.lookup_path(&rel) else {
                    reply.error(Errno::ENOENT);
                    return;
                };
                (rel, entry.binding_id, entry.node_id)
            };
            if unlink_cb(binding_id, node_id).is_err() {
                reply.error(Errno::EACCES);
                return;
            }
            if let Ok(mut table) = self.table.lock() {
                table.remove_by_path(&rel);
            }
            reply.ok();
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

    fn compose_child_path(
        table: &VirtualInodeTable,
        parent_ino: u64,
        name: &str,
    ) -> Option<String> {
        if parent_ino == ROOT_INODE {
            Some(name.to_owned())
        } else {
            table
                .get_by_inode(parent_ino)
                .map(|e| format!("{}/{name}", e.mount_rel_path.as_str()))
        }
    }

    /// Linux FUSE 3 mount provider serving virtual entries from `VirtualInodeTable`.
    pub struct LinuxFuseProvider {
        table: Arc<Mutex<VirtualInodeTable>>,
        session: Mutex<Option<BackgroundSession>>,
        fetch: Option<HydrationCallback>,
        unlink: Option<UnlinkCallback>,
    }

    impl LinuxFuseProvider {
        pub fn new() -> Self {
            Self {
                table: Arc::new(Mutex::new(VirtualInodeTable::new())),
                session: Mutex::new(None),
                fetch: None,
                unlink: None,
            }
        }

        pub fn with_hydration_callback(mut self, fetch: HydrationCallback) -> Self {
            self.fetch = Some(fetch);
            self
        }

        pub fn with_unlink_callback(mut self, unlink: UnlinkCallback) -> Self {
            self.unlink = Some(unlink);
            self
        }

        pub fn register_binding_channel(&self, binding_id: BindingId, channel_id: ChannelId) {
            if let Ok(mut table) = self.table.lock() {
                table.register_binding_channel(binding_id, channel_id);
            }
        }
    }

    impl Default for LinuxFuseProvider {
        fn default() -> Self {
            Self::new()
        }
    }

    #[async_trait]
    impl VirtualDriveProvider for LinuxFuseProvider {
        async fn register_root(&self, cfg: &MountRootConfig) -> Result<(), TgTrunkError> {
            ensure_owned_dir(&cfg.mount_root)?;
            let mut mount_cfg = Config::default();
            mount_cfg.mount_options = vec![
                MountOption::FSName(cfg.display_name.clone()),
                MountOption::NoDev,
                MountOption::NoSuid,
            ];
            let fs = TgTrunkFuseFs {
                table: Arc::clone(&self.table),
                fetch: self.fetch.clone(),
                unlink: self.unlink.clone(),
            };
            let bg = Session::new(fs, &cfg.mount_root, &mount_cfg)
                .and_then(Session::spawn)
                .map_err(|err| TgTrunkError::Filesystem(format!("fuser mount failed: {err}")))?;
            let mut guard = self
                .session
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("fuse session lock poisoned".to_owned()))?;
            *guard = Some(bg);
            Ok(())
        }

        async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError> {
            let mut guard = self
                .session
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("fuse session lock poisoned".to_owned()))?;
            guard.take();
            Ok(())
        }

        async fn unregister_root(&self) -> Result<(), TgTrunkError> {
            self.disconnect_callbacks().await
        }

        async fn publish_entries(&self, entries: &[VirtualMountEntry]) -> Result<(), TgTrunkError> {
            let mut table = self
                .table
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("inode table lock poisoned".to_owned()))?;
            for entry in entries {
                table.upsert_entry(entry.clone());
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
            let mut table = self
                .table
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("inode table lock poisoned".to_owned()))?;
            table.upsert_entry(entry.clone());
            Ok(())
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use async_trait::async_trait;
    use tgtrunk_model::{
        MountRootConfig, NodeId, TgTrunkError, VirtualDriveProvider, VirtualMountEntry,
    };

    /// Stub on non-Linux targets; FUSE 3 activates strictly on `target_os = "linux"`.
    #[derive(Debug, Default)]
    pub struct LinuxFuseProvider;

    impl LinuxFuseProvider {
        pub fn new() -> Self {
            Self
        }
    }

    fn unsupported() -> TgTrunkError {
        TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "Linux FUSE 3 mount",
        }
    }

    #[async_trait]
    impl VirtualDriveProvider for LinuxFuseProvider {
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

pub use imp::LinuxFuseProvider;
#[cfg(target_os = "linux")]
pub use imp::{HydrationCallback, UnlinkCallback};
