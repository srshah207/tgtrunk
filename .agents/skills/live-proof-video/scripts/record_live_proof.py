"""Deterministic, JSON-driven headless live-proof recorder for TgTrunk.

Saves tokens by eliminating per-run Python scripts: pass one small JSON manifest
describing the exact steps (`sleep`, `write_file`, `delete_file`, `send_key`,
`click_text`, `click_blue_toggle`, `open_tg_post`, `wait_db_change`, `assert_db`,
`snap`, `highlight`). Features:
  - Real app inside an invisible ConPTY (`114x30`, TrueColor via `pyte`).
  - Optional live file-content bar (`watch_file`) showing path, byte size, and text.
  - Yellow highlight box around the target text/file inside the TUI panel.
  - Optional privacy-cropped real Telegram Desktop pane (Win32 `PrintWindow`).
  - Frame-locked Windows SAPI machine voiceover + burned-in subtitles + `.srt`.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import textwrap
import threading
import time
import wave

from PIL import Image, ImageDraw

SCRIPTS_DIR = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS_DIR))

from build_proof_video import find_vlc, resolve_ffmpeg, synthesize_sapi_wav
from capture_telegram_pane import find_telegram_hwnd, grab_chat_pane_image
from headless_tui import HeadlessTuiSession, load_mono_font

W, H = 1600, 900
COLORS = {
    "blue": (0, 113, 227),
    "green": (40, 168, 92),
    "amber": (216, 144, 34),
    "red": (218, 68, 78),
}
YELLOW = (255, 214, 10)


def expand_vars(val: str, ctx: dict[str, object]) -> str:
    out = val
    for k, v in ctx.items():
        out = out.replace("{" + k + "}", str(v))
    return out


def format_srt_ts(secs: float) -> str:
    total_ms = max(0, int(round(secs * 1000)))
    hh, rem = divmod(total_ms, 3_600_000)
    mm, rem = divmod(rem, 60_000)
    ss, ms = divmod(rem, 1000)
    return f"{hh:02d}:{mm:02d}:{ss:02d},{ms:03d}"


def query_sql(db_path: pathlib.Path, sql: str) -> list[tuple]:
    conn = sqlite3.connect(str(db_path))
    try:
        return conn.execute(sql).fetchall()
    finally:
        conn.close()


def exec_sql(db_path: pathlib.Path, sql: str) -> None:
    conn = sqlite3.connect(str(db_path))
    try:
        conn.execute(sql)
        conn.commit()
    finally:
        conn.close()


def read_watch_file_summary(path: pathlib.Path | None) -> tuple[str, str]:
    if path is None:
        return ("", "")
    if not path.exists():
        return (f"FILE: {path.name}  (not created yet)", "waiting for file creation...")
    raw = path.read_bytes()
    preview = raw.decode("utf-8", errors="replace").strip().replace("\r\n", " / ").replace("\n", " / ")
    if len(preview) > 105:
        preview = preview[:102] + "..."
    return (f"LIVE FILE: {path.name}  ({len(raw)} bytes)   |   {path}", f"CONTENT: \"{preview}\"")


def draw_highlighted_tui(tui: HeadlessTuiSession, needle: str | None) -> Image.Image:
    img = tui.render_image()
    if needle:
        span = tui.find_text_span(needle)
        if span is not None:
            row, c0, c1 = span
            # Highlight the full table row width when matching a file entry, or exact token span.
            box = tui.cell_pixel_box(row, max(0, c0 - 1), min(tui.cols, max(c1 + 2, c0 + 18)))
            d = ImageDraw.Draw(img)
            d.rounded_rectangle(box, radius=4, outline=YELLOW, width=3)
    return img


def compose_frame(
    tui_img: Image.Image,
    tg_img: Image.Image | None,
    badge: str,
    title: str,
    badge_rgb: tuple[int, int, int],
    pill_text: str,
    pill_rgb: tuple[int, int, int],
    file_header: str,
    file_content: str,
    subtitle: str,
    tg_highlight_note: str,
    footer_left: str,
    f_hdr,
    f_sub,
    f_small,
) -> Image.Image:
    canvas = Image.new("RGB", (W, H), (14, 16, 20))
    d = ImageDraw.Draw(canvas)

    # Header bar
    d.rectangle([(0, 0), (W, 54)], fill=(10, 12, 16))
    d.rounded_rectangle([(16, 10), (176, 44)], radius=6, fill=badge_rgb)
    d.text((28, 17), badge, font=f_sub, fill=(255, 255, 255))
    d.text((194, 15), title, font=f_hdr, fill=(238, 242, 248))
    if pill_text:
        pw = max(160, len(pill_text) * 9 + 26)
        d.rounded_rectangle([(W - pw - 16, 10), (W - 16, 44)], radius=6, fill=pill_rgb)
        d.text((W - pw - 3, 17), pill_text, font=f_sub, fill=(255, 255, 255))

    # Main side-by-side panels (balanced so both TUI and full Telegram chat pane stay legible).
    if tg_img is not None:
        lx0, ly0, lx1, ly1 = 16, 64, 918, 684
        rx0, ry0, rx1, ry1 = 934, 64, W - 16, 684
        d.rounded_rectangle([(rx0 - 2, ry0 - 2), (rx1 + 2, ry1 + 2)], radius=8, outline=(40, 168, 92), width=2)
        rs = min((rx1 - rx0) / tg_img.width, (ry1 - ry0) / tg_img.height)
        rt = tg_img.resize((max(1, int(tg_img.width * rs)), max(1, int(tg_img.height * rs))), Image.Resampling.LANCZOS)
        canvas.paste(rt, (rx0 + ((rx1 - rx0) - rt.width) // 2, ry0 + ((ry1 - ry0) - rt.height) // 2))
        if tg_highlight_note:
            bw = min(rx1 - rx0 - 16, len(tg_highlight_note) * 8 + 26)
            bx0 = rx0 + 10
            by0 = ry1 - 34
            d.rounded_rectangle([(bx0, by0), (bx0 + bw, ry1 - 6)], radius=5, fill=(18, 20, 24), outline=YELLOW, width=2)
            d.text((bx0 + 10, by0 + 5), tg_highlight_note, font=f_small, fill=YELLOW)
    else:
        lx0, ly0, lx1, ly1 = 16, 64, W - 16, 684

    d.rounded_rectangle([(lx0 - 2, ly0 - 2), (lx1 + 2, ly1 + 2)], radius=8, outline=(52, 58, 70), width=2)
    ls = min((lx1 - lx0) / tui_img.width, (ly1 - ly0) / tui_img.height)
    lt = tui_img.resize((max(1, int(tui_img.width * ls)), max(1, int(tui_img.height * ls))), Image.Resampling.LANCZOS)
    canvas.paste(lt, (lx0 + ((lx1 - lx0) - lt.width) // 2, ly0 + ((ly1 - ly0) - lt.height) // 2))

    # Live file + content bar (makes exact file & version immediately readable!)
    d.rounded_rectangle([(16, 694), (W - 16, 760)], radius=8, fill=(22, 26, 33), outline=YELLOW if file_header else (52, 58, 70), width=2)
    if file_header:
        d.text((30, 703), file_header, font=f_small, fill=YELLOW)
        d.text((30, 728), file_content, font=f_sub, fill=(242, 245, 250))

    # Burned-in subtitle bar (high-contrast, 100% synced with SAPI audio)
    d.rounded_rectangle([(16, 770), (W - 16, 854)], radius=8, fill=(8, 10, 14), outline=(44, 50, 62), width=1)
    if subtitle:
        wrapped = textwrap.wrap(subtitle, width=106)[:2]
        sy = 782 if len(wrapped) == 2 else 800
        for line in wrapped:
            tw = len(line) * 10
            tx = max(32, (W - tw) // 2)
            d.text((tx, sy), line, font=f_hdr, fill=(255, 255, 255))
            sy += 30

    # Footer
    d.rectangle([(0, 862), (W, H)], fill=(10, 12, 16))
    d.text((18, 872), footer_left, font=f_small, fill=(170, 180, 194))
    if tg_img is not None:
        d.text((936, 872), "RIGHT: Real Telegram Desktop (privacy-cropped)", font=f_small, fill=(52, 199, 89))
    return canvas


def run_step(
    step: dict,
    tui: HeadlessTuiSession,
    tg_hwnd: int | None,
    db_path: pathlib.Path | None,
    state_box: dict,
    ctx: dict,
    out_dir: pathlib.Path,
) -> None:
    kind = step["op"]
    if "badge" in step:
        state_box["badge"] = expand_vars(step["badge"], ctx)
    if "title" in step:
        state_box["title"] = expand_vars(step["title"], ctx)
    if "color" in step:
        state_box["badge_rgb"] = COLORS.get(step["color"], COLORS["blue"])
    if "pill" in step:
        state_box["pill_text"] = expand_vars(step["pill"], ctx)
    if "pill_color" in step:
        state_box["pill_rgb"] = COLORS.get(step["pill_color"], COLORS["green"])
    if "highlight" in step:
        val = step["highlight"]
        state_box["highlight"] = expand_vars(val, ctx) if val else None
    if "tg_note" in step:
        state_box["tg_note"] = expand_vars(step["tg_note"], ctx)
    if "footer" in step:
        state_box["footer"] = expand_vars(step["footer"], ctx)

    if kind == "sleep":
        time.sleep(float(step.get("secs", 1.0)))
    elif kind == "write_file":
        p = pathlib.Path(expand_vars(step["path"], ctx))
        p.parent.mkdir(parents=True, exist_ok=True)
        # Preserve LF byte counts identically across Windows/macOS/Linux manifests.
        p.write_text(expand_vars(step["content"], ctx), encoding="utf-8", newline="\n")
    elif kind == "delete_file":
        p = pathlib.Path(expand_vars(step["path"], ctx))
        if p.exists():
            p.unlink()
    elif kind == "send_key":
        tui.send_raw(step["data"])
    elif kind == "wait_text":
        needle = expand_vars(step["text"], ctx)
        if not tui.wait_for(lambda ls: any(needle in line for line in ls), float(step.get("timeout", 15.0))):
            raise RuntimeError(f"Timed out waiting for TUI text: {needle!r}")
    elif kind == "click_text":
        needle = expand_vars(step["text"], ctx)
        for r_idx, line in enumerate(tui.lines()):
            pos = line.find(needle)
            if pos >= 0:
                tui.send_mouse_click(pos + int(step.get("offset_x", 1)), r_idx)
                return
        if not step.get("optional", False):
            raise RuntimeError(f"Could not find clickable text: {needle!r}")
    elif kind == "click_blue_toggle":
        row = tui.find_text_row(step["row_text"])
        if row is None:
            raise RuntimeError(f"Toggle row not found: {step['row_text']!r}")
        col = tui.find_colored_cell_on_row(row, int(step.get("min_col", 40)), lambda rgb: rgb[2] > 160 and rgb[0] < 80)
        if col is None:
            raise RuntimeError(f"Blue toggle not found on row {row}")
        tui.send_mouse_click(col + 1, row)
    elif kind == "exec_sql":
        assert db_path is not None, "db_path required for exec_sql"
        exec_sql(db_path, expand_vars(step["sql"], ctx))
    elif kind == "assert_db":
        assert db_path is not None, "db_path required for assert_db"
        rows = query_sql(db_path, expand_vars(step["sql"], ctx))
        val = rows[0][0] if rows and rows[0] else None
        if str(val) != str(step["equals"]):
            raise RuntimeError(f"assert_db failed: got {val!r}, expected {step['equals']!r}")
        if "save_as" in step:
            ctx[step["save_as"]] = val
    elif kind == "wait_db_change":
        assert db_path is not None, "db_path required for wait_db_change"
        prev = ctx.get(step.get("prev_var", ""), None)
        deadline = time.monotonic() + float(step.get("timeout", 30.0))
        sql = expand_vars(step["sql"], ctx)
        while time.monotonic() < deadline:
            rows = query_sql(db_path, sql)
            val = rows[0][0] if rows and rows[0] else None
            if val is not None and val != prev:
                ctx[step["save_as"]] = val
                if "post_var" in step and isinstance(val, int):
                    ctx[step["post_var"]] = val >> 20
                return
            time.sleep(0.35)
        raise RuntimeError(f"wait_db_change timed out for {sql}")
    elif kind == "open_tg_post":
        if sys.platform != "win32":
            return
        bare = expand_vars(str(step["channel_id"]), ctx).removeprefix("-100").lstrip("-")
        post = expand_vars(str(step["post"]), ctx)
        os.startfile(f"tg://privatepost?channel={bare}&post={post}")
    elif kind == "snap":
        name = step["name"]
        draw_highlighted_tui(tui, state_box["highlight"]).save(out_dir / f"{name}_tui.png")
        if tg_hwnd is not None:
            grab_chat_pane_image(tg_hwnd, float(state_box.get("crop_ratio", 0.526))).save(out_dir / f"{name}_tg.png")
    elif kind == "highlight":
        pass  # Applies step["highlight"] / step["tg_note"] / subtitle cleanly.
    else:
        raise ValueError(f"Unknown step op: {kind}")


def build_synced_audio(
    segments: list[tuple[float, str, pathlib.Path, float]],
    total_dur: float,
    ffmpeg: str,
    out_dir: pathlib.Path,
) -> tuple[pathlib.Path | None, pathlib.Path]:
    """Mixes pre-synthesized per-step WAV cues at exact timestamps + matching `.srt`."""
    srt_path = out_dir / "subtitles.srt"
    srt_lines = []
    inputs = []
    filter_parts = []
    for idx, (start_t, text, clip_wav, dur) in enumerate(segments):
        srt_lines.extend([
            str(idx + 1),
            f"{format_srt_ts(start_t)} --> {format_srt_ts(min(total_dur, start_t + dur))}",
            text,
            "",
        ])
        inputs.extend(["-i", str(clip_wav)])
        delay_ms = max(0, int(round(start_t * 1000)))
        filter_parts.append(f"[{idx}:a]adelay={delay_ms}|{delay_ms},apad[a{idx}]")

    srt_path.write_text("\n".join(srt_lines), encoding="utf-8")
    if not segments:
        return None, srt_path

    vo_wav = out_dir / "synced_vo.wav"
    mix_inputs = "".join(f"[a{i}]" for i in range(len(segments)))
    filter_complex = (
        ";".join(filter_parts)
        + f";{mix_inputs}amix=inputs={len(segments)}:normalize=0,loudnorm=I=-14:TP=-1.0:LRA=11,aresample=48000,atrim=0:{total_dur:.2f}[outa]"
    )
    subprocess.run(
        [ffmpeg, "-y", *inputs, "-filter_complex", filter_complex, "-map", "[outa]", str(vo_wav)],
        check=True,
    )
    return vo_wav, srt_path


def parse_args() -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Run a deterministic JSON-driven headless live proof.")
    ap.add_argument("--manifest", required=True, type=pathlib.Path)
    ap.add_argument("--out-dir", required=True, type=pathlib.Path)
    ap.add_argument("--tts", choices=["auto", "sapi", "none"], default="auto")
    ap.add_argument("--fps", type=int, default=5)
    ap.add_argument("--open-vlc", action="store_true")
    return ap.parse_args()


def main() -> int:
    args = parse_args()
    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    args.out_dir.mkdir(parents=True, exist_ok=True)
    db_path = pathlib.Path(manifest["db_path"]) if "db_path" in manifest else None
    watch_file = pathlib.Path(manifest["watch_file"]) if "watch_file" in manifest else None
    fps = int(manifest.get("fps", args.fps))
    cols = int(manifest.get("cols", 114))
    rows = int(manifest.get("rows", 30))
    crop_ratio = float(manifest.get("tg_crop_ratio", 0.526))
    tts_rate = int(manifest.get("tts_rate", 1))
    use_tts = args.tts in ("auto", "sapi") and sys.platform == "win32"
    ctx: dict[str, object] = dict(manifest.get("vars", {}))

    ffmpeg = resolve_ffmpeg()
    if not ffmpeg:
        print("ffmpeg not found.", file=sys.stderr)
        return 1

    tg_hwnd = find_telegram_hwnd() if manifest.get("capture_telegram", True) and sys.platform == "win32" else None
    tui = HeadlessTuiSession(cols=cols, rows=rows, font_size=int(manifest.get("font_size", 15)))
    tui.spawn(manifest["argv"], cwd=manifest.get("cwd"))
    if "wait_ready" in manifest:
        needle = manifest["wait_ready"]
        if not tui.wait_for(lambda ls: any(needle in line for line in ls), float(manifest.get("ready_timeout", 15.0))):
            tui.close()
            raise RuntimeError(f"TUI did not show {needle!r} before timeout")

    raw_mp4 = args.out_dir / "raw.mp4"
    ff = subprocess.Popen(
        [
            ffmpeg, "-y",
            "-f", "rawvideo", "-pix_fmt", "rgb24",
            "-s", f"{W}x{H}", "-r", str(fps), "-i", "-",
            "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
            str(raw_mp4),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )

    state_box = {
        "badge": "LIVE PROOF",
        "title": manifest.get("title", "TgTrunk Live Proof"),
        "badge_rgb": COLORS["blue"],
        "pill_text": "",
        "pill_rgb": COLORS["green"],
        "highlight": None,
        "crop_ratio": crop_ratio,
        "tg_note": "",
        "subtitle": "",
        "footer": manifest.get("footer", "LEFT: Real App UI (headless ConPTY 114x30)"),
    }
    stop_evt = threading.Event()
    f_hdr = load_mono_font(19, bold=True)
    f_sub = load_mono_font(15, bold=True)
    f_small = load_mono_font(13, bold=True)
    audio_cues: list[tuple[float, str, pathlib.Path, float]] = []
    t0 = time.monotonic()

    def rec_loop() -> None:
        interval = 1.0 / fps
        nxt = time.monotonic()
        while not stop_evt.is_set():
            try:
                tui_img = draw_highlighted_tui(tui, state_box["highlight"])
                tg_img = grab_chat_pane_image(tg_hwnd, crop_ratio) if tg_hwnd is not None else None
                f_hdr_txt, f_body_txt = read_watch_file_summary(watch_file)
                frame = compose_frame(
                    tui_img,
                    tg_img,
                    state_box["badge"],
                    state_box["title"],
                    state_box["badge_rgb"],
                    state_box["pill_text"],
                    state_box["pill_rgb"],
                    f_hdr_txt,
                    f_body_txt,
                    state_box["subtitle"],
                    state_box["tg_note"],
                    state_box["footer"],
                    f_hdr,
                    f_sub,
                    f_small,
                )
                assert ff.stdin is not None
                ff.stdin.write(frame.tobytes())
            except Exception:
                break
            nxt += interval
            rem = nxt - time.monotonic()
            if rem > 0:
                time.sleep(rem)

    rt = threading.Thread(target=rec_loop, daemon=True)
    rt.start()
    try:
        for idx, step in enumerate(manifest["steps"], 1):
            print(f"[{idx}/{len(manifest['steps'])}] {step['op']}", flush=True)
            run_step(step, tui, tg_hwnd, db_path, state_box, ctx, args.out_dir)
            if "say" in step:
                spoken = expand_vars(step["say"], ctx)
                clip_wav = args.out_dir / f"cue-{len(audio_cues) + 1:02d}.wav"
                clip_dur = synthesize_sapi_wav(spoken, clip_wav, rate=tts_rate) if use_tts else 0.0
                # Start audio cue at the exact moment the subtitle switches on screen.
                cue_start = time.monotonic() - t0
                state_box["subtitle"] = spoken
                if use_tts:
                    audio_cues.append((cue_start, spoken, clip_wav, clip_dur))
                    hold = max(float(step.get("min_hold", 1.2)), clip_dur + 0.35)
                else:
                    hold = float(step.get("min_hold", 2.5))
                time.sleep(hold)
        total_dur = time.monotonic() - t0
    finally:
        stop_evt.set()
        rt.join(timeout=5)
        try:
            if ff.stdin:
                ff.stdin.close()
            ff.wait(timeout=20)
        except Exception:
            ff.terminate()
        tui.close()

    (args.out_dir / "result.json").write_text(json.dumps(ctx, indent=2), encoding="utf-8")
    out_mp4 = args.out_dir / manifest.get("out_mp4", "live-proof.mp4")
    if use_tts and audio_cues:
        vo_wav, srt_path = build_synced_audio(audio_cues, total_dur, ffmpeg, args.out_dir)
        print(f"WROTE {srt_path}", flush=True)
        assert vo_wav is not None
        subprocess.run(
            [
                ffmpeg, "-y",
                "-i", str(raw_mp4),
                "-i", str(vo_wav),
                "-c:v", "copy",
                "-c:a", "aac", "-b:a", "128k", "-ar", "48000",
                "-shortest",
                str(out_mp4),
            ],
            check=True,
        )
    else:
        raw_mp4.replace(out_mp4)
    print(f"WROTE {out_mp4} ({out_mp4.stat().st_size} bytes, {total_dur:.1f}s)", flush=True)

    if args.open_vlc:
        vlc = find_vlc()
        if vlc:
            subprocess.run([vlc, str(out_mp4)], check=False)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
