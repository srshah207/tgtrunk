//! Writes root-only Windows `desktop.ini` (UTF-16 LE + BOM) and sets Explorer folder attributes.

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
        "[.ShellClassInfo]\r\nConfirmFileOp=0\r\nIconResource={},0\r\nInfoTip=TgTrunk\r\n",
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
    })?;
    apply_explorer_attributes(mount_root, &ini_path);
    Ok(())
}

#[cfg(target_os = "windows")]
fn apply_explorer_attributes(mount_root: &Path, ini_path: &Path) {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Call System32 `attrib.exe` directly to keep `unsafe_code = "forbid"` and avoid PATH hijacking.
    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let attrib = sys_root.join("System32").join("attrib.exe");

    for (args, target) in [(&["+r"][..], mount_root), (&["+h", "+s"][..], ini_path)] {
        // Missing Explorer folder icon must warn instead of failing sync-root registration.
        match Command::new(&attrib)
            .args(args)
            .arg(target)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::warn!(
                path = %target.display(),
                %status,
                "attrib.exe exited non-zero while applying desktop.ini Explorer attributes"
            ),
            Err(err) => tracing::warn!(
                path = %target.display(),
                error = %err,
                "failed to spawn attrib.exe for desktop.ini Explorer attributes"
            ),
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_explorer_attributes(_mount_root: &Path, _ini_path: &Path) {}
