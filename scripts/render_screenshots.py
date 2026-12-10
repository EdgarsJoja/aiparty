#!/usr/bin/env python3
"""Render the screens captured by the `screenshots` e2e test to PNG.

    make screenshots        # capture + render
    python3 scripts/render_screenshots.py [in_dir] [out_dir]

Input:  target/screenshots/*.json (cells written by tests/e2e.rs)
Output: docs/screenshots/*.png
"""

import json
import subprocess
import sys
from functools import lru_cache
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
SRC = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target/screenshots"
OUT = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "docs/screenshots"

SCALE = 2
FONT_SIZE = 15 * SCALE
FONT_DIR = Path("/usr/share/fonts/truetype/dejavu")
FONTS = {
    (False, False): ImageFont.truetype(str(FONT_DIR / "DejaVuSansMono.ttf"), FONT_SIZE),
    (True, False): ImageFont.truetype(str(FONT_DIR / "DejaVuSansMono-Bold.ttf"), FONT_SIZE),
    (False, True): ImageFont.truetype(str(FONT_DIR / "DejaVuSansMono-Oblique.ttf"), FONT_SIZE),
    (True, True): ImageFont.truetype(str(FONT_DIR / "DejaVuSansMono-BoldOblique.ttf"), FONT_SIZE),
}
BASE = FONTS[(False, False)]
CELL_W = round(BASE.getlength("M"))
ASCENT, DESCENT = BASE.getmetrics()
CELL_H = round((ASCENT + DESCENT) * 1.12)

# Fonts tried, in order, for characters the main font lacks.
FALLBACKS = [
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMath-Regular.ttf",
    "/usr/share/fonts/truetype/freefont/FreeMono.ttf",
    "/usr/share/fonts/truetype/freefont/FreeSerif.ttf",
]


@lru_cache(maxsize=None)
def font_for(ch):
    """The first fallback font covering `ch` (asks fontconfig), or None."""
    if ord(ch[0]) < 128:
        return None
    try:
        out = subprocess.run(
            ["fc-list", f":charset={ord(ch[0]):x}", "file"], capture_output=True, text=True, check=True
        ).stdout
    except (OSError, subprocess.CalledProcessError):
        return None
    files = {line.split(":")[0].strip() for line in out.splitlines()}
    for f in FALLBACKS:
        if f in files:
            return None if f.endswith("DejaVuSansMono.ttf") else ImageFont.truetype(f, FONT_SIZE)
    return None


PAD = 18 * SCALE  # inside the window, around the terminal
BAR = 30 * SCALE  # title bar
MARGIN = 28 * SCALE  # transparent space around the window (shadow)
RADIUS = 12 * SCALE


