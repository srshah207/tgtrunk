# TgTrunk M3 System Tray & M3.5a Separate `$0` Virtual Mount Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver `M3` (native system tray icon via `tray-icon` + `muda` talking solely to `tgtrunk-ipc`) and `M3.5a` (separate `$0` virtual `TgTrunk` mount with nullable `local_root`, persistent `mount_node_state`, read/hydrate/pin/free-space, `KeepTelegram` hide-delete, and same-channel renames across Windows `cfapi`, Linux `fuser`, and macOS `~/TgTrunk` Finder Tags/Comments).

**Architecture:** `tgtrunk-tray` is a thin stateless binary over `SyncDaemonClient` (`tgtrunk-ipc`). For `M3.5a`, migration `0005_mount_state` makes `sync_bindings.local_root` nullable (one canonical path per binding, zero 2× SSD copy) and persists `PinnedOffline`/`DirtyLocal` state; a pure mount state machine in `tgtrunk-engine` drives optional in-process OS adapters (`tgtrunk-mount-windows` using `cloud-filter`, `tgtrunk-mount-linux` using `fuser`, and macOS `~/TgTrunk` + Finder Tags/Comments) hosted directly inside `tgtrunkd`.

**Architecture Diagram:**

```mermaid
graph TD
    TRAY["tgtrunk-tray (M3)\ntray-icon 0.29 + muda 0.22"] <--> IPC["tgtrunk-ipc (SyncDaemonClient)"]
    IPC <--> DAEMON["tgtrunkd (single owner)"]
    DAEMON --> ENG["tgtrunk-engine\nMultiBindingCoordinator + MountStateMachine"]
    ENG --> WIN["tgtrunk-mount-windows\ncloud-filter 0.0.6 (cfapi) + root desktop.ini + HKCU menu"]
    ENG --> LNX["tgtrunk-mount-linux\nfuser 0.19 (FUSE 3)"]
    ENG --> MAC["macOS ~/TgTrunk\nFinder Tags & Comments ($0)"]
    ENG --> DB["SqliteWorkspaceStore (0005_mount_state)"]
```

**Tech Stack:** Rust edition 2024 (`1.100`), `tray-icon 0.29.0` (`MIT OR Apache-2.0`), `muda 0.22.3` (`Apache-2.0 OR MIT`), `cloud-filter 0.0.6` (`MIT`, Windows-only), `fuser 0.19.0` (`MIT`, Linux-only), `rusqlite_migration 2.9`, existing `tgtrunk-ipc` / `tgtrunk-daemon` / `tgtrunk-engine`.

**Spec:** [2026-12-27-background-daemon-mount-design.md](../specs/2026-12-27-background-daemon-mount-design.md) *(this plan covers `M3` + `M3.5a`; `M3.5b` write-back uploads gets a focused follow-up plan after `M3.5a` proves solid).*

> [!IMPORTANT]
> `M2.5` shipped `0004_autostart_pref`, so `M3.5a` uses **`0005_mount_state.{up,down}.sql`** (never modify shipped `0001`–`0004` migrations). Zero paid signing certs — `$0` forever.

## Global Constraints

- Acyclic crate DAG (`docs/rust.md`): `tgtrunk-model` zero I/O; `tgtrunk-mount-*` depend only on `tgtrunk-model`/`tgtrunk-fs` (hosted inside `tgtrunk-daemon`, never inside `tgtrunk-engine`); `tray-icon`/`muda` live strictly in `tgtrunk-tray`.
- Rust lints: `unsafe_code = "forbid"`, `unused_must_use = "deny"`, `clippy --workspace --all-targets -- -D warnings`, `cargo deny check licenses bans sources`.
- Preserve raw files byte-for-byte; zero `desktop.ini` inside synced subfolders (**root `TgTrunk` folder ONLY** on Windows); zero numeric channel IDs in mounted folder names or tray menu; explicit per-OS `#[cfg(target_os = "...")]` (`UnsupportedOs` on Android/iOS).
- Stopping `tgtrunkd` / updating disconnects OS mount callbacks only (never unregisters Windows Sync Root placeholders or deletes `PinnedOffline` files).
- Never touch live `C:\Users\shubh\AppData\Local\tgtrunk\data\local.db` or `tui/*` files in tests.

## Review Focus

1. **Non-empty unowned `%USERPROFILE%\TgTrunk` / `~/TgTrunk` directory:** mount startup must refuse to register/mount unless the directory is empty or contains `.tgtrunk-mount` — pinned by test in Task 4.
2. **Duplicate channel titles or `remote_prefix` inside virtual mount:** deterministic disambiguation (`Courses`, `Courses - Math`, `Courses (2)`) must never emit numeric channel IDs and must pass OS filename checks — pinned by test in Task 4.
3. **`KeepRemote` delete and cross-channel move inside mount:** deleting inside a `KeepRemote` mount-only binding must record `local_dismissed_nodes` (leaving Telegram safe), and moving across channels must return a typed rejection — pinned by tests in Task 4.
4. **LRU mount cache eviction with `PinnedOffline` / `DirtyLocal` files:** automatic cleanup must evict oldest unpinned clean `Synced` entries first and never evict `PinnedOffline` or `DirtyLocal` rows — pinned by test in Task 4.
5. **Root-only Windows `desktop.ini` and `Close tray icon` vs `Stop background sync`:** Windows setup must write `desktop.ini` solely in the root `TgTrunk` folder (never subfolders); closing the tray must NOT send `shutdown_for_update()` — pinned by tests in Tasks 2 & 5.

