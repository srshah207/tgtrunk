# Frontend & Backend Alignment Plan (CLI + TUI + Daemon)

**Baseline:** `main @ 2fd23f2` (ahead 1 of `origin/main @ 835b1e1`)  
**Total:** 19 small TDD steps across 4 phases (1 done, 18 remaining, ~4–6 days)  
**Scope:** Align `tgtrunk` CLI, `tgtrunk` TUI, `tgtrunk-tray`, and `tgtrunkd` onto one background owner (`tgtrunkd`). **No Tauri v2** for now.

---

## Locked Decisions

- **Single owner:** `tgtrunkd` owns `tgtrunkd.lock`, SQLite (`local.db`, migrations `0001`–`0007` immutable; `0008+` via `rusqlite_migration`), `TdlibTransport`, `MultiBindingCoordinator`, virtual mount (CFAPI/FUSE), `FloodWaitScheduler`, snapshot GC, and OS autostart.
- **Thin frontends:** `tgtrunk` CLI, `tgtrunk` TUI, and `tgtrunk-tray` communicate with `tgtrunkd` exclusively over `tgtrunk-ipc`.
- **Old-version retention (Step 1.2):** One **global toggle** in Settings (default: **Keep old versions**; alternative: **Delete old versions**). No Version History viewer yet.
- **Settings Single Source of Truth + Consumer Pattern:** Every setting lives **once** in SQLite `ui_preferences` (typed as `UiPreferences` in `tgtrunk-model`, migrated via `rusqlite_migration`). Engine, `mount_worker`, CLI, TUI, and tray are **consumers** that read live truth from that single source (no shadow structs like `ExtraUiPrefs`, no stale copied booleans, no restart needed).
- **TDD & cleanliness:** Red → Green → Refactor, mature crates first, strict types, 1-line *why* comments, Conventional Commits v1.0.0.

---

## Architecture Shift

```text
NOW (split-brain)
  tgtrunk-tray ──poll 3s──► tgtrunkd [holds tgtrunkd.lock] (missing 23 newer APIs)
  tgtrunk CLI  ──IPC 9/32──► tgtrunkd
               └─login/channel/init/watch (NO LOCK! dual-owner hazard)
  tgtrunk tui  ──direct DB/TDLib──► fights tgtrunkd.lock (zero IPC)

TARGET (single owner)
  tgtrunk CLI  ──┐
  tgtrunk tui  ──┼──► tgtrunk-ipc ──► tgtrunkd [ONLY lock owner]
  tgtrunk-tray ──┘    (cmds + <=4Hz    owns DB, TDLib, N:M, eviction,
                       live events)    pipeline, mount, FloodWait, GC, autostart
```

---

## Phase 1 — Safety & Data-Loss Fixes (~4–6 hrs remaining)

- [x] **1.1 Fix `session_skipped` remote-delete bug & single-file `Retry` unskip** — committed `2fd23f2`.
  - Added `LocalState.skipped_paths` (`crates/tgtrunk-sync/src/planner.rs`), reported cancelled `(size, mtime)` paths (`crates/tgtrunk-engine/src/engine.rs`), exposed `clear_session_skip` (`coordinator.rs`), and wired `Action::TransferRetry` (`crates/tgtrunk-cli/src/tui/actions_exec.rs`).
- [x] **1.2 Global `Keep old versions` toggle (SSOT + consumer pattern)** — ready to commit.
  - Add migration `0008` (`up`/`down` via `rusqlite_migration`) adding `keep_old_versions INTEGER NOT NULL DEFAULT 1` on `ui_preferences` (matches `0004_autostart_pref`).
  - Add `keep_old_versions: bool` (`default = true`, `#[serde(default)]` helper) to the **one** existing `UiPreferences` struct (`crates/tgtrunk-model/src/types.rs:896`).
  - Consumers read live `keep_old_versions` right at decision time (zero copied flag drift, no restart): `tgtrunk-engine` (`engine.rs:2011,2453`) and `mount_worker` (`mount_worker.rs:725`) — leaving `DeletePolicy` deletion (`engine.rs:2909`) untouched.
  - Wire Settings UI directly to `UiPreferences.keep_old_versions` via `save_ui_preferences` (and `DaemonClient` once Step 4.1 lands); test `Migrations::validate()` + `up → down → up` + live toggle ON→OFF→ON without restart.
