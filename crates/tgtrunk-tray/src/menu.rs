//! Pure system-tray menu model, icon-state mapping, and `SyncDaemonClient` action dispatch.

use std::path::PathBuf;
use std::process::Command;

use tgtrunk_model::{DaemonHealth, DaemonStatus, SyncDaemonClient, TgTrunkError};

/// Visual badge state rendered on the OS tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIconState {
    Idle,
    Syncing,
    Paused,
    Warning,
}

/// Snapshot of user-facing tray labels derived purely from `DaemonStatus` (zero numeric channel IDs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuModel {
    pub icon_state: TrayIconState,
    pub status_line: String,
    pub alert_line: Option<String>,
    pub pause_toggle_label: String,
    pub all_paused: bool,
    pub autostart_checked: bool,
    pub open_folder_label: String,
    pub open_dashboard_label: String,
    pub close_tray_label: String,
    pub stop_daemon_label: String,
}

/// Action triggered when the user clicks a tray menu item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    OpenFolder,
    OpenDashboard,
    TogglePauseAll(bool),
    ReviewPausedDeletes,
    ToggleAutostart(bool),
    CloseTray,
    StopDaemon,
}

/// Outcome returned after executing a tray action against `SyncDaemonClient`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuActionResult {
    pub should_exit_tray: bool,
    pub message: Option<String>,
}

/// Computes the tray icon state and localized human-readable menu labels from daemon status.
pub fn build_tray_menu_model(status: &DaemonStatus) -> TrayMenuModel {
    let all_paused = status.health == DaemonHealth::Paused;
    let needs_attention = status.paused_deletes_total > 0
        || matches!(
            status.health,
            DaemonHealth::NeedsAuth | DaemonHealth::VersionMismatch
        );

    let icon_state = if needs_attention {
        TrayIconState::Warning
    } else if all_paused {
        TrayIconState::Paused
    } else if status.health == DaemonHealth::Syncing || status.active_transfers > 0 {
        TrayIconState::Syncing
    } else {
        TrayIconState::Idle
    };

    let status_line = match status.health {
        DaemonHealth::Starting => "Starting background sync...".to_owned(),
        DaemonHealth::NeedsAuth => "Sign in required".to_owned(),
        DaemonHealth::VersionMismatch => "Restart required after update".to_owned(),
        DaemonHealth::Paused => "All syncing paused".to_owned(),
        DaemonHealth::Syncing => {
            if status.active_transfers == 1 {
                "Syncing 1 file".to_owned()
            } else if status.active_transfers > 1 {
                format!("Syncing {} files", status.active_transfers)
            } else {
                "Syncing...".to_owned()
            }
        }
        DaemonHealth::Running => {
            if status.active_transfers == 1 {
                "Syncing 1 file".to_owned()
            } else if status.active_transfers > 1 {
                format!("Syncing {} files", status.active_transfers)
            } else if status.bindings_count == 0 {
                "Ready · No folders linked".to_owned()
            } else {
                "Up to date".to_owned()
            }
        }
    };

    let alert_line = if status.paused_deletes_total == 1 {
        Some("1 delete paused · Review".to_owned())
    } else if status.paused_deletes_total > 1 {
        Some(format!(
            "{} deletes paused · Review",
            status.paused_deletes_total
        ))
    } else if status.health == DaemonHealth::NeedsAuth {
        Some("Sign in to resume sync · Open dashboard".to_owned())
    } else if status.health == DaemonHealth::VersionMismatch {
        Some("Background service outdated · Open dashboard".to_owned())
    } else {
        None
    };

    TrayMenuModel {
        icon_state,
        status_line,
        alert_line,
        pause_toggle_label: if all_paused {
            "Resume all syncing".to_owned()
        } else {
            "Pause all syncing".to_owned()
        },
        all_paused,
        autostart_checked: status.autostart_enabled,
        open_folder_label: "Open TgTrunk folder".to_owned(),
        open_dashboard_label: "Open dashboard".to_owned(),
        close_tray_label: "Close tray icon".to_owned(),
        stop_daemon_label: "Stop background sync".to_owned(),
    }
}

/// Returns the default `$0` virtual mount path (`%USERPROFILE%\TgTrunk` or `~/TgTrunk`).
pub fn default_mount_folder() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().join("TgTrunk"))
}

/// Executes one tray action. `CloseTray` exits only the tray; `StopDaemon` stops `tgtrunkd`.
pub async fn execute_menu_action(
    client: &dyn SyncDaemonClient,
    action: MenuAction,
) -> Result<MenuActionResult, TgTrunkError> {
    match action {
        MenuAction::OpenFolder => {
            let folder = default_mount_folder().ok_or_else(|| {
                TgTrunkError::Filesystem("could not resolve user home directory".to_owned())
            })?;
            if !folder.exists() {
                return Err(TgTrunkError::NotFound(format!(
                    "TgTrunk folder '{}' is not set up yet; open the dashboard to link a folder",
                    folder.display()
                )));
            }
            open::that_detached(&folder).map_err(|err| {
                TgTrunkError::Filesystem(format!("failed to open '{}': {err}", folder.display()))
            })?;
            Ok(MenuActionResult {
                should_exit_tray: false,
                message: None,
            })
        }
        MenuAction::OpenDashboard | MenuAction::ReviewPausedDeletes => {
            launch_dashboard_tui()?;
            Ok(MenuActionResult {
                should_exit_tray: false,
                message: None,
            })
        }
        MenuAction::TogglePauseAll(paused) => {
            client.set_all_paused(paused).await?;
            Ok(MenuActionResult {
                should_exit_tray: false,
                message: None,
            })
        }
        MenuAction::ToggleAutostart(enabled) => {
            let applied = client.set_autostart(enabled).await?;
            Ok(MenuActionResult {
                should_exit_tray: false,
                message: Some(if applied {
                    "Start at login enabled".to_owned()
                } else {
                    "Start at login disabled".to_owned()
                }),
            })
        }
        MenuAction::CloseTray => Ok(MenuActionResult {
            should_exit_tray: true,
            message: None,
        }),
        MenuAction::StopDaemon => {
            client.shutdown_for_update().await?;
            Ok(MenuActionResult {
                should_exit_tray: true,
                message: Some("Background sync stopped".to_owned()),
            })
        }
    }
}

fn launch_dashboard_tui() -> Result<(), TgTrunkError> {
    let sibling_name = if cfg!(target_os = "windows") {
        "tgtrunk.exe"
    } else {
        "tgtrunk"
    };
    let bin = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(sibling_name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(sibling_name));

    let mut cmd = Command::new(&bin);
    cmd.arg("tui");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // Allocate a console because `tgtrunk-tray` uses `windows_subsystem = "windows"`.
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    cmd.spawn()
        .map_err(|err| TgTrunkError::Filesystem(format!("failed to launch dashboard: {err}")))?;
    Ok(())
}
