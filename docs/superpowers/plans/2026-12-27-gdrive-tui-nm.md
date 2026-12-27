# TgTrunk N:M Bindings & Google Drive TUI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver true N:M channel↔folder sync, `OnDemand` "Browse only" mode, channel-name UI, OS-native paths/validation, verified release-bundle updates, and the modular `1B · 2A · 3A · 4B · 5A · 6A` `Graphite · Blue · Compact · Sharp` TUI over mature `ratatui 0.30` crates.

**Architecture:** One `local.db` evolves via reversible migration `0003_bindings` into `channels`, `sync_bindings`, `ui_preferences`, and `binding_id`-scoped existing tables, accessed through a new `WorkspaceStore` port while keeping `LocalStore` unchanged for existing single-binding tests. `MultiBindingCoordinator` shares one `Transport` and one `ChannelSession` (`LoroMetadataStore` + `CachedSnapshot`) per `channel_id`, maps optional `remote_prefix` subtrees cleanly, and drives a modular `crates/tgtrunk-cli/src/tui/` (`< 400` lines per file).

**Architecture Diagram:**

```mermaid
graph TD
    subgraph "tgtrunk-cli (UI & Updater)"
        MAIN["main.rs (CLI + OS paths)"] --> COORD
        TUI["tui/{mod,theme,state,widgets}.rs"] --> SCR["onboarding(1B) files(2A) folders(3A) add_folder(4B) activity(5A) settings(6A)"]
        SCR --> COORD["MultiBindingCoordinator"]
        SCR --> UPD["release_updater.rs (self_update + SHA-256 + .bak)"]
    end
    subgraph "tgtrunk-engine"
        COORD --> CS["ChannelSession (1 per channel_id)"]
        COORD --> ENG["TgTrunkEngine (1 per binding_id)"]
        ENG --> SUB["SubtreeFilter (remote_prefix)"]
    end
    subgraph "Adapters & Pure Core"
        ENG --> PLAN["tgtrunk-sync (plan_sync)"]
        ENG --> FS["tgtrunk-fs (LocalFs + validate_rel_path)"]
        CS --> META["tgtrunk-meta (LoroDoc)"]
        COORD --> STORE["tgtrunk-store (0003_bindings + SqliteWorkspaceStore)"]
        COORD --> TD["tgtrunk-transport-tdlib (account_info + log_out)"]
    end
```

**Tech Stack:** Rust edition 2024 (`1.100`), `ratatui 0.30`, `crossterm 0.29`, `rusqlite 0.43`, `rusqlite_migration 2.9`, `loro 1.21`, `tdlib-rs 1.4`, `tui-input 0.15.6`, `tui-tree-widget 0.24.1`, `ratatui-explorer 0.3.0`, `tui-confirm-dialog 0.4.1`, `opaline 0.5.1`, `termprofile 0.2.6`, `open 5.4.5`, `self_update 1.4.0` (`rustls`/zip, no OpenSSL).

**Spec:** [2026-12-27-gdrive-tui-nm-design.md](../specs/2026-12-27-gdrive-tui-nm-design.md)

## Global Constraints

- Acyclic crate DAG (`docs/rust.md`): `tgtrunk-model` has zero I/O; leaf adapters and `tgtrunk-sync` depend only on `tgtrunk-model`; `tgtrunk-engine` never imports `tgtrunk-fs`; UI crates and `self_update`/`open` live strictly in `tgtrunk-cli`.
- Rust lints: `unsafe_code = "forbid"`, `unused_must_use = "deny"`, `clippy --workspace --all-targets -- -D warnings`, `cargo deny check licenses bans sources`.
- Preserve raw files byte-for-byte (no encryption, compression, wrapping, or splitting) and never touch `0001`/`0002` shipped migrations or `.cargo/config.toml` `rustflags`.
- Keep Windows 8 MiB stack reserve, 8 MiB Tokio workers, 8 MiB `tgtrunk-tdlib-recv` thread, and post-build TDLib DLL copy intact.
- Preserve `engine.rs` invariant (`ac5f59c`): never call `record_self_msg_id(snap_msg.msg_id)` on `snapshot.loro`, and update `CachedSnapshot` only after verified `replay_remote_state` downloads.
- Never modify or wipe live `C:\Users\shubh\AppData\Local\tgtrunk\data\local.db` in tests; test migrations strictly on temp/in-memory DBs.
- Coding rules: strict newtypes, descriptive behavior-justified names (ban `util`/`helper`/`manager`/`data`/`handler`/`misc`/`info`), DRY/SOLID, `< 400` lines per `tui/*.rs` file, 1-line *why* comments, Conventional Commits v1.0.0 (**single scope only**).
- UI rules: channel names only on default screens (numeric IDs/`msg_id`/SHA-256/checkpoint/DB paths strictly in `[i] Technical info` / `Settings -> Technical`), zero emojis, zero exclamation marks in UI copy, tabular right-aligned numbers, WCAG AA (`>= 4.5:1`) across all 4 bases × 6 accents.

## Review Focus

