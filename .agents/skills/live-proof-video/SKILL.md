---
name: live-proof-video
description: Use when building, modifying, or fixing TgTrunk behavior and producing side-by-side narrated live-proof videos combining real App UI captures, privacy-cropped Telegram Desktop captures, Kokoro-82M narration, and VLC playback.
---

# Live Proof Video Runbook

Portable, zero-hardcoded-path workflow stored in `.agents/skills/live-proof-video/` so any machine can run live verification and record proof videos.

## Prerequisites (Any Machine)
- **Python 3.10+** with `Pillow`, `pywinpty`, and `pyte` (`pip install pillow pywinpty pyte`) for headless ConPTY live TUI capture & slide composition.
- **`ffmpeg`** on `PATH` (or `~/bin/ffmpeg.exe` on Windows).
- **Telegram Desktop** signed in to the test account (`%APPDATA%\Telegram Desktop\Telegram.exe` on Windows).
- **Voiceover (fast machine TTS by default):** built-in Windows SAPI (`System.Speech`) via `--tts auto` (zero downloads, zero tokens). Optional **Kokoro-82M** via `--tts kokoro` (`KOKORO_MODELS_DIR` or sibling `../systemDesign/tools/kokoro/models/`).
- **VLC** on `PATH` (or standard Windows/macOS/Linux install path) for review playback.

## Workflow

> **Real-user rule:** Record the actual user workflow end-to-end (real file content / Explorer when relevant + real clicks/typing in the compiled TUI/CLI + privacy-cropped real Telegram Desktop). Never replace real interaction with static text/diagram slides.

1. **Back up live DB & run automated tests first.**
   - Stop stale `tgtrunk` / `tgtrunkd` processes if they lock binaries or TDLib.
   - Copy `<local_data_dir>/local.db*` into a scratch directory; test migrations and live actions against the **copy** unless explicitly told to mutate live data.
2. **Run real live test against a throwaway private channel.**
   - Create/use a dedicated channel (e.g., `TgTrunk-LiveProof-<YYYYMMDD>`).
   - Capture real App UI frames (left side) alongside exact TDLib `msg_id`, size, and timestamp outputs.
   - Remember: Telegram server `post` ID = `tdlib_msg_id >> 20` (integer shift right by 20 bits).
3. **Run deterministic headless recording (`record_live_proof.py`, minimal tokens):**
   Write one small JSON manifest of steps (`write_file`, `send_key`, `click_text`, `click_blue_toggle`, `wait_db_change`, `assert_db`, `open_tg_post`, `snap`) plus a `narration` template — zero throwaway Python scripts needed:
   ```powershell
   python .agents/skills/live-proof-video/scripts/record_live_proof.py `
     --manifest <scratch_dir>/steps.json `
     --out-dir <output_dir>
   ```
   - `headless_tui.HeadlessTuiSession` spawns the real compiled `tgtrunk.exe tui` inside an invisible ConPTY (`114x30`, `COLORTERM=truecolor`), sends real keyboard/SGR mouse inputs, and renders exact TrueColor frames via `pyte`.
   - `capture_telegram_pane.grab_chat_pane_image(hwnd)` captures behind other windows via Win32 `PrintWindow` and discards the left personal chat-list sidebar **in memory** before saving to disk.
   - Default `--tts auto` adds fast built-in Windows SAPI machine voice (`-14 LUFS`, 48 kHz AAC) in under 1 second with zero extra tokens or model downloads.
   - Visually inspect captured `*_tui.png` / `*_tg.png` frames before presenting to verify zero clipping, zero personal chats, and zero login codes.
   - Standalone post-only helper (when only Telegram screenshots are needed):
     ```powershell
     python .agents/skills/live-proof-video/scripts/capture_telegram_pane.py `
       --channel-id <channel_id_or_-100_id> `
       --posts <post_v1> <post_deleted_v2> <post_v3> `
       --out-dir <scratch_dir>
     ```
4. **Build side-by-side narrated MP4:**
   Write `<scratch_dir>/manifest.json` (each slide pairs `app_ui_png` on the left and `telegram_png` on the right, plus `notes`, `footer`, and `narration`), then run:
   ```powershell
   python .agents/skills/live-proof-video/scripts/build_proof_video.py `
     --manifest <scratch_dir>/manifest.json `
     --out-dir <output_dir>
   ```
   - Default `--tts auto` uses fast built-in Windows SAPI machine voice (zero extra tokens). Pass `--tts kokoro` when higher-quality voiceover is wanted, or `--no-audio` for silent clips.
5. **Hold VLC open for user approval:**
   ```powershell
   Start-Process -FilePath "C:\Program Files\VideoLAN\VLC\vlc.exe" -ArgumentList "<output_dir>/live-proof.mp4" -Wait
   ```
   Run with `IsDaemon: true` so the command runner does not kill VLC when the shell exits.

## Verification & Cleanup
- Confirm every slide PNG renders with zero clipped text and zero personal chats.
- Confirm the MP4 exists, plays with `-14 LUFS` 48 kHz AAC audio (or explicitly note silent fallback), and stays open in VLC.
- Remove any temporary capture/test edits from source crates before committing.
- Once the user approves and we move on (or when re-recording), delete old proof MP4s, PNGs, WAV/SRT files, and scratch capture folders to free disk and memory.
