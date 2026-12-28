# TgTrunk M2.5 Background Daemon, Shared IPC & Login Autostart Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver `M2.5` from the approved `$0` design: fix the residual `reload_in_flight` bug, add shared local-socket IPC (`tgtrunk-ipc`), ship the windowless background owner daemon (`tgtrunkd`) with `auto-launch` login startup, and migrate `tgtrunk` CLI/TUI to thin clients with safe daemon-aware updates.

**Architecture:** One background binary (`tgtrunkd`) acquires `<data_dir>/tgtrunkd.lock` via stdlib `File::try_lock()`, owns `SqliteWorkspaceStore` (`local.db`), `TdlibTransport`, `tgtrunk-secrets`, and `MultiBindingCoordinator::watch()`, and serves typed length-prefixed JSON RPC over `interprocess` local sockets (Windows named pipe / Unix domain socket). `tgtrunk tui` and `tgtrunk watch` auto-spawn or attach to `tgtrunkd`, while one-shot `tgtrunk sync`/`status` reuse a running daemon or exit cleanly without leaving a background process behind.

**Architecture Diagram:**

```mermaid
graph TD
    subgraph "Thin Clients (stateless UI)"
        TUI["tgtrunk tui (1B Start at login + 6A mirror)"]
        CLI["tgtrunk daemon|sync|watch|status"]
    end
    subgraph "Shared IPC Contract"
        IPC["tgtrunk-ipc (interprocess + u32 LE JSON)"]
    end
    subgraph "tgtrunkd (single background owner)"
        LOCK["LockGuard (std::fs::File::try_lock)"]
        SRV["IpcDaemonServer + broadcast fan-out"]
        AUTO["DaemonAutoStart (auto-launch 0.6.1)"]
        COORD["MultiBindingCoordinator + SqliteWorkspaceStore + TDLib"]
    end
    TUI <--> IPC
    CLI <--> IPC
    IPC <--> SRV
    SRV <--> LOCK
    SRV <--> AUTO
    SRV <--> COORD
```

**Tech Stack:** Rust edition 2024 (`1.100`), `tokio`, `tokio-util`, `serde`, `serde_json`, `interprocess 2.4.3` (`0BSD OR Apache-2.0`, Tokio local sockets), `auto-launch 0.6.1` (`MIT`), `rusqlite_migration 2.9`, existing `tgtrunk-engine` / `tgtrunk-store` / `tgtrunk-transport-tdlib` / `tgtrunk-cli`.

**Spec:** [2026-12-27-background-daemon-mount-design.md](../specs/2026-12-27-background-daemon-mount-design.md) *(this plan implements `M2.5`; `M3` tray and `M3.5a`/`M3.5b` virtual mount get their own focused plans next).*

> [!IMPORTANT]
> `M2.5` adds `0004_autostart_pref.{up,down}.sql` for `ui_preferences.start_at_login` (`DEFAULT 1`). Shipped `0001`/`0002`/`0003` migrations remain untouched; `M3.5a` will use `0005_mount_state`.

## Global Constraints

- Acyclic crate DAG (`docs/rust.md`): `tgtrunk-model` has zero I/O; `tgtrunk-ipc` depends on `tgtrunk-model` only; `tgtrunk-engine` never imports `tgtrunk-fs`, `tgtrunk-ipc`, `tgtrunk-daemon`, or UI crates; `auto-launch` lives strictly in `tgtrunk-daemon` (never in `tgtrunk-model`/`tgtrunk-engine`).
- Rust lints: `unsafe_code = "forbid"`, `unused_must_use = "deny"`, `clippy --workspace --all-targets -- -D warnings`, `cargo deny check licenses bans sources`.
- Zero network sockets: use user-scoped OS local sockets only (Windows current-user named pipe; macOS/Linux `0600` Unix socket in `0700` dir, asserting macOS `sun_path <= 104` bytes). Never return `api_id`/`api_hash` over IPC.
- Preserve raw files byte-for-byte, `0001`/`0002`/`0003` shipped migrations, `.cargo/config.toml` `rustflags`, Windows 8 MiB stack reserve + `tgtrunk-tdlib-recv` thread, and `ac5f59c` (`CachedSnapshot` / no `record_self_msg_id` on `snapshot.loro`).
- Never modify or wipe live `C:\Users\shubh\AppData\Local\tgtrunk\data\local.db` in tests.
- Coding rules: strict newtypes, descriptive behavior-justified names (ban `util`/`helper`/`manager`/`data`/`handler`/`misc`/`info`), DRY/SOLID, `< 400` lines per `crates/tgtrunk-cli/src/tui/*.rs` file, 1-line *why* comments, Conventional Commits v1.0.0 (**single scope only**).
- UI rules: channel names only on default screens, zero emojis, zero exclamation marks in UI copy, explicit `#[cfg(target_os = "...")]` per `docs/os-matrix.md` (returning `Err(TgTrunkError::UnsupportedOs { ... })` on Android/iOS).