- [x] **1.3 Fix `flush_metadata_and_superseded` clobber race & `replay_lock` gaps** — done.
  - In `crates/tgtrunk-engine/src/engine.rs:2975-3004` and `crates/tgtrunk-store/src/workspace_store.rs:735-760`, clear `channel_pending_meta` / `meta_unsent` only if `version_vector()` still matches the uploaded delta.
  - Hold `session.runtime.replay_lock` around `session.meta` and `channel_pending_meta` mutations in `add_binding_with_promotion` and prefix rename (`crates/tgtrunk-engine/src/coordinator.rs:638-660,741-764`).
- [x] **1.4 Fix pause permit deadlock, resume starvation & partial upload decision** — done.
  - Released `ready_permit` / `resume_guard` / `_upload_permit` / download `_permit` before `wait_if_paused` (`crates/tgtrunk-engine/src/engine.rs`).
  - Prevented sibling `resume_guards` from starving `acquire_priority()` (`crates/tgtrunk-engine/src/concurrency.rs`).
  - Kept `delete_messages` on Pause (user choice Option 1: TDLib `sendMessage`/`uploadFile` lack native mid-send byte-range pause, so deleting stops bandwidth cleanly; UI copy will note restart-on-resume in Phase 2/4).
- [x] **1.5 Fix `SignOut` leak, hidden mount-only rows & eviction mode guard** — done.
  - Disconnect `rt.live_mount` (not `self.mount_provider`) and tie `wb_cancel` to `watch_cancel` in `crates/tgtrunk-daemon/src/backend.rs:878,1933-1949`.
  - Include mount-only bindings (`local_root IS NULL`) in `list_statuses` / `coordinator_or_store_statuses` (`crates/tgtrunk-store/src/workspace_store.rs:494-508`, `crates/tgtrunk-engine/src/coordinator.rs:353-354`, `crates/tgtrunk-daemon/src/backend.rs:1158-1194`).
  - Guard `_sync_mode` inside `evict_verified_local_files` (`crates/tgtrunk-engine/src/eviction.rs:18`) so `Mirror` bindings are never silently evicted.

---

## Phase 2 — Quick Frontend Truth Fixes (~4–6 hrs)

- [x] **2.1 Share upload caps & policy labels** — done (SSOT in `tgtrunk-model`).
  - Replace hardcoded `2 * 1024^3` (`crates/tgtrunk-cli/src/tui/file_index.rs:17-18`, `crates/tgtrunk-cli/src/main.rs:48`) with `tgtrunk_sync::MAX_FILE_BYTES_FREE` (`2_000 MiB`) and `MAX_FILE_BYTES_PREMIUM` (`4_000 MiB`).
  - Unify `SyncMode` / `DeletePolicy` labels across `crates/tgtrunk-cli/src/main.rs:1820-1830`, `crates/tgtrunk-cli/src/tui/policy_labels.rs`, and `crates/tgtrunk-cli/src/tui/add_folder_render.rs:77`.
- [x] **2.2 Fix Settings `BindingRemove` confirmation & in-TUI update deadlock** — done.
  - Gate `BindingRemove` in Sequoia Settings (`settings_macos.rs`, `runtime.rs`, `dispatch.rs`, `actions_exec.rs`) behind the confirmation modal.
  - Fix `spawn_apply_update` / `spawn_rollback_update` self-deadlock on TUI's own `tgtrunkd.lock` (`stop_external_daemon_any_version`).
  - Render `Updating`, `AfterUpdate`, and `Error` states + `Update Now` / `Roll Back` / `Retry` buttons in Sequoia Settings (`settings_macos_tabs.rs`).
  - **Follow-up (once a proper release process exists):** live-verify `Update Now`, `Downloading`, `Roll Back`, `Retry`, and real in-TUI upgrade/rollback against an actual newer GitHub Release.
