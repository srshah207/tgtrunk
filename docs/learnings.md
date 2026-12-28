# Project Learnings & Verified Constraints

Concrete facts and lessons learned while designing `TgTrunk`. Prune entries when upstream limits or architecture change.

## Telegram & TDLib Facts (Verified 2026-12-26)
- **No official Rust Telegram library:** Telegram officially maintains only C++ `tdlib/td` (JSON C API + Java/.NET bindings) and `tdlib/telegram-bot-api`. `tdlib-rs` (`FedericoBruzzone/tdlib-rs`, `1.4`) wraps official C++ TDLib via `download-tdlib`.
- **No 48-hour edit limit for channel owners:** Admins with pin permission can call `editMessageCaption` and `editMessageMedia` on old channel posts indefinitely.
- **No atomic compare-and-swap on `editMessageMedia`:** Concurrent edits to a pinned message can race. User file content edits must post a **new `msg_id`** and delete the old one only after metadata commits; only `snapshot.loro` replaces in place (with pre-fetch merge + read-back verification).
- **Telegram file & message caps:** Plain text = 4,096 chars; captions = 1,024 chars (4,096 Premium); documents = 2 GB (4 GB Premium); **0-byte document uploads are rejected** (store as metadata-only `LoroTree` entries).
- **TDLib managed cache:** Downloads land in TDLib's `files_directory` first; move/copy+verify into the sync folder and call `delete_file` immediately to avoid 2× 2 GB disk usage.
- **Windows stack overflow with `tdlib-rs 1.4`:** `Chat` (15.7 KiB), `Message` (11 KiB), and `Update` (15.7 KiB) are unboxed, and generic `serde` `visit_map` frames hit 225 KiB + 143 KiB in debug builds — exceeding Windows' 1 MiB PE default (`STATUS_STACK_OVERFLOW` `0xc00000fd` in `list_channels`). Fix: 8 MiB PE stack reserve (`crates/tgtrunk-cli/build.rs`), 8 MiB Tokio worker stack, and 8 MiB `tgtrunk-tdlib-recv` thread stack.
- **Windows standalone DLL quirk (`tdlib-rs 1.4`):** `tdjson.dll`, `libcrypto-3-x64.dll`, `libssl-3-x64.dll`, `legacy.dll`, and `zlib1.dll` stay in `target/debug/build/tdlib-rs/<hash>/out/tdlib/bin/`. `crates/tgtrunk-cli/build.rs` now copies those DLLs beside `tgtrunk.exe` on Windows (skipping unchanged files by size and mtime) so standalone `tgtrunk.exe` runs without `0xC0000135`.
- **TDLib release bundles & verified rollback:** GitHub Releases must ship `tgtrunk` + sibling TDLib library (`tdjson.dll` / `libtdjson.dylib` / `libtdjson.so`) inside one `.zip` alongside `SHA256SUMS.txt`. `release_updater` verifies SHA-256 before extraction, moves replaced files into a sibling `<install-dir>.bak` stamped with `.tgtrunk-backup` (never deleting unrelated `.bak` directories), and supports `--rollback`.
- **Await `AuthorizationState::Closed` before reopening `db_dir`:** `functions::log_out` returns before TDLib finishes closing its DB. `TdlibTransport::log_out()` subscribes to `auth_tx` before calling `log_out`, waits for `AuthorizationState::Closed` with a bounded timeout, and joins the receive thread so `1B` Step 2 can reopen `db_dir` without lock collisions.
- **`tui_confirm_dialog` crate name:** Published on crates.io with underscores (`tui_confirm_dialog = "0.4.1"`), not hyphens.
- **`self_update` TLS & archive config:** Disable default features and enable `["archive-zip", "compression-zip-deflate", "github", "reqwest", "rustls"]` so updates build cleanly without OpenSSL on Windows/macOS/Linux.
- **`ratatui` wrapped row sizing:** `ratatui` 0.30 does not expose `line_count` for dynamic drawer heights; use `tui::widgets::wrapped_row_count` to size `2A` Technical info and `3A`/`5A` panels accurately at `80×24`.

