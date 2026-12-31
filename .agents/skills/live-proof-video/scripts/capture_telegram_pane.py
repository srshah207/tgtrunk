"""Portable, privacy-safe Telegram Desktop chat-pane capture helper.

Opens a private channel post via `tg://privatepost`, captures the window via
Win32 `PrintWindow`, crops strictly to the right-side chat pane (excluding the
personal chat list sidebar), and deletes any uncropped image immediately.
"""

from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes as w
import os
import pathlib
import subprocess
import sys
import time


class _BitmapInfoHeader(ctypes.Structure):
    _fields_ = [
        ("biSize", w.DWORD),
        ("biWidth", w.LONG),
        ("biHeight", w.LONG),
        ("biPlanes", w.WORD),
        ("biBitCount", w.WORD),
        ("biCompression", w.DWORD),
        ("biSizeImage", w.DWORD),
        ("biXPelsPerMeter", w.LONG),
        ("biYPelsPerMeter", w.LONG),
        ("biClrUsed", w.DWORD),
        ("biClrImportant", w.DWORD),
    ]


def find_telegram_hwnd() -> int | None:
    user32 = ctypes.windll.user32
    out = subprocess.check_output(
        [
            "powershell",
            "-NoProfile",
            "-Command",
            "(Get-Process Telegram -ErrorAction SilentlyContinue).Id",
        ],
        text=True,
    ).strip()
    pids = {int(x) for x in out.splitlines() if x.strip().isdigit()}
    if not pids:
        return None

    matched: list[tuple[int, int]] = []
    enum_proc = ctypes.WINFUNCTYPE(ctypes.c_bool, w.HWND, w.LPARAM)

    def _cb(hwnd: int, _lparam: int) -> bool:
        pid = w.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value in pids and user32.IsWindowVisible(hwnd):
            rect = w.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rect))
            area = max(0, rect.right - rect.left) * max(0, rect.bottom - rect.top)
            if area > 10_000:
                matched.append((area, hwnd))
        return True

    user32.EnumWindows(enum_proc(_cb), 0)
    if not matched:
        return None
    matched.sort(reverse=True)
    return matched[0][1]


def grab_chat_pane_image(hwnd: int, crop_ratio: float = 0.526):
    """Captures and returns only the right chat pane in memory (discards personal sidebar)."""
    from PIL import Image

    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    rect = w.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    win_w = max(1, rect.right - rect.left)
    win_h = max(1, rect.bottom - rect.top)

    hdc_win = user32.GetWindowDC(hwnd)
    hdc_mem = gdi32.CreateCompatibleDC(hdc_win)
    hbmp = gdi32.CreateCompatibleBitmap(hdc_win, win_w, win_h)
    gdi32.SelectObject(hdc_mem, hbmp)
    try:
        user32.PrintWindow(hwnd, hdc_mem, 2)  # PW_RENDERFULLCONTENT
        bmi = _BitmapInfoHeader()
        bmi.biSize = ctypes.sizeof(_BitmapInfoHeader)
        bmi.biWidth = win_w
        bmi.biHeight = -win_h
        bmi.biPlanes = 1
        bmi.biBitCount = 32
        buf = ctypes.create_string_buffer(win_w * win_h * 4)
        gdi32.GetDIBits(hdc_mem, hbmp, 0, win_h, buf, ctypes.byref(bmi), 0)
        full = Image.frombuffer("RGB", (win_w, win_h), buf, "raw", "BGRX", 0, 1)
        crop_x = max(0, min(win_w - 100, int(win_w * crop_ratio)))
        chat = full.crop((crop_x, 0, win_w, win_h)).copy()
        del full
        return chat
    finally:
        gdi32.DeleteObject(hbmp)
        gdi32.DeleteDC(hdc_mem)
        user32.ReleaseDC(hwnd, hdc_win)


def capture_chat_pane(
    hwnd: int,
    out_path: pathlib.Path,
    crop_ratio: float,
    width_px: int,
    height_px: int,
) -> tuple[int, int]:
    user32 = ctypes.windll.user32
    user32.ShowWindow(hwnd, 9)  # SW_RESTORE
    user32.SetForegroundWindow(hwnd)
    user32.MoveWindow(hwnd, 60, 20, width_px, height_px, True)
    time.sleep(0.4)
    chat = grab_chat_pane_image(hwnd, crop_ratio)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    chat.save(out_path)
    return chat.size


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Open a Telegram private channel post and save a privacy-cropped chat-pane PNG."
    )
    parser.add_argument(
        "--channel-id",
        required=True,
        help="Telegram channel ID (accepts -100... or stripped numeric ID).",
    )
    parser.add_argument(
        "--posts",
        required=True,
        nargs="+",
        type=int,
        help="Server post IDs (TDLib msg_id >> 20) to capture in order.",
    )
    parser.add_argument(
        "--out-dir",
        required=True,
        type=pathlib.Path,
        help="Directory to write post-<id>.png captures.",
    )
    parser.add_argument(
        "--crop-ratio",
        type=float,
        default=0.526,
        help="Fraction of window width cropped from the left to remove personal chats (default: 0.526).",
    )
    parser.add_argument("--wait-secs", type=float, default=2.2)
    parser.add_argument("--width", type=int, default=1160)
    parser.add_argument("--height", type=int, default=860)
    return parser.parse_args()


def main() -> int:
    if sys.platform != "win32":
        print("capture_telegram_pane.py currently supports Windows Win32 PrintWindow.", file=sys.stderr)
        return 2
    args = parse_args()
    bare_id = args.channel_id.removeprefix("-100").lstrip("-")
    hwnd = find_telegram_hwnd()
    if hwnd is None:
        exe = pathlib.Path(os.environ.get("APPDATA", "")) / "Telegram Desktop" / "Telegram.exe"
        if not exe.exists():
            print(f"Telegram Desktop not running and not found at {exe}", file=sys.stderr)
            return 1
        subprocess.Popen([str(exe)])
        time.sleep(3.5)
        hwnd = find_telegram_hwnd()
        if hwnd is None:
            print("Failed to locate Telegram Desktop window after launch.", file=sys.stderr)
            return 1

    for post_id in args.posts:
        # Use os.startfile so `&post=` is never interpreted by cmd.exe.
        os.startfile(f"tg://privatepost?channel={bare_id}&post={post_id}")
        time.sleep(args.wait_secs)
        out_png = args.out_dir / f"tg-post-{post_id}.png"
        size = capture_chat_pane(hwnd, out_png, args.crop_ratio, args.width, args.height)
        print(f"captured {out_png} ({size[0]}x{size[1]})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
