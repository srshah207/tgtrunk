//! Explorer context-menu helper; omits global shell verbs until scoped/packaged shell integration.

use std::path::Path;

/// Returns per-user `HKCU` menu entries scoped strictly to `TgTrunk` (empty until scoped `AppliesTo`/Tauri shell).
pub fn build_hkcu_open_menu_entries(_exe_path: &Path) -> Vec<(String, String)> {
    // Avoid injecting unscoped Directory\shell or *\shell verbs across unrelated user folders.
    Vec::new()
}