- [x] **2.3 Fold `ExtraUiPrefs` into `UiPreferences` & apply `start_at_login` on boot** — done (migration `0009`, SSOT + consumers).
  - Eliminate the shadow `ExtraUiPrefs` struct (`crates/tgtrunk-cli/src/tui/state.rs:137-162`): move real settings into `ui_preferences`/`UiPreferences` via migration, remove dead toggles, render `DesktopNotifyMode` as a 3-state selector (`Off | Silent | Sound`), and wire `default_sync_mode` into `AddSyncSheet`.
  - Apply saved `ui_preferences.start_at_login` inside `tgtrunkd` startup (`crates/tgtrunk-daemon/src/backend.rs:181-195,1530-1536`).
- [x] **2.4 Align TUI path, promotion, rule-update & GC parity** — done.
  - Make `mapping_conflict.rs:249-258` `remote_prefixes_overlap` case-insensitive to match `namespace.rs:274-284`.
  - Enforce `mount_root` (`~/TgTrunk`) overlap check in TUI and stop passing `"TgTrunk mount"` to `open_external`.
  - Route `OnboardingIntent::Finish` and legacy `AddFolder` through `add_binding_with_promotion` (`dispatch.rs:647,1010`), fix partial-commit reload, preserve `local_dismissed` selectively on `OnDemand -> Mirror` (`coordinator.rs:783-795`), surface `EvictionSummary` and re-sync on `remote_prefix` change (`backend_tasks.rs:171-190`), and wire `.with_snapshot_index(...)` (`tui/backend.rs:111-118`).
- [x] **2.5 Fix Spotlight, shortcuts & silent no-ops** — done (**Phase 2 complete — 5/5**).
  - Use real modified timestamps (`spotlight.rs:314`) and map Spotlight selection through `ws.filtered_files(state)` (`dispatch.rs:289`).
  - Resolve `Ctrl+C` (`Copy Path` vs quit, `mod.rs:379`), use `os_file_manager_name()` instead of hardcoded `"Reveal in Explorer"` (`workspace_overlays.rs:23`), fix `Ctrl+T` / `Space` / help legend drift, and hide folder-card-incompatible context menu items.
  - Surface error toasts instead of silently ignoring `ctx.coordinator == None` (`actions_exec.rs:146-160,197-216,260-272,479-486`) and swallowed `save_ui_preferences` / `update_binding` / `ensure_channel_row` errors.

---

## Phase 3 — Backend IPC Parity (`tgtrunkd` Full Owner, ~1–1.5 days)

- [ ] **3.1 Expose N:M & rule APIs in `tgtrunkd` / IPC** (~2–3 hrs)
  - Add/upgrade IPC commands for `add_binding_with_promotion`, `BindingUpdate`, `sync_all_user_requested`, `list_remote_files`, and `list_blocked_delete_paths` (replacing legacy calls in `crates/tgtrunk-daemon/src/backend.rs:1697-1824`).
- [ ] **3.2 Expose transfer, eviction & auth APIs in `tgtrunkd` / IPC** (~2–3 hrs)
  - Expose `evict_binding_local_files`, `evict_single_file`, `pause_transfer`, `resume_transfer`, `cancel_transfer`, `clear_session_skip`, `pause_all`/`resume_all`, `set_max_parallel_transfers`, `resend_code`, and `request_qr_code_auth`.
- [ ] **3.3 Complete stubbed daemon IPC handlers** (~2–3 hrs)
  - Online `ClearCache` (unpinned/idle files), real `blocked_delete` and `local_present` in `ListCachedFiles` (`backend.rs:1403-1414`), `live_mount` notifications in `PinNode`/`DehydrateNode` (`backend.rs:1219-1269`), coordinator pause/resume in `SetAllPaused` (`backend.rs:1705-1731`), mount-only `PreviewBinding`, and `BindingRemoved(false)` when no row existed (`backend.rs:1831-1836`).
- [ ] **3.4 Complete live IPC events & stop RPC** (~1.5–2 hrs)
  - Emit `DaemonEvent::StatusChanged` (`daemon_types.rs:229`) and `TransferProgress` for mirrored coordinator syncs (not only mount uploads, `mount_worker.rs:296`).
  - Populate `flood_wait_secs` everywhere via `FloodWaitScheduler` and add a distinct `StopDaemon` RPC instead of reusing `ShutdownForUpdate`.
