# TgTrunk

Cross-platform, multi-device, Google Drive/Dropbox-style two-way folder sync over private Telegram channels. Every synced user file stays **raw and unencrypted, byte for byte**.

## Status
N:M channel↔folder sync, `OnDemand` ("Browse only") mode, verified release-bundle updater, the modular `1B`–`6A` `ratatui` TUI, shared local-socket IPC (`tgtrunk-ipc`), and the windowless background daemon (`tgtrunkd`) are implemented. Note: `M2.5` TUI thin-client migration (`tgtrunk tui` routing through `SyncDaemonClient`) is deferred pending the TUI redesign.

## Architecture
- **Background owner daemon:** `tgtrunkd` (`tgtrunk-daemon`) holds `tgtrunkd.lock`, owns TDLib, `local.db`, keychain access, `auto-launch` login startup, and `MultiBindingCoordinator::watch()`
- **Local IPC contract:** `tgtrunk-ipc` (`interprocess` named pipe on Windows / `0600` Unix socket on macOS & Linux) with length-prefixed (`u32` LE) typed JSON frames
- **Telegram engine:** `tdlib-rs` (official C++ TDLib)
- **Shared metadata & checkpoint log:** `loro` (`LoroTree` CRDT + pinned `snapshot.loro` + `delta-*.loro`)
- **Local state:** `rusqlite` (`local.db`, machine-only, reversible migrations `0001`–`0005`; `0005_mount_state` makes `local_root` nullable for mount-only bindings and persists `mount_node_state`)
- **System tray & virtual mounts (`M3`/`M3.5a`):** stateless `tgtrunk-tray` (`tray-icon` + `muda`) over `tgtrunk-ipc`; `$0` `VirtualDriveProvider` adapters (`tgtrunk-mount-windows` via `cfapi` + root-only `desktop.ini` + `HKCU` menu, `tgtrunk-mount-linux` via `fuser`, macOS `~/TgTrunk` Finder Tags & Spotlight Comments)
- **N:M coordinator:** `MultiBindingCoordinator` shares one `Transport` and one `ChannelSession` per channel across any number of local folders (with optional `remote_prefix` subtrees)

## CLI Usage
- `tgtrunk` or `tgtrunk tui` — launch the interactive TUI (boots immediately into cached `local.db`; opens `1B Onboarding` directly when credentials or folders are missing)
- `tgtrunk daemon start|stop|status|restart|autostart on|off` — manage the windowless `tgtrunkd` background daemon and OS login auto-start
- `tgtrunk login` — save Telegram API credentials in the OS keychain and sign in
- `tgtrunk channel [--create <name> | --select <id>]` — create or choose a private Telegram channel
- `tgtrunk init <folder> [--channel <id>]` — bind a local folder to a Telegram channel (supports multiple folders per channel)
- `tgtrunk sync [--binding <uuid>]` — reuse a running `tgtrunkd` if alive, or run a single direct sync pass without leaving a background process behind
- `tgtrunk watch` — attach to or auto-spawn `tgtrunkd` and stream live sync events until Ctrl+C (`tgtrunkd` keeps running in the background)
- `tgtrunk status` — list configured bindings, channel titles, checkpoints, and pending jobs
- `tgtrunk --rollback` — stop `tgtrunkd` cleanly if running, restore the previous executables and TDLib bundle from the sibling `.bak` backup, and restart `tgtrunkd` if it was running

## TUI Screens (`1B`–`6A`)
Default screens display channel **titles** only; numeric IDs, `msg_id`, SHA-256, checkpoint, and DB paths live inside Technical info / Settings → Technical.
- **`1B` Onboarding:** split API setup guide (`[o]` opens `my.telegram.org/apps`), phone/code/2FA login, and channel picker
- **`2A` Files:** 3-column table (`Name`, `Channel`, `Status`) with `Channel +N` deduplication, `[/]` search, `[i]` Technical info, and `[d]` Download for Cloud rows
- **`3A` Folders:** grouped N:M tree (`[g]` By folder / By channel), `[e]` inline rules (`Two-way` / `Browse only`, `Keep Telegram` / `Delete both`, remove link), `[p]` pause, `[o]` open folder
- **`4B` Add folder:** single-sheet form with `ratatui-explorer` picker, subfolder prefix, sync style, delete rule, and read-only dry-run counts
- **`5A` Activity:** pause-guard banner (`[r]` Review deletes), live transfer track, and normalized timeline
- **`6A` Settings & updates:** Account (`Sign out` keeps API keys and folders), Sync defaults, Appearance (`Graphite · Blue · Compact · Sharp` recommended preset across 4 bases × 6 accents), Storage (cache clear), Updates (verified SHA-256 swap & rollback), and Technical

## Milestones
1. **M1:** Modular Rust workspace + headless CLI (`tgtrunk-cli`)
2. **M2:** Multi-device join, conflict copies, mass-delete guard, caption recovery, OS filename checks
3. **M2.5:** N:M bindings, `OnDemand` mode, verified release-bundle updater, shared `tgtrunk-ipc` local-socket IPC, windowless `tgtrunkd` background daemon with `auto-launch` login startup, and `tgtrunk daemon` CLI routing *(TUI thin-client migration deferred pending TUI redesign)*
4. **M3:** Stateless `tgtrunk-tray` system tray (`tray-icon` + `muda` over `tgtrunk-ipc`, bundled alongside `tgtrunk` and `tgtrunkd`) *(Tauri v2 desktop window follows later)*
5. **M3.5a:** Separate `$0` virtual `TgTrunk` mount (read/hydrate/pin/free-space, `KeepRemote` hide-delete, same-channel rename; Windows `cfapi`, Linux `fuser`, macOS `~/TgTrunk` Finder Tags/Comments)
6. **M4+:** `M3.5b` write-back uploads, cross-platform installers/CI, and mobile path (Android, iOS)

## Docs
- Design spec: [docs/superpowers/specs/2026-12-27-gdrive-tui-nm-design.md](docs/superpowers/specs/2026-12-27-gdrive-tui-nm-design.md)
- Implementation plan: [docs/superpowers/plans/2026-12-27-gdrive-tui-nm.md](docs/superpowers/plans/2026-12-27-gdrive-tui-nm.md)
- Domain glossary: [GLOSSARY.md](GLOSSARY.md)
- Rust & crate rules: [docs/rust.md](docs/rust.md)
- OS matrix: [docs/os-matrix.md](docs/os-matrix.md)
- Learnings: [docs/learnings.md](docs/learnings.md)
- Decisions: [docs/adr/0001-core-stack.md](docs/adr/0001-core-stack.md)
- Agent index: [AGENTS.md](AGENTS.md)
