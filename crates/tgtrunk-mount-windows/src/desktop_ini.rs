//! Writes root-only Windows `desktop.ini` so the `TgTrunk` folder gets an icon without polluting subfolders.

use std::fs;
use std::path::Path;

use tgtrunk_model::TgTrunkError;

/// Writes `desktop.ini` strictly inside `mount_root` (never in synced child directories).
pub fn write_root_desktop_ini(mount_root: &Path, icon_exe_path: &Path) -> Result<(), TgTrunkError> {
    if !mount_root.is_dir() {
        return Err(TgTrunkError::Filesystem(format!(
            "mount root '{}' must be an existing directory",
            mount_root.display()
        )));
    }
    let ini_path = mount_root.join("desktop.ini");
    let content = format!(
        "[.ShellClassInfo]\r\nIconResource={},0\r\nInfoTip=TgTrunk\r\n",
        icon_exe_path.display()
    );
    fs::write(&ini_path, content).map_err(|err| {
        TgTrunkError::Filesystem(format!("failed to write '{}': {err}", ini_path.display()))
    })
}