## Review Focus

1. **Transient store read error during TUI background reload:** `schedule_reload` must clear `reload_in_flight` and drain `reload_pending` even when `load_cached_snapshot` returns `None`, so reloads never freeze permanently — pinned by test in Task 1.
2. **Stale Unix socket / two clients racing to spawn `tgtrunkd`:** the second instance must detect the held `File::try_lock()`, ping the winner, and exit `0` cleanly; if the lock is free after a crash, the next instance must unlink the stale socket and bind cleanly — pinned by tests in Task 5.
3. **Protocol/binary version mismatch between `tgtrunk` and running `tgtrunkd`:** `handshake()` must return `TgTrunkError::DaemonVersionMismatch { running, expected }` without sending incompatible commands, and `tgtrunk tui` must offer a clear restart prompt — pinned by tests in Tasks 4 & 7.
4. **Slow/lagged IPC event subscriber (`broadcast::error::RecvError::Lagged`):** `IpcDaemonServer` must emit `DaemonEvent::ResyncRequired` so thin clients re-fetch `status()` + `list_bindings()` instead of silently losing state — pinned by test in Task 4.
5. **One-shot `tgtrunk sync` when `tgtrunkd` is stopped vs running, and update swap while `tgtrunkd` holds `local.db`:** `sync` must exit without leaving a surprise daemon running when stopped; `release_updater` must send `shutdown_for_update()` and wait for `tgtrunkd.lock` release before swapping binaries — pinned by tests in Task 6.

---

### Task 1: Fix Residual `reload_in_flight` Freeze Bug

**Files:**
- Modify: `crates/tgtrunk-cli/src/tui/backend.rs`
- Modify: `crates/tgtrunk-cli/src/tui/runtime.rs`
- Modify: `crates/tgtrunk-cli/src/tui/messages.rs`
- Test: `crates/tgtrunk-cli/src/tui/test_review_fixes.rs`

**Interfaces:**
- Produces: `RuntimeMsg::SnapshotLoaded(Option<Box<CachedSnapshot>>)` (replaces non-optional payload).

- [ ] **Step 1: Write failing test `snapshot_loaded_none_clears_reload_in_flight_and_drains_pending` in `crates/tgtrunk-cli/src/tui/test_review_fixes.rs`**
  - Set `ctx.reload_in_flight = true`, `ctx.reload_pending = true`, dispatch `RuntimeMsg::SnapshotLoaded(None)`, and assert `ctx.reload_in_flight` resets (draining the pending reload without staying stuck `true`) and existing `state.bindings` remain intact.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-cli -- tui::test_review_fixes::snapshot_loaded_none`** — expect FAIL (signature mismatch).
- [ ] **Step 3: Change `RuntimeMsg::SnapshotLoaded` to `Option<Box<CachedSnapshot>>`; in [runtime.rs](file:///D:/DeveloperSpace/AntiGravitySpace/telegram-sync/crates/tgtrunk-cli/src/tui/runtime.rs#L112-L127) always send `RuntimeMsg::SnapshotLoaded(load_cached_snapshot(...).map(Box::new))`; in [messages.rs](file:///D:/DeveloperSpace/AntiGravitySpace/telegram-sync/crates/tgtrunk-cli/src/tui/messages.rs#L81-L87) always clear `ctx.reload_in_flight = false`, apply snapshot only when `Some(snap)`, then drain `if ctx.reload_pending { ctx.schedule_reload(); }`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-cli`** — expect PASS (46 passed).
- [ ] **Step 5: Commit** — `git commit -m "fix(cli): reset reload_in_flight when cached snapshot returns none"`.

---

### Task 2: Add Daemon & IPC Domain Kernel (`tgtrunk-model`)

**Files:**
- Modify: `crates/tgtrunk-model/src/error.rs`
- Modify: `crates/tgtrunk-model/src/types.rs`
- Modify: `crates/tgtrunk-model/src/ports.rs`
- Modify: `crates/tgtrunk-model/src/lib.rs`
- Test: `crates/tgtrunk-model/src/daemon_types.rs` (new cohesive submodule)

