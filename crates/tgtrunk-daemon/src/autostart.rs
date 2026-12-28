//! Per-OS login autostart registration wrapping `auto-launch` plus SQLite preference helper.

use std::path::PathBuf;

use tgtrunk_model::{TgTrunkError, WorkspaceStore};

/// Port abstracting OS login autostart registration so tests never mutate host startup entries.
pub trait AutoStartRegistrar: Send + Sync {
    fn is_enabled(&self) -> Result<bool, TgTrunkError>;
    fn set_enabled(&self, enabled: bool) -> Result<(), TgTrunkError>;
}

/// Real OS autostart registrar delegating to `auto-launch` per desktop platform.
#[derive(Debug, Clone)]
pub struct OsAutoStartRegistrar {
    app_name: String,
    exe_path: PathBuf,
}

impl OsAutoStartRegistrar {
    pub fn new(app_name: impl Into<String>, exe_path: PathBuf) -> Self {
        Self {
            app_name: app_name.into(),
            exe_path,
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn build(&self) -> Result<auto_launch::AutoLaunch, TgTrunkError> {
        let mut builder = auto_launch::AutoLaunchBuilder::new();
        builder.set_app_name(&self.app_name);
        builder.set_app_path(&self.exe_path.to_string_lossy());
        #[cfg(target_os = "windows")]
        builder.set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser);
        #[cfg(target_os = "macos")]
        builder.set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent);
        #[cfg(target_os = "linux")]
        builder.set_linux_launch_mode(auto_launch::LinuxLaunchMode::XdgAutostart);
        builder
            .build()
            .map_err(|err| TgTrunkError::InvalidState(format!("autostart setup failed: {err}")))
    }
}

impl AutoStartRegistrar for OsAutoStartRegistrar {
    fn is_enabled(&self) -> Result<bool, TgTrunkError> {
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            self.build()?
                .is_enabled()
                .map_err(|err| TgTrunkError::InvalidState(format!("autostart query failed: {err}")))
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "login_autostart",
            })
        }
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), TgTrunkError> {
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            let launcher = self.build()?;
            let res = if enabled {
                launcher.enable()
            } else {
                launcher.disable()
            };
            res.map_err(|err| TgTrunkError::InvalidState(format!("autostart update failed: {err}")))
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = enabled;
            Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "login_autostart",
            })
        }
    }
}

/// Applies the OS login autostart toggle and persists `start_at_login` in `ui_preferences`.
pub fn apply_autostart_preference(
    ws: &dyn WorkspaceStore,
    registrar: &dyn AutoStartRegistrar,
    enabled: bool,
) -> Result<bool, TgTrunkError> {
    registrar.set_enabled(enabled)?;
    let mut prefs = ws.load_ui_preferences()?;
    prefs.start_at_login = enabled;
    ws.save_ui_preferences(&prefs)?;
    Ok(enabled)
}
