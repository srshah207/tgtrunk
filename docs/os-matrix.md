# OS-Specific Branching Matrix

Every OS-dependent behavior in `TgTrunk` must use explicit `#[cfg(target_os = "...")]` (or equivalent compile/runtime dispatch) covering all target platforms — **no silent default fallthrough**.

| Concern | Owning Crate | Windows | macOS | Linux | Android / iOS (M4+) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Filename validation & invalid chars | `tgtrunk-fs` | Enforce `<>:"/\|?*`, trailing `.`/` `, reserved `CON`/`PRN`/`AUX`/`NUL`/`COM1-9`/`LPT1-9` (skip on download, record in `os_skipped_nodes`) | Reject `/` and NUL; detect case-only collisions | Reject `/` and NUL (case-sensitive) | `Err(UnsupportedOs)` until M4 file-picker adapter |
| Case-sensitivity check | `tgtrunk-fs` | Case-insensitive (auto-rename collisions) | Case-insensitive default (auto-rename collisions) | Case-sensitive | Defer to M4 scoped storage |
| Atomic file commit & cross-device fallback | `tgtrunk-fs` | `NamedTempFile::persist` (`tempfile_in(parent)` + `sync_all()` + atomic replace, no cross-device copy fallback) | `NamedTempFile::persist` (`tempfile_in(parent)` + `sync_all()` + atomic replace, no cross-device copy fallback) | `NamedTempFile::persist` (`tempfile_in(parent)` + `sync_all()` + atomic replace, no cross-device copy fallback) | `Err(UnsupportedOs)` until M4 |
| FS watcher | `tgtrunk-fs` | `notify-debouncer-full` | `notify-debouncer-full` | `notify-debouncer-full` | `Err(UnsupportedOs)` — mobile uses OS picker + opportunistic sync |
| Secrets storage | `tgtrunk-secrets` | `keyring` (Credential Manager) | `keyring` (Keychain) | `keyring` (Secret Service) | `Err(UnsupportedOs)` until M4 native keystore/keychain |
| TDLib native binary | `tgtrunk-transport-tdlib` | `tdjson.dll` (`download-tdlib`) | `libtdjson.dylib` (`download-tdlib`) | `libtdjson.so` (`download-tdlib`) | `Err(UnsupportedOs)` until M4 NDK/Xcode prebuilts |
| App data dirs | `tgtrunk-cli` / `apps/*` | `directories::ProjectDirs` | `directories::ProjectDirs` | `directories::ProjectDirs` | Tauri `app_data_dir()` / M4 native container |

## Rule for Adding New OS Code
- Implement supported targets explicitly.
- For unimplemented targets, add a clear `#[cfg(not(any(...)))]` (or per-OS) branch returning `Err(TgTrunkError::UnsupportedOs { os: std::env::consts::OS, feature: "<name>" })` — or `unimplemented!("not implemented on <os>: <milestone>")` only when a trait/API cannot return `Result`.
- Avoid `#[cfg(unix)]` / `#[cfg(not(windows))]` catch-alls when macOS, Linux, Android, or iOS behave differently.