- [ ] **3.5 Concurrent downloads alongside uploads & stall heartbeats** (~2–3 hrs)
  - Remove the serialization where `execute_upload_pipeline` completes before `execute_concurrent_downloads` starts (`engine.rs:1025-1039`).
  - Emit download stall events per `docs/superpowers/specs/2026-12-29-download-pipeline-visibility-design.md`.

---

## Phase 4 — Single-Owner Frontends & Cleanup (~2–3 days)

- [ ] **4.1 Rewire `tui/backend.rs` to `DaemonClient` + IPC event stream** (~1–1.5 days)
  - Replace direct `MultiBindingCoordinator` / `SqliteWorkspaceStore` / `TdlibTransport` usage in `crates/tgtrunk-cli/src/tui/backend.rs` with IPC calls + `subscribe_events()` (auto-spawning `tgtrunkd` when absent).
  - Drop exclusive `tgtrunkd.lock` acquisition from `run_tui_command` (`main.rs:1736`) so `tgtrunk`, `tgtrunkd`, and `tgtrunk-tray` run simultaneously.
- [ ] **4.2 Strip backend crates from `tgtrunk-cli/Cargo.toml`** (~2–3 hrs)
  - Remove `tgtrunk-engine`, `tgtrunk-store`, `tgtrunk-transport-tdlib`, `tgtrunk-fs`, `tgtrunk-meta`, and `tgtrunk-secrets` from `tgtrunk-cli` (shrinks release zip ~40% and removes `zip 8.6.0` from `tgtrunk-cli`).
- [ ] **4.3 Route all mutating CLI commands via IPC + live output** (~3–4 hrs)
  - Route `login`, `channel`, `init`, `watch` pre-check, and offline `daemon autostart` through IPC (checking `tgtrunkd.lock` before any offline fallback).
  - Add `--prefix` / `--mode` / `--delete-policy` to `init`, resolve real channel title in `mount add`, add `tgtrunk update`, and render `TransferProgress` / `blocked_deletes` / `flood_wait_secs` / `active_transfers` in `sync`, `watch`, and `status`.
- [ ] **4.4 Align `tgtrunk-tray` & `release_updater`** (~2–3 hrs)
  - Switch `tgtrunk-tray` from 3s polling (`tray/src/main.rs:31,203-219`) to `subscribe_events()`, resolve real binding folder paths instead of hardcoded `~/TgTrunk` (`menu.rs:124-126`), and auto-spawn `tgtrunkd` when missing.
  - Stop/restart `tgtrunk-tray` during update/rollback (`release_updater.rs:354-361`) and surface `spawn_detached_daemon` errors instead of `let _ = ...`.
- [ ] **4.5 Final cleanup, tests & docs** (~2–3 hrs)
  - Remove unrendered legacy TUI files (`files.rs`, `settings.rs`, `settings_panels.rs`) and fix nil `NodeId` collision on local-only rows (`file_index.rs:103-105`).
  - Remove unused `max_concurrent_downloads` / `max_concurrent_hashes` (`engine.rs:62-63`), fix double `QueueSeeded` (`engine.rs:990-1008,1834-1843`), run orphaned temp `.loro` cleanup on startup (`client.rs:1148-1153`), align `remote_prefix_norm` casing index (`workspace_store.rs:339,378`), and tighten `rfd` target cfg (`tgtrunk-cli/Cargo.toml:61-65`).
  - Update `docs/rust.md` and `docs/os-matrix.md` for `arboard`, `rfd`, and new TUI deps; note `NotifierPort` location accurately; run full CI + live Windows CFAPI smoke where mount paths changed.

---

## Verification Gate (Every Step)

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -j 2 -- -D warnings`
- `cargo test --workspace -j 2 --no-fail-fast`
- `cargo test -p tgtrunk-ipc --test contract` (unsandboxed on Windows named pipes)
- `cargo deny check licenses bans sources` (when deps change)
- `TGTRUNK_RUN_LIVE_CFAPI=1` live Windows 11 smoke (when mount/CFAPI behavior changes)
