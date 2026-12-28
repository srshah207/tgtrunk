# OS-Specific Branching Matrix

Every OS-dependent behavior in `TgTrunk` must use explicit `#[cfg(target_os = "...")]` (or equivalent compile/runtime dispatch) covering all target platforms — **no silent default fallthrough**.

| Concern | Owning Crate | Windows | macOS | Linux | Android / iOS (M4+) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Filename validation & invalid chars | `tgtrunk-fs` | Enforce `<>:"/\|?*`, trailing `.`/` `, reserved `CON`/`PRN`/`AUX`/`NUL`/`COM1-9`/`LPT1-9`; strip `\\?\` verbatim prefixes on display/overlap checks (skip invalid remote paths, record in `os_skipped_nodes`) | Reject `/` and NUL; detect case-only collisions (skip invalid remote paths, record in `os_skipped_nodes`) | Reject `/` and NUL (case-sensitive; skip invalid remote paths, record in `os_skipped_nodes`) | `Err(UnsupportedOs)` until M4 file-picker adapter |
| Case-sensitivity check | `tgtrunk-fs` | Case-insensitive (auto-rename collisions; case-insensitive overlap check on `local_root`) | Case-insensitive default (auto-rename collisions) | Case-sensitive | Defer to M4 scoped storage |
| Atomic file commit | `tgtrunk-fs` | `NamedTempFile::persist` (`tempfile_in(parent)` + `sync_all()` + atomic replace, no cross-device copy fallback) | `NamedTempFile::persist` (`tempfile_in(parent)` + `sync_all()` + atomic replace, no cross-device copy fallback) | `NamedTempFile::persist` (`tempfile_in(parent)` + `sync_all()` + atomic replace, no cross-device copy fallback) | `Err(UnsupportedOs)` until M4 |
| FS watcher | `tgtrunk-fs` | `notify-debouncer-full` | `notify-debouncer-full` | `notify-debouncer-full` | `Err(UnsupportedOs)` — mobile uses OS picker + opportunistic sync |
| Secrets storage | `tgtrunk-secrets` | `keyring` (Windows Credential Manager) | `keyring` (macOS Keychain) | `keyring` (Linux Secret Service) | `Err(UnsupportedOs)` until M4 native keystore/keychain |
| TDLib native binary | `tgtrunk-transport-tdlib` | `tdjson.dll` (`download-tdlib`) | `libtdjson.dylib` (`download-tdlib`) | `libtdjson.so` (`download-tdlib`) | `Err(UnsupportedOs)` until M4 NDK/Xcode prebuilts |
| External opener | `tgtrunk-cli` | `open` (`https://` URLs & folders) | `open` (`https://` URLs & folders) | `open` (`https://` URLs & folders) | Defer to M4 |
| Release bundle swap / rollback | `tgtrunk-cli` | `self_update` zip + `SHA256SUMS.txt` check; stop `tgtrunkd` and wait for `tgtrunkd.lock` release; move `tgtrunk.exe` + `tgtrunkd.exe` + `tdjson.dll` to sibling `<dir>.bak` (marked `.tgtrunk-backup`) | Same zip + SHA-256 + daemon handoff + sibling `.bak` swap preserving `tgtrunkd` and `libtdjson.dylib` (and symlinks) | Same zip + SHA-256 + daemon handoff + sibling `.bak` swap preserving `tgtrunkd` and `libtdjson.so` (and symlinks) | Store-managed in M4 |
| IPC endpoint | `tgtrunk-ipc` | Named pipe `\\.\pipe\tgtrunk-<12-hex-sha256>` (`interprocess`) | Unix socket `<app_data_dir>/run/tgtrunkd.sock` (`0600` in `0700` dir, `<= 103` byte `sun_path` check) | Unix socket `$XDG_RUNTIME_DIR/tgtrunk/tgtrunkd.sock` (fallback `<app_data_dir>/run/tgtrunkd.sock`, `0600` in `0700` dir) | `Err(UnsupportedOs { feature: "local_ipc" })` |
| Single-instance lockfile | `tgtrunk-daemon` / `tgtrunk-cli` | `tgtrunkd.lock` via `File::try_lock()` (Windows mandatory locks; owner JSON stored in sibling `tgtrunkd.json`) | `tgtrunkd.lock` via `File::try_lock()` + sibling `tgtrunkd.json` | `tgtrunkd.lock` via `File::try_lock()` + sibling `tgtrunkd.json` | N/A until M4 |
| Login auto-start | `tgtrunk-daemon` | `auto-launch` (`WindowsEnableMode::CurrentUser`) | `auto-launch` (`MacOSLaunchMode::LaunchAgent`) | `auto-launch` (`LinuxLaunchMode::XdgAutostart`) | `Err(UnsupportedOs { feature: "login_autostart" })` |
| Windowless daemon launch | `tgtrunk-daemon` / `tgtrunk-cli` | `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` + detached spawn (`DETACHED_PROCESS \| CREATE_NEW_PROCESS_GROUP`) | Sibling `tgtrunkd` spawned with null stdio | Sibling `tgtrunkd` spawned with null stdio | N/A until M4 |
| App data dirs & placeholders | `tgtrunk-cli` / `tgtrunk-daemon` / `apps/*` | `directories::ProjectDirs` (`D:\Sync\TgTrunk`) | `directories::ProjectDirs` (`~/Documents/TgTrunk`) | `directories::ProjectDirs` (`~/Sync/TgTrunk`) | Tauri `app_data_dir()` / M4 native container |

## Rule for Adding New OS Code
- Implement supported targets explicitly.
- For unimplemented targets, add a clear `#[cfg(not(any(...)))]` (or per-OS) branch returning `Err(TgTrunkError::UnsupportedOs { os: std::env::consts::OS, feature: "<name>" })` — or `unimplemented!("not implemented on <os>: <milestone>")` only when a trait/API cannot return `Result`.
- Avoid `#[cfg(unix)]` / `#[cfg(not(windows))]` catch-alls when macOS, Linux, Android, or iOS behave differently.
