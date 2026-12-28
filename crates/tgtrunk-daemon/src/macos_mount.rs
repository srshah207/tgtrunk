//! `$0` macOS `~/TgTrunk` Finder Tags and Spotlight Comment adapter (no paid File Provider cert).

use std::path::PathBuf;

use tgtrunk_model::HydrationState;

/// Formats XML plist bytes for `com.apple.metadata:_kMDItemUserTags` without numeric channel IDs.
pub fn format_finder_tags_plist(channel_title: &str, hydration_label: &str) -> Vec<u8> {
    let ch = escape_xml(channel_title.trim());
    let state = escape_xml(hydration_label.trim());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <array>\n\
         <string>TgTrunk</string>\n\
         <string>{ch}</string>\n\
         <string>{state}</string>\n\
         </array>\n\
         </plist>\n"
    )
    .into_bytes()
}

/// Formats XML plist bytes for `com.apple.metadata:kMDItemFinderComment` (Finder ignores raw text).
pub fn format_spotlight_comment_plist(channel_title: &str, hydration_label: &str) -> Vec<u8> {
    let comment = escape_xml(&format_spotlight_comment(channel_title, hydration_label));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <string>{comment}</string>\n\
         </plist>\n"
    )
    .into_bytes()
}

/// Formats a concise Spotlight comment shown in Finder Info / Comments column.
pub fn format_spotlight_comment(channel_title: &str, hydration_label: &str) -> String {
    format!(
        "TgTrunk · {} · {}",
        channel_title.trim(),
        hydration_label.trim()
    )
}

/// Maps `HydrationState` to a plain user-facing Finder tag label.
pub const fn hydration_display_label(state: HydrationState) -> &'static str {
    match state {
        HydrationState::Cloud => "Online only",
        HydrationState::Hydrating => "Downloading",
        HydrationState::Synced => "Synced",
        HydrationState::PinnedOffline => "Available offline",
        HydrationState::DirtyLocal => "Pending upload",
        HydrationState::Error => "Needs attention",
    }
}

/// Returns the default `$0` macOS folder path (`~/TgTrunk`).
pub fn default_macos_mount_root() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().join("TgTrunk"))
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use tgtrunk_engine::mount_state::ensure_owned_mount_root;
    use tgtrunk_model::{
        MountRootConfig, NodeId, TgTrunkError, VirtualDriveProvider, VirtualMountEntry,
    };

    use super::{
        format_finder_tags_plist, format_spotlight_comment_plist, hydration_display_label,
    };

    const XATTR_USER_TAGS: &str = "com.apple.metadata:_kMDItemUserTags";
    const XATTR_FINDER_COMMENT: &str = "com.apple.metadata:kMDItemFinderComment";

    /// macOS `$0` mount provider using `~/TgTrunk` plus Finder Tags & Spotlight Comments via `xattr`.
    #[derive(Debug, Default)]
    pub struct MacOsFinderMountProvider {
        mount_root: Mutex<Option<PathBuf>>,
    }

    impl MacOsFinderMountProvider {
        pub fn new() -> Self {
            Self {
                mount_root: Mutex::new(None),
            }
        }
    }

    fn apply_finder_metadata(path: &Path, entry: &VirtualMountEntry) -> Result<(), TgTrunkError> {
        let label = hydration_display_label(entry.hydration_state);
        let tags_plist = format_finder_tags_plist(&entry.channel_title, label);
        let tags_str = String::from_utf8_lossy(&tags_plist);
        let comment_plist = format_spotlight_comment_plist(&entry.channel_title, label);
        let comment_str = String::from_utf8_lossy(&comment_plist);

        let tag_status = Command::new("/usr/bin/xattr")
            .args(["-w", XATTR_USER_TAGS, tags_str.as_ref(), "--"])
            .arg(path)
            .status()
            .map_err(|err| TgTrunkError::Filesystem(format!("failed to invoke xattr: {err}")))?;
        if !tag_status.success() {
            return Err(TgTrunkError::Filesystem(format!(
                "xattr failed writing Finder tags for '{}'",
                path.display()
            )));
        }
        let comment_status = Command::new("/usr/bin/xattr")
            .args(["-w", XATTR_FINDER_COMMENT, comment_str.as_ref(), "--"])
            .arg(path)
            .status()
            .map_err(|err| TgTrunkError::Filesystem(format!("failed to invoke xattr: {err}")))?;
        if !comment_status.success() {
            return Err(TgTrunkError::Filesystem(format!(
                "xattr failed writing Spotlight comment for '{}'",
                path.display()
            )));
        }
        Ok(())
    }

    #[async_trait]
    impl VirtualDriveProvider for MacOsFinderMountProvider {
        async fn register_root(&self, cfg: &MountRootConfig) -> Result<(), TgTrunkError> {
            ensure_owned_mount_root(&cfg.mount_root)?;
            let mut guard = self
                .mount_root
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("macos mount lock poisoned".to_owned()))?;
            *guard = Some(cfg.mount_root.clone());
            Ok(())
        }

        async fn disconnect_callbacks(&self) -> Result<(), TgTrunkError> {
            // Keep `~/TgTrunk` and all Finder tags intact across daemon restarts.
            Ok(())
        }

        async fn unregister_root(&self) -> Result<(), TgTrunkError> {
            let mut guard = self
                .mount_root
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("macos mount lock poisoned".to_owned()))?;
            guard.take();
            Ok(())
        }

        async fn publish_entries(&self, entries: &[VirtualMountEntry]) -> Result<(), TgTrunkError> {
            let root = self
                .mount_root
                .lock()
                .map_err(|_| TgTrunkError::InvalidState("macos mount lock poisoned".to_owned()))?
                .clone()
                .ok_or_else(|| TgTrunkError::InvalidState("macos mount root not set".to_owned()))?;
            for entry in entries {
                let target = root.join(entry.mount_rel_path.as_str());
                if target.exists() {
                    apply_finder_metadata(&target, entry)?;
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
            self.publish_entries(std::slice::from_ref(entry)).await
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use async_trait::async_trait;
    use tgtrunk_model::{
        MountRootConfig, NodeId, TgTrunkError, VirtualDriveProvider, VirtualMountEntry,
    };

    /// Stub on non-macOS targets; Finder Tags & Spotlight Comments activate strictly on macOS.
    #[derive(Debug, Default)]
    pub struct MacOsFinderMountProvider;

    impl MacOsFinderMountProvider {
        pub fn new() -> Self {
            Self
        }
    }

    fn unsupported() -> TgTrunkError {
        TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "macOS Finder virtual mount",
        }
    }

    #[async_trait]
    impl VirtualDriveProvider for MacOsFinderMountProvider {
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

pub use imp::MacOsFinderMountProvider;