---

### Task 1: Add `M3.5a` Mount Types & `VirtualDriveProvider` Port (`tgtrunk-model`)

**Files:**
- Create: `crates/tgtrunk-model/src/mount_types.rs`
- Modify: `crates/tgtrunk-model/src/types.rs` (make `SyncBinding::local_root: Option<PathBuf>`? Wait — confirm additive transition: keep `Option<PathBuf>` behind a clean helper or update callers cleanly in one atomic pass; document choice via `Ruling:` if keeping backward compat helper!)
- Modify: `crates/tgtrunk-model/src/ports.rs` (add `VirtualDriveProvider` trait + `pin_node`, `dehydrate_node`, `rename_virtual_path`, `delete_virtual_path` on `SyncDaemonClient`)
- Modify: `crates/tgtrunk-model/src/lib.rs`

- [ ] **Step 1: Write failing unit tests in `mount_types.rs`** covering `HydrationState` (`Cloud`, `Hydrating`, `Synced`, `PinnedOffline`, `DirtyLocal`, `Error`), `MountDisplayName` disambiguation contract, and `VirtualDriveProvider` `Send + Sync`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-model`** — expect FAIL.
- [ ] **Step 3: Implement `mount_types.rs`, extend `ports.rs`/`lib.rs` (zero I/O).**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-model`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(model): add virtual mount types and VirtualDriveProvider port"`.

---

### Task 2: Build `tgtrunk-tray` Thin System Tray Binary (`M3`)

**Files:**
- Modify: `Cargo.toml` (add `tray-icon = "0.29.0"`, `muda = "0.22.3"`, workspace member `crates/tgtrunk-tray`)
- Create: `crates/tgtrunk-tray/Cargo.toml`
- Create: `crates/tgtrunk-tray/src/menu.rs` (pure menu model + `TrayIconState` mapping: `Idle`, `Syncing`, `Paused`, `Warning`)
- Create: `crates/tgtrunk-tray/src/main.rs` (event loop over `SyncDaemonClient`, `Close tray icon` exits locally while `Stop background sync` calls `shutdown_for_update()`)
- Create: `crates/tgtrunk-tray/tests/menu_model.rs`

- [ ] **Step 1: Write failing tests in `menu_model.rs`** asserting 4 icon states (`Idle`, `Syncing`, `Paused`, `Warning`), top active transfer formatting, conditional `"3 deletes paused · Review"` item, zero numeric channel IDs, and verifying `MenuAction::CloseTray` never triggers `shutdown_for_update()` while `MenuAction::StopDaemon` does (against `FakeDaemonClient`).
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-tray`** — expect FAIL.
- [ ] **Step 3: Implement `menu.rs` and `main.rs` reusing `tray-icon`, `muda`, `open`, and `tgtrunk-ipc`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-tray`, `cargo clippy --offline -p tgtrunk-tray --all-targets -- -D warnings`, and `cargo deny check licenses bans sources`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(tray): add tgtrunk-tray binary over SyncDaemonClient"`.

---

### Task 3: Add Reversible `0005_mount_state` Migration (`tgtrunk-store`)

**Files:**
- Create: `crates/tgtrunk-store/migrations/0005_mount_state.up.sql`
- Create: `crates/tgtrunk-store/migrations/0005_mount_state.down.sql`
- Modify: `crates/tgtrunk-store/src/migrations.rs`
- Modify: `crates/tgtrunk-store/src/workspace_store.rs` (persist `mount_node_state` CRUD + nullable `local_root` support)

- [ ] **Step 1: Write failing migration + store tests** covering `Migrations::validate()`, `0004 -> 0005 -> 0004 -> 0005`, mount-only binding with `local_root = NULL`, and `mount_node_state` CRUD (`pinned_offline`, `dirty_local`, `hydration_state`, `updated_at`).
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-store`** — expect FAIL.
- [ ] **Step 3: Implement paired `0005_mount_state.{up,down}.sql` and `workspace_store.rs` methods.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-store`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(store): add reversible 0005 migration for nullable local_root and mount state"`.

---

### Task 4: Pure Mount State Machine, Folder Naming, Ownership Marker & LRU Eviction (`tgtrunk-engine`)

**Files:**
- Create: `crates/tgtrunk-engine/src/mount_state.rs`
- Modify: `crates/tgtrunk-engine/src/lib.rs`
- Create: `crates/tgtrunk-engine/tests/mount_state_tests.rs`

