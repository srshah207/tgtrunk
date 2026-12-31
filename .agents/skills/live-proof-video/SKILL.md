---
name: live-proof-video
description: Use when building, modifying, or fixing TgTrunk behavior and producing side-by-side narrated live-proof videos combining real App UI captures, privacy-cropped Telegram Desktop captures, Kokoro-82M narration, and VLC playback.
---

# Live Proof Video Runbook

Portable, zero-hardcoded-path workflow stored in `.agents/skills/live-proof-video/` so any machine can run live verification and record proof videos.

## Prerequisites (Any Machine)
- **Python 3.10+** with `Pillow` (`pip install pillow`) for frame capture & slide composition.
- **`ffmpeg`** on `PATH` (or `~/bin/ffmpeg.exe` on Windows).
- **Telegram Desktop** signed in to the test account (`%APPDATA%\Telegram Desktop\Telegram.exe` on Windows).
- **Optional offline voiceover:** `kokoro-onnx` + `numpy` with `kokoro-v1.0.onnx` and `voices-v1.0.bin` (set `KOKORO_MODELS_DIR` or keep sibling `../systemDesign/tools/kokoro/models/`). Without Kokoro, `build_proof_video.py` falls back cleanly to silent MP4 (or pass `--no-audio`).
- **VLC** on `PATH` (or standard Windows/macOS/Linux install path) for review playback.

## Workflow

1. **Back up live DB & run automated tests first.**
   - Stop stale `tgtrunk` / `tgtrunkd` processes if they lock binaries or TDLib.
   - Copy `<local_data_dir>/local.db*` into a scratch directory; test migrations and live actions against the **copy** unless explicitly told to mutate live data.
2. **Run real live test against a throwaway private channel.**
   - Create/use a dedicated channel (e.g., `TgTrunk-LiveProof-<YYYYMMDD>`).
   - Capture real App UI frames (left side) alongside exact TDLib `msg_id`, size, and timestamp outputs.
   - Remember: Telegram server `post` ID = `tdlib_msg_id >> 20` (integer shift right by 20 bits).
3. **Capture real Telegram Desktop automatically (privacy-cropped):**
   ```powershell
   python .agents/skills/live-proof-video/scripts/capture_telegram_pane.py `
     --channel-id <channel_id_or_-100_id> `
     --posts <post_v1> <post_deleted_v2> <post_v3> `
     --out-dir <scratch_dir>
   ```
   - Uses `os.startfile("tg://privatepost?channel=...&post=...")` so `&post=` is never split by `cmd.exe`.
   - Captures via Win32 `PrintWindow` and discards the left personal chat-list sidebar **in memory** before saving to disk.
   - Visually inspect every saved PNG before muxing to verify zero personal chats or login codes appear.
4. **Build side-by-side narrated MP4:**
   Write `<scratch_dir>/manifest.json` (each slide pairs `app_ui_png` on the left and `telegram_png` on the right, plus `notes`, `footer`, and `narration`), then run:
   ```powershell
   python .agents/skills/live-proof-video/scripts/build_proof_video.py `
     --manifest <scratch_dir>/manifest.json `
     --out-dir <output_dir>
   ```
   - If Kokoro lives in a separate venv, run once with `--render-only` using system Python (with `Pillow`), then run again with `--skip-render` using Kokoro's venv Python.
5. **Hold VLC open for user approval:**
   ```powershell
   Start-Process -FilePath "C:\Program Files\VideoLAN\VLC\vlc.exe" -ArgumentList "<output_dir>/live-proof.mp4" -Wait
   ```
   Run with `IsDaemon: true` so the command runner does not kill VLC when the shell exits.

## Verification
- Confirm every slide PNG renders with zero clipped text and zero personal chats.
- Confirm the MP4 exists, plays with `-14 LUFS` 48 kHz AAC audio (or explicitly note silent fallback), and stays open in VLC.
- Remove any temporary capture/test edits from source crates before committing.