## Background Daemon & IPC Facts (M2.5)
- **Windows console vs windowless daemon:** `tgtrunkd` sets `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` so login auto-start and detached spawns never flash a console window; logs go to `<data_dir>/tgtrunkd.log`. `tgtrunk-cli` spawns `tgtrunkd.exe` with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` and null stdio.
- **Windows mandatory `LockFileEx` vs sibling metadata:** `std::fs::File::try_lock()` uses mandatory byte-range locking on Windows, blocking readers from opening a locked file. Write owner `DaemonHandshake` JSON to sibling `tgtrunkd.json` instead of inside `tgtrunkd.lock` so contention callers can inspect the winner PID/version without lock errors.
- **Stdlib `std::fs::File::try_lock()`:** Available on stable Rust (`1.100`) with zero extra lockfile crate dependencies; OS releases the lock automatically if `tgtrunkd` crashes.
- **`interprocess` `0BSD` transitive dependencies:** `interprocess 2.4.3` pulls in `0BSD`-licensed transitive deps (e.g. via `0BSD OR Apache-2.0`); `0BSD` is explicitly allowlisted in `deny.toml` so `cargo deny check licenses` passes cleanly.
- **macOS `sun_path` limit (103 usable bytes):** `sockaddr_un.sun_path` holds 104 bytes including the trailing NUL byte, so `resolve_ipc_endpoint` rejects Unix socket paths over 103 bytes on macOS with `TgTrunkError::InvalidPath`.
- **Windows named-pipe SDDL (`OW` vs real user SID):** `OW` (`OWNER RIGHTS`) rejects even the pipe creator with `ERROR_ACCESS_DENIED (5)`. Build `D:P(A;;GA;;;{sid})(A;;GA;;;SY)(A;;GA;;;BA)` from `%SystemRoot%\System32\whoami.exe /user /fo csv /nh` (avoid Git Bash's `whoami.exe` on `PATH`).

## System Tray & `$0` Virtual Mount Facts (`M3` / `M3.5a`)
- **Windows `$0` CFAPI & root-only `desktop.ini`:** `cloud-filter 0.0.6` `Connection<F>` disconnects callbacks on drop without calling `SyncRootId::unregister()`, keeping placeholders and pinned files intact across restarts. Write `desktop.ini` solely in the mount root folder (never in synced subfolders) and register Explorer `"Open in TgTrunk"` strictly under `HKCU\Software\Classes`.
- **macOS `$0` without paid File Provider:** Skip the `$99/yr` Apple File Provider entitlement; `~/TgTrunk` applies Finder Tags (`com.apple.metadata:_kMDItemUserTags` XML plist) and Spotlight Comments (`com.apple.metadata:kMDItemFinderComment`) via `/usr/bin/xattr`.
- **Windows `MAX_PATH` inside nested worktrees:** Long worktree paths exceed 260 chars in MinGW `dlltool.exe`; pass a short `--target-dir` (and `-j 4` to avoid transient `lld` crashes).

## Workspace & Docs Discipline
- **Do not run `/init` or paste long style essays into `AGENTS.md`:** keep root `AGENTS.md` as a slim index with task-matched context pointers (per `aihero.dev` + `humanlayer.dev`).
- **Update the owning doc, not root `AGENTS.md`:** when a bug or correction happens twice, record it in the matching `docs/*.md`, `GLOSSARY.md`, or a new `docs/adr/NNNN-slug.md`.
- **PowerShell `gh.cmd` gotcha:** avoid looping `gh.cmd` inside a single PowerShell `foreach` with `&` in URLs (`cmd.exe` splits `&` and token state can error); invoke separate `gh.cmd search repos` commands instead.
