"""Headless Windows ConPTY + `pyte` driver and TrueColor PNG renderer for terminal UIs.

Runs real compiled CLI/TUI binaries inside an invisible ConPTY (zero desktop window,
zero focus stealing, zero clipping), accepts keyboard + SGR mouse input, and
renders the live terminal cell buffer cleanly to RGB Pillow images.
"""

from __future__ import annotations

import os
import pathlib
import threading
import time
from typing import Callable

from PIL import Image, ImageDraw, ImageFont
import pyte
from winpty import PtyProcess

ANSI_COLORS: dict[str, tuple[int, int, int]] = {
    "black": (20, 20, 24),
    "red": (220, 76, 86),
    "green": (52, 199, 89),
    "brown": (216, 152, 42),
    "yellow": (255, 214, 10),
    "blue": (10, 132, 255),
    "magenta": (191, 90, 242),
    "cyan": (100, 210, 255),
    "white": (235, 237, 242),
    "brightblack": (99, 102, 112),
    "brightred": (255, 105, 115),
    "brightgreen": (90, 224, 120),
    "brightyellow": (255, 230, 80),
    "brightblue": (80, 168, 255),
    "brightmagenta": (218, 138, 255),
    "brightcyan": (140, 228, 255),
    "brightwhite": (255, 255, 255),
}

DEFAULT_FG = (232, 235, 240)
DEFAULT_BG = (22, 22, 26)


def parse_pyte_color(value: str, fallback: tuple[int, int, int]) -> tuple[int, int, int]:
    if not value or value == "default":
        return fallback
    if value in ANSI_COLORS:
        return ANSI_COLORS[value]
    cleaned = value.lstrip("#")
    if len(cleaned) == 6:
        try:
            return (int(cleaned[0:2], 16), int(cleaned[2:4], 16), int(cleaned[4:6], 16))
        except ValueError:
            pass
    return fallback


def load_mono_font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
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


class HeadlessTuiSession:
    """Invisible ConPTY terminal session backed by `pyte.Screen`."""

    def __init__(self, cols: int = 114, rows: int = 30, font_size: int = 15):
        self.cols = cols
        self.rows = rows
        self.screen = pyte.Screen(cols, rows)
        self.stream = pyte.Stream(self.screen)
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._proc: PtyProcess | None = None
        self._reader: threading.Thread | None = None
        self._font_reg = load_mono_font(font_size, bold=False)
        self._font_bold = load_mono_font(font_size, bold=True)
        self.cell_w = max(8, int(round(font_size * 0.56)))
        self.cell_h = max(16, int(round(font_size * 1.4)))

    def spawn(self, argv: list[str], cwd: str | None = None, extra_env: dict[str, str] | None = None) -> None:
        env = os.environ.copy()
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env["WT_SESSION"] = "headless-conpty"
        if extra_env:
            env.update(extra_env)
        self._proc = PtyProcess.spawn(argv, cwd=cwd, env=env, dimensions=(self.rows, self.cols))
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _read_loop(self) -> None:
        assert self._proc is not None
        while not self._stop.is_set():
            try:
                chunk = self._proc.read(8192)
            except EOFError:
                break
            except Exception:
                break
            if not chunk:
                time.sleep(0.01)
                continue
            with self._lock:
                try:
                    self.stream.feed(chunk)
                except Exception:
                    pass

    def send_raw(self, data: str) -> None:
        if self._proc and self._proc.isalive():
            self._proc.write(data)

    def send_mouse_click(self, col_zero_based: int, row_zero_based: int) -> None:
        """Sends an SGR left-button press + release directly into the TUI."""
        c = max(1, min(self.cols, col_zero_based + 1))
        r = max(1, min(self.rows, row_zero_based + 1))
        self.send_raw(f"\x1b[<0;{c};{r}M")
        time.sleep(0.08)
        self.send_raw(f"\x1b[<0;{c};{r}m")

    def lines(self) -> list[str]:
        with self._lock:
            return list(self.screen.display)

    def wait_for(self, predicate: Callable[[list[str]], bool], timeout_secs: float = 15.0) -> bool:
        deadline = time.monotonic() + timeout_secs
        while time.monotonic() < deadline:
            if predicate(self.lines()):
                return True
            time.sleep(0.15)
        return False

    def find_text_row(self, needle: str) -> int | None:
        for idx, line in enumerate(self.lines()):
            if needle in line:
                return idx
        return None

    def find_text_span(self, needle: str) -> tuple[int, int, int] | None:
        """Returns `(row, start_col, end_col_exclusive)` for the first match."""
        for idx, line in enumerate(self.lines()):
            pos = line.find(needle)
            if pos >= 0:
                return (idx, pos, pos + len(needle))
        return None

    def cell_pixel_box(
        self,
        row: int,
        col_start: int,
        col_end: int,
        pad_x: int = 10,
        pad_y: int = 8,
    ) -> tuple[int, int, int, int]:
        x0 = pad_x + col_start * self.cell_w - 3
        y0 = pad_y + row * self.cell_h - 2
        x1 = pad_x + col_end * self.cell_w + 3
        y1 = pad_y + (row + 1) * self.cell_h + 2
        return (x0, y0, x1, y1)

    def find_colored_cell_on_row(
        self,
        row: int,
        min_col: int,
        color_match: Callable[[tuple[int, int, int]], bool],
    ) -> int | None:
        with self._lock:
            buf_row = self.screen.buffer[row]
            for col in range(min_col, self.cols):
                bg = parse_pyte_color(buf_row[col].bg, DEFAULT_BG)
                if color_match(bg):
                    return col
        return None

    def render_image(self, pad_x: int = 10, pad_y: int = 8) -> Image.Image:
        img_w = self.cols * self.cell_w + pad_x * 2
        img_h = self.rows * self.cell_h + pad_y * 2
        img = Image.new("RGB", (img_w, img_h), DEFAULT_BG)
        draw = ImageDraw.Draw(img)
        with self._lock:
            for r in range(self.rows):
                y = pad_y + r * self.cell_h
                buf_row = self.screen.buffer[r]
                for c in range(self.cols):
                    cell = buf_row[c]
                    fg = parse_pyte_color(cell.fg, DEFAULT_FG)
                    bg = parse_pyte_color(cell.bg, DEFAULT_BG)
                    if cell.reverse:
                        fg, bg = bg, fg
                    x = pad_x + c * self.cell_w
                    if bg != DEFAULT_BG:
                        draw.rectangle([(x, y), (x + self.cell_w, y + self.cell_h)], fill=bg)
                    ch = cell.data
                    if ch and ch != " ":
                        draw.text(
                            (x, y + 1),
                            ch,
                            font=self._font_bold if cell.bold else self._font_reg,
                            fill=fg,
                        )
        return img

    def close(self) -> None:
        self._stop.set()
        if self._proc is not None:
            try:
                if self._proc.isalive():
                    self._proc.terminate(force=True)
            except Exception:
                pass
            self._proc = None
        if self._reader is not None:
            self._reader.join(timeout=1.5)
            self._reader = None
