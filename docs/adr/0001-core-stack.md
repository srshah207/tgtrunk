# ADR 0001: Core Stack & Sync Protocol

**Date:** 2026-12-26
**Status:** Accepted

## Decision
- **Telegram engine:** `tdlib-rs` (`1.4`, `download-tdlib`) behind `tgtrunk-model::Transport`.
- **Shared metadata & checkpoint log:** `loro` (`LoroDoc` / `LoroTree`) exported as `delta-*.loro` messages plus one pinned `snapshot.loro` updated in place via `editMessageMedia`.
- **Machine-local state:** `rusqlite` (`local.db`, never uploaded) for `synced_files`, `transfer_queue`, `app_state`, and `os_skipped_nodes`.
- **User file edits:** always post a new `msg_id`, update `LoroTree`, then delete the old `msg_id` after metadata commits.
- **App shell:** `Tauri v2` (M3 desktop tray, M4+ mobile path) wrapping `tgtrunk-engine` with zero UI imports below `tgtrunk-cli`.

## Alternatives Rejected
- **`grammers`:** pure Rust and direct streaming, but shifts MTProto reconnects, DC migrations, flood-wait, and chunk resume onto our codebase. Swappable later via `Transport`.
- **`teloxide` / `frankenstein`:** Bot API caps at 50 MB up / 20 MB down unless running a separate local `telegram-bot-api` server.
- **`rust-tdlib`:** inactive since April 2023.
- **SQLite-only remote manifest / `yrs` / `automerge` / `cr-sqlite`:** lack `loro`'s built-in cycle-free movable folder tree (or add another native C extension).
- **`editMessageMedia` for user file edits:** no atomic CAS on Telegram; concurrent edits would silently overwrite raw bytes.

## Consequences
- Bundling `tdjson` native binaries and cleaning TDLib's managed cache dir are required per desktop OS (see `docs/os-matrix.md`).
- Mobile (M4+) requires cross-compiled `libtdjson` and OS-specific background/picker adapters (`WorkManager` / `BGAppRefreshTask`).
- Full rationale lives in `docs/superpowers/specs/2026-12-26-tgtrunk-design.md`.
