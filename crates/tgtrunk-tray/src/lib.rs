//! Stateless system tray library for `M3` communicating solely over `SyncDaemonClient`.

pub mod icon;
pub mod menu;

pub use menu::{
    MenuAction, MenuActionResult, TrayIconState, TrayMenuModel, build_tray_menu_model,
    default_mount_folder, execute_menu_action,
};
