# TgTrunk (`tgtrunk`) — Design Document

**Date:** 2026-12-26
**Status:** Approved with builder-check defaults (modular workspace added)
**Repository / Workspace:** `D:\DeveloperSpace\AntiGravitySpace\telegram-sync`

---

## 1. Intent & Why

Build **TgTrunk**, a cross-platform, multi-device, Google Drive / Dropbox–style app that keeps a local folder and a private Telegram channel in two-way sync (upload and download) while storing every user file **raw and unencrypted, byte for byte**.

Existing Telegram drive tools either wrap/encrypt/split files or skip a CRDT-backed multi-device metadata log and mobile roadmap. TgTrunk starts with a small, reliable headless CLI sync core (**M1**) and grows incrementally into multi-device safety (**M2**), a Tauri v2 desktop tray app (**M3**), and cross-platform packaging plus mobile support (**M4+**).

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals (User-Decided)
- Two-way sync (upload and download) between a local folder and a private Telegram channel.
- Raw, unencrypted files stored as-is: identical bytes locally and in Telegram, no custom container format, no file splitting.
- Google Drive / Dropbox–style UX on desktop (tray status, activity, pause/resume, folder picker) with a clear path to mobile (Android, iOS).
- Cross-platform desktop support (Windows, macOS, Linux) and multi-device sync across 2+ devices.
- Incremental delivery: ship a working thin slice first (M1), then layer features milestone by milestone.