def xterm_palette():
    base = [
        (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16),
        (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
        (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67),
        (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
    ]
    steps = [0, 95, 135, 175, 215, 255]
    cube = [(steps[r], steps[g], steps[b]) for r in range(6) for g in range(6) for b in range(6)]
    gray = [(8 + 10 * i,) * 3 for i in range(24)]
    return base + cube + gray


PALETTE = xterm_palette()


def parse(c, default):
    if c is None:
        return default
    if isinstance(c, int):
        return PALETTE[c]
    return tuple(int(c[i : i + 2], 16) for i in (1, 3, 5))


def dominant_bg(cells):
    counts = {}
    for row in cells:
        for cell in row:
            bg = cell.get("bg")
            if isinstance(bg, str):
                counts[bg] = counts.get(bg, 0) + 1
    if not counts:
        return (30, 30, 46)
    return parse(max(counts, key=counts.get), None)


def luminance(rgb):
    return sum(v * w for v, w in zip(rgb, (0.2126, 0.7152, 0.0722))) / 255


# Box drawing: drawn as lines so they always meet across cells.
LIGHT = {
    "─": "lr", "│": "ud", "┌": "rd", "┐": "ld", "└": "ru", "┘": "lu",
    "├": "udr", "┤": "udl", "┬": "lrd", "┴": "lru", "┼": "udlr",
    "╭": "rd", "╮": "ld", "╰": "ru", "╯": "lu",
}
HEAVY = {"━": "lr", "┃": "ud", "┏": "rd", "┓": "ld", "┗": "ru", "┛": "lu"}


def draw_box(d, x, y, ch, fg):
    parts = LIGHT.get(ch) or HEAVY.get(ch)
    w = max(1, SCALE * (2 if ch in HEAVY else 1))
    cx, cy = x + CELL_W // 2, y + CELL_H // 2
    rounded = ch in "╭╮╰╯"
    if rounded:
        r = CELL_W // 2
        box = {
            "╭": (cx, cy, cx + 2 * r, cy + 2 * r, 180, 270),
            "╮": (cx - 2 * r, cy, cx, cy + 2 * r, 270, 360),
            "╰": (cx, cy - 2 * r, cx + 2 * r, cy, 90, 180),
            "╯": (cx - 2 * r, cy - 2 * r, cx, cy, 0, 90),
        }[ch]
        d.arc(box[:4], box[4], box[5], fill=fg, width=w)
        if "r" in parts:
            d.line([(cx + r, cy), (x + CELL_W, cy)], fill=fg, width=w)
        if "l" in parts:
            d.line([(x, cy), (cx - r, cy)], fill=fg, width=w)
        if "d" in parts:
            d.line([(cx, cy + r), (cx, y + CELL_H)], fill=fg, width=w)
        if "u" in parts:
            d.line([(cx, y), (cx, cy - r)], fill=fg, width=w)
        return
    o = w // 2
    if "l" in parts:
        d.line([(x, cy), (cx + o, cy)], fill=fg, width=w)
    if "r" in parts:
        d.line([(cx - o, cy), (x + CELL_W, cy)], fill=fg, width=w)
    if "u" in parts:
        d.line([(cx, y), (cx, cy + o)], fill=fg, width=w)
    if "d" in parts:
        d.line([(cx, cy - o), (cx, y + CELL_H)], fill=fg, width=w)


def draw_braille(d, x, y, ch, fg):
    """Braille patterns (spinners) as dots, so they need no special font."""
    bits = ord(ch) - 0x2800
    # dot n -> (column, row): 1,2,3,7 left; 4,5,6,8 right
    pos = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]
    r = max(1, CELL_W // 9)
    for n, (cx, cy) in enumerate(pos):
        if bits & (1 << n):
            px = x + CELL_W * (0.3 + 0.4 * cx)
            py = y + CELL_H * (0.2 + 0.2 * cy)
            d.ellipse([px - r, py - r, px + r, py + r], fill=fg)


def render(path: Path):
    doc = json.loads(path.read_text())
    cells = doc["cells"]
    rows, cols = doc["rows"], doc["cols"]
    bg0 = dominant_bg(cells)
    fg0 = (30, 30, 30) if luminance(bg0) > 0.5 else (220, 220, 230)

    term_w, term_h = cols * CELL_W, rows * CELL_H
    win_w, win_h = term_w + 2 * PAD, term_h + 2 * PAD + BAR
    img = Image.new("RGBA", (win_w + 2 * MARGIN, win_h + 2 * MARGIN), (0, 0, 0, 0))

    # Soft shadow.
    shadow = Image.new("RGBA", img.size, (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    for i in range(MARGIN, 0, -2):
        a = int(70 * (1 - i / MARGIN) ** 2)
        sd.rounded_rectangle(
            [MARGIN - i // 2, MARGIN - i // 2 + 6 * SCALE, MARGIN + win_w + i // 2, MARGIN + win_h + i // 2 + 6 * SCALE],
            RADIUS + i // 2,
            fill=(0, 0, 0, max(0, a // 6)),
        )
    img = Image.alpha_composite(img, shadow)

    d = ImageDraw.Draw(img)
    light = luminance(bg0) > 0.5
    bar_bg = tuple(max(0, min(255, v + (-14 if light else 14))) for v in bg0)
    d.rounded_rectangle([MARGIN, MARGIN, MARGIN + win_w, MARGIN + win_h], RADIUS, fill=bg0)
    d.rounded_rectangle([MARGIN, MARGIN, MARGIN + win_w, MARGIN + BAR + RADIUS], RADIUS, fill=bar_bg)
    d.rectangle([MARGIN, MARGIN + BAR, MARGIN + win_w, MARGIN + BAR + RADIUS], fill=bg0)
    for i, col in enumerate([(255, 95, 86), (255, 189, 46), (39, 201, 63)]):
        cx, cy, r = MARGIN + 20 * SCALE + i * 20 * SCALE, MARGIN + BAR // 2, 6 * SCALE
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=col)
    title = "aiparty"
    tf = FONTS[(True, False)]
    tw = tf.getlength(title) * 0.8
    small = ImageFont.truetype(str(FONT_DIR / "DejaVuSansMono-Bold.ttf"), int(FONT_SIZE * 0.8))
    d.text((MARGIN + (win_w - tw) / 2, MARGIN + BAR // 2), title, font=small, anchor="lm",
           fill=tuple(int(v * 0.6 + b * 0.4) for v, b in zip(fg0, bar_bg)))

    ox, oy = MARGIN + PAD, MARGIN + BAR + PAD
    # Backgrounds first, then glyphs (so wide glyphs aren't painted over).
    resolved = []
    for r, row in enumerate(cells):
        for c, cell in enumerate(row):
            fg = parse(cell.get("fg"), fg0)
            bg = parse(cell.get("bg"), bg0)
            if cell.get("inverse"):
                fg, bg = bg, fg
            x, y = ox + c * CELL_W, oy + r * CELL_H
            if bg != bg0:
                d.rectangle([x, y, x + CELL_W, y + CELL_H], fill=bg)
            resolved.append((x, y, cell, fg))
    for x, y, cell, fg in resolved:
        ch = cell.get("ch") or ""
        if not ch.strip():
            continue
        if ch in LIGHT or ch in HEAVY:
            draw_box(d, x, y, ch, fg)
        elif 0x2800 <= ord(ch[0]) <= 0x28FF:
            draw_braille(d, x, y, ch, fg)
        elif (fb := font_for(ch)) is not None:
            # Centre a fallback glyph in its cell(s), shrunk if it is too wide.
            span = CELL_W * (2 if cell.get("wide") else 1)
            w = fb.getlength(ch) or span
            f = fb if w <= span else ImageFont.truetype(fb.path, int(FONT_SIZE * span / w))
            d.text((x + span / 2, y + CELL_H / 2), ch, font=f, fill=fg, anchor="mm")
        else:
            font = FONTS[(bool(cell.get("bold")), bool(cell.get("italic")))]
            d.text((x, y + (CELL_H - ASCENT - DESCENT) // 2), ch, font=font, fill=fg)
        if cell.get("underline"):
            uy = y + CELL_H - 2 * SCALE
            d.line([(x, uy), (x + CELL_W, uy)], fill=fg, width=SCALE)

    out = OUT / (path.stem + ".png")
    img.save(out, optimize=True)
    print(f"wrote {out.relative_to(ROOT) if out.is_relative_to(ROOT) else out}")


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    files = sorted(SRC.glob("*.json"))
    if not files:
        sys.exit(f"no captures in {SRC}; run `make screenshots`")
    for f in files:
        render(f)


if __name__ == "__main__":
    main()
