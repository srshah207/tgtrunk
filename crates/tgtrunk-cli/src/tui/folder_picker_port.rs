//! GOAL: Cross-platform native OS folder selection behind a mockable DIP port (`rfd` + fallback).
//! FLOW: UI emits `OpenFolderPicker` -> `FolderPickerPort` -> OS Explorer/Finder/Portal -> `FolderPickResult`.
//! INVARIANT: Never freezes Windows/Linux TUI loop; gracefully falls back to `ratatui-explorer` when headless.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderPickResult {
    Selected(PathBuf),
    Cancelled,
    UnavailableFallbackToTui,
}

/// DIP port enabling instant headless unit tests via `FakeFolderPicker`.
pub trait FolderPickerPort: Send + Sync {
    fn pick_folder(&self, start_dir: Option<&Path>) -> FolderPickResult;
}

/// Production OS dialog picker (`rfd` on Windows/Linux, `osascript` on macOS non-windowed CLI).
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeFolderPicker;

impl FolderPickerPort for NativeFolderPicker {
    fn pick_folder(&self, start_dir: Option<&Path>) -> FolderPickResult {
        if is_headless_session() {
            return FolderPickResult::UnavailableFallbackToTui;
        }
        #[cfg(target_os = "macos")]
        {
            let _ = start_dir;
            // WHY: `rfd` notes non-windowed macOS CLI processes cannot spawn `NSOpenPanel` off-main;
            // `osascript` opens the native Finder sheet cleanly without blocking the TUI thread.
            let out = std::process::Command::new("osascript")
                .args([
                    "-e",
                    r#"POSIX path of (choose folder with prompt "Choose a folder to sync with TgTrunk")"#,
                ])
                .output();
            match out {
                Ok(o) if o.status.success() => {
                    let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                    if s.is_empty() {
                        FolderPickResult::Cancelled
                    } else {
                        FolderPickResult::Selected(PathBuf::from(s))
                    }
                }
                Ok(_) => FolderPickResult::Cancelled,
                Err(_) => FolderPickResult::UnavailableFallbackToTui,
            }
        }
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            let mut dialog =
                rfd::FileDialog::new().set_title("Choose a folder to sync with TgTrunk");
            if let Some(dir) = start_dir.filter(|p| p.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            match dialog.pick_folder() {
                Some(path) => FolderPickResult::Selected(path),
                None => FolderPickResult::Cancelled,
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            // M4+: mobile folder picker delegated to native file provider.
            let _ = start_dir;
            FolderPickResult::UnavailableFallbackToTui
        }
    }
}

/// Returns the user-facing file manager name for the current OS.
pub const fn os_file_manager_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "File Explorer"
    }
    #[cfg(target_os = "macos")]
    {
        "Finder"
    }
    #[cfg(target_os = "linux")]
    {
        "Files"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "Files"
    }
}

fn is_headless_session() -> bool {
    let ssh = std::env::var_os("SSH_CONNECTION").is_some_and(|v| !v.is_empty());
    #[cfg(target_os = "linux")]
    {
        let no_display = std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
            && std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty());
        ssh || no_display
    }
    #[cfg(not(target_os = "linux"))]
    {
        ssh
    }
}

#[cfg(test)]
pub struct FakeFolderPicker {
    pub result: FolderPickResult,
}

#[cfg(test)]
impl FolderPickerPort for FakeFolderPicker {
    fn pick_folder(&self, _start_dir: Option<&Path>) -> FolderPickResult {
        self.result.clone()
    }
}