1. **Nested/duplicate `local_root` on same `channel_id` (Windows case/separator variants like `D:\Photos` vs `d:\photos\trips`):** `create_binding` / `update_binding` must normalize verbatim prefix, trailing separator, and case (on Windows) before checking ancestor/descendant overlap — pinned by test in Task 2.
2. **Legacy M1 `local.db` with `channel_id` set, `sync_root` NULL, or `pending_meta` populated:** `0003_bindings.up.sql` must migrate `channels` cleanly even when `sync_root` is NULL, preserve `pending_meta` bytes, and parse the migrated `binding_id` as a valid `BindingId` UUID — pinned by test in Task 2.
3. **1 local folder bound to 2 channels where one is `KeepRemote` and the other is `Mirror`:** Deleting a local file must leave the `KeepRemote` channel untouched and enqueue remote delete only on the `Mirror` channel without primary-key collision — pinned by E2E test in Task 6.
4. **Update bundle with bad SHA-256 checksum or missing sibling TDLib DLL:** `release_updater` must refuse to swap the install directory and leave the existing executable and DLLs untouched — pinned by test in Task 7.
5. **Narrow `80×24` terminal on every screen (`1B`, `2A`, `3A`, `4B`, `5A`, `6A`) and `Sign out` flow:** `TestBackend` must render without panic or clipped critical actions, and `Account -> Sign out` must clear only the TDLib session (redirecting to `1B` Step 2) while keeping keychain API keys and `local.db` bindings intact — pinned by tests in Tasks 9–11.

---

### Task 1: `tgtrunk-model` N:M Types & Port Additions

**Files:**
- Modify: `crates/tgtrunk-model/src/types.rs`
- Modify: `crates/tgtrunk-model/src/ports.rs`
- Modify: `crates/tgtrunk-model/src/lib.rs`

**Interfaces:**
- Consumes: existing `NodeId`, `DeviceId`, `ChannelId`, `MessageId`, `RelPath`, `SyncMode`, `DeletePolicy`, `SyncEvent`, `LocalStore`, `Transport`, `FileSystem`, `TgTrunkError`.
- Produces:
  - `pub struct BindingId(pub Uuid)` (`new`, `from_uuid`, `as_uuid`, `Display`, `FromStr`, `serde(transparent)`)
  - `pub struct ChannelRecord { channel_id: ChannelId, title: String, checkpoint_msg_id: Option<MessageId>, last_loro_vv: Option<Vec<u8>>, last_snapshot_edit_date: i64, last_seen_at: Option<i64> }`
  - `pub struct SyncBinding { binding_id: BindingId, channel_id: ChannelId, local_root: PathBuf, remote_prefix: Option<RelPath>, sync_mode: SyncMode, delete_policy: DeletePolicy, paused: bool, created_at: i64 }`
  - `pub enum ThemeBase { Graphite, Cinema, Ink, Paper }`, `pub enum ThemeAccent { Blue, Crimson, Teal, Amber, Sage, Mono }`, `pub enum UiDensity { Compact, Airy }`, `pub enum UiCorners { Sharp, Round }` (all `Default` to `Graphite`, `Blue`, `Compact`, `Sharp` + `as_str`/`FromStr`)
  - `pub struct UiPreferences { theme: ThemeBase, accent: ThemeAccent, density: UiDensity, corners: UiCorners, default_delete_policy: DeletePolicy, last_seen_version: Option<String>, pending_release_notes: Option<String>, previous_version: Option<String> }` (`Default` sets `default_delete_policy: DeletePolicy::KeepRemote`)
  - `pub struct DryRunPreview { uploads: usize, upload_bytes: u64, downloads: usize, download_bytes: u64, cloud_only: usize, cloud_bytes: u64, skipped_too_large: Vec<(RelPath, u64)>, skipped_os: Vec<(RelPath, String)> }`
  - `pub struct AccountInfo { display_name: String, phone_hint: Option<String>, username: Option<String>, is_premium: bool }`
  - `pub struct BindingStatus { binding: SyncBinding, channel_title: String, checkpoint_msg_id: Option<MessageId>, pending_jobs: usize, blocked_deletes: usize, index_unavailable: bool, active_transfers: usize, synced_count: usize, sync_in_flight: bool }`
  - `pub struct BindingEvent { binding_id: BindingId, channel_id: ChannelId, event: SyncEvent }`
  - `Transport::{account_info(&self) -> Result<AccountInfo, TgTrunkError>, log_out(&self) -> Result<(), TgTrunkError>}`
  - `FileSystem::validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>`
  - `pub trait WorkspaceStore: Send + Sync`: `load_device_id`, `save_device_id`, `upsert_channel`, `get_channel`, `list_channels`, `update_channel_title`, `delete_channel_if_unreferenced`, `save_channel_pending_meta`, `load_channel_pending_meta`, `clear_channel_pending_meta`, `create_binding`, `update_binding`, `get_binding`, `list_bindings`, `delete_binding`, `binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore>`, `load_ui_preferences`, `save_ui_preferences`.

- [ ] **Step 1: Write failing unit tests in `crates/tgtrunk-model/src/types.rs` and `ports.rs`**
  - Assert `BindingId` round-trips through `Display`/`FromStr`, `UiPreferences::default()` matches `Graphite · Blue · Compact · Sharp · KeepRemote`, theme enum `as_str`/`FromStr` round-trip all variants and reject unknown strings, and `WorkspaceStore` is `Send + Sync + dyn`-compatible.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-model`** — expect compile FAIL on missing types/trait.
- [ ] **Step 3: Add newtypes, records, enums, `UiPreferences`, and port trait methods** — re-export everything from `crates/tgtrunk-model/src/lib.rs`. Keep `LocalStore` signatures untouched.
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-model`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(model): add n:m binding types, ui preferences, and workspace port"` (single scope).