- [ ] **Step 1: Write failing tests** covering:
  - `ensure_owned_mount_root(path)` (accepts empty dir or `.tgtrunk-mount` marker; refuses non-empty unowned dir).
  - `compute_mount_folder_names(bindings)` (`Courses`, `Courses - Math`, `Courses (2)`, zero numeric IDs).
  - `Cloud -> Hydrating -> Synced -> PinnedOffline -> Dehydrated` transitions.
  - `KeepRemote` delete records `local_dismissed_nodes` (Telegram untouched); cross-channel move returns typed error.
  - `select_lru_evictions(entries, max_bytes)` skips `PinnedOffline` and `DirtyLocal`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-engine --test mount_state_tests`** — expect FAIL.
- [ ] **Step 3: Implement pure `mount_state.rs` reusing `tgtrunk-model` types.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-engine --test mount_state_tests`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(engine): add pure virtual mount state machine and naming rules"`.

---

### Task 5: Windows `$0` CFAPI Adapter (`crates/tgtrunk-mount-windows`)

**Files:**
- Modify: `Cargo.toml` (target-gated `cloud-filter = "0.0.6"`, workspace member `crates/tgtrunk-mount-windows`)
- Create: `crates/tgtrunk-mount-windows/{Cargo.toml,src/lib.rs,src/desktop_ini.rs,src/context_menu.rs,tests/windows_mount.rs}`

- [ ] **Step 1: Write failing tests** verifying: `write_root_desktop_ini(root)` writes custom icon/tooltip **strictly in `root`** (never in subfolders) and `build_hkcu_open_menu_entries(exe_path)` targets `HKCU\Software\Classes` only. Add `#[cfg(target_os = "windows")]` `#[ignore]` smoke test for temp Sync Root register → placeholder hydrate byte-for-byte → disconnect keeping placeholder intact.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-mount-windows`** — expect FAIL.
- [ ] **Step 3: Implement `VirtualDriveProvider` over `cloud-filter` (`FetchData`, `CancelFetch`, `NotifyRename`, `NotifyDelete`, disconnect-without-unregister on stop), `desktop_ini.rs`, and `context_menu.rs` (`UnsupportedOs` stub off Windows).**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-mount-windows`, `clippy`, and `cargo deny check licenses bans sources`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(mount): add $0 Windows cfapi sync root and root-only desktop.ini"`.

---

### Task 6: Linux FUSE 3 (`tgtrunk-mount-linux`) & macOS `$0` Finder Tags (`tgtrunk-daemon`)

**Files:**
- Modify: `Cargo.toml` (target-gated `fuser = "0.19.0"`, workspace member `crates/tgtrunk-mount-linux`)
- Create: `crates/tgtrunk-mount-linux/{Cargo.toml,src/lib.rs,tests/linux_mount.rs}`
- Create: `crates/tgtrunk-daemon/src/macos_mount.rs` (`~/TgTrunk` Finder Tag + Spotlight Comment xattr helper, explicit `#[cfg(target_os = "macos")]` + `UnsupportedOs` off macOS)
- Modify: `crates/tgtrunk-daemon/src/backend.rs` (host in-process `VirtualDriveProvider` per OS; disconnect callbacks only on `ShutdownForUpdate`)

- [ ] **Step 1: Write failing tests** for Linux inode mapping / rename / cross-channel move rejection (plus `#[ignore]` temp `fuser` mount smoke test) and macOS Finder tag/comment plist/xattr payload formatter.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-mount-linux -p tgtrunk-daemon`** — expect FAIL.
- [ ] **Step 3: Implement Linux `fuser` callbacks (`lookup`, `getattr`, `readdir`, `open`, `read`, `rename`, `unlink`), macOS `~/TgTrunk` helper, and wire into `tgtrunk-daemon` + `tgtrunk-ipc` commands (`PinNode`, `DehydrateNode`, `RenameVirtualPath`, `DeleteVirtualPath`).**
- [ ] **Step 4: Run full workspace verification (`fmt`, `clippy -D warnings`, `test --workspace`, `build -p tgtrunk-cli -p tgtrunk-daemon -p tgtrunk-tray`, `cargo deny check licenses bans sources`).**
- [ ] **Step 5: Commit** — `git commit -m "feat(mount): add linux fuser and macos finder-tag mount adapters"`.

---

### Task 7: Docs & `release.yml` Tray Packaging

**Files:**
- Modify: `.github/workflows/release.yml` (include `tgtrunk-tray` alongside `tgtrunk` and `tgtrunkd`)
- Modify: `GLOSSARY.md`, `docs/os-matrix.md`, `docs/rust.md`, `docs/learnings.md`, `README.md`

- [ ] **Step 1: Update `.github/workflows/release.yml` and all 5 docs** (zero drift: `$0` design, `VirtualDriveProvider`, `tgtrunk-tray`, root-only `desktop.ini`, macOS Finder Tags, `0005_mount_state`).
- [ ] **Step 2: Run final workspace verification (`fmt`, `clippy -D warnings`, `test --workspace`, `cargo deny`).**
- [ ] **Step 3: Commit** — `git commit -m "docs(repo): document M3 tray and M3.5a virtual mount architecture"`.
