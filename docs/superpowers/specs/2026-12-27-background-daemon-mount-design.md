# TgTrunk Background Sync Daemon, Tray & Separate Virtual Mount Design

**Date:** 2026-12-27
**Status:** Approved (user-approved after builder check + Steve Jobs `$0` design review)
**Follows:** [2026-12-27-gdrive-tui-nm-design.md](2026-12-27-gdrive-tui-nm-design.md)
**Scope:** `$0` multi-milestone design (`M2.5` background daemon + autostart + shared IPC core → `M3` tray icon → `M3.5a` read/hydrate/rename virtual mount → `M3.5b` write-back uploads)

---

## 1. Intent & the Why

Today `tgtrunk watch` only syncs while a terminal window stays open, and two processes cannot safely open TDLib's `db_dir` or SQLite `local.db` at the same time. Opening `Browse only` (`OnDemand`) files also requires pressing `[d] Download` inside the TUI.

**North star:** *One folder, zero terminal, zero cost (`$0` forever), every byte intact.*

1. Sync quietly in the background from OS login — no terminal window required.
2. Show live status (`Idle`, `Syncing`, `Paused`, `Warning`) next to the system clock.
3. Expose Telegram channels as a **separate `$0` virtual `TgTrunk` place** in Explorer / Finder / Linux — browse placeholders at 0 bytes, double-click to hydrate directly in place, and avoid 2× SSD duplication.
4. Build the shared control core **once** so `tgtrunk tui`, CLI, tray, future desktop app, virtual mounts, and mobile reuse the exact same contract.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **One background owner (`tgtrunkd`):** single process owns TDLib, `SqliteWorkspaceStore` (`local.db`), `MultiBindingCoordinator::watch()`, filesystem watching, and in-process Windows/Linux mount adapters.
- **Shared control contract (`tgtrunk-ipc`):** typed client/server protocol over OS local sockets (Windows named pipe / Unix domain socket) reused by `tgtrunk tui`, CLI, tray, and future desktop apps.
- **Auto-start at login:** one visible toggle at the end of `1B` onboarding (**checked by default** — never silent, never buried) backed by `auto-launch` and mirrored in `6A Settings`.
- **Native system tray (`M3`):** at-a-glance icon state and quick actions (`Open TgTrunk folder`, `Open dashboard`, `Pause / Resume all`, `Fix paused deletes`, `Start at login`, `Close tray icon`, `Stop background sync`).
- **One canonical path per binding (`M3.5`, `0004` migration):**
  - `Mirror` bindings keep their existing `local_root` (`NOT NULL`) — **never** duplicated into `TgTrunk` or a second `mount-cache/`.
  - Mount-only / `Browse only` bindings set `local_root = NULL` and live directly inside the `TgTrunk` mount folder.
- **Zero-cost OS integration (`$0` forever):**
  - **Windows:** Explorer sidebar **Sync Root** via built-in Cloud Filter API (`cfapi`, wrapped by `cloud-filter` crate — zero kernel driver, zero paid cert) + `HKCU\Software\Classes` right-click `"Open in TgTrunk"` + `desktop.ini` icon/tooltip **strictly on the root `TgTrunk` folder** (never inside synced subfolders).
  - **Linux:** userspace FUSE 3 mount at `~/TgTrunk` via `fuser`.
  - **macOS:** `~/TgTrunk` folder backed by background sync + `$0` Finder Tags & Spotlight Comments (`Telegram: <channel>`) — zero Swift/Xcode/Apple Developer ID required.
- **Zero core rewrite:** reuse `MultiBindingCoordinator`, `SyncMode::OnDemand`, `fetch_node`, `DryRunPreview`, `LocalDeletePolicy`, mass-delete guard, and raw byte-for-byte storage untouched.

