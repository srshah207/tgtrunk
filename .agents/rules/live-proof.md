---
trigger: always_on
description: "Require live environment testing and side-by-side narrated video proof (real App UI + Telegram Desktop) in VLC before claiming any build or feature complete"
---

# Live Proof & Narrated Video Verification

Whenever you build, modify, or fix behavior in this repository, you MUST complete this live verification gate **after** automated tests pass and **before** asking to commit, merge, or claim completion:

1. **Automated tests first.** Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and the relevant/full `cargo test` suite (plus unsandboxed `tgtrunk-ipc --test contract` when IPC is touched).
2. **Stop stale app processes without asking.** You may stop stale `tgtrunk` / `tgtrunkd` processes to rebuild binaries or release locks — **back up** `<local_data_dir>/local.db*` first (Windows: `%LOCALAPPDATA%\tgtrunk\data\local.db*`) before any run that could touch it.
3. **Run real tests on the live environment.**
   - Test against the real configured Telegram account in a **throwaway private channel** (e.g., `TgTrunk-LiveProof-<YYYYMMDD>`) and a **scratch copy of `local.db`** unless the user explicitly asks to mutate their live DB or production channels.
   - **Act like a real user end-to-end — no fake slide decks.** Actually perform the changed workflow in the real live environment: show the real file and its content (including File Explorer when files/folders are touched), perform real clicks/keys inside the real compiled TUI/CLI, and show the real post/toast/result in Telegram Desktop. Never replace a real live walkthrough with static text/diagram slides; only add a brief Before/After note *alongside* real recorded proof for genuinely non-reproducible split-second races.
   - Include **all applicable real proof types**:
     - **Real App UI** (live TUI/CLI capture of the actual compiled app performing the action).
     - **Real File / Explorer State** (real local file content/path and Windows Explorer / virtual mount view when applicable).
     - **Real Telegram Desktop UI** (`%APPDATA%\Telegram Desktop\Telegram.exe` on Windows, automated via `.agents/skills/live-proof-video/scripts/capture_telegram_pane.py`, cropped to the right chat pane only so personal chats/login codes are never exposed — delete any uncropped frame immediately).
     - **Exact backend readout** (TDLib `msg_id`/size/date, SQLite `up -> down -> up` + row state, Windows CFAPI/NTFS smoke via `TGTRUNK_RUN_LIVE_CFAPI=1`, named-pipe IPC output).
4. **Build a side-by-side narrated video proof.**
   - Follow `.agents/skills/live-proof-video/SKILL.md` (`headless_tui.py` + `capture_telegram_pane.py` + `build_proof_video.py`) to run the real app headlessly (ConPTY + `pyte`), place **real App UI** on the left and **real Telegram Desktop** on the right, narrated with fast built-in machine TTS (Windows SAPI `--tts auto`, optional Kokoro `--tts kokoro`; `-14 LUFS`, 48 kHz AAC via `ffmpeg`) explaining **what** was tested, **where**, and the **exact output**.
   - Never fabricate mock output, pad videos with filler slides, or label offline tests as live Telegram proof; state any skipped/unavailable proof explicitly (e.g., skipping real logout to preserve an active session).
5. **Open in VLC and wait for user approval.**
   - Launch VLC with `Start-Process -Wait` inside `IsDaemon: true` so the window stays open until the user closes it.
   - Share clickable `file://` links to the MP4 (and key PNG frames) and wait for the user's approval before moving to the next step.
6. **Clean up proof artifacts once moving on.**
   - After approval (or when replacing with a newer proof run), close VLC and delete the proof MP4s, PNG frames, WAV/SRT audio, and temp test artifacts so disk and memory stay free. Keep DB backups only until the user confirms the run is good.