---

### Task 2: `tgtrunk-store` Migration `0003_bindings` & `SqliteWorkspaceStore`

**Files:**
- Create: `crates/tgtrunk-store/migrations/0003_bindings.up.sql`
- Create: `crates/tgtrunk-store/migrations/0003_bindings.down.sql`
- Create: `crates/tgtrunk-store/src/workspace_store.rs`
- Modify: `crates/tgtrunk-store/src/migrations.rs`
- Modify: `crates/tgtrunk-store/src/sqlite_store.rs`
- Modify: `crates/tgtrunk-store/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 `BindingId`, `ChannelRecord`, `SyncBinding`, `UiPreferences`, `WorkspaceStore`, `LocalStore`.
- Produces:
  - `SqliteWorkspaceStore::open(path: &Path) -> Result<Self, TgTrunkError>` and `open_in_memory() -> Result<Self, TgTrunkError>` implementing `WorkspaceStore`
  - `SqliteBindingStore` (returned by `binding_store(binding_id)`) implementing `LocalStore` strictly filtered by `binding_id`
  - `pub fn paths_overlap(a: &Path, b: &Path) -> bool` (strips verbatim prefix, normalizes separators, case-insensitive on Windows)
  - Existing `SqliteLocalStore` delegates to the primary/default binding (auto-creating a default row on empty in-memory DBs so all 7 existing store tests and 26 engine E2E tests stay green).

- [ ] **Step 1: Write failing tests in `migrations.rs` and `workspace_store.rs`**
  - `migrations_upgrade_populated_v2_to_v3_and_round_trip`: seed `user_version = 2` with `app_state` (`channel_id = -1006062023612`, `sync_root = 'D:\Courses\GFG'`, `paused = 1`), `pending_meta`, `synced_files`, `transfer_queue`, `os_skipped_nodes`, `local_dismissed_nodes`; migrate to `3`; assert `BindingId` parses as UUID `'00000000-0000-4000-8000-000000000001'`, `channels.pending_meta` matches, `delete_policy == 'mirror'` preserved for the migrated row, `ui_preferences` defaults to `graphite`/`blue`/`compact`/`sharp`/`keep_remote`; migrate down to `2` asserting all legacy tables restored; re-migrate up to `3`.
  - `migrations_handle_v2_channel_without_sync_root`: assert `channels` row created and zero `sync_bindings` rows created.
  - `binding_store_isolates_two_bindings_on_same_folder_and_channel`: insert identical `node_id` and `rel_path` in two bindings, assert independent reads/deletes/`transfer_queue`/`os_skipped_nodes`/`local_dismissed_nodes`.
  - `create_binding_rejects_overlapping_local_root_for_same_channel`: test equal, parent/child, trailing slash, and Windows case variants (`D:\Photos` vs `d:\photos\trips`) rejected for same `channel_id`, allowed for *different* `channel_id`.
  - `delete_binding_drops_orphaned_channel_only_when_unreferenced`.
  - `ui_preferences_round_trip_all_fields`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-store`** — expect FAIL.
- [ ] **Step 3: Author `0003_bindings.{up,down}.sql`, wire in `migrations.rs`, implement `SqliteWorkspaceStore` + `SqliteBindingStore` + overlap check, and update `SqliteLocalStore` to delegate to the primary binding.**
  - Note: never touch `0001` or `0002` migration files. Keep `FOREIGN KEY (binding_id) ... ON DELETE CASCADE` and `ON DELETE RESTRICT` on `sync_bindings.channel_id` (caller invokes `delete_channel_if_unreferenced` after `delete_binding`).
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-store`** — expect PASS (including `Migrations::validate()`).
- [ ] **Step 5: Commit** — `git commit -m "feat(store): add 0003_bindings migration and SqliteWorkspaceStore"`.

---

### Task 3: `tgtrunk-fs` `validate_rel_path` & `tgtrunk-sync` `OnDemand` "Browse only"

**Files:**
- Modify: `crates/tgtrunk-fs/src/local_fs.rs`
- Modify: `crates/tgtrunk-sync/src/planner.rs`

**Interfaces:**
- Consumes: Task 1 `FileSystem::validate_rel_path`, existing `naming::validate_segment_for_current_os`.
- Produces:
  - `LocalFs::validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>` checking every `rel_path.segments()`.
  - Updated `plan_sync`: under `SyncMode::OnDemand`, skip `plan_remote_fetch` for `(None, Some(rem), None)` AND skip `CreateLocalDir` in `plan_dirs` so remote-only files/folders stay `Cloud` until explicitly fetched.

- [ ] **Step 1: Write failing tests**
  - In `crates/tgtrunk-fs/src/local_fs.rs`: `validate_rel_path_checks_every_segment_for_current_os` (on Windows rejects `dir/CON.txt`, `bad:name/a.txt`, `trail /a.txt`; accepts `ok/file.zip`; on macOS/Linux accepts `a:b/file.txt` and tests valid segments).
  - In `crates/tgtrunk-sync/src/planner.rs`: `on_demand_leaves_remote_only_files_and_dirs_cloud` (assert zero `Download` and zero `CreateLocalDir` actions for `(None, Some(rem), None)` under `SyncMode::OnDemand`, while `Mirror` still downloads them; confirm local edits still upload and local deletes still never delete remote).
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-fs -p tgtrunk-sync`** — expect FAIL on new tests.
- [ ] **Step 3: Implement `LocalFs::validate_rel_path` and update `plan_sync` (`plan_dirs` takes `opts.mode` or skips `CreateLocalDir` when `OnDemand`, and `(None, Some(rem), None)` checks `opts.mode != SyncMode::OnDemand`).**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-fs -p tgtrunk-sync`** — expect PASS (update any older planner test that expected auto-download under `OnDemand`).
- [ ] **Step 5: Commit** — `git commit -m "feat(sync): keep on-demand remote files cloud-only and expose path validation"`.

---

### Task 4: `tgtrunk-transport-tdlib` `account_info` / `log_out` & Workspace Fake Updates

**Files:**
- Modify: `crates/tgtrunk-transport-tdlib/src/client.rs`
- Modify: `crates/tgtrunk-engine/tests/support/mod.rs` (add `validate_rel_path`, `account_info`, `log_out` to fakes)
- Modify: any other `Transport`/`FileSystem` fake in workspace tests.

**Interfaces:**
- Consumes: Task 1 `AccountInfo`, `Transport::{account_info, log_out}`, `FileSystem::validate_rel_path`.
- Produces: working `TdlibTransport::account_info` (reusing `functions::get_me`) and `TdlibTransport::log_out` (`functions::log_out`).

- [ ] **Step 1: Write failing unit tests in `crates/tgtrunk-transport-tdlib/src/client.rs`**
  - `account_info_formats_name_and_masks_phone`: pure helper `format_account_info(first: &str, last: &str, username: Option<&str>, phone: &str, is_premium: bool) -> AccountInfo` masks phone digits (e.g. `"+15551234567"` -> `"+1 •••• 4567"`, empty -> `None`) and joins non-empty first/last name.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-transport-tdlib`** — expect FAIL.
