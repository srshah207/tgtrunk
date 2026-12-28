//! Builds per-user `HKCU\Software\Classes` Explorer context-menu entries (zero admin, zero signing cert).

use std::path::Path;

/// Returns `(registry_key_path, value)` pairs for `"Open in TgTrunk"` strictly under `HKCU`.
pub fn build_hkcu_open_menu_entries(exe_path: &Path) -> Vec<(String, String)> {
    let exe = exe_path.display();
    let command = format!(r#""{exe}" tui "%1""#);
    vec![
        (
            r"HKCU\Software\Classes\Directory\shell\TgTrunkOpen".to_owned(),
            "Open in TgTrunk".to_owned(),
        ),
        (
            r"HKCU\Software\Classes\Directory\shell\TgTrunkOpen\command".to_owned(),
            command.clone(),
        ),
        (
            r"HKCU\Software\Classes\*\shell\TgTrunkOpen".to_owned(),
            "Open in TgTrunk".to_owned(),
        ),
        (
            r"HKCU\Software\Classes\*\shell\TgTrunkOpen\command".to_owned(),
            command,
        ),
    ]
}
