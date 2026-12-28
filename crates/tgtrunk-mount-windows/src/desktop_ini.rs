//! Writes root-only Windows `desktop.ini` (UTF-16 LE + BOM) so `TgTrunk` gets an icon without polluting subfolders.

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
    let text = format!(
        "[.ShellClassInfo]\r\nIconResource={},0\r\nInfoTip=TgTrunk\r\n",
        icon_exe_path.display()
    );
    // Explorer requires UTF-16 LE with BOM to parse non-ASCII profile paths cleanly.
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&ini_path, bytes).map_err(|err| {
        TgTrunkError::Filesystem(format!("failed to write '{}': {err}", ini_path.display()))
    })
}