- [ ] **Step 3: Implement `format_account_info`, `TdlibTransport::account_info`, `TdlibTransport::log_out`, and stub/fake methods on test doubles.**
- [ ] **Step 4: Run `cargo test --offline --workspace --no-run` and `cargo test --offline -p tgtrunk-transport-tdlib`** — expect clean compile and PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(tdlib): add account_info and log_out transport methods"`.

---

### Task 5: `tgtrunk-engine` OS-Invalid Download Skip & On-Demand `fetch_node`

**Files:**
- Modify: `crates/tgtrunk-engine/src/engine.rs`
- Modify: `crates/tgtrunk-engine/tests/sync_e2e.rs`

**Interfaces:**
- Consumes: Task 3 `FileSystem::validate_rel_path`, existing `execute_concurrent_downloads`, `mark_os_skipped`, `clear_os_skipped`.
- Produces:
  - OS segment check in `execute_concurrent_downloads` before enqueueing/downloading (skips with zero bytes transferred, marks `os_skipped_nodes`, emits `SyncEvent::Skipped`, increments `summary.skipped`).
  - `pub async fn fetch_node(&self, node_id: NodeId) -> Result<RelPath, TgTrunkError>` on `TgTrunkEngine`: replays remote state if needed, finds `node_id` in `meta.to_tree_snapshot()`, validates via `fs.validate_rel_path`, handles 0-byte or downloads via `download_commit_and_cleanup`, records `synced_files` + clears `local_dismissed_nodes`, emits `Downloaded`.

- [ ] **Step 1: Write failing E2E tests in `crates/tgtrunk-engine/tests/sync_e2e.rs`**
  - `download_skips_os_invalid_path_without_transfer`: fake `FileSystem` rejects `"CON.txt"`; assert `download_calls == 0`, `os_skipped_nodes` contains `node_id`, `summary.skipped == 1`, and subsequent sync does not treat it as deleted.
  - `fetch_node_downloads_single_cloud_file_in_on_demand_mode`: seed two remote files in `OnDemand` binding; verify `sync_once()` downloads 0 files; call `fetch_node(id_1)`; verify only file 1 is written to disk and added to `synced_files`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-engine -- download_skips_os_invalid_path_without_transfer fetch_node_downloads_single_cloud_file_in_on_demand_mode`** — expect FAIL.
- [ ] **Step 3: Implement OS segment check in `execute_concurrent_downloads` (and clear `os_skipped` when a validated remote path succeeds) + `TgTrunkEngine::fetch_node`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-engine`** — expect PASS (all 28 tests).
- [ ] **Step 5: Commit** — `git commit -m "feat(engine): skip os-invalid downloads and add on-demand fetch_node"`.

---

### Task 6: `tgtrunk-engine` `ChannelSession`, `SubtreeFilter` & `MultiBindingCoordinator`

**Files:**
- Create: `crates/tgtrunk-engine/src/subtree_filter.rs`
- Create: `crates/tgtrunk-engine/src/coordinator.rs`
- Modify: `crates/tgtrunk-engine/src/lib.rs`
- Modify: `crates/tgtrunk-engine/tests/sync_e2e.rs` (or create `crates/tgtrunk-engine/tests/coordinator_e2e.rs`)