### Non-Goals
- Paid code-signing certificates (`$0` budget forever): no paid Windows EV/OV sparse-package cert and no `$99/yr` macOS Apple Developer ID / `NSFileProviderReplicatedExtension` in core scope. (Both remain optional future add-ons only if ever funded.)
- Explorer custom `Channel` column (requires signed sparse package / COM Property Handler; keep the real sortable `Channel` column inside `tgtrunk tui`).
- Literal Windows drive letter (`T:\`) via WinFsp (user picked Explorer sidebar Sync Root via built-in `cfapi`).
- Encrypting, compressing, wrapping, or splitting user files.
- Writing `desktop.ini` inside synced user subfolders (pollutes local scans, leaks across macOS/Linux, breaks raw-files-only promise).
- Dual-mode `Mirror` + `cfapi` overlap on the same binding (one binding owns one canonical path).
- Cross-channel moves in `M3.5a`/`M3.5b` (blocked with a clear reason because channels have separate Loro logs and message IDs).
- Android/iOS background daemon or mount (mobile consumes `tgtrunk-engine` directly in `M4+`).

### Anti-Goals (Failure even if it technically runs)
- Allowing two processes to open TDLib's `db_dir` or write `local.db` concurrently.
- Opening a localhost TCP port (must use user-scoped OS local sockets only).
- Quietly doubling SSD usage via a hidden second `mount-cache/` copy of `Mirror` bindings.
- Closing `tgtrunk tui` or the tray icon stopping background sync unexpectedly.
- Showing numeric Telegram channel IDs in mounted folder names or default tray/UI surfaces.
- Bypassing `OnLocalDelete` policy or the mass-delete guard when deleting inside the mount.
- Shipping silent OS fallthroughs (keep explicit per-OS `#[cfg(target_os = "...")]` per `docs/os-matrix.md`).

---

## 3. Constraints

- **Acyclic crate DAG (`docs/rust.md`):** `tgtrunk-model` stays zero-I/O; leaf adapters never depend on each other; `tgtrunk-engine` never imports `tgtrunk-fs`, UI crates, or mount crates; UI/tray/updater crates live at the binary/app edge.
- **Workspace lints:** `unsafe_code = "forbid"`, `unused_must_use = "deny"`, `clippy --workspace --all-targets -- -D warnings`, `cargo deny check licenses bans sources`.
- **Single-binary Windows constraint:** ship `tgtrunkd` as a dedicated background binary (`windows_subsystem = "windows"` on Windows, logs written to `<log_dir>/tgtrunkd.log`) so login startup flashes zero console window while `tgtrunk.exe` stdout/`--help` stays normal in PowerShell.
- **Engine invariants:** preserve `ac5f59c` (`CachedSnapshot` / no `record_self_msg_id` on `snapshot.loro`), never touch shipped `0001`/`0002`/`0003` migrations (new schema changes go in `0004_mount_state.{up,down}.sql`), preserve raw files byte-for-byte, preserve Windows 8 MiB stack reserve + `tgtrunk-tdlib-recv` thread.
- **Mature crates first (verified on crates.io):**
  - `interprocess 2.4.3` (`0BSD OR Apache-2.0`, Tokio async local sockets: Windows named pipes + Unix domain sockets; satisfies `deny.toml` via `Apache-2.0`).
  - `std::fs::File::try_lock()` (built into Rust 1.100 stdlib — zero extra lockfile crate).
  - `auto-launch 0.6.1` (`MIT`) for login startup.
  - `tray-icon 0.29.0` (`MIT OR Apache-2.0`) for system tray icon & menu (`M3`).
  - `cloud-filter` (`MIT`) for safe Windows `cfapi` wrapper (`M3.5`, keeps `unsafe_code = "forbid"` in workspace crates; verify exact latest version at `cargo fetch`).
  - `fuser 0.19.0` (`MIT`) for Linux FUSE 3 (`M3.5`).
- **Zero-context first-time UX:** opening `tgtrunk tui` auto-starts `tgtrunkd` if stopped, shows live connecting/restarting progress, and prompts clearly on version mismatch.

---

## 4. Approaches Considered & Decision

| Approach | Single DB Owner? | Idle RAM | TUI + Tray + Mount Coexist? | Cost | First Usable Win |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **1. `tgtrunkd` + shared `tgtrunk-ipc` + phased `M2.5 → M3 → M3.5a → M3.5b`** *(selected)* | Yes | ~40–80 MB | Yes (always) | `$0` | `M2.5` (~1–2 days) |
| 2. Tauri v2 monolith owns TDLib directly | Yes | ~150 MB+ | No (UI owns DB; CLI/TUI block) | `$0` | `M3` (~1–2 weeks) |
| 3. `tgtrunkd` + virtual mount first (no tray) | Yes | ~40–80 MB | Yes (no tray status) | `$0` | `M2.5 + M3.5a` (~2 weeks) |

- **Decision (user-approved):** **Approach 1** (1 background helper, many thin windows sharing one core and one local pipe) + **Windows Option A** (built-in `cfapi` sidebar Sync Root, `$0`) + **Steve Jobs `$0` cuts** (no paid macOS File Provider, one canonical path per binding, root-only `desktop.ini`, `M3.5a` read/hydrate before `M3.5b` write-back).

---

## 5. Architecture & Module Design

```mermaid
flowchart LR
    subgraph CLIENTS["Thin Clients (stateless UI)"]
        TUI["tgtrunk tui / CLI"]
        TRAY["tgtrunk-tray (M3)\ntray-icon"]
    end

    subgraph SHARED["Shared Contract (built once)"]
        IPC["tgtrunk-ipc\nSyncDaemonClient + framed JSON\nover interprocess local socket"]
    end

    subgraph DAEMON["tgtrunkd (1 process, starts at login)"]
        SRV["IpcServer + LockGuard\n(File::try_lock)"]
        COORD["MultiBindingCoordinator\n(existing tgtrunk-engine)"]
        MOUNT["In-process VirtualDriveProvider\nWin: cfapi (cloud-filter)\nLinux: FUSE 3 (fuser)\nmacOS: ~/TgTrunk + Finder tags"]
        STORE["SqliteWorkspaceStore + TDLib\n+ tgtrunk-secrets (single owner)"]
    end

    TUI <--> IPC
    TRAY <--> IPC
    IPC <--> SRV
    SRV <--> COORD
    MOUNT <--> COORD
    COORD <--> STORE
```

### 5.1 Shared Core & Daemon (`M2.5`)

1. **`tgtrunk-model` (zero I/O additions):**
   - Domain types: `DaemonProtocolVersion`, `DaemonStatus`, `DaemonHealth` (`Running`, `Starting`, `Syncing`, `Paused`, `NeedsAuth`, `VersionMismatch`), `DaemonCommand`, `DaemonResponse`, `DaemonEvent`, `MountRootConfig`, `VirtualMountEntry`, `HydrationState` (`Cloud`, `Hydrating`, `Synced`, `PinnedOffline`, `DirtyLocal`, `Error`), `MountDisplayName`.
   - Port traits:
     - `SyncDaemonClient` (async trait): `handshake()`, `status()`, `list_bindings()`, `list_entries(binding_id, rel_dir)`, `subscribe_events()`, `sync_now(binding_id)`, `fetch_node(binding_id, node_id, progress)`, `pin_node(binding_id, node_id, pinned)`, `dehydrate_node(binding_id, node_id)`, `rename_virtual_path(binding_id, from_rel, to_rel)`, `delete_virtual_path(binding_id, rel_path)`, `confirm_blocked_deletes(binding_id, decision)`, `set_paused(binding_id, paused)`, `set_all_paused(paused)`, `preview_binding(draft)`, `create_binding(draft)`, `update_binding_rules(id, rules)`, `remove_binding(id)`, `create_channel(title)`, `save_ui_preferences(prefs)`, `onboarding_*`, `sign_out()`, `shutdown_for_update()`.
     - `VirtualDriveProvider` (trait, hosted in-process inside `tgtrunkd`): `register_root(cfg)`, `unregister_root()`, `publish_entries(entries)`, `report_hydration_progress(entry_id, done, total)`, `notify_entry_changed(entry)`, `run(coordinator, cancel)`.

2. **`tgtrunk-ipc` (new crate, depends on `tgtrunk-model` only):**
   - Uses `interprocess 2.4.3` (Tokio local sockets) + length-prefixed (`u32` LE, capped at 16 MiB) `serde_json` frames.
   - Endpoint naming (explicit per-OS `#[cfg(target_os = "...")]`):
     - **Windows:** `\\.\pipe\tgtrunk-<user-sid-or-hash>` (current-user-only DACL).
     - **macOS / Linux:** `<runtime_dir>/tgtrunk/tgtrunkd.sock` inside a `0700` dir with `0600` socket permissions (fallback `<app_data_dir>/run/tgtrunkd.sock` if `XDG_RUNTIME_DIR` is unset; assert socket path fits macOS 104-byte `sun_path` limit).
   - Handshake checks `DaemonProtocolVersion`, `daemon_version` (`env!("CARGO_PKG_VERSION")`), and `pid`. Mismatch returns `TgTrunkError::DaemonVersionMismatch { running, expected }`.
   - IPC never returns secrets (`api_id`/`api_hash`) to clients; daemon reads `tgtrunk-secrets` directly (clients send credentials only during `1B` Step 1 onboarding).
   - Exports `FakeDaemonClient` / loopback test harness (under `test-support` feature) so TUI, tray, and tests run without TDLib.

3. **`tgtrunk-daemon` (new crate + `tgtrunkd` binary):**
   - Acquires `<data_dir>/tgtrunkd.lock` via `std::fs::File::try_lock()`; writes `{ pid, version, protocol_version }`. Second instance detects held lock, pings IPC; if alive, exits `0` cleanly.
   - Owns `SqliteWorkspaceStore`, `TdlibTransport`, `MultiBindingCoordinator`, `auto-launch` registrar, `IpcServer` (fan-out broadcast with `DaemonEvent::ResyncRequired` on lag), and the in-process `VirtualDriveProvider` (`M3.5`).
   - Windows builds `tgtrunkd.exe` with `windows_subsystem = "windows"` and writes structured logs to `<log_dir>/tgtrunkd.log`.
   - `DaemonAutoStart` wraps `auto-launch 0.6.1` per-OS (`Windows` HKCU Run key, `macOS` `LaunchAgent` plist, `Linux` XDG `.desktop`); returns `UnsupportedOs` on Android/iOS.
   - `1B` onboarding adds one visible checkbox at the end: `Start at login` (**checked by default**). `6A Settings -> Sync defaults` mirrors the same toggle.

4. **Thin `tgtrunk` CLI & TUI (`M2.5` migration of `tgtrunk-cli`):**
   - `tgtrunk tui` and `tgtrunk watch` attach to running `tgtrunkd`, or auto-spawn `tgtrunkd` detached from the install dir with live `Starting background sync...` status (bounded wait, prompt restart on `DaemonVersionMismatch`).
   - One-shot `tgtrunk sync` and `tgtrunk status` reuse running `tgtrunkd` if alive; if `tgtrunkd` is not running, they run directly and exit cleanly **without leaving a surprise background daemon running**.
   - Add `tgtrunk daemon start|stop|status|restart|autostart on|off`.
   - Update `release_updater.rs` bundle manifest & swap: include `tgtrunkd` (and `tgtrunk-tray` in `M3`); send `shutdown_for_update()`, wait for `tgtrunkd.lock` release, swap atomically with sibling `.bak`, then restart `tgtrunkd`.

---

### 5.2 Tray Icon (`M3`)

- New thin crate `crates/tgtrunk-tray` using `tray-icon 0.29.0` talking strictly to `SyncDaemonClient`.
- **4 icon states:** `Idle`, `Syncing`, `Paused`, `Warning` (amber — mass-delete guard, auth needed, or OS-skipped items).
- **Menu items:** status + top active transfer (`file · 42% · 1.8 MB/s`), conditional alert (`3 deletes paused · Review`), `Open TgTrunk folder`, `Open dashboard (TUI)`, `Pause all syncing` / `Resume all syncing`, `Start at login` toggle, `Close tray icon` (keeps `tgtrunkd` running), `Stop background sync` (explicitly stops `tgtrunkd`).

---

### 5.3 Separate `$0` Virtual Mount (`M3.5a` → `M3.5b`)

#### Single Canonical Path & `0004_mount_state` Migration
- Add reversible migration `0004_mount_state.{up,down}.sql`:
  - Make `sync_bindings.local_root` **nullable** (`NULL` = mount-only binding living directly inside `TgTrunk\<Channel>`).
  - Add `mount_node_state` table (`binding_id`, `node_id`, `hydration_state`, `pinned_offline`, `dirty_local`, `staged_path`, `last_error`, `updated_at`) so `PinnedOffline` and `DirtyLocal` survive daemon crashes/reboots.
- **No 2× disk duplication:**
  - `Mirror` binding (`local_root = Some(path)`): files live strictly at `local_root` (not mirrored again inside `TgTrunk`).
  - Mount-only / `Browse only` binding (`local_root = None`): files live directly inside `TgTrunk\<Channel Display Name>` (default root per OS below).
- **Default mount root (explicit `#[cfg(target_os = "...")]`):**
  - **Windows:** `%USERPROFILE%\TgTrunk` (registered as Explorer **Sync Root** via `cloud-filter`).
  - **macOS:** `~/TgTrunk` (regular folder with `$0` Finder Tags & Spotlight Comments: `Telegram: <channel>`).
  - **Linux:** `~/TgTrunk` (FUSE 3 mount via `fuser 0.19.0`).
  - **Android / iOS:** `Err(TgTrunkError::UnsupportedOs { os, feature: "virtual_mount" })`.
- **Ownership marker:** refuse to register/mount over a non-empty directory lacking `.tgtrunk-mount`.
- **Folder naming:** top-level folders use **channel title** (never numeric channel ID). Deterministic disambiguation: `Courses`, `Courses - Math` (non-empty `remote_prefix`), or `Courses (2)` on collision; sanitized via `tgtrunk-fs`.

#### Phase `M3.5a` — Read, Hydrate, Pin/Free Space, Hide Delete & Same-Channel Rename
- **Placeholder hydration:** `Cloud` (0 local bytes) → double-click/open → `Hydrating` (calls `fetch_node`, streams progress) → `Synced`.
- **Pin / Free up space:** `PinnedOffline` protects from bounded LRU cache eviction (configurable in `6A Settings -> Storage`); `dehydrate_node` deletes local bytes while keeping the Telegram copy safe. Applies only to mount-only (`local_root = NULL`) bindings.
- **`KeepTelegram` delete rule:** deleting inside a `KeepTelegram` mount records the item in `local_dismissed_nodes` (hides locally, Telegram stays untouched; restore anytime via `Re-sync dismissed` in `3A Folders`). `Mirror` bindings continue through existing delete + mass-delete guard logic.
- **Rename / move rule:** same-channel file/folder renames map directly to Loro `move_node` / metadata rename (`rename_virtual_path`). Cross-channel moves are **blocked** with a clear message (separate Loro logs and Telegram message IDs).
- **Windows `$0` polish:**
  - `desktop.ini` custom TgTrunk icon + root tooltip (`TgTrunk · Telegram folder sync`) written **strictly in the root `TgTrunk` folder** — **never inside synced subfolders**.
  - Per-user right-click registry entry (`HKCU\Software\Classes`) `"Open in TgTrunk"` launching `tgtrunk tui` focused on that folder (no paid signing cert).
  - Bare `CfRegisterSyncRoot` (`$0`, unpackaged) — full Explorer right-click `Always keep on this device` / `Free up space` Shell verbs remain documented as optional signed sparse-package follow-up if ever funded.

#### Phase `M3.5b` — Write-Back Uploads (`DirtyLocal`)
- Writes inside a mount-only binding stage to local cache, persist `DirtyLocal` in `mount_node_state`, debounce after file close, and upload raw bytes as a new Telegram message via existing `MultiBindingCoordinator`.
- **Remote conflict:** match existing TgTrunk policy (keep both copies, zero data loss, amber notice).
- **> 2 GiB edit:** reject upload cleanly, preserve local file in cache, emit `Warning` event in tray/TUI.
- **Crash / reboot recovery:** on startup, `tgtrunkd` replays persisted `DirtyLocal` rows and resumes upload retries.

#### Mount Lifecycle Rules
- On `Stop background sync` or `ShutdownForUpdate`: **disconnect callbacks only** — keep Windows Sync Root registered so placeholders and `PinnedOffline` state survive (matching OneDrive). Unregister only on explicit uninstall / `Remove mount`.
- On `sign_out`: disconnect mount cleanly while preserving `PinnedOffline` and `DirtyLocal` files intact on disk.
- On `M3.5` in-process hosting: `tgtrunk-mount-windows` and `tgtrunk-mount-linux` compile as optional platform crates hosted **inside `tgtrunkd`** — zero extra binaries, zero socket serialization hop per file read/write.

---

## 6. Error Handling & Edge Cases

- **Stale lock / crashed `tgtrunkd`:** kernel releases `File::try_lock()` on exit; next spawn removes orphaned Unix socket and starts fresh.
- **Spawn race:** two clients launch `tgtrunkd`; loser fails `try_lock()`, pings winner over IPC, and exits `0`.
- **Lagged IPC subscriber:** broadcast overflow emits `DaemonEvent::ResyncRequired`; clients re-fetch snapshots.
- **Offline hydration:** OS callback returns recoverable network error (Windows `STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE`, Linux `ENETUNREACH`/`EIO`) and posts a `Warning` event; placeholder remains intact.
- **Unowned non-empty mount directory:** refuse to mount unless empty or contains `.tgtrunk-mount`.
- **Daemon update while TUI/tray/mount are open:** `release_updater` sends `ShutdownForUpdate`, disconnects callbacks cleanly, waits for lock release, swaps binaries via `.bak`, restarts `tgtrunkd`, and clients auto-reconnect.

---

## 7. Testing & Verification Strategy (TDD)

- **Shared IPC contract suite (`tgtrunk-ipc`):** run against both `FakeDaemonClient` and real loopback `interprocess` socket (handshake, version mismatch, 2 concurrent clients, lagged resync, `shutdown_for_update`).
- **Daemon lifecycle tests (`tgtrunk-daemon`):** `try_lock()` contention (second spawn exits `0`), stale Unix socket cleanup, graceful shutdown, fake `DaemonAutoStart` toggle, `1B` default-checked toggle propagation.
- **Schema & mount state-machine tests (`tgtrunk-store` / `tgtrunk-engine`):** `0004` `up → down → up` migration (nullable `local_root` + `mount_node_state`), deterministic folder disambiguation (no numeric IDs), `Cloud → Hydrating → Synced → PinnedOffline → Dehydrated`, `KeepTelegram` delete → `local_dismissed_nodes`, same-channel rename vs blocked cross-channel move, `DirtyLocal` reboot replay (`M3.5b`), > 2 GiB preservation, LRU eviction skipping pinned/dirty rows.
- **CLI/TUI thin-client tests (`tgtrunk-cli`):** `TestBackend` verifying `Starting background sync...`, `DaemonVersionMismatch` prompt, `1B` `Start at login` default ON, and `6A` toggle against `FakeDaemonClient`.
- **OS-gated smoke tests (`#[cfg(target_os = "...")]`):**
  - Windows: temp Sync Root register, placeholder hydrate round-trip byte-for-byte, disconnect keeping placeholders, root-only `desktop.ini` (zero subfolder `desktop.ini`).
  - Linux: temp `fuser` mount, read hydration, rename, unmount cleanly (`M3.5b` adds write/flush upload).
  - macOS: `~/TgTrunk` sync + Finder Tags/Comments xattr round-trip.

---

## 8. Left to the Builder

- Exact `serde_json` wire schema field names and `DaemonProtocolVersion` (starts at `1`).
- Exact IPC auto-spawn timeout (~10s), reconnect backoff (250ms→5s), and `M3.5b` dirty-write debounce (~2s).
- Exact tray icon SVG/RGBA pixel assets matching the monochrome + status-dot design language.
- Exact latest compatible version of `cloud-filter` verified against `crates.io` and `cargo deny` during `M3.5a` planning.
- Whether `M3` starts as `tray-icon` + native menu (opening `tgtrunk tui`) before adding a popover window.

### Settled Technical Calls
1. **Dedicated `tgtrunkd` binary** (`windows_subsystem = "windows"` on Windows) so CLI stdout stays intact and login launch flashes zero console window.
2. **Length-prefixed JSON (`u32` LE + `serde_json`)** over `interprocess` local sockets for debuggability and cross-language safety.
3. **In-process Windows/Linux mount adapters** hosted inside `tgtrunkd` (no extra daemon binaries or IPC hop per read/write).
4. **Callbacks disconnect only** on `Stop` / `ShutdownForUpdate` (keeps Windows Sync Root placeholders/pins intact); one-shot `tgtrunk sync` exits cleanly without leaving a surprise daemon running.
5. **Root-only `desktop.ini`** on Windows (never inside synced subfolders) and **`Start at login` checked by default as one visible toggle** at the end of `1B` onboarding.