### Non-Goals (For M1–M3)
- Client-side file encryption or password-protected vaults.
- Splitting files larger than Telegram's single-file limit (2 GB standard, 4 GB Telegram Premium).
- Sharing/public links, multi-user permissions, or real-time collaborative editing inside binary files.
- Continuous background arbitrary-folder watching on Android/iOS (mobile OS sandboxes prohibit it; mobile operates like Google Drive's phone app — browse, upload, download, and OS-scheduled opportunistic sync).
- Syncing multiple independent folders/channels in one app instance (one local folder paired with one dedicated private channel in M1–M3; schema stays extensible).

### Anti-Goals (Failure Even If It Works Technically)
- Silently modifying, compressing, encrypting, or splitting any synced user file.
- Silently overwriting a user's file during a concurrent edit or case-collision.
- Wiping local files because the remote index message is missing, unreadable, or temporarily unreachable.
- Triggering upload/download echo loops or leaving double-sized (2× 2 GB) files stuck in TDLib's cache folder.
- Hardcoding personal Telegram `api_id` / `api_hash` secrets into a public GitHub repository.

---

## 3. Constraints

- **Telegram channels are flat:** no native folders; relative folder paths and empty directories must live outside file bytes (per-file captions + shared `loro` metadata document).
- **Telegram file size limits:** 2 GB per file for standard accounts, 4 GB for Telegram Premium. Files above the active account's limit are skipped with a clear warning — never modified or split.
- **No official Rust Telegram library:** Telegram officially maintains only C++ TDLib (`tdlib/td`) and `tdlib/telegram-bot-api`. All Rust crates are community-maintained.
- **Channel edit limits:** Channel owners/admins have **no 48-hour edit limit** for editing captions (`editMessageCaption`) or replacing media (`editMessageMedia`) on channel posts.
- **No atomic compare-and-swap on Telegram edits:** Editing a pinned message can race between two devices; the metadata layer must tolerate concurrent/out-of-order updates (solved by `loro` CRDT deltas + periodic compaction).
- **TDLib cache behavior:** TDLib downloads into its own managed `files_directory` first, requiring an atomic move (or copy+verify+delete across drives/mounts) into the synced folder and explicit cache cleanup afterward.
- **Caption length limit:** 1,024 chars (4,096 with Premium) — plenty for a relative path, size, SHA-256, and modified timestamp.
- **Mobile OS limits (M4+):** Android requires `WorkManager` / Foreground Service; iOS allows only OS-scheduled `BGAppRefreshTask` / `BGProcessingTask` and kills tasks on force-quit.

---

## 4. Approaches Considered & Decisions

### A. Telegram Client Library
| Option | Trade-off | Outcome |
| :--- | :--- | :--- |
| **`tdlib-rs`** (`FedericoBruzzone/tdlib-rs`) | Wraps **official C++ TDLib** (battle-tested MTProto, reconnects, DC migrations, `FLOOD_WAIT`, resumable 2 GB transfers). Trade-off: small Rust FFI wrapper, bundles `tdjson.dll`/`libtdjson.*`, managed cache dir needs move + cleanup. | **Chosen by user** |
| `grammers` (`grammers-client`) | Pure Rust MTProto (`0.12.x`, active on Codeberg), zero DLLs, direct disk streaming. Trade-off: custom retry/resume/flood-wait/reconnect logic required. | Rejected |
| `teloxide` / `frankenstein` | Most mature Rust Bot API crates, but capped at 50 MB up / 20 MB down unless running a separate self-hosted `telegram-bot-api` server. | Rejected |
| `rust-tdlib` | Older TDLib wrapper, inactive since April 2023. | Rejected |

### B. Shared Metadata, Folder Tree & Checkpoint/Replay Engine
| Option | Trade-off | Outcome |
| :--- | :--- | :--- |
| **`loro`** (`LoroDoc` + `LoroTree`) | Pure Rust CRDT (`1.21.x`), built-in **movable folder tree** (cycle-free concurrent offline moves), shallow snapshots, compact binary deltas, order-independent merge. Trade-off: binary metadata format; still requires local conflict checks for concurrent binary file edits. | **Chosen by user** |
| `rusqlite` only + custom event replay | Simplest v1, same SQLite file locally and remotely via `VACUUM INTO`. Trade-off: ~150 lines of custom merge/replay code and manual folder-cycle prevention. | Rejected as shared CRDT *(kept for machine-local `local.db` — our call)* |
| `yrs` / `automerge` | Mature CRDTs, but lack `loro`'s built-in movable folder tree. | Rejected |
| `cr-sqlite` | Extra native C extension to bundle alongside `tdjson` on every OS. | Rejected |

### C. Desktop & Mobile Application Shell
| Option | Trade-off | Outcome |
| :--- | :--- | :--- |
| **Tauri v2 + shared `sync-core` Rust crate** | First-class desktop tray on Windows/macOS/Linux (reuses OS WebView), reuses web UI on Android/iOS with small Kotlin/Swift plugins for mobile background sync/pickers. Isolates sync engine so mobile can later swap to `UniFFI` native UI if needed. | **Chosen by user** |
| Pure-Rust GUI (`egui`/`eframe` + `tray-icon`) | Single toolchain, zero JS, but weaker Drive-style UI polish and no mobile web-UI reuse. | Rejected |
| Daemon + local `127.0.0.1` web UI | Simplest build, no native desktop tray window. | Rejected |
| Flutter + `flutter_rust_bridge` | Stronger mobile plugins, weaker desktop tray ergonomics. | Rejected |

---

## 5. High-Level Architecture

```text
                                        +------------------+
                                        |   Tauri v2 UI    |
                                        | tray|log|setup   |
                                        |   (M3 desktop,   |
                                        |    M4+ mobile)   |
                                        +--------+---------+
                                                 ^
                                                 | IPC/events (M1: CLI)
                                                 v
+--------------+   +------------------+   +------+-----------+
| Local Folder |<->| Watcher + Writer |<->|   sync-core      |
| (raw files)  |   |(debounce+atomic) |   |  (Rust + Tokio)  |
+--------------+   +------------------+   | - 3-tree diff    |
                                          | - conflict copy  |
                                          | - delete guard   |
                                          +--+-----------+---+
                                             ^           ^
                                 state/meta  |           | RPC/files
                                             v           v
                             +---------------+--+  +-----+-----------+
                             |local.db + LoroDoc|  |  TDLib Adapter  |
                             |- SQLite job queue|  | tdlib-rs / dll  |
                             |- mtime/hash cache|  +-----+------+----+
                             |- LoroTree (CRDT) |        |      |
                             +------------------+  cache |      | MTProto
                                                    (rm) v      v
                                                    +----+--+ +-+---------------+
                                                    | Cache | | Private Channel |
                                                    | (raw) | | - raw docs<=2GB |
                                                    +-------+ | - caption meta  |
                                                              | - delta*.loro   |
                                                              | - [PIN] snap    |
                                                              +-----------------+
```

### Engineering Principles (Mandatory Across All Milestones)
- **Reuse mature libraries first:** never hand-roll a problem solved by a mature crate (`relative-path`, `rusqlite_migration`, `walkdir`/`ignore`, `tempfile`, `notify-debouncer-full`, `jiff`, `uuid`, `hex`, `tokio-util`, `tracing`, `keyring`, `directories`, `loro`, `tdlib-rs`, `rusqlite`, `sha2`, `clap`, `thiserror`, `anyhow`). Avoid obscure micro-crates for trivial 5-line predicates.
- **Minimal, optimal code:** smallest code surface that meets the spec; no speculative wrappers or dead abstractions.
- **DRY, SOLID, clean boundaries:** single responsibility per crate/module, depend on `tgtrunk-model` port traits (DIP/ISP), strict acyclic crate DAG, open for new transports (`grammers`) or frontends (Tauri v2, `UniFFI`) without modifying `tgtrunk-sync` or `tgtrunk-engine`.
- **Explicit OS branching:** every OS-specific path uses explicit `#[cfg(target_os = "...")]` arms (Windows, macOS, Linux, Android, iOS) with `Err(TgTrunkError::UnsupportedOs { os, feature })` or explicit `unimplemented!()` stubs for targets not yet implemented — never silent fallthrough. Tracked in `docs/os-matrix.md`.

### Rust Workspace Architecture (Modular Ports & Adapters — Strict Acyclic DAG)

Every core capability lives in its own focused, testable crate with **strict one-way dependencies** (no cycles, zero UI/Tauri imports below `apps/`). All consumers (`tgtrunk-cli`, `apps/desktop`, future `apps/mobile` via `UniFFI`) compose the exact same crates:

```text
  tgtrunk-cli (M1)     apps/desktop (M3 Tauri)     apps/mobile (M4+ UniFFI)
         \                       |                       /
          +----------------------+----------------------+
                                 v
                          tgtrunk-engine        (sync orchestrator, Mirror & OnDemand modes,
                                 |               event stream, transfer scheduler, lifecycle)
            +--------------------+--------------------+
            |                    |                    |
            v                    v                    v
      tgtrunk-sync          tgtrunk-fs         tgtrunk-transport-tdlib
   (pure 3-tree diff,   (walker, notify watch,   (tdlib-rs impl of
    conflict planner,    atomic writer, SHA-256,  Transport trait +
    mass-delete guard)   OS char/case checks)     cache staging/cleanup)
            |                    |                    |
            +--------------------+                    |
                     |                                |
            +--------+--------+                       |
            v                 v                       v
      tgtrunk-meta       tgtrunk-store          tgtrunk-secrets
     (LoroDoc/LoroTree   (rusqlite local.db:   (OS keychain via
      snapshot & delta    synced_files, queue,   keyring crate)
      codec + replay)     app_state, migrations)
            \                 |                       /
             +----------------+----------------------+
                              v
                        tgtrunk-model           (pure types, error enums, IDs,
                                                 caption codec, Transport/Store/
                                                 Clock/Fs ports — zero I/O deps)
```

- **`crates/tgtrunk-model`** — Zero-I/O domain kernel: `NodeId`, `DeviceId`, `FileMeta`, `RelPath` (POSIX UTF-8 validated), `CaptionV1` codec, `SyncMode` (`Mirror` | `OnDemand`), `SyncEvent`, typed errors, and **port traits** (`Transport`, `MetadataStore`, `LocalStore`, `FileSystem`, `SecretStore`, `Clock`).
- **`crates/tgtrunk-meta`** — `loro` adapter (`LoroDoc` / `LoroTree`): deterministic node ops, `snapshot.loro` & `delta-*.loro` export/import, caption-scan tree rebuild (`recover`), cycle-free moves.
- **`crates/tgtrunk-store`** — `rusqlite` adapter (`local.db`, never uploaded): versioned schema migrations, `synced_files`, persisted `transfer_queue`, `app_state`, `os_skipped_nodes`.
- **`crates/tgtrunk-fs`** — Cross-platform filesystem adapter: `notify` watcher + debounce, atomic temp-file write + cross-device copy/verify fallback, streaming SHA-256, OS-specific invalid-char/case-collision checks, symlink skipping, echo-loop suppression set.
- **`crates/tgtrunk-secrets`** — `keyring` adapter (Windows Credential Manager, macOS Keychain, Linux Secret Service) for `api_id`, `api_hash`, and TDLib session DB key.
- **`crates/tgtrunk-transport-tdlib`** — `tdlib-rs` adapter implementing `Transport`: auth flow, channel create/select, raw upload (new message, never in-place for user files), download to staging dir + verify + cleanup, caption edits, pinned `snapshot.loro` `editMessageMedia`, live update stream.
- **`crates/tgtrunk-sync`** — **Pure, deterministic, I/O-free** diff & policy library: 3-tree diff (`Local` vs `Remote` vs `Synced`), `Mirror` vs `OnDemand` planning, concurrent edit conflict naming, edit-vs-delete rule, mass-delete guard, 0-byte metadata-only handling, over-limit skipping. 100% unit-testable with zero mocks or disk.
- **`crates/tgtrunk-engine`** — Application facade used by **every** consumer: owns Tokio runtime tasks, upload/download worker pool, debounce timers, replay/compaction loop, `Transport` + `LocalStore` + `MetadataStore` wiring, and emits typed `SyncEvent` streams (progress, warnings, conflicts, mass-delete pauses) to CLI/Tauri/mobile.
- **`crates/tgtrunk-cli`** *(M1–M2)* — Thin CLI consumer (`login`, `channel`, `sync`, `watch`, `status`, `recover`).
- **`apps/desktop`** *(M3+)* — Thin Tauri v2 consumer (tray, onboarding, activity log, settings).
- **`apps/mobile`** *(M4+)* — Thin Tauri v2 Mobile or `UniFFI` consumer.

**Testing rule:** `tgtrunk-model`, `tgtrunk-meta`, and `tgtrunk-sync` have fast pure unit tests; `tgtrunk-store` tests on `:memory:` SQLite; `tgtrunk-fs` tests on `tempfile` dirs; `tgtrunk-engine` runs full end-to-end multi-device integration tests against an **in-memory `FakeTransport`** (zero network/Telegram account needed in CI!). Only a small opt-in smoke test hits real TDLib.

**Why this pays off:** Swapping TDLib for `grammers` later touches **only** `tgtrunk-transport-tdlib`. Adding Desktop (M3) or Mobile (M4) adds a thin shell around `tgtrunk-engine` with zero duplicated upload, diff, or replay logic.

---

## 6. Data Model & Sync Protocol

### A. Machine-Local State (`local.db` via `rusqlite` — our call, never uploaded)
Stored under OS standard app-data dir (via `directories` crate):
- `synced_files`: last-synced `node_id`, `rel_path`, `size`, `mtime`, `sha256`, `tg_msg_id`, `tg_remote_file_id`.
- `transfer_queue`: persisted pending uploads/downloads, retry counts, and last error (survives crashes/restarts).
- `app_state`: `device_id`, `channel_id`, `sync_root_path`, `checkpoint_msg_id`, `last_loro_vv` (version vector), `paused` flag, `is_premium` flag.
- **Secrets (not in `local.db`):** `api_id`, `api_hash`, and the auto-generated TDLib local DB encryption key live in the OS keychain via Rust **`keyring`** (Windows Credential Manager, macOS Keychain, Linux Secret Service). *(Our call.)* Note: TDLib's session DB key protects only Telegram login credentials — synced user files remain 100% raw.

### B. Shared Remote Metadata (`LoroDoc` / `LoroTree`)
- One `LoroTree` holds both **folders** and **files** so moving or renaming a whole subtree is atomic and cycle-free across concurrent offline devices.
- Node metadata map fields:
  - `kind`: `"dir"` | `"file"`
  - `name`: UTF-8 single path segment (no `/` or `\`)
  - For files only: `msg_id` (Telegram message ID), `size`, `sha256`, `mtime`, `device_id`, `deleted` (tombstone or tree delete).
- All relative paths reconstruct as POSIX `/` UTF-8 paths (`a/b/file.ext`).

### C. Telegram Channel Artifact Contract
1. **Raw file messages (uncompressed document):**
   - Uploaded byte-for-byte untouched.
   - **Content edits always post a new message (`msg_id`)**, update `LoroTree`, then delete the superseded old message after the delta/snapshot commits *(our call — prevents silent raw-byte overwrites on concurrent edits and keeps `msg_id` monotonic for replay; only `snapshot.loro` uses `editMessageMedia` in place)*.
   - **0-byte files** sync as metadata-only `LoroTree` entries (`msg_id: null`, `size: 0`) because Telegram rejects 0-byte document uploads *(our call)*.
   - **Symlinks** are skipped with a warning (never followed); POSIX `+x` is not preserved in v1 *(our call)*.
   - Caption holds versioned, human-readable key-value metadata (`tgtrunk: 1`, `node`, `name`, `size`, `sha256`, `mtime`, `device`, plus best-effort `path:` omitted/trimmed if total caption would exceed Telegram's 1,024-char limit). **`LoroTree` is authoritative for folder paths** — renaming a folder with 1,000 files updates `LoroTree` instantly without firing 1,000 `editMessageCaption` calls *(our call)*.
2. **Delta messages (`delta-<device>-<ts>.loro`):**
   - Small binary document containing `doc.export(ExportMode::updates(&since_vv))` after local mutations (add, edit, rename, move, mkdir, delete).
3. **Pinned checkpoint (`snapshot.loro`):**
   - Single pinned document in the channel holding `doc.export(ExportMode::Snapshot)` plus caption `tgtrunk-snapshot: 1`, `checkpoint_msg_id: <id>`, `device: <device_id>`, `created: <unix_secs>`.
   - Updated in place via `editMessageMedia` (debounced; never spams multiple pinned messages).
4. **Unindexed / missing Telegram messages *(builder-check defaults)*:**
   - Non-TgTrunk files already in the channel or uploaded manually in Telegram are **ignored** during normal sync.
   - If a file listed in a healthy `LoroDoc` has its Telegram message missing (e.g., deleted directly in Telegram), **pause and ask** — never silently delete locally or silently resurrect.

### D. Startup & Incremental Replay Flow
1. Fetch pinned `snapshot.loro` and load it into `LoroDoc` (on repeat runs, only re-download if pinned `file_id` / `edit_date` changed).
2. Fetch channel messages with `msg_id > checkpoint_msg_id`.
3. Import every `delta-*.loro` into `LoroDoc` (order-independent CRDT merge).
4. **Recovery fallback:** If `snapshot.loro` is missing or unreadable, **never delete local files**. Pause deletions, notify the user, and offer `recover` to rebuild `LoroTree` from per-file message captions.
5. **Compaction (checkpointing):** Replace pinned `snapshot.loro` via `editMessageMedia` with updated `checkpoint_msg_id` (debounced **5–10 sec** after a burst; flushed every **60 sec** or **25 files** during bulk uploads). *(Our call.)*

### E. Two-Way Sync, Conflicts & Deletion Rules
- **3-tree diff:** Compare **Local Tree** (disk) vs **Remote Tree** (`LoroDoc`) vs **Last-Synced Snapshot** (`local.db`).
- **Fast scan:** Skip re-hashing when `size` + `mtime` match `local.db`; run a full SHA-256 verification pass every **6 hours** *(our call, configurable)*.
- **Local upload debounce:** Wait **2 sec** after last write before uploading *(our call)*.
- **Remote detection:** Instant via TDLib updates (`updateNewMessage`, `updateMessageEdited`, `updateDeleteMessages`) + **60 sec** fallback metadata poll on the pinned message *(our call)*.
- **Echo-loop prevention:** Track active in-flight write paths + expected SHA-256 in memory so atomic download writes never re-trigger uploads.
- **Download commit & cache cleanup:** TDLib downloads to `files_directory` -> verify SHA-256 -> temp file + atomic rename into sync folder (copy + verify + rename if across drives/mounts) -> delete cached file from TDLib immediately.
- **Concurrent binary file conflict *(our call)*:**
  - If `local.sha256 != synced.sha256` AND `remote.sha256 != synced.sha256` (different bytes): rename local file to `name (conflict <device> <YYYY-MM-DD_HHMM>).ext`, download remote to `name.ext`, then upload the renamed conflict copy so every device sees both versions.
  - Identical SHA-256 on both sides = adopt remote metadata silently (no re-upload).
  - Edit vs delete = **edit wins** (never silently discard modified data).
- **Deletion policy per folder/binding *(user-decided)*:**
  - `DeletePolicy::Mirror` *(default)*: deletions mirror both ways, **paused on deletes only** until the user explicitly confirms if a single sync cycle would delete **≥ 2 files AND > 50%** of the synced tree (zero timeout auto-approve; non-destructive uploads/downloads continue while blocked deletes wait; Cancel leaves deletes paused without auto-wiping or auto-reuploading).
  - `DeletePolicy::KeepRemote`: deleting a file locally keeps the raw file safe in Telegram (recorded in `local.db` as locally dismissed so it is not immediately re-downloaded on the next sync).
  - Deleted Telegram messages (in `Mirror` mode) are removed after updating `LoroTree` + posting delta/checkpoint.
- **Sync mode API boundary *(our call)*:**
  - `tgtrunk-engine` and `tgtrunk-sync` support both `SyncMode::Mirror` (desktop full sync) and `SyncMode::OnDemand` (M4 mobile browse/upload/download, future desktop selective sync) from day one so absent local files are never misread as deletions outside `Mirror` mode.
- **Concurrent snapshot compaction race:** Telegram has no atomic compare-and-swap on `editMessageMedia`. Before replacing `snapshot.loro`, re-fetch latest pinned message + any newer deltas, merge into `LoroDoc`, then upload; wait ~2s and verify pinned `edit_date`/hash (retry up to 3 times with jitter on race). Even if a snapshot write races, `delta-*.loro` messages and file captions keep all raw files intact.
- **Cross-platform filename guards *(builder-check default)*:**
  - Windows-invalid names (`< > : " / \ | ? *`, trailing dots/spaces, reserved names `CON`/`PRN`/`AUX`/`NUL`/`COM1–9`/`LPT1–9`) are **skipped only on Windows downloads** (tracked in `os_skipped_nodes` in `local.db` so Windows never reports them as local deletions); Linux/macOS stay unblocked.
  - Case collisions on Windows/macOS and concurrent create-vs-create same-path collisions are **auto-renamed** with the conflict suffix so `LoroTree` converges automatically across offline devices.

---

## 7. Onboarding Inputs (M3 Desktop, mirrored as prompts in M1 CLI)

Only **5 user inputs** *(our call: user enters own API keys so public builds contain no embedded secrets)*:
1. **`api_id` & `api_hash`** (from `my.telegram.org`, stored in OS keychain via `keyring`).
2. **Phone number** (Telegram account login).
3. **Login code** (plus **2FA password** only if enabled).
4. **Private channel** (create new or pick existing; checks for pinned `snapshot.loro` to detect fresh setup vs joining from another device).
5. **Local folder path** (shows dry-run preview: `X upload | Y download | Z conflict | W skipped >2 GB` before starting first sync).

Everything else is automatic: `device_id`, TDLib session DB key, `local.db`, TDLib cache dir, `snapshot.loro`.

---

## 8. Incremental Milestones

| Milestone | Scope (must work end-to-end before starting next) |
| :--- | :--- |
| **M1 — Minimal CLI sync core (1 PC, 1 folder)** | `sync-core` + `tgtrunk-cli`: `tdlib-rs` login (`keyring` secrets), channel create/select, raw upload/download (≤ 2 GB / 4 GB Premium) with caption metadata, TDLib cache move+cleanup, `local.db` (`rusqlite`), `LoroTree` + `snapshot.loro` / `delta-*.loro` checkpoint & replay, `sync` / `watch` / `status` commands. |
| **M2 — Multi-device + safety guards** | Second-device join from pinned snapshot, concurrent binary conflict copies, cycle-free `LoroTree` folder moves, mass-delete guard, edit-vs-delete protection, snapshot compaction race retry, missing-index caption-scan `recover`, cross-platform char/case collision guards. |
| **M3 — Tauri v2 desktop app + tray** | Windows/macOS/Linux desktop app wrapping `sync-core`: 5-step onboarding wizard with dry-run preview, system tray status icon, pause/resume toggle, live transfer progress & activity log, mass-delete confirmation prompt, open synced folder button. |
| **M4 — Cross-platform polish & mobile path** | Release installers & CI for Windows/macOS/Linux, 6-hour full SHA-256 audit, bulk checkpoint tuning, then mobile client (Tauri v2 Mobile with thin Kotlin/Swift background/file-picker hooks, or native shell calling `sync-core` via `UniFFI`). |

---

## 9. Left to the Builder

- Exact crate minor versions compatible with `rustc 1.100.0` (e.g., `tdlib-rs`, `loro`, `rusqlite`, `tokio`, `notify`, `keyring`, `directories`, `sha2`).
- Internal module layout inside `crates/sync-core` and exact SQLite DDL column types/indexes.
- Exact CLI subcommand flags and output formatting for `tgtrunk-cli`.
- TDLib `download-tdlib` vs static linking choice per desktop OS, and exact cache-dir cleanup timing/retries on locked Windows files.
- Exact retry/jitter backoff constants for snapshot compaction races and TDLib transient errors.
- Default ignore patterns (e.g., temp files like `*.tmp`, `*.part`, `.DS_Store`, `desktop.ini`, `Thumbs.db` — confirm if user wants custom `.tgtrunkignore` in M2).
- Exact delta compaction/pruning strategy for old `delta-*.loro` messages after they are safely included in `snapshot.loro` (keep vs delete old delta messages to keep the channel tidy).
- Tauri v2 frontend framework choice (plain TS/HTML vs Vite + React/Svelte) and icon/visual styling.