**Interfaces:**
- Consumes: Tasks 1–5 (`WorkspaceStore`, `SyncBinding`, `ChannelRecord`, `DryRunPreview`, `BindingStatus`, `BindingEvent`, `AccountInfo`, `TgTrunkEngine`, `FileSystem::validate_rel_path`).
- Produces:
  - `SubtreeFilter { prefix: Option<RelPath> }` (`strip(&self, remote: &RelPath) -> Option<RelPath>`, `apply(&self, local: &RelPath) -> Result<RelPath, TgTrunkError>`, `filter_snapshot(&self, snap: &TreeSnapshot) -> TreeSnapshot`)
  - `SubtreeMetadataStore<M>` implementing `MetadataStore` wrapping `Arc<M>` + `SubtreeFilter` (so `TgTrunkEngine` reuses `plan_sync` and `LoroMetadataStore` unchanged for subtree-pinned bindings!)
  - `MultiBindingCoordinator<T, W, C, FFactory, MFactory>` with:
    - `new(...)`, `subscribe(&self) -> broadcast::Receiver<BindingEvent>`
    - `list_statuses(&self) -> Result<Vec<BindingStatus>, TgTrunkError>`
    - `refresh_channel_titles(&self) -> Result<Vec<ChannelRecord>, TgTrunkError>`
    - `preview_binding(&self, local_root: &Path, channel_id: ChannelId, remote_prefix: Option<&RelPath>, sync_mode: SyncMode, delete_policy: DeletePolicy) -> Result<DryRunPreview, TgTrunkError>`
    - `add_binding(&self, ...) -> Result<SyncBinding, TgTrunkError>`
    - `update_binding_rules(&self, binding_id: BindingId, sync_mode: SyncMode, delete_policy: DeletePolicy) -> Result<SyncBinding, TgTrunkError>` (preserves `local_dismissed_nodes`)
    - `clear_dismissed_nodes(&self, binding_id: BindingId) -> Result<usize, TgTrunkError>`
    - `set_paused(&self, binding_id: BindingId, paused: bool) -> Result<(), TgTrunkError>`
    - `remove_binding(&self, binding_id: BindingId) -> Result<(), TgTrunkError>` (leaves local files & Telegram untouched, drops unreferenced `channels` row)
    - `sync_binding(&self, binding_id: BindingId) -> Result<SyncSummary, TgTrunkError>`
    - `sync_all(&self) -> Result<Vec<(BindingId, Result<SyncSummary, TgTrunkError>)>, TgTrunkError>`
    - `fetch_node(&self, binding_id: BindingId, node_id: NodeId) -> Result<RelPath, TgTrunkError>`
    - `confirm_blocked_deletes(&self, binding_id: BindingId) -> Result<SyncSummary, TgTrunkError>`
    - `list_blocked_delete_paths(&self, binding_id: BindingId) -> Vec<RelPath>`
    - `account_info(&self) -> Result<AccountInfo, TgTrunkError>`, `log_out(&self) -> Result<(), TgTrunkError>`
    - `watch(&self, cancel: CancellationToken) -> Result<(), TgTrunkError>` (single `transport.subscribe_updates()` router dispatching to affected bindings on that `channel_id`).

- [ ] **Step 1: Write failing tests (`subtree_filter.rs` unit tests + `coordinator_e2e.rs` E2E tests)**
  - `subtree_filter_strips_and_prefixes_cleanly` (excludes siblings outside `prefix/` and avoids false `"Math2"` matching `"Math"` prefix).
  - `one_channel_two_folders_with_remote_prefixes`: bind `dir_a ↔ ch/Math` and `dir_b ↔ ch/Notes`; sync both; verify zero cross-contamination.
  - `one_folder_two_channels_independent_delete_policy`: bind `photos ↔ personal (KeepRemote)` and `photos ↔ family (Mirror)`; sync `beach.jpg`; delete locally; verify `personal` retains `beach.jpg` while `family` deletes it with zero key collisions.
  - `preview_binding_reports_counts_without_mutating_state`: verify `uploads`, `downloads`, `cloud_only`, `skipped_too_large`, `skipped_os` counts and confirm `local.db`, disk, and fake transport upload/download counts remain unchanged.
  - `update_binding_rules_preserves_local_dismissed_nodes`: switch `KeepRemote → Mirror`, verify previously dismissed file stays ignored until `clear_dismissed_nodes`.
  - `remove_binding_keeps_files_and_cleans_unreferenced_channel`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-engine --test coordinator_e2e`** — expect FAIL.
- [ ] **Step 3: Implement `subtree_filter.rs` and `coordinator.rs`; export from `lib.rs`.**
  - Reuse `TgTrunkEngine` per binding over `SqliteBindingStore` + `SubtreeMetadataStore` sharing the channel's `Arc<M>` and `CachedSnapshot` (never call `record_self_msg_id` on `snapshot.loro`).
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-engine`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(engine): add ChannelSession, SubtreeFilter, and MultiBindingCoordinator"`.

---

### Task 7: `tgtrunk-cli` Crates, OS Paths, Legacy N:M CLI & Release-Bundle Updater

**Files:**
- Modify: `Cargo.toml`, `crates/tgtrunk-cli/Cargo.toml`
- Create: `crates/tgtrunk-cli/src/release_updater.rs`
- Create: `.github/workflows/release.yml`
- Modify: `crates/tgtrunk-cli/src/main.rs`

