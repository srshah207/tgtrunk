"""Deterministic, JSON-driven headless live-proof recorder for TgTrunk.

Saves tokens by eliminating per-run Python scripts: pass one small JSON manifest
describing the exact steps (`sleep`, `write_file`, `send_key`, `click_text`,
`click_blue_toggle`, `open_tg_post`, `wait_db_change`, `assert_db`, `snap`),
plus narration text. Runs the real app inside an invisible ConPTY (`114x30`),
captures real Telegram Desktop privacy-cropped via Win32 `PrintWindow`, adds fast
built-in Windows SAPI machine voiceover (zero downloads, zero extra tokens), and
muxes a side-by-side H.264 + AAC `-14 LUFS` MP4.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import threading
import time
import wave

from PIL import Image, ImageDraw

SCRIPTS_DIR = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS_DIR))

from build_proof_video import find_vlc, resolve_ffmpeg, synthesize_sapi_wav
from capture_telegram_pane import find_telegram_hwnd, grab_chat_pane_image
from headless_tui import HeadlessTuiSession, load_mono_font

W, H = 1600, 860
COLORS = {
    "blue": (0, 113, 227),
    "green": (40, 168, 92),
    "amber": (216, 144, 34),
    "red": (218, 68, 78),
}


def expand_vars(val: str, ctx: dict[str, object]) -> str:
    out = val
    for k, v in ctx.items():
        out = out.replace("{" + k + "}", str(v))
    return out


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


def compose_frame(
    tui_img: Image.Image,
    tg_img: Image.Image | None,
    badge: str,
    title: str,
    badge_rgb: tuple[int, int, int],
    footer_left: str,
    f_hdr,
    f_sub,
) -> Image.Image:
    canvas = Image.new("RGB", (W, H), (14, 16, 20))
    d = ImageDraw.Draw(canvas)
    d.rectangle([(0, 0), (W, 56)], fill=(10, 12, 16))
    d.rounded_rectangle([(16, 11), (190, 45)], radius=6, fill=badge_rgb)
    d.text((30, 18), badge, font=f_sub, fill=(255, 255, 255))
    d.text((208, 16), title, font=f_hdr, fill=(238, 242, 248))

    if tg_img is not None:
        lx0, ly0, lx1, ly1 = 16, 68, 1068, 804
        rx0, ry0, rx1, ry1 = 1084, 68, W - 16, 804
        d.rounded_rectangle([(rx0 - 2, ry0 - 2), (rx1 + 2, ry1 + 2)], radius=8, outline=(40, 168, 92), width=2)
        rs = min((rx1 - rx0) / tg_img.width, (ry1 - ry0) / tg_img.height)
        rt = tg_img.resize((max(1, int(tg_img.width * rs)), max(1, int(tg_img.height * rs))), Image.Resampling.LANCZOS)
        canvas.paste(rt, (rx0 + ((rx1 - rx0) - rt.width) // 2, ry0 + ((ry1 - ry0) - rt.height) // 2))
    else:
        lx0, ly0, lx1, ly1 = 16, 68, W - 16, 804

    d.rounded_rectangle([(lx0 - 2, ly0 - 2), (lx1 + 2, ly1 + 2)], radius=8, outline=(52, 58, 70), width=2)
    ls = min((lx1 - lx0) / tui_img.width, (ly1 - ly0) / tui_img.height)
    lt = tui_img.resize((max(1, int(tui_img.width * ls)), max(1, int(tui_img.height * ls))), Image.Resampling.LANCZOS)
    canvas.paste(lt, (lx0 + ((lx1 - lx0) - lt.width) // 2, ly0 + ((ly1 - ly0) - lt.height) // 2))

    d.rectangle([(0, 814), (W, H)], fill=(10, 12, 16))
    d.text((18, 828), footer_left, font=f_sub, fill=(180, 190, 204))
    if tg_img is not None:
        d.text((1086, 828), "RIGHT: Real Telegram Desktop (privacy-cropped)", font=f_sub, fill=(52, 199, 89))
    return canvas


def run_step(step: dict, tui: HeadlessTuiSession, tg_hwnd: int | None, db_path: pathlib.Path | None, state_box: dict, ctx: dict, out_dir: pathlib.Path) -> None:
    kind = step["op"]
    if "badge" in step:
        state_box["badge"] = expand_vars(step["badge"], ctx)
    if "title" in step:
        state_box["title"] = expand_vars(step["title"], ctx)
    if "color" in step:
        state_box["badge_rgb"] = COLORS.get(step["color"], COLORS["blue"])
    if "footer" in step:
        state_box["footer"] = expand_vars(step["footer"], ctx)

    if kind == "sleep":
        time.sleep(float(step.get("secs", 1.0)))
    elif kind == "write_file":
        p = pathlib.Path(expand_vars(step["path"], ctx))
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(expand_vars(step["content"], ctx), encoding="utf-8")
    elif kind == "delete_file":
        p = pathlib.Path(expand_vars(step["path"], ctx))
        if p.exists():
            p.unlink()
    elif kind == "send_key":
        tui.send_raw(step["data"])
    elif kind == "wait_text":
        needle = step["text"]
        ok = tui.wait_for(lambda ls: any(needle in line for line in ls), float(step.get("timeout", 15.0)))
        if not ok:
            raise RuntimeError(f"Timed out waiting for TUI text: {needle!r}")
    elif kind == "click_text":
        needle = step["text"]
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
        tui.render_image().save(out_dir / f"{name}_tui.png")
        if tg_hwnd is not None:
            grab_chat_pane_image(tg_hwnd).save(out_dir / f"{name}_tg.png")
    else:
        raise ValueError(f"Unknown step op: {kind}")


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
    fps = int(manifest.get("fps", args.fps))
    cols = int(manifest.get("cols", 114))
    rows = int(manifest.get("rows", 30))
    crop_ratio = float(manifest.get("tg_crop_ratio", 0.526))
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
        "footer": manifest.get("footer", "LEFT: Real App UI (headless ConPTY)"),
    }
    stop_evt = threading.Event()
    f_hdr = load_mono_font(20, bold=True)
    f_sub = load_mono_font(14, bold=True)

    def rec_loop() -> None:
        interval = 1.0 / fps
        nxt = time.monotonic()
        while not stop_evt.is_set():
            try:
                tg_img = grab_chat_pane_image(tg_hwnd, crop_ratio) if tg_hwnd is not None else None
                frame = compose_frame(
                    tui.render_image(),
                    tg_img,
                    state_box["badge"],
                    state_box["title"],
                    state_box["badge_rgb"],
                    state_box["footer"],
                    f_hdr,
                    f_sub,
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
    narration = expand_vars(manifest.get("narration", ""), ctx).strip()
    if narration and args.tts in ("auto", "sapi") and sys.platform == "win32":
        vo_wav = args.out_dir / "sapi_vo.wav"
        dur = synthesize_sapi_wav(narration, vo_wav, rate=int(manifest.get("tts_rate", 1)))
        print(f"SAPI voiceover: {dur:.2f}s", flush=True)
        subprocess.run(
            [
                ffmpeg, "-y",
                "-i", str(raw_mp4),
                "-i", str(vo_wav),
                "-af", "loudnorm=I=-14:TP=-1.0:LRA=11,aresample=48000",
                "-c:v", "copy",
                "-c:a", "aac", "-b:a", "128k", "-ar", "48000",
                str(out_mp4),
            ],
            check=True,
        )
    else:
        raw_mp4.replace(out_mp4)
    print(f"WROTE {out_mp4} ({out_mp4.stat().st_size} bytes)", flush=True)

    if args.open_vlc:
        vlc = find_vlc()
        if vlc:
            subprocess.run([vlc, str(out_mp4)], check=False)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