**Interfaces:**
- Produces (zero I/O, `Serialize` + `Deserialize` on wire types):
  - `TgTrunkError::DaemonVersionMismatch { running: String, expected: String }`
  - `TgTrunkError::DaemonUnavailable(String)`
  - `UiPreferences::start_at_login: bool` (`Default` = `true`)
  - `DaemonProtocolVersion(pub u32)` with `pub const CURRENT: Self = Self(1);`
  - `DaemonHealth`: `Starting | Running | Syncing | Paused | NeedsAuth | VersionMismatch`
  - `DaemonStatus { protocol_version, daemon_version, pid, health, autostart_enabled, account_info, bindings_count, active_transfers, paused_deletes_total }`
  - `DaemonHandshake { protocol_version, daemon_version, pid }`
  - `BindingDraft { local_root, channel_id, channel_title, remote_prefix, mode, delete_policy }`
  - `DaemonCommand` enum covering `Handshake`, `Status`, `ListBindings`, `ListCachedFiles`, `SyncAll`, `SyncBinding`, `FetchNode`, `ConfirmBlockedDeletes`, `SetPaused`, `SetAllPaused`, `PreviewBinding`, `CreateBinding`, `UpdateBindingRules`, `ResyncDismissed`, `RemoveBinding`, `CreateChannel`, `SaveUiPreferences`, `SetAutostart`, `ClearCache`, `OnboardingSubmitCredentials`, `OnboardingSubmitCode`, `OnboardingSubmitPassword`, `ListTelegramChannels`, `SignOut`, `ShutdownForUpdate`.
  - `DaemonResponse` enum matching every command plus `Error { message: String, version_mismatch: Option<(String, String)> }`.
  - `DaemonEvent`: `Binding(BindingEvent) | StatusChanged(DaemonStatus) | ResyncRequired | ShuttingDown`.
  - `#[async_trait] pub trait SyncDaemonClient: Send + Sync` exposing typed methods over those structs/enums (matching `MultiBindingCoordinator` + onboarding + autostart + `shutdown_for_update`).

- [ ] **Step 1: Write failing unit tests in `crates/tgtrunk-model/src/daemon_types.rs`**
  - Verify `UiPreferences::default().start_at_login == true`, `DaemonProtocolVersion::CURRENT == DaemonProtocolVersion(1)`, and `TgTrunkError::DaemonVersionMismatch` display text omits secrets.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-model`** — expect FAIL.
- [ ] **Step 3: Add `daemon_types.rs`, extend `error.rs`, `types.rs`, `ports.rs`, and re-export from `lib.rs`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-model`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(model): add daemon ipc types, errors, and SyncDaemonClient port"`.

---

### Task 3: Add Reversible `0004_autostart_pref` Migration (`tgtrunk-store`)

**Files:**
- Create: `crates/tgtrunk-store/migrations/0004_autostart_pref.up.sql`
- Create: `crates/tgtrunk-store/migrations/0004_autostart_pref.down.sql`
- Modify: `crates/tgtrunk-store/src/migrations.rs`
- Modify: `crates/tgtrunk-store/src/workspace_store.rs`

**Interfaces:**
- Consumes: `UiPreferences::start_at_login` from Task 2.
- Produces: `SqliteWorkspaceStore::{load_ui_preferences, save_ui_preferences}` reading/writing `start_at_login` (default `true` for migrated rows).

- [ ] **Step 1: Write failing migration + store tests in `crates/tgtrunk-store/src/migrations.rs`**
  - Validate `Migrations::validate()` succeeds, `0003 -> 0004 -> 0003 -> 0004` round-trips cleanly on an in-memory DB, existing `ui_preferences` row defaults `start_at_login = true`, and saving `false` persists across reloads.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-store`** — expect FAIL.
- [ ] **Step 3: Add paired `0004_autostart_pref.{up,down}.sql` (SQLite table-rebuild in `.down.sql` to drop column cleanly on older SQLite builds if needed), register migration 4 in `migrations.rs`, and wire `start_at_login` in `workspace_store.rs`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-store`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(store): add reversible 0004 migration for start_at_login preference"`.

---

### Task 4: Build Shared Local-Socket IPC Crate (`tgtrunk-ipc`)