**Interfaces:**
- Consumes: Task 6 `MultiBindingCoordinator`, Task 2 `SqliteWorkspaceStore`.
- Produces:
  - Added workspace deps: `tui-input = "0.15.6"`, `tui-tree-widget = "0.24.1"`, `ratatui-explorer = "0.3.0"`, `tui-confirm-dialog = "0.4.1"`, `opaline = "0.5.1"`, `termprofile = "0.2.6"`, `open = "5.4.5"`, `self_update = { version = "1.4.0", default-features = false, features = ["archive-zip", "compression-zip-deflate", "rustls"] }` (verify exact feature names in `crates.io` / `cargo deny` — no OpenSSL!). `sha2`/`hex`/`tempfile` already in workspace.
  - `pub(crate) fn default_folder_placeholder() -> &'static str` (explicit `#[cfg(target_os = "...")]` arms: `r"D:\Sync\TgTrunk"`, `"~/Documents/TgTrunk"`, `"~/Sync/TgTrunk"`, `"./TgTrunk"`).
  - `pub(crate) fn expand_home_dir(raw: &str, home: Option<&Path>) -> PathBuf` (handles `"~"`, `"~/..."`, `"~\\..."`).
  - `open_external(target: &str)` wrapping `open::that_detached` (removes custom `rundll32`/`open`/`xdg-open` code).
  - `release_updater::{AvailableRelease, check_latest_release, download_and_verify_bundle, swap_install_dir_with_backup, cleanup_backup_if_healthy, rollback_from_backup, parse_sha256_manifest}`.
  - CLI subcommands updated for N:M: `init <folder> [--channel <id>]`, `sync [--binding <id>]`, `watch`, `status` (prints channel **titles**), `--rollback` flag.
  - `.github/workflows/release.yml` building per-target zip (`tgtrunk` binary + matching TDLib libs) + `SHA256SUMS.txt`.

- [ ] **Step 1: Add crates and run `cargo deny check licenses bans sources` + `cargo build --offline -p tgtrunk-cli`**
  - Verify zero OpenSSL pull-in, zero wildcard/license violations. Note: fetching the new crates once requires network (`cargo fetch` with `BypassSandbox: true`); subsequent builds stay `--offline`.
- [ ] **Step 2: Write failing unit tests in `release_updater.rs` and `main.rs`**
  - `expand_home_dir_expands_tilde_variants` (`"~"`, `"~/Photos"`, `r"~\Photos"`, leaves `"/abs"` and `"D:\x"` alone).
  - `default_folder_placeholder_matches_current_os`.
  - `parse_sha256_manifest_matches_asset_case_insensitively`.
  - `verify_and_swap_bundle_rejects_bad_checksum_without_touching_install` (temp install dir keeps original exe + `tdjson.dll` intact).
  - `verify_and_swap_bundle_rejects_missing_tdlib_lib_and_swaps_valid_bundle_with_backup_and_rollback`.
- [ ] **Step 3: Run `cargo test --offline -p tgtrunk-cli -- expand_home_dir default_folder_placeholder release_updater`** — expect FAIL.
- [ ] **Step 4: Implement `release_updater.rs`, OS path helpers, `open::that_detached`, N:M CLI handlers, and `.github/workflows/release.yml`.**
- [ ] **Step 5: Run `cargo test --offline -p tgtrunk-cli` and `cargo deny check licenses bans sources`** — expect PASS.
- [ ] **Step 6: Commit** — `git commit -m "feat(cli): add tui crates, os home expansion, n:m cli, and bundle updater"`.

---

### Task 8: Modular `tui/` Foundation (`mod.rs`, `theme.rs`, `state.rs`, `widgets.rs`)

**Files:**
- Delete: `crates/tgtrunk-cli/src/tui.rs` (replaced by directory module)
- Create: `crates/tgtrunk-cli/src/tui/mod.rs`
- Create: `crates/tgtrunk-cli/src/tui/theme.rs`
- Create: `crates/tgtrunk-cli/src/tui/state.rs`
- Create: `crates/tgtrunk-cli/src/tui/widgets.rs`

**Interfaces:**
- Consumes: Task 1 `UiPreferences`, `ThemeBase`, `ThemeAccent`, `UiDensity`, `UiCorners`, `BindingStatus`, `BindingEvent`, `AccountInfo`; Task 7 `opaline`, `termprofile`, `tui-input`.
- Produces:
  - `ThemeTokens::from_preferences(prefs: &UiPreferences, color_profile: termprofile::TermProfile) -> Self` (exact `Graphite`/`Cinema`/`Ink`/`Paper` hex ramps + AA-fixed accents: Paper amber `#855800`, Paper sage `#166534`, Paper crimson `#c0121b`, Paper muted `#5c5c63`, dark crimson `#ff5c62`, dark muted `#8e8e95`) + `wcag_contrast_ratio(fg, bg) -> f64`.
  - `ActiveScreen::{Onboarding, Files, Folders, AddFolder, Activity, Settings}`, `FolderGroupBy::{ByFolder, ByChannel}`, `SettingsCategory::{Account, SyncDefaults, Appearance, Storage, Updates, Technical}`, `UpdateViewState::{Idle, Checking, Available(AvailableRelease), Updating, AfterUpdate { version, notes, previous_version }, Error(String)}`.
  - `HitTarget` + `HitRegistry` (cleared each frame, populated during render, queried on mouse click).
  - `Action` enum with unit test asserting `std::mem::size_of::<Action>() <= 128`.
  - `widgets::{render_left_rail, render_status_dot, render_keycap_footer, render_progress_track, render_shell}` (shared borderless shell, `●` status dots, `<= 1` accent per view, uniform keycap hints, zero exclamation marks).
  - `< 400` lines per file.

