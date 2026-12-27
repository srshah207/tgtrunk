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

## Workspace & Docs Discipline
- **Do not run `/init` or paste long style essays into `AGENTS.md`:** keep root `AGENTS.md` as a slim index with task-matched context pointers (per `aihero.dev` + `humanlayer.dev`).
- **Update the owning doc, not root `AGENTS.md`:** when a bug or correction happens twice, record it in the matching `docs/*.md`, `GLOSSARY.md`, or a new `docs/adr/NNNN-slug.md`.
- **PowerShell `gh.cmd` gotcha:** avoid looping `gh.cmd` inside a single PowerShell `foreach` with `&` in URLs (`cmd.exe` splits `&` and token state can error); invoke separate `gh.cmd search repos` commands instead.
