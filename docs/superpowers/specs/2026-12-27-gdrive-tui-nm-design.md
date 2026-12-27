# TgTrunk N:M Bindings & Google Drive TUI Design

**Date:** 2026-12-27
**Status:** Ready for approval (builder check resolved 2026-12-27)
**Approved visual mockup:** `C:\Users\shubh\.gemini\antigravity-cli\brain\fe4e9a6a-43c4-4cdd-8d77-64ae66401dd7\scratch\tui-samples.html`
**Locked preset & screens:** `Graphite · Blue · Compact · Sharp` | `1B · 2A · 3A · 4B · 5A · 6A`

## 1. Intent and Why

TgTrunk M1 (`main` @ `c25c018`, 130/130 tests) proves raw, byte-for-byte two-way sync between one local folder and one private Telegram channel. Its current CLI/TUI, however, exposes raw numeric channel IDs (`-1006062023612`), restricts a device to a single 1:1 folder↔channel pair, leaks Windows placeholders on macOS/Linux, skips filename validation on downloads, and shows a single log-box dashboard instead of a browsable drive.

This redesign delivers the complete N:M desktop TUI experience:
- Users connect **many local folders to many private Telegram channels** (including pinning a binding to a channel subfolder).
- Users see **channel names everywhere**, never numeric IDs, SHA-256 hashes, `msg_id`, or checkpoints on default screens (all tucked behind `[i] Technical info`).
- Users operate in one calm, monochrome terminal drive shell (**`Files`**, **`Folders`**, **`Activity`**, **`Settings`**) modeled on the approved `unslop` design (`1B · 2A · 3A · 4B · 5A · 6A`), customizable across 4 bases × 6 accents × 2 densities × 2 corner styles.
- First-time users get guided onboarding (`1B`), a zero-wizard `Add folder` sheet (`4B`) with a live 3-row dry-run preview before any transfer starts, OS-native paths (`D:\` on Windows, `~` on macOS/Linux), and quiet in-app updates (`6A`) via GitHub releases.

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
1. **True N:M persistence (`0003_bindings`):** One `local.db` tracks multiple `channels` and `sync_bindings` with lossless migration of any existing M1 `app_state` + `pending_meta` pairing (preserving the user's live `-1006062023612` ↔ `D:\Courses-Telegram\Amazon_SDE_Test_Series_GFG` row).
2. **Per-binding isolation & shared channel sessions:** Share one `TdlibTransport` and one `LoroMetadataStore` per distinct `channel_id`, while scoping `synced_files`, `transfer_queue`, `os_skipped_nodes`, `local_dismissed_nodes`, `sync_mode`, `delete_policy`, and `paused` per `binding_id`.
3. **Channel names everywhere:** Persist Telegram channel titles in `channels.title`, refresh them on `list_channels()`, and hide numeric IDs behind `[i] Technical info`.
4. **Approved TUI screens (`1B · 2A · 3A · 4B · 5A · 6A`):** Modular `crates/tgtrunk-cli/src/tui/` files (`< 400` lines each), shared left rail across `2A/3A/5A/6A`, keyboard + mouse hit-rects, `crossterm::EventStream` (`Paste`, `Resize`), `Action <= 128 B`, and WCAG AA contrast unit tests across all 4 base themes × 6 accents.
5. **Cross-platform gaps closed:** OS-specific folder placeholder + `~` expansion in CLI/TUI, interactive OS-aware folder picker (`ratatui-explorer`), and download-side `validate_segment_for_current_os` skipping into `os_skipped_nodes` via the `FileSystem` port.
6. **Settings & safe updates (`6A`):** Live `Preset: Recommended` / `Custom · [r] Reset`, theme/accent/density/corners persisted in `local.db`, storage cache cleanup, account info, and `self_update` GitHub release checker with the inline `Available | After update` view.
7. **Reuse mature `ratatui 0.30` crates:** Verified MIT/Apache-2.0 crates first; zero bespoke replacements for solved widgets.

### Non-Goals
- Desktop GUI (Tauri M3) or mobile apps (M4+) — engine ports remain GUI-ready.
- Changing Telegram wire format (`CaptionV1`, `snapshot.loro`, `delta-*.loro`) or adding encryption, compression, wrapping, or splitting (raw files stay byte-for-byte identical).
- Folder rename `MoveLocal`/`MoveRemote`, directory deletion mirroring, snapshot compaction retry, `recover` CLI subcommand, or old `delta-*.loro` pruning (remain M2 backlog items).
- Live network verification of Telegram channel `-1006062023612` or 2nd-PC download during unit tests (fakes cover automated tests; manual smoke checklist covers live runs).
- Auto-updating without user action — updates only download/replace when the user presses `Update`.

### Anti-Goals
- Never expose numeric channel IDs, `msg_id`, SHA-256, checkpoint numbers, or `local.db` paths on primary screens.
- Never silently drop a binding's `blocked_deletes`, overwrite a local file on conflict, or delete remote files when `DeletePolicy::KeepRemote` is set.
- Never regress into monolithic `tui.rs` / 3,000-line screen files or duplicate `strip_verbatim_prefix` / `validate_segment_for_current_os` logic across crates.
- Never spam `"sync started"` on idle watch polls, popup toasts over active typing, or hype/exclamation marks in UI copy.
- Never break `0001`/`0002` shipped migrations or alter workspace `rustflags` in `.cargo/config.toml`.

## 3. Constraints

- **Acyclic crate DAG (`docs/rust.md`):** `tgtrunk-model` has zero I/O; leaf adapters (`meta`, `store`, `fs`, `secrets`, `transport-tdlib`) and `tgtrunk-sync` depend only on `tgtrunk-model`; `tgtrunk-engine` wires ports (no `tgtrunk-fs` import); UI crates (`ratatui`, `opaline`, `self_update`, `open`, etc.) live strictly inside `tgtrunk-cli`.
- **Rust & lints:** Edition 2024, Rust `1.100`, `unsafe_code = "forbid"`, `unused_must_use = "deny"`, `clippy -D warnings`, `cargo deny check licenses bans sources`.
- **Windows invariants:** Keep 8 MiB stack reserve (`build.rs`), 8 MiB Tokio workers, 8 MiB `tgtrunk-tdlib-recv` thread, and post-build TDLib DLL copy.
- **Engine invariant (`ac5f59c`):** Never call `record_self_msg_id(snap_msg.msg_id)` on `snapshot.loro`, and update `CachedSnapshot` only after verified `replay_remote_state` downloads (not inside `write_snapshot_checkpoint`).
- **Live DB safety:** Never modify or wipe `C:\Users\shubh\AppData\Local\tgtrunk\data\local.db` during automated tests; test `0002 → 0003 → 0002 → 0003` strictly on temp/in-memory databases.
- **Raw files only:** Synced user files remain byte-for-byte unencrypted, uncompressed, unchunked.

## 4. Approaches Considered

| Approach | Summary | Trade-off | Verdict |
|---|---|---|---|
| **A. Multi-`local.db` per pair** | One SQLite DB per folder↔channel binding | Breaks single-device global `Files` search, forces duplicate `TransferQueue`/settings, cannot share 1 `LoroDoc` cleanly across 1 channel → 2 folders | Rejected |
| **B. Additive `0003` + `ChannelSession` + `ScopedLocalStore` + modular `tui/`** | One `local.db` with `channels` + `sync_bindings` + `ui_settings`; one `ChannelSession` per `channel_id`; thin `ScopedLocalStore` adapter per `binding_id` reusing `plan_sync` unchanged; modular `tui/*.rs` on `ratatui 0.30` crates | Moderate refactor of `LocalStore` and `engine.rs`, but preserves full 130-test planner/CRDT foundation, enables global `Files` view, atomic rollback migration, and zero duplicated logic | **Selected** |
| **C. Rewrite sync engine from scratch for N:M** | Replace `TgTrunkEngine` + `plan_sync` with a new multi-root graph planner | Throws away verified M1 concurrency, echo guard, mass-delete guard, and 26 E2E tests for no user benefit | Rejected |

**Why Approach B wins:** Reuses the entire tested `tgtrunk-sync` planner, `tgtrunk-meta` `LoroDoc`, and M1 transfer/retry machinery while keeping one source of truth in `local.db` and one TDLib connection per device.

## 5. Detailed Design

### 5.1 Domain Model (`crates/tgtrunk-model`)

New strict types in `types.rs`:
- `BindingId(Uuid)` — stable primary key for one local folder ↔ channel (+ optional subtree) link.
- `ChannelRecord { channel_id: ChannelId, title: String, checkpoint_msg_id: Option<MessageId>, last_loro_vv: Option<Vec<u8>>, last_snapshot_edit_date: i64, last_seen_at: Option<i64> }`.
- `SyncBinding { binding_id: BindingId, channel_id: ChannelId, local_root: PathBuf, remote_prefix: Option<RelPath>, sync_mode: SyncMode, delete_policy: DeletePolicy, paused: bool, created_at: i64 }`.
- `ThemeBase` (`Graphite`, `Cinema`, `Ink`, `Paper`), `ThemeAccent` (`Blue`, `Crimson`, `Teal`, `Amber`, `Sage`, `Mono`), `UiDensity` (`Compact`, `Airy`), `UiCorners` (`Sharp`, `Round`), and `UiPreferences { theme, accent, density, corners, default_delete_policy, last_seen_version: Option<String>, pending_release_notes: Option<String>, previous_version: Option<String> }` (defaults: `Graphite`, `Blue`, `Compact`, `Sharp`, `DeletePolicy::KeepRemote`).
- `DryRunPreview { uploads: usize, upload_bytes: u64, downloads: usize, download_bytes: u64, cloud_only: usize, cloud_bytes: u64, skipped_too_large: Vec<(RelPath, u64)>, skipped_os: Vec<(RelPath, String)> }`.
- `AccountInfo { display_name: String, phone_hint: Option<String>, username: Option<String>, is_premium: bool }`.
- `BindingStatus { binding: SyncBinding, channel_title: String, checkpoint_msg_id: Option<MessageId>, pending_jobs: usize, blocked_deletes: usize, index_unavailable: bool, active_transfers: usize, synced_count: usize, sync_in_flight: bool }`.
- Extend `SyncEvent` with `binding_id: Option<BindingId>`? **Call (minimal churn):** Introduce `BindingEvent { binding_id: BindingId, channel_id: ChannelId, event: SyncEvent }` on a coordinator broadcast channel while keeping `SyncEvent` unchanged for single-binding callers and existing tests.

Port trait additions (`ports.rs`):
- `Transport`: add `async fn account_info(&self) -> Result<AccountInfo, TgTrunkError>` (reusing `get_me()`) and `async fn log_out(&self) -> Result<(), TgTrunkError>` (TDLib `logOut`) for `Settings -> Account`.
- `FileSystem`: add `fn validate_rel_path(&self, rel_path: &RelPath) -> Result<(), TgTrunkError>` implemented by `LocalFs` calling `naming::validate_segment_for_current_os` on every segment (keeps `tgtrunk-engine` independent of `tgtrunk-fs`).
- `LocalStore`: retain existing single-binding trait methods (defaulting to the primary/first binding when called by legacy M1 tests) **or** split cleanly:
  - Keep `LocalStore` strictly scoped to **one binding** (unchanged signatures!).
  - Add a second trait `WorkspaceStore: Send + Sync` for device-level CRUD:
    - `load_device_id` / `save_device_id`
    - `upsert_channel`, `get_channel`, `list_channels`, `update_channel_title`, `save_channel_pending_meta`, `load_channel_pending_meta`, `clear_channel_pending_meta`
    - `create_binding`, `update_binding`, `get_binding`, `list_bindings`, `delete_binding`
    - `binding_store(&self, binding_id: BindingId) -> Arc<dyn LocalStore>` (or `SqliteBindingStore` wrapper inside `tgtrunk-store`!)
    - `load_ui_preferences` / `save_ui_preferences`
  - **Benefit:** All 26 existing E2E tests and `FakeLocalStore` keep compiling untouched with zero signature churn!

### 5.2 SQLite Schema Migration `0003_bindings.{up,down}.sql` (`crates/tgtrunk-store`)

Keep `0001_init` and `0002_pending_meta` untouched. Add paired reversible `0003_bindings.up.sql` and `0003_bindings.down.sql` (`PRAGMA user_version = 3`):

**New tables:**
```sql
CREATE TABLE channels (
    channel_id INTEGER PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    checkpoint_msg_id INTEGER,
    last_loro_vv BLOB,
    last_snapshot_edit_date INTEGER NOT NULL DEFAULT 0,
    pending_meta BLOB,
    last_seen_at INTEGER
);

CREATE TABLE sync_bindings (
    binding_id TEXT PRIMARY KEY NOT NULL,
    channel_id INTEGER NOT NULL REFERENCES channels(channel_id) ON DELETE RESTRICT,
    local_root TEXT NOT NULL,
    remote_prefix TEXT,
    remote_prefix_norm TEXT NOT NULL DEFAULT '',
    sync_mode TEXT NOT NULL DEFAULT 'mirror',
    delete_policy TEXT NOT NULL DEFAULT 'keep_remote',
    paused INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(channel_id, local_root, remote_prefix_norm)
);

CREATE TABLE ui_preferences (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    theme TEXT NOT NULL DEFAULT 'graphite',
    accent TEXT NOT NULL DEFAULT 'blue',
    density TEXT NOT NULL DEFAULT 'compact',
    corners TEXT NOT NULL DEFAULT 'sharp',
    default_delete_policy TEXT NOT NULL DEFAULT 'keep_remote',
    last_seen_version TEXT,
    pending_release_notes TEXT,
    previous_version TEXT
);
```

**Scoped existing tables (rebuilt cleanly in `0003.up.sql` with `binding_id`):**
- `synced_files`: `PRIMARY KEY (binding_id, node_id)`, `UNIQUE (binding_id, rel_path)`, `FOREIGN KEY (binding_id) REFERENCES sync_bindings(binding_id) ON DELETE CASCADE`.
- `transfer_queue`: add `binding_id TEXT NOT NULL REFERENCES sync_bindings(binding_id) ON DELETE CASCADE`.
- `os_skipped_nodes`: `PRIMARY KEY (binding_id, node_id)`.
- `local_dismissed_nodes`: `PRIMARY KEY (binding_id, node_id)`.

**Lossless data migration (`0003.up.sql`):**
1. If `app_state.channel_id IS NOT NULL`:
   - Insert `(channel_id, 'Channel ' || channel_id, checkpoint_msg_id, last_loro_vv, last_snapshot_edit_date, pending_meta.delta_bytes, 0)` into `channels`.
   - If `app_state.sync_root IS NOT NULL`:
     - Insert a deterministic migrated `binding_id` (e.g. `'migrated-0001'` or fixed UUIDv5/constant UUID `'00000000-0000-4000-8000-000000000001'` so `BindingId::from_str` parses cleanly!) with `channel_id`, `local_root = app_state.sync_root`, `remote_prefix = NULL`, `sync_mode = 'mirror'`, `delete_policy = 'mirror'` (preserving M1 behavior for the existing row), `paused = app_state.paused`.
     - Copy every row from old `synced_files`, `transfer_queue`, `os_skipped_nodes`, `local_dismissed_nodes` with that `binding_id`.
2. Insert default `ui_preferences` row (`graphite`, `blue`, `compact`, `sharp`, `keep_remote`).
3. Keep `app_state` intact (retaining `device_id` and M1 columns deprecated) and `pending_meta` dropped only after copying into `channels.pending_meta` (recreated cleanly in `0003.down.sql`).
4. `0003.down.sql` restores `synced_files`, `transfer_queue`, `os_skipped_nodes`, `local_dismissed_nodes`, `pending_meta`, and `app_state` from the primary binding (ordered by `created_at ASC LIMIT 1`), then drops `sync_bindings`, `channels`, and `ui_preferences`.

**Migration test requirement:** Test `Migrations::validate()`, `0002` populated fixture → `to_latest(3)` (assert row counts, UUID parses cleanly, `channel_id`, `local_root`, `pending_meta`, `synced_files` preserved), `down → 2` (assert legacy tables restored), and `up → 3` idempotently.

### 5.3 Multi-Binding Engine (`crates/tgtrunk-engine`)

New `coordinator.rs` alongside existing `engine.rs` (no rewrite of `plan_sync` or `engine.rs` core loop):
- **`ChannelSession`:** Holds `channel_id`, `Arc<M>` (`LoroMetadataStore` shared across all bindings targeting that channel), `Arc<StdMutex<CachedSnapshot>>`, `Arc<Mutex<()>>` (serializes remote replay + snapshot compaction per channel), and `channel_pending_meta` helpers.
- **`SubtreeFilter`:** Pure helper mapping between channel-root `RelPath` and binding-local `RelPath` when `SyncBinding.remote_prefix` is `Some(prefix)`:
  - Incoming remote entries outside `prefix/` are excluded from this binding's `TreeSnapshot` view.
  - Outgoing local paths are prefixed with `prefix/` before writing into `LoroMetadataStore` / `CaptionV1.path`.
  - When `remote_prefix` is `None`, identity mapping (zero allocation clone).
- **`MultiBindingCoordinator`:**
  - Owns one `Arc<T: Transport>`, `Arc<W: WorkspaceStore>`, `Arc<C: Clock>`, `HashMap<ChannelId, Arc<ChannelSession>>`, and `HashMap<BindingId, BindingRuntime>`.
  - Shares one `transport.subscribe_updates()` dispatcher task routing each `RemoteUpdate` by `channel_id` to every active binding on that channel (coalesced `500ms`).
  - Runs each non-paused binding's `LocalFs::watch(2s)` and transfer loops under a child `CancellationToken`.
  - **Overlapping `local_root` prevention (our call):** Reject creating/updating a binding whose normalized `local_root` equals or is an ancestor/descendant of another binding targeting the *same* `channel_id` (prevents `Sub/Sub/...` replication loops). Overlapping `remote_prefix` values across *distinct* local folders remain allowed.
  - **Binding removal (our call):** Removing a binding in `3A` deletes only the `sync_bindings` row (cascading its scoped `local.db` rows); local files and Telegram messages are never touched. If no other binding references that `channel_id`, delete the orphaned `channels` row cleanly (titles refresh from `list_channels()` if re-added later).
  - **Policy toggle and `local_dismissed_nodes` (our call):** Switching `KeepRemote` → `Delete both` in `3A [e] Rules` keeps existing `local_dismissed_nodes` intact so previously dismissed files never trigger surprise remote deletions. Show a 1-line note (`N previously removed files stay kept in Telegram`) and offer an explicit optional `Re-sync dismissed` action if the user wants to clear them.
  - **`OnDemand` ("Browse only") semantics (user-approved):** Update `tgtrunk-sync::plan_sync` so under `SyncMode::OnDemand`, remote-only files (`(None, Some(rem), None)`) are **not** auto-downloaded (add `SyncAction` or omit from download plan and expose `cloud_only` count in `DryRunPreview` / `Files`). Add `fetch_node(binding_id, node_id)` on `MultiBindingCoordinator` so pressing `[d] Download` in `2A` fetches that single raw file on demand and tracks it in `synced_files`.
  - **One folder ↔ two channels safety:** `EchoGuard` per `LocalFs` suppresses re-upload from our own atomic writes. Because each binding stores its own `(binding_id, node_id)` row and obeys its own `delete_policy`, deleting a file locally deletes or keeps remote per binding independently. When binding A downloads a new file into `local_root`, binding B sees it as a local new file on its next scan (intended replication across both bound channels).
  - **Download OS segment validation:** Before enqueueing/downloading a remote file in `execute_concurrent_downloads`, call `self.fs.validate_rel_path(&rel_path)`. On `Err`, mark `os_skipped_nodes` for that `(binding_id, node_id)`, emit `SyncEvent::Skipped { rel_path, reason }`, increment `summary.skipped`, and download zero bytes. Re-validate before `confirm_blocked_deletes` and clear `os_skipped` if a renamed remote path becomes valid.
  - **Dry-run preview:** `preview_binding(local_root, channel_id, remote_prefix, sync_mode, delete_policy) -> Result<DryRunPreview, TgTrunkError>`: replays channel metadata read-only into an ephemeral `LoroMetadataStore` (or clones current `ChannelSession` bytes), scans `local_root` without mutating `local.db`/disk/Telegram, runs `plan_sync`, and totals upload/download/cloud-only counts + bytes + `>2 GB` / invalid-OS skips.
  - **Title sync:** `refresh_channel_titles()` calls `transport.list_channels()` and updates `channels.title` in `WorkspaceStore` (also populates missing title on first run after M1 migration).
  - **Legacy CLI compatibility (our call):** Bypass `cliclack` `ensure_setup_ready` when launching `tgtrunk tui` (because `1B` runs inside `ratatui`). Keep `cliclack` for headless `login`, `channel`, and `init`. Under N:M, `tgtrunk init <folder>` adds a binding (accepting optional `--channel <id>`, defaulting to the sole/latest channel); `sync`, `watch`, and `status` iterate all active bindings (optional `--binding <id>`) and display channel **titles** instead of raw IDs.

### 5.4 Verified Mature Crates (`Cargo.toml` / `crates/tgtrunk-cli/Cargo.toml`)

All verified live against `crates.io` on 2026-12-27 (`ratatui 0.30`, MIT/Apache-2.0 compatible with `deny.toml`):

| Crate | Version | License | Purpose in TgTrunk |
|---|---|---|---|
| `tui-input` | `0.15.6` | MIT | `1B` API ID/hash/phone inputs, `2A` live search input, `4B` subfolder input |
| `tui-tree-widget` | `0.24.1` | MIT | `3A` collapsible grouped N:M folder↔channel list (`By folder` / `By channel`) |
| `ratatui-explorer` | `0.3.0` | MIT | `4B` / `1B` interactive OS-native folder picker |
| `tui-confirm-dialog` | `0.4.1` | MIT | `5A` mass-delete confirmation modal (`[r] Review`) & binding removal confirm |
| `opaline` | `0.5.1` | MIT | `ThemeBase × ThemeAccent` palette loading & semantic roles (check exact API in impl; wrap cleanly in `theme.rs`) |
| `termprofile` | `0.2.6` | MIT OR Apache-2.0 | Detect truecolor / 256 / 16 terminal depth with clean fallback |
| `open` | `5.4.5` | MIT | `1B` open `my.telegram.org/apps`, `3A` open local folder, `6A` open data folder |
| `self_update` | `1.4.0` | MIT | `6A` GitHub release discovery & download + SHA-256 verification for **full platform zip bundles** (binary + matching TDLib libs) |
| `ratcn` | `0.2.0` | MIT | Optional check at impl time for alert/badge/list helpers; fall back to native `ratatui` widgets where simpler |
| `hyperrat` | `0.1.3` | Unlicense OR MIT | Optional — only add if clickable OSC 8 hyperlinks are needed in `1B`; `open` already handles `[o] Open browser` |

**Not added:** `tui-overlay` (not needed — `tui-confirm-dialog` + dim helper suffice), `tui-popup` (stale `2024-07-25`), `ratatui-comfy-tabs`, `ratatui-comfy-toaster`, `throbber-widgets-tui`.

Note: configure `self_update` with `default-features = false` + `archive-zip` / `compression-zip-deflate` / `rustls` (check `cargo deny` licenses/sources before locking features — no OpenSSL system dependency on Linux/macOS!). Add `.github/workflows/release.yml` publishing per-target zip bundles (`tgtrunk` executable + matching `tdjson`/OpenSSL/zlib shared libs) plus a `SHA256SUMS.txt` manifest so updates never mismatch TDLib ABI. Verify SHA-256 before swapping the install directory; move the previous bundle to a sibling `.bak` folder kept until the next clean startup (plus `--rollback` CLI flag).

### 5.5 Modular TUI Architecture (`crates/tgtrunk-cli/src/tui/`)

Split `crates/tgtrunk-cli/src/tui.rs` into focused modules (`< 400` lines each):
1. `mod.rs` — `TerminalGuard` (panic-safe raw/alt-screen + mouse capture), `crossterm::EventStream` (`Key`, `Mouse`, `Paste`, `Resize`), instant first frame, `tokio::select!` loop, `Action` enum with compile/unit test asserting `size_of::<Action>() <= 128`.
2. `theme.rs` — `ThemeTokens` built from `UiPreferences` (`Graphite`, `Cinema`, `Ink`, `Paper` × `Blue`, `Crimson`, `Teal`, `Amber`, `Sage`, `Mono` × `Compact`, `Airy` × `Sharp`, `Round`), `termprofile` degradation, off-white primary buttons on dark, WCAG AA (`>= 4.5:1`) unit tests for text/accent/muted/semantic pairs against `--base` and `--raised`.
3. `state.rs` — pure `AppState`, `ActiveScreen` (`Onboarding`, `Files`, `Folders`, `AddFolder`, `Activity`, `Settings`), `HitRect` registry shared by render and mouse click handlers, live `Files` filter/sort/aggregation, `ByFolder`/`ByChannel` flip, `TechnicalInfo` drawer toggle, `UpdateState` (`Idle`, `Checking`, `Available`, `Updating`, `Updated`, `Error`).
4. `widgets.rs` — shared chrome: left navigation rail (`Files`, `Folders`, `Activity [N]`, `Settings`), `●` status dot + single verb vocabulary (`42%`, `Synced`, `3 left`, `Cloud`, `Skipped`, `Paused`), uniform keycap hints footer, thin 1-line progress bar.
5. `onboarding.rs` (**`1B`**) — full-frame split guide + form (`Step 1 of 3` dot strip):
   - Step 1: `my.telegram.org/apps` 4-step guide + `[o] Open browser` + OS keychain line (`Windows Credential Manager only` / `macOS Keychain only` / `Linux Secret Service only`) beside `API ID` (`✓`) + masked `API hash` (`16/32` counter) + `Continue`.
   - Step 2: phone (`+country...`) → login code / 2FA password with inline retry (`MAX_AUTH_ATTEMPTS = 3`).
   - Step 3: pick/create private channel (by name) and jump straight into `4B Add folder` pre-filled with that channel.
6. `files.rs` (**`2A`**) — top bar (`TgTrunk`, live `Search [/]`, `● Online`), shared left rail, locked 3-column table (`Name | Channel | Status`), multi-binding dedup (`Personal +1` when same local file maps to 2 channels), details peek (`beach.jpg · 4.2 MB · 2m ago`, `D:\Photos\Trips · Also in Family`, `[i] Technical info` opening drawer with channel ID, `msg_id`, SHA-256, checkpoint, local/cache paths), footer showing active transfer summary + `/ Search`, `a Add`, `i Info`, `? Help`. No duplicate `+ Add folder` in sidebar.
7. `folders.rs` (**`3A`**) — header `Folders` + `[g] By channel` / `[g] By folder`, shared left rail, grouped `tui-tree-widget` with 3 aligned columns (`name | rule | state`), plain-English rules (`Keep Telegram`, `Delete both`, `Browse only`), honest state (`Synced`, `3 left`, `Paused`, `Cloud`), footer `e Rules`, `p Pause`, `o Open`, `a Add`. `[e]` opens inline rule sheet (sync mode, delete policy, remove binding with `tui-confirm-dialog`).
8. `add_folder.rs` (**`4B`**) — single-sheet modal/view keeping every choice visible:
   - `Computer folder` (`Enter` opens `ratatui-explorer` starting at home/drive root, supports pasting quoted or `~` paths)
   - `Telegram channel` (selector by title + `+ Create new channel`)
   - `Subfolder` (optional `remote_prefix`, plain text until focused)
   - `Sync style` (`Two-way` / `Browse only`)
   - `On local delete` (`Keep Telegram` / `Delete both`, defaults from `ui_preferences.default_delete_policy`)
   - Hairline + 3-row live `DryRunPreview` (`Upload`, `Download`, `Skipped over 2 GB` / OS invalid) + `Nothing changed yet · conflicts keep both copies` + `Start syncing` CTA.
9. `activity.rs` (**`5A`**) — shared left rail, amber attention banner naming both sides (`3 deletes paused · D:\Math ↔ Courses / Math`) + `[r] Review` opening `tui-confirm-dialog` listing affected files (explicit `Confirm delete` / `Keep files`), `Now` 1-line progress bar (`beach.jpg` · thin track · `42% · 1.8 MB/s`), `Today` normalized timeline (`2m ago`, `4m ago`, `12m ago`), footer `p Pause folder` (binding-wide pause after the current transfer finishes — **our call**: avoids invasive per-transfer cancel hooks in `TdlibTransport` for this slice) + `Enter Details`. Quiet when idle.
10. `settings.rs` (**`6A`**) — left category rail (`Account`, `Sync defaults`, `Appearance`, `Storage`, `Updates`, `Technical`) with `← Files` / `[Esc] Back`:
    - `Appearance`: live `Preset` row (`Recommended` badge or `Custom · [r] Reset`), `Theme`, all 6 `Accent` swatches, `Density`, `Corners` — persisted immediately in `ui_preferences`.
    - `Updates` (user-approved): inline `Available` (`v0.2.0 ready · you have v0.1.0` + `Update` CTA) and **`After update`** (`Updated to v0.2.0` + `● Up to date` + `What changed` / `Kept safe` / `Rollback` / `Recommended defaults stay active` + `Notes`), driven by `last_seen_version` vs `env!("CARGO_PKG_VERSION")` after verifying bundle SHA-256 and swapping the exe + TDLib libs with a sibling `.bak` kept until next clean startup. Zero modal popups.
    - `Storage`: TDLib cache size (`files_dir`) + `Clear cache` + `[o]` open data folder.
    - `Sync defaults`: default delete policy for new bindings + mass-delete guard readout (`2+ and >50%`).
    - `Account` (user-approved): signed-in Telegram display info (`AccountInfo`) + OS keychain name + `Sign out` confirmation calling `transport.log_out()` **only** (keeps OS keychain API keys and `local.db` bindings untouched, redirecting directly to `1B` Step 2).
    - `Technical`: app data/DB/log paths, device ID, channel IDs & checkpoints.

### 5.6 OS Path Gaps Closed (`crates/tgtrunk-cli/src/main.rs` & `tui/add_folder.rs`)

- Replace hardcoded `r"D:\Sync\TgTrunk"` placeholder with `#[cfg(target_os = "...")]` arms (`windows`: `r"D:\Sync\TgTrunk"`, `macos`: `"~/Documents/TgTrunk"`, `linux`: `"~/Sync/TgTrunk"`, fallback: `"./TgTrunk"`).
- Add `expand_home_dir(raw: &str)` in `parse_folder_input` using `directories::BaseDirs::home_dir()` (explicit handling for `"~"` and `"~/"` / `"~\\"`).
- Reuse `tgtrunk_model::strip_verbatim_prefix` in `display_path` everywhere paths render (including `ratatui-explorer` selection and `Technical info`).
- Use `open::that_detached` for URLs and local folders (replacing custom `rundll32`/`open`/`xdg-open` wrapper in `main.rs`).

### 5.7 Accessibility, Performance & Testing

- **Color & contrast:** WCAG AA (`>= 4.5:1`) unit tests in `tui/theme.rs` covering every base (`Graphite`, `Cinema`, `Ink`, `Paper`) and accent (`Blue`, `Crimson`, `Teal`, `Amber`, `Sage`, `Mono`, including Paper amber `#855800`, Paper sage `#166534`, Paper crimson `#c0121b`, Paper muted `#5c5c63`, dark crimson `#ff5c62`, dark muted `#8e8e95`).
- **Typography floor:** Monospace terminal cells only; no emoji; no exclamation marks in UI copy; tabular figures via right-aligned fixed columns (`HumanBytes`).
- **Instant first frame:** Render cached `local.db` state immediately on launch; spawn TDLib auth/title refresh and channel replay asynchronously so the terminal never hangs black.
- **TDD coverage:**
  - `tgtrunk-store`: `0002 → 0003 → 0002 → 0003` populated migration test, multi-binding isolation tests, `ui_preferences` round-trip.
  - `tgtrunk-fs`: `validate_rel_path` OS tests.
  - `tgtrunk-engine`: E2E tests for 1 channel → 2 folders (with `remote_prefix`), 1 folder → 2 channels (independent `delete_policy`!), download OS-invalid skip (`os_skipped_nodes`, zero bytes downloaded), `preview_binding` zero-mutation guarantee, title refresh.
    - `tgtrunk-cli`: `expand_home_dir` + OS placeholder tests, `theme` contrast tests, `Action <= 128 B`, `ratatui::backend::TestBackend` assertions for `1B`, `2A`, `3A`, `4B`, `5A`, `6A` (including `Available` and `After update` states + `Recommended`/`Custom` preset sync) at `80×24` and `120×36`.
  - Also add `[d] Download` keybinding + hint on `Cloud` rows in `files.rs` (`2A`) calling `fetch_node(binding_id, node_id)`.
  - Re-sync `tgtrunk-sync` `planner.rs` tests for `SyncMode::OnDemand` leaving remote-only files `Cloud` (not auto-downloading).

## 6. Left to the Builder

- Exact `ratcn` widget adoption (use where its `0.2.0` API is cleaner than native `ratatui` `Block`/`List`/`Paragraph`/`Gauge`, skip where it adds ceremony).
- Exact `opaline` theme struct mapping inside `tui/theme.rs` (custom `Graphite`/`Cinema`/`Ink`/`Paper` palettes defined cleanly as data).
- Exact `self_update` target triple / GitHub release asset naming (`srshah207/tgtrunk` releases) and TLS feature flag selection passing `cargo deny`.
- Exact keybinding map for secondary help modal (`?`) and scrolling inside `ratatui-explorer` / `Technical info` drawer.
- Splitting `AppState` helper tests into `#[cfg(test)]` modules inside each `tui/*.rs` file.
- Keeping `docs/learnings.md`, `docs/os-matrix.md`, `GLOSSARY.md`, `README.md`, and `docs/rust.md` updated as each slice lands.