**Files:**
- Modify: `Cargo.toml` (add `interprocess = "2.4.3"`, `serde_json = "1"`, workspace member `crates/tgtrunk-ipc`)
- Create: `crates/tgtrunk-ipc/Cargo.toml`
- Create: `crates/tgtrunk-ipc/src/lib.rs`
- Create: `crates/tgtrunk-ipc/src/endpoint.rs`
- Create: `crates/tgtrunk-ipc/src/framing.rs`
- Create: `crates/tgtrunk-ipc/src/client.rs`
- Create: `crates/tgtrunk-ipc/src/server.rs`
- Create: `crates/tgtrunk-ipc/src/fake.rs` (gated under `test-support` feature)
- Create: `crates/tgtrunk-ipc/tests/contract.rs`

**Interfaces:**
- Consumes: Task 2 `DaemonCommand`, `DaemonResponse`, `DaemonEvent`, `DaemonHandshake`, `SyncDaemonClient`, `TgTrunkError`.
- Produces:
  - `resolve_ipc_endpoint(app_data_dir: &Path) -> Result<IpcEndpoint, TgTrunkError>` (explicit `#[cfg(target_os = "...")]`: Windows `\\.\pipe\tgtrunk-<user-hash>`, macOS/Linux `<runtime_dir>/tgtrunk/tgtrunkd.sock` with `0700` dir & `0600` socket and macOS `sun_path <= 104` check, Android/iOS `Err(UnsupportedOs)`).
  - `read_frame` / `write_frame` (`u32` LE length prefix + `serde_json`, `MAX_FRAME_BYTES = 16 * 1024 * 1024`).
  - `#[async_trait] pub trait DaemonRequestHandler: Send + Sync` (`handle_command(&self, cmd: DaemonCommand) -> DaemonResponse`, `subscribe_events(&self) -> broadcast::Receiver<DaemonEvent>`).
  - `IpcDaemonServer::bind(endpoint, handler, cancel)` + `run().await`.
  - `IpcDaemonClient::connect(endpoint)` implementing `SyncDaemonClient` (enforcing `handshake()` version match).
  - `FakeDaemonClient` (`test-support` feature) implementing `SyncDaemonClient`.

- [ ] **Step 1: Fetch `interprocess 2.4.3` and `serde_json` (once outside sandbox if needed for cargo cache), then write failing contract tests in `crates/tgtrunk-ipc/tests/contract.rs`**
  - Run the identical contract suite against BOTH `FakeDaemonClient` and a real loopback `IpcDaemonServer` ↔ `IpcDaemonClient`: handshake match, `DaemonVersionMismatch` rejection, oversized frame (>16 MiB) rejection, 2 concurrent clients receiving broadcast events, lagged broadcast emitting `DaemonEvent::ResyncRequired`, `shutdown_for_update()`, and verifying no response exposes secret fields.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-ipc`** — expect FAIL.
- [ ] **Step 3: Implement `endpoint.rs`, `framing.rs`, `server.rs`, `client.rs`, `fake.rs`, `lib.rs` (zero `unsafe` code; reuse `interprocess::local_socket::tokio` + `tokio::io`).**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-ipc` and `cargo deny check licenses bans sources`** — expect PASS (zero new license violations; `interprocess` matches `Apache-2.0`).
- [ ] **Step 5: Commit** — `git commit -m "feat(ipc): add interprocess local-socket client, server, and fake harness"`.

---

### Task 5: Build Background Daemon & `tgtrunkd` Binary (`tgtrunk-daemon`)

**Files:**
- Modify: `Cargo.toml` (add `auto-launch = "0.6.1"`, workspace member `crates/tgtrunk-daemon`)
- Create: `crates/tgtrunk-daemon/Cargo.toml`
- Create: `crates/tgtrunk-daemon/src/lib.rs`
- Create: `crates/tgtrunk-daemon/src/lockfile.rs`
- Create: `crates/tgtrunk-daemon/src/autostart.rs`
- Create: `crates/tgtrunk-daemon/src/backend.rs`
- Create: `crates/tgtrunk-daemon/src/main.rs`
- Create: `crates/tgtrunk-daemon/tests/lifecycle.rs`

