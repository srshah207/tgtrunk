"""Portable side-by-side narrated proof video builder for TgTrunk.

Consumes a JSON manifest describing slides (each with optional `app_ui_png`,
`telegram_png`, `notes`, and `narration`), renders crisp 1400x900 side-by-side
PNG frames, synthesizes offline Kokoro-82M narration (when configured), muxes
`-14 LUFS` 48 kHz AAC H.264 MP4 via `ffmpeg`, and optionally opens VLC.

Example manifest JSON:
{
  "out_mp4": "proof.mp4",
  "slides": [
    {
      "step_tag": "STEP 1 / 2",
      "title": "App UI + Real Telegram Desktop",
      "status_text": "PASS",
      "status_color": "green",
      "app_ui_png": "tui-step1.png",
      "telegram_png": "tg-post-2.png",
      "notes": ["msg_id 2097152 (29 B) kept"],
      "footer": "Throwaway channel + scratch local.db copy",
      "narration": "Step one verifies the real app UI alongside Telegram Desktop."
    }
  ]
}
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import shutil
import subprocess
import sys
import wave

W, H = 1400, 900
BG = (15, 17, 22)
CARD = (24, 27, 34)
BORDER = (52, 58, 70)
TEXT = (238, 242, 248)
MUTED = (154, 164, 178)
BLUE = (0, 113, 227)
COLORS = {
    "green": (40, 168, 92),
    "red": (218, 68, 78),
    "amber": (216, 144, 34),
    "blue": BLUE,
}


def find_font(size: int, bold: bool = False):
    from PIL import ImageFont

    candidates = (
        [
            r"C:\Windows\Fonts\consolab.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
            "/System/Library/Fonts/Menlo.ttc",
        ]
        if bold
        else [
            r"C:\Windows\Fonts\consola.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/System/Library/Fonts/Menlo.ttc",
        ]
    )
    for path in candidates:
        if pathlib.Path(path).exists():
            return ImageFont.truetype(path, size)
    return ImageFont.load_default()


def fit_paste(canvas, draw, img_path: pathlib.Path, box: tuple[int, int, int, int], outline):
    from PIL import Image

    x0, y0, x1, y1 = box
    bw, bh = x1 - x0, y1 - y0
    draw.rounded_rectangle([(x0, y0), (x1, y1)], radius=10, fill=CARD, outline=outline, width=2)
    src = Image.open(img_path).convert("RGB")
    scale = min((bw - 12) / src.width, (bh - 12) / src.height)
    nw, nh = max(1, int(src.width * scale)), max(1, int(src.height * scale))
    resized = src.resize((nw, nh), Image.Resampling.LANCZOS)
    px = x0 + (bw - nw) // 2
    py = y0 + (bh - nh) // 2
    canvas.paste(resized, (px, py))


def render_slide(slide: dict, base_dir: pathlib.Path, out_png: pathlib.Path) -> pathlib.Path:
    from PIL import Image, ImageDraw

    f_title = find_font(24, bold=True)
    f_hdr = find_font(18, bold=True)
    f_body = find_font(17, bold=False)
    f_sub = find_font(16, bold=False)

    col = COLORS.get(slide.get("status_color", "green"), COLORS["green"])
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)

    d.rectangle([(0, 0), (W, 78)], fill=(11, 13, 17))
    d.rounded_rectangle([(26, 18), (168, 58)], radius=8, fill=BLUE)
    d.text((42, 28), slide.get("step_tag", "PROOF"), font=f_hdr, fill=(255, 255, 255))
    d.text((186, 26), slide.get("title", ""), font=f_title, fill=TEXT)
    st = slide.get("status_text", "PASS")
    sw = max(140, len(st) * 12 + 32)
    d.rounded_rectangle([(W - sw - 26, 18), (W - 26, 58)], radius=8, fill=col)
    d.text((W - sw - 10, 28), st, font=f_hdr, fill=(255, 255, 255))

    app_png = slide.get("app_ui_png")
    tg_png = slide.get("telegram_png")
    if app_png and tg_png:
        # Side-by-side: App UI on left, Real Telegram Desktop on right.
        fit_paste(img, d, base_dir / app_png, (28, 100, 868, 700), BORDER)
        fit_paste(img, d, base_dir / tg_png, (890, 100, W - 28, 700), col)
        d.text((34, 708), "APP UI (REAL CAPTURE)", font=f_sub, fill=MUTED)
        d.text((896, 708), "TELEGRAM DESKTOP (PRIVACY-CROPPED)", font=f_sub, fill=col)
        ny = 738
        for note in slide.get("notes", [])[:3]:
            d.text((34, ny), f"- {note}", font=f_body, fill=TEXT)
            ny += 26
    else:
        only_png = app_png or tg_png
        if only_png:
            fit_paste(img, d, base_dir / only_png, (28, 100, 880, 818), col)
            rx, rw = 906, W - 934
            d.rounded_rectangle([(rx, 100), (rx + rw, 818)], radius=12, fill=CARD, outline=BORDER, width=2)
            ny = 128
            for note in slide.get("notes", []):
                d.text((rx + 24, ny), note, font=f_body, fill=TEXT)
                ny += 30
        else:
            d.rounded_rectangle([(28, 100), (W - 28, 818)], radius=12, fill=CARD, outline=BORDER, width=2)
            ny = 140
            for note in slide.get("notes", []):
                d.text((60, ny), note, font=f_title, fill=TEXT)
                ny += 42

    d.rectangle([(0, H - 48), (W, H)], fill=(11, 13, 17))
    d.text((28, H - 33), slide.get("footer", ""), font=f_sub, fill=MUTED)

    out_png.parent.mkdir(parents=True, exist_ok=True)
    img.save(out_png)
    return out_png


def resolve_ffmpeg() -> str | None:
    found = shutil.which("ffmpeg")
    if found:
        return found
    fallback = pathlib.Path.home() / "bin" / "ffmpeg.exe"
    return str(fallback) if fallback.exists() else None


def resolve_kokoro_models(explicit: pathlib.Path | None) -> pathlib.Path | None:
    candidates = [explicit] if explicit else []
    env_dir = os.environ.get("KOKORO_MODELS_DIR")
    if env_dir:
        candidates.append(pathlib.Path(env_dir))
    repo_root = pathlib.Path(__file__).resolve().parents[4]
    candidates.append(repo_root.parent / "systemDesign" / "tools" / "kokoro" / "models")
    for c in candidates:
        if c and (c / "kokoro-v1.0.onnx").exists() and (c / "voices-v1.0.bin").exists():
            return c
    return None


def synthesize_sapi_wav(text: str, out_wav: pathlib.Path, rate: int = 1) -> float:
    """Fast built-in Windows machine TTS (zero downloads, zero extra tokens)."""
    script = (
        "Add-Type -AssemblyName System.Speech; "
        "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; "
        f"$s.Rate = {rate}; "
        f"$s.SetOutputToWaveFile('{str(out_wav).replace(chr(39), chr(39)*2)}'); "
        f"$s.Speak('{text.replace(chr(39), chr(39)*2)}'); "
        "$s.Dispose()"
    )
    subprocess.run(["powershell", "-NoProfile", "-Command", script], check=True)
    with wave.open(str(out_wav), "rb") as wf:
        return wf.getnframes() / float(wf.getframerate())


def synthesize_narration(
    texts: list[str],
    models_dir: pathlib.Path,
    wav_path: pathlib.Path,
    voice: str,
    speed: float,
    pause_secs: float,
) -> list[float]:
    import numpy as np
    from kokoro_onnx import Kokoro

    kokoro = Kokoro(
        str(models_dir / "kokoro-v1.0.onnx"),
        str(models_dir / "voices-v1.0.bin"),
    )
    clips = []
    durations = []
    sample_rate = None
    for text in texts:
        samples, sr = kokoro.create(text, voice=voice, speed=speed, lang="en-us")
        sample_rate = sr if sample_rate is None else sample_rate
        pause = np.zeros(int(sr * pause_secs), dtype=np.float32)
        clip = np.concatenate([samples.astype(np.float32), pause])
        clips.append(clip)
        durations.append(len(clip) / sr)

    merged = np.concatenate(clips)
    pcm = np.clip(merged * 32767.0, -32768, 32767).astype(np.int16)
    with wave.open(str(wav_path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm.tobytes())
    return durations


def find_vlc() -> str | None:
    found = shutil.which("vlc")
    if found:
        return found
    for p in [
        r"C:\Program Files\VideoLAN\VLC\vlc.exe",
        r"C:\Program Files (x86)\VideoLAN\VLC\vlc.exe",
        "/usr/bin/vlc",
        "/Applications/VLC.app/Contents/MacOS/VLC",
    ]:
        if pathlib.Path(p).exists():
            return p
    return None


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build a side-by-side narrated live-proof MP4 from a JSON manifest."
    )
    parser.add_argument("--manifest", required=True, type=pathlib.Path)
    parser.add_argument("--out-dir", required=True, type=pathlib.Path)
    parser.add_argument("--kokoro-models-dir", type=pathlib.Path, default=None)
    parser.add_argument("--voice", default="af_heart")
    parser.add_argument("--speed", type=float, default=1.06)
    parser.add_argument("--pause-secs", type=float, default=0.45)
    parser.add_argument("--silent-secs", type=float, default=3.5)
    parser.add_argument("--no-audio", action="store_true")
    parser.add_argument(
        "--tts",
        choices=["auto", "sapi", "kokoro", "none"],
        default="auto",
        help="Voiceover engine (default: auto = Windows SAPI machine voice, fallback Kokoro/silent).",
    )
    parser.add_argument("--render-only", action="store_true")
    parser.add_argument("--skip-render", action="store_true")
    parser.add_argument("--open-vlc", action="store_true")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    base_dir = args.manifest.parent
    slides = manifest["slides"]
    args.out_dir.mkdir(parents=True, exist_ok=True)

    if args.skip_render:
        png_paths = [args.out_dir / f"slide-{idx:02d}.png" for idx in range(1, len(slides) + 1)]
        missing = [str(p) for p in png_paths if not p.exists()]
        if missing:
            print(f"Missing pre-rendered slides: {missing}", file=sys.stderr)
            return 1
    else:
        png_paths = [
            render_slide(slide, base_dir, args.out_dir / f"slide-{idx:02d}.png")
            for idx, slide in enumerate(slides, 1)
        ]
        print(f"rendered {len(png_paths)} slide PNGs in {args.out_dir}")
    if args.render_only:
        return 0

    ffmpeg = resolve_ffmpeg()
    if not ffmpeg:
        print("ffmpeg not found on PATH; install ffmpeg to encode MP4.", file=sys.stderr)
        return 1

    wav_path = args.out_dir / "vo_raw.wav"
    has_audio = False
    durations = [args.silent_secs] * len(slides)
    if not args.no_audio and args.tts != "none":
        texts = [s.get("narration", "") for s in slides]
        if any(t.strip() for t in texts):
            if args.tts in ("auto", "sapi") and sys.platform == "win32":
                # Concatenate fast offline SAPI clips via ffmpeg concat list.
                clip_paths = []
                durations = []
                for idx, text in enumerate(texts, 1):
                    clip_wav = args.out_dir / f"sapi-{idx:02d}.wav"
                    spoken = text.strip() or f"Step {idx}."
                    dur = synthesize_sapi_wav(spoken, clip_wav) + args.pause_secs
                    clip_paths.append(clip_wav)
                    durations.append(dur)
                wav_concat = args.out_dir / "wav_concat.txt"
                wav_concat.write_text(
                    "\n".join(f"file '{p.as_posix()}'" for p in clip_paths),
                    encoding="utf-8",
                )
                ffmpeg_bin = ffmpeg
                subprocess.run(
                    [
                        ffmpeg_bin,
                        "-y",
                        "-f",
                        "concat",
                        "-safe",
                        "0",
                        "-i",
                        str(wav_concat),
                        "-ar",
                        "24000",
                        "-ac",
                        "1",
                        str(wav_path),
                    ],
                    check=True,
                )
                has_audio = True
            else:
                models_dir = resolve_kokoro_models(args.kokoro_models_dir)
                if models_dir:
                    durations = synthesize_narration(
                        texts, models_dir, wav_path, args.voice, args.speed, args.pause_secs
                    )
                    has_audio = True
                else:
                    print("No local TTS engine available; encoding silent video.", file=sys.stderr)

    concat_path = args.out_dir / "concat.txt"
    lines = []
    for p, dur in zip(png_paths, durations):
        lines.append(f"file '{p.as_posix()}'")
        lines.append(f"duration {dur:.3f}")
    lines.append(f"file '{png_paths[-1].as_posix()}'")
    concat_path.write_text("\n".join(lines), encoding="utf-8")

    out_mp4 = args.out_dir / manifest.get("out_mp4", "live-proof.mp4")
    cmd = [ffmpeg, "-y", "-f", "concat", "-safe", "0", "-i", str(concat_path)]
    if has_audio:
        cmd += ["-i", str(wav_path), "-af", "loudnorm=I=-14:TP=-1.0:LRA=11,aresample=48000"]
    cmd += ["-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-r", "30"]
    if has_audio:
        cmd += ["-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-shortest"]
    cmd.append(str(out_mp4))
    subprocess.run(cmd, check=True)
    print(f"wrote {out_mp4} ({out_mp4.stat().st_size} bytes)")

    if args.open_vlc:
        vlc = find_vlc()
        if not vlc:
            print("VLC not found; open MP4 manually.", file=sys.stderr)
            return 1
        subprocess.run([vlc, str(out_mp4)], check=False)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