- [ ] **Step 1: Write failing tests in `theme.rs` and `state.rs`**
  - `all_theme_base_and_accent_pairs_meet_wcag_aa` (checks primary text, muted text, and accent against both `base` and `raised` surfaces for all 4 × 6 = 24 combinations `>= 4.5`).
  - `action_enum_fits_in_128_bytes`.
  - `hit_registry_returns_topmost_matching_target`.
  - `file_rows_deduplicate_shared_local_file_with_plus_n_suffix`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-cli -- tui::`** — expect FAIL.
- [ ] **Step 3: Implement `theme.rs`, `state.rs`, `widgets.rs`, and `mod.rs` (`TerminalGuard` with panic hook + mouse capture, `crossterm::EventStream` handling `Key`/`Mouse`/`Paste`/`Resize`, instant first frame).**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-cli -- tui::theme tui::state`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(cli): scaffold modular tui theme, state, widgets, and event loop"`.

---

### Task 9: TUI Screens `1B Onboarding`, `2A Files`, `3A Folders`

**Files:**
- Create: `crates/tgtrunk-cli/src/tui/onboarding.rs`
- Create: `crates/tgtrunk-cli/src/tui/files.rs`
- Create: `crates/tgtrunk-cli/src/tui/folders.rs`

**Interfaces:**
- Consumes: Task 8 `ThemeTokens`, `AppState`, `HitRegistry`, `widgets::*`; `tui-input`, `tui-tree-widget`, `open`.
- Produces (each `< 400` lines, pure `render(frame, area, state, theme, hits)` + key handler):
  - **`1B` Onboarding:** Full-frame split guide + form (`Step 1 of 3` dot strip); Step 1 left pane 4 steps (`my.telegram.org/apps`, `[o] Open browser`, OS-only keychain line), right pane `API ID` (`✓`) + masked `API hash` (`N/32` counter) + `Continue`; Step 2 phone/code/2FA (`MAX_AUTH_ATTEMPTS = 3`); Step 3 pick/create channel by title → opens `4B Add folder`.
  - **`2A` Files:** Header (`TgTrunk`, live `Search [/]`, `● Online`), shared left rail (no duplicate `+ Add folder`), locked 3-column table (`Name | Channel | Status`: `42%`, `Synced`, `3 left`, `Cloud`, `Skipped`), multi-binding `Personal +1`, details peek (`[i] Technical info` drawer with channel ID/`msg_id`/SHA-256/checkpoint/paths), `[d] Download` on `Cloud` rows, footer active transfer line + `/ Search`, `a Add`, `i Info`, `? Help`.
  - **`3A` Folders:** Header `Folders` + `[g] By channel` / `[g] By folder`, shared left rail, `tui-tree-widget` grouped N:M list with 3 columns (`name | rule | state`), `Keep Telegram` / `Delete both` / `Browse only`, honest `Paused` state, footer `e Rules`, `p Pause`, `o Open`, `a Add`. `[e]` inline rules sheet with `local_dismissed_nodes` disclosure (`N previously removed files stay kept in Telegram`) + optional `Re-sync dismissed`; remove binding uses `tui-confirm-dialog` (non-destructive copy).

- [ ] **Step 1: Write failing `TestBackend` tests in `onboarding.rs`, `files.rs`, `folders.rs`**
  - Render each screen at `80×24` and `120×36`; assert exact copy (`Connect Telegram`, `Step 1 of 3`, `my.telegram.org/apps`, `Personal +1`, `Technical info`, `Cloud`, `[d]` download hint on `Cloud`, `By channel`, `Keep Telegram`, `Delete both`, `Browse only`, zero raw `-1006062023612` IDs on default screens, zero `!` in UI prose).
  - Test `g` flip toggles `ByFolder` ↔ `ByChannel` and `[i]` opens `Technical info` drawer showing the channel ID.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-cli -- tui::onboarding tui::files tui::folders`** — expect FAIL.
- [ ] **Step 3: Implement `onboarding.rs`, `files.rs`, and `folders.rs`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-cli -- tui::onboarding tui::files tui::folders`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(cli): implement 1B onboarding, 2A files, and 3A folders screens"`.

---

### Task 10: TUI Screens `4B Add folder`, `5A Activity`, `6A Settings & updates`

**Files:**
- Create: `crates/tgtrunk-cli/src/tui/add_folder.rs`
- Create: `crates/tgtrunk-cli/src/tui/activity.rs`
- Create: `crates/tgtrunk-cli/src/tui/settings.rs`