**Interfaces:**
- Consumes: Task 2 types, Task 3 `SqliteWorkspaceStore`, Task 4 `IpcDaemonServer` / `DaemonRequestHandler` / `resolve_ipc_endpoint`, existing `tgtrunk-engine::MultiBindingCoordinator`, `tgtrunk-secrets::KeyringSecretStore`, `tgtrunk-transport-tdlib::TdlibTransport`.
- Produces:
  - Binary `tgtrunkd` (`#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` logging to `<log_dir>/tgtrunkd.log`; 8 MiB Tokio worker stacks matching `tgtrunk-cli`).
  - `DaemonLock::acquire(data_dir: &Path, version: &str) -> Result<AcquireOutcome, TgTrunkError>` (`Acquired(DaemonLock)` | `AlreadyRunning(DaemonHandshake)`) using stdlib `std::fs::File::try_lock()` on `<data_dir>/tgtrunkd.lock`.
  - `pub trait AutoStartRegistrar: Send + Sync` (`is_enabled`, `set_enabled`) + `OsAutoStartRegistrar` wrapping `auto-launch 0.6.1` with explicit `#[cfg(target_os = "...")]` (`UnsupportedOs` on Android/iOS).
  - `CoordinatorDaemonBackend` implementing `DaemonRequestHandler` (owns single `SqliteWorkspaceStore`, `TdlibTransport`, `MultiBindingCoordinator`, `AutoStartRegistrar`, reuses `ensure_channel_row` + `AuthorizationState::Closed` sign-out wait).

- [ ] **Step 1: Write failing lifecycle tests in `crates/tgtrunk-daemon/tests/lifecycle.rs`**
  - Test single-instance `DaemonLock::acquire` contention (2nd call sees `AlreadyRunning` and exits cleanly), crash/drop releasing lock + stale Unix socket cleanup, `AutoStartRegistrar` fake toggle updating `start_at_login` in SQLite, and graceful `ShutdownForUpdate` releasing lock within timeout.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-daemon`** — expect FAIL.
- [ ] **Step 3: Implement `lockfile.rs`, `autostart.rs`, `backend.rs`, `lib.rs`, and `main.rs` (spawn `tgtrunkd` cleanly; handle `Ctrl+C` / OS termination signal; never log secrets).**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-daemon` and `cargo build --offline -p tgtrunk-daemon`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(daemon): add tgtrunkd binary with lockfile, autostart, and coordinator server"`.

---

### Task 6: Add `tgtrunk daemon` Subcommands & Safe Updater Handoff (`tgtrunk-cli`)

**Files:**
- Modify: `crates/tgtrunk-cli/Cargo.toml` (depend on `tgtrunk-ipc`)
- Modify: `crates/tgtrunk-cli/src/main.rs`
- Create: `crates/tgtrunk-cli/src/daemon_client.rs`
- Modify: `crates/tgtrunk-cli/src/release_updater.rs`
- Modify: `.github/workflows/release.yml` (include `tgtrunkd` / `tgtrunkd.exe` in release bundle zip)

**Interfaces:**
- Consumes: Task 4 `IpcDaemonClient`, `resolve_ipc_endpoint`; Task 5 `tgtrunkd` sibling binary name.
- Produces:
  - `connect_or_spawn_daemon(app_data_dir, on_status) -> anyhow::Result<IpcDaemonClient>` (used by `tui` and `watch`; locates sibling `tgtrunkd` next to `current_exe()`, spawns detached, polls handshake up to 10s).
  - `try_connect_running_daemon(app_data_dir) -> Option<IpcDaemonClient>` (used by one-shot `sync` and `status` — never leaves a surprise daemon running when stopped).
  - CLI subcommand `tgtrunk daemon start|stop|status|restart|autostart on|off`.
  - `release_updater::stop_daemon_before_swap(client, lock_path)` + `restart_daemon_after_swap(exe_dir)` wired into bundle update and rollback.

- [ ] **Step 1: Write failing tests in `crates/tgtrunk-cli/src/daemon_client.rs` & `release_updater.rs`**
  - Verify CLI parses `daemon start|stop|status|restart|autostart on|off`; verify one-shot `sync` does not spawn `tgtrunkd` when absent; verify `stop_daemon_before_swap` sends `shutdown_for_update()` and waits for lock release before bundle swap (refusing to swap if lock stays held).
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-cli -- daemon_client release_updater`** — expect FAIL.
- [ ] **Step 3: Implement `daemon_client.rs`, wire `daemon` subcommand + `sync`/`status`/`watch` routing in `main.rs`, update `release_updater.rs` (require sibling `tgtrunkd` when verifying new bundles + stop/wait/restart hook), and include `tgtrunkd` in `.github/workflows/release.yml`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-cli`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(cli): add daemon subcommands, smart attach routing, and updater handoff"`.

---

### Task 7: Migrate `tgtrunk tui` to Thin Client & Add `Start at login` Toggle (`tgtrunk-cli`)

