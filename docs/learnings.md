# Project Learnings & Verified Constraints

Concrete facts and lessons learned while designing `TgTrunk`. Prune entries when upstream limits or architecture change.

## Telegram & TDLib Facts (Verified 2026-12-26)
- **No official Rust Telegram library:** Telegram officially maintains only C++ `tdlib/td` (JSON C API + Java/.NET bindings) and `tdlib/telegram-bot-api`. `tdlib-rs` (`FedericoBruzzone/tdlib-rs`, `1.4`) wraps official C++ TDLib via `download-tdlib`.
- **No 48-hour edit limit for channel owners:** Admins with pin permission can call `editMessageCaption` and `editMessageMedia` on old channel posts indefinitely.
- **No atomic compare-and-swap on `editMessageMedia`:** Concurrent edits to a pinned message can race. User file content edits must post a **new `msg_id`** and delete the old one only after metadata commits; only `snapshot.loro` replaces in place (with pre-fetch merge + read-back verification).
- **Telegram file & message caps:** Plain text = 4,096 chars; captions = 1,024 chars (4,096 Premium); documents = 2 GB (4 GB Premium); **0-byte document uploads are rejected** (store as metadata-only `LoroTree` entries).
- **TDLib managed cache:** Downloads land in TDLib's `files_directory` first; move/copy+verify into the sync folder and call `delete_file` immediately to avoid 2× 2 GB disk usage.

## Workspace & Docs Discipline
- **Do not run `/init` or paste long style essays into `AGENTS.md`:** keep root `AGENTS.md` as a slim index with task-matched context pointers (per `aihero.dev` + `humanlayer.dev`).
- **Update the owning doc, not root `AGENTS.md`:** when a bug or correction happens twice, record it in the matching `docs/*.md`, `GLOSSARY.md`, or a new `docs/adr/NNNN-slug.md`.
- **PowerShell `gh.cmd` gotcha:** avoid looping `gh.cmd` inside a single PowerShell `foreach` with `&` in URLs (`cmd.exe` splits `&` and token state can error); invoke separate `gh.cmd search repos` commands instead.