**Interfaces:**
- Consumes: Task 8 `ThemeTokens`, `AppState`, `HitRegistry`, `widgets::*`; Task 7 `release_updater`; `ratatui-explorer`, `tui-input`, `tui-confirm-dialog`.
- Produces (each `< 400` lines):
  - **`4B` Add folder:** Single sheet (`Computer folder` → `Enter` opens `ratatui-explorer` or paste/`~`, `Telegram channel` by title + `+ Create new`, `Subfolder` plain value until focused, `Sync style`: `Two-way`/`Browse only`, `On local delete`: `Keep Telegram`/`Delete both`), hairline + 3-row live `DryRunPreview` (`Upload`, `Download`, `Skipped over 2 GB` + `Cloud` when `Browse only`), `Nothing changed yet · conflicts keep both copies`, `Start syncing` CTA.
  - **`5A` Activity:** Shared left rail, amber pause guard banner naming **both** sides (`3 deletes paused · D:\Math ↔ Courses / Math`) + `[r] Review` opening `tui-confirm-dialog`, `Now` 1-line thin track (`42% · 1.8 MB/s`), `Today` normalized timeline (`2m ago`, `4m ago`, `12m ago`), footer `p Pause folder` + `Enter Details`. Quiet when idle.
  - **`6A` Settings & updates:** Left category rail (`Account`, `Sync defaults`, `Appearance`, `Storage`, `Updates`, `Technical`) + `← Files` / `[Esc] Back`.
    - `Appearance`: live `Preset` row (`Recommended` badge or `Custom · r Reset`), `Theme`, all 6 swatches, `Density`, `Corners`.
    - `Updates`: inline `Available` (`vX ready · you have vY` + `Update` CTA) and **`After update`** (`Updated to vX` + `● Up to date` + `What changed` / `Kept safe` / `Rollback` / `Recommended defaults stay active` + `Notes`). Zero popups.
    - `Storage`: TDLib cache size + `Clear cache` + `[o]` open data folder.
    - `Sync defaults`: default delete policy + mass-delete guard readout (`2+ and >50%`).
    - `Account`: `AccountInfo` + OS keychain name + `Sign out` confirm (`log_out()` only → `1B` Step 2).
    - `Technical`: app data/DB/log paths, device ID, channel IDs & checkpoints.

- [ ] **Step 1: Write failing `TestBackend` tests in `add_folder.rs`, `activity.rs`, `settings.rs`**
  - Render `4B`, `5A`, `6A` (both `Available` and `After update` states) at `80×24` and `120×36`.
  - Assert `4B` shows 3-row dry-run counts and `Start syncing`; `5A` banner names both local root and channel title with `p Pause folder` and zero duplicate `r Review` in footer; `6A` flips `Recommended` → `Custom · r Reset` when theme/accent changes and resets cleanly on `r`, shows all 6 accent swatches, and `After update` shows `What changed`, `Kept safe`, `Rollback`.
- [ ] **Step 2: Run `cargo test --offline -p tgtrunk-cli -- tui::add_folder tui::activity tui::settings`** — expect FAIL.
- [ ] **Step 3: Implement `add_folder.rs`, `activity.rs`, and `settings.rs`.**
- [ ] **Step 4: Run `cargo test --offline -p tgtrunk-cli -- tui::add_folder tui::activity tui::settings`** — expect PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(cli): implement 4B add folder, 5A activity, and 6A settings screens"`.

---

### Task 11: Wire Runtime Loop, Update Docs & Full Verification

**Files:**
- Modify: `crates/tgtrunk-cli/src/main.rs`
- Modify: `crates/tgtrunk-cli/src/tui/mod.rs`
- Modify: `GLOSSARY.md`, `docs/os-matrix.md`, `docs/rust.md`, `docs/learnings.md`, `README.md`

**Interfaces:**
- Consumes: Tasks 1–10.
- Produces: end-to-end `tgtrunk tui` booting immediately into cached `local.db` (`Files` when bindings exist, `1B Onboarding` when credentials/bindings missing — bypassing `cliclack` wizard for `tui`), async TDLib startup + title refresh + update check + `MultiBindingCoordinator::watch`, plus clean `Sign out` → `1B` Step 2 transition and post-update `After update` detection (`last_seen_version != env!("CARGO_PKG_VERSION")`).

- [ ] **Step 1: Write integration test in `crates/tgtrunk-cli/src/tui/mod.rs`**
  - Verify `detect_post_update_state(prefs, "0.2.0")` returns `AfterUpdate` when `last_seen_version == Some("0.1.0")` and clears cleanly after marking seen, and `sign_out_action` preserves bindings & API keys while transitioning to `ActiveScreen::Onboarding` Step 2.
- [ ] **Step 2: Run test — expect FAIL.**
- [ ] **Step 3: Wire `run_tui_command` to `SqliteWorkspaceStore` + `MultiBindingCoordinator`, remove old `tui.rs` references, and update docs (`GLOSSARY.md` with `Binding`/`ChannelSession`/`DryRunPreview`, `docs/os-matrix.md`, `docs/rust.md` new crate list, `docs/learnings.md` TDLib release bundle note, `README.md` N:M CLI & TUI guide).**
- [ ] **Step 4: Full workspace verification**
  - Run `cargo fmt --all`
  - Run `cargo clippy --offline --workspace --all-targets -- -D warnings`
  - Run `cargo test --offline --workspace`
  - Run `cargo build --offline -p tgtrunk-cli`
  - Run `cargo deny check licenses bans sources`
  - Run `.\target\debug\tgtrunk.exe --help`
  - Confirm every `crates/tgtrunk-cli/src/tui/*.rs` file is `< 400` lines.
  - Expected: all exit 0, zero warnings.
- [ ] **Step 5: Commit** — `git commit -m "feat(cli): wire n:m coordinator into tui and update docs"`.

## Post-Verification Live Checklist (Manual — Do Not Run in CI)
- Launch `.\target\debug\tgtrunk.exe` against existing `local.db`: confirm lossless `0002 → 0003` upgrade preserves `-1006062023612` (`D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG`) and displays real channel **title** (not number).
- Test `4B Add folder` with a second local folder on the same channel and a `Browse only` (`OnDemand`) binding.
- Inspect raw zip and pinned `snapshot.loro` in Telegram channel `-1006062023612`, plus live `>50 MB` progress bar and 2nd-PC SHA-256 download.