**Files:**
- Modify: `crates/tgtrunk-cli/src/tui/mod.rs`
- Modify: `crates/tgtrunk-cli/src/tui/state.rs`
- Modify: `crates/tgtrunk-cli/src/tui/actions.rs`
- Modify: `crates/tgtrunk-cli/src/tui/onboarding.rs`
- Modify: `crates/tgtrunk-cli/src/tui/settings_panels.rs`
- Modify: `crates/tgtrunk-cli/src/tui/dispatch.rs`
- Modify: `crates/tgtrunk-cli/src/tui/actions_exec.rs`
- Modify: `crates/tgtrunk-cli/src/tui/messages.rs`
- Modify: `crates/tgtrunk-cli/src/tui/runtime.rs`
- Test: `crates/tgtrunk-cli/src/tui/test_daemon_client.rs` (new)

**Interfaces:**
- Consumes: Task 4 `SyncDaemonClient` + `FakeDaemonClient` (`test-support`); Task 6 `connect_or_spawn_daemon`; Task 2 `UiPreferences::start_at_login`.
- Produces:
  - Thin `run_tui_live` backed by `Arc<dyn SyncDaemonClient>` (zero direct `TdlibTransport` or `MultiBindingCoordinator` ownership in TUI!).
  - Live startup status `"Starting background sync..."` and `DaemonVersionMismatch` restart prompt (`[r] Restart background sync`).
  - `1B` Step 3 footer checkbox `Start at login` (**checked by default**), mirrored in `6A Settings -> Sync defaults` (`Action::ToggleAutostart`).
  - Every `crates/tgtrunk-cli/src/tui/*.rs` file stays strictly `< 400` lines (retire obsolete direct-TDLib `backend.rs`/`backend_tasks.rs` once logic moves into `tgtrunk-daemon`).

- [ ] **Step 1: Write failing `TestBackend` + `FakeDaemonClient` tests in `crates/tgtrunk-cli/src/tui/test_daemon_client.rs`**
  - Assert `Starting background sync...` renders while connecting, `DaemonVersionMismatch` renders restart prompt, `1B` shows `Start at login` checked by default, and toggling `6A Settings -> Sync defaults` calls `set_autostart(false)` and persists preference.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-cli -- tui::test_daemon_client`** — expect FAIL.
- [ ] **Step 3: Add `Action::ToggleAutostart`, render the toggle in `onboarding.rs` & `settings_panels.rs`, rewire `tui/{mod,runtime,dispatch,actions_exec,messages}.rs` to `Arc<dyn SyncDaemonClient>`, and remove direct TDLib/coordinator spawn code from `tgtrunk-cli/src/tui/`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-cli` and confirm every `crates/tgtrunk-cli/src/tui/*.rs` file `< 400` lines** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(cli): route tui through SyncDaemonClient and add Start at login toggle"`.

---

### Task 8: Update Docs & Full Workspace Verification

**Files:**
- Modify: `GLOSSARY.md` (add `Daemon`, `IPC`, `Named Pipe` / `Unix Socket`, `Lockfile`, `Auto-start`)
- Modify: `docs/rust.md` (add `tgtrunk-ipc`, `tgtrunk-daemon`, `interprocess`, `auto-launch`, `serde_json`, updated DAG)
- Modify: `docs/os-matrix.md` (add IPC endpoint, lockfile, `auto-launch`, windowless `tgtrunkd`)
- Modify: `docs/learnings.md` (add Windows console vs `windows_subsystem = "windows"`, `std::fs::File::try_lock()`, `interprocess` license via `Apache-2.0`, macOS 104-byte `sun_path`)
- Modify: `README.md` (document `tgtrunkd`, `tgtrunk daemon ...`, `Start at login`, and `M3`/`M3.5` roadmap)

- [ ] **Step 1: Update all 5 documentation files concisely and consistently.**
- [ ] **Step 2: Run full workspace verification**
  - `cargo fmt --all; cargo fmt --all -- --check`
  - `cargo clippy --offline --workspace --all-targets -- -D warnings`
  - `cargo test --offline --workspace`
  - `cargo build --offline -p tgtrunk-cli -p tgtrunk-daemon`
  - `cargo deny check licenses bans sources`
  - `.\target\debug\tgtrunk.exe --help` and `.\target\debug\tgtrunk.exe daemon --help`
  - Verify every `crates/tgtrunk-cli/src/tui/*.rs` `< 400` lines.
  - Expected: all exit `0`, zero warnings.
- [ ] **Step 3: Commit** — `git commit -m "docs(repo): document tgtrunkd daemon, ipc architecture, and pro glossary"`.
