#!/usr/bin/env python3
"""Generate the high-resolution anti-aliased fonts used by the desktop and boot.

Pillow's built-in Aileron face is rasterised once on the host with 8-bit
coverage, so the kernel and the UEFI loader need no font engine at run time.
Three cells are produced:

  assets/font/angel-ui.fnt       proportional body text for menus and windows
  assets/font/angel-mono.fnt     fixed cell for the terminal and the boot log
  assets/font/angel-display.fnt  large proportional face for boot titles

Format (little endian):

    magic    b"ANGLADV1" (8 bytes)
    cell_w   u8           (glyph cell width; the mono advance equals this)
    cell_h   u8
    first    u8           (32, ASCII space)
    count    u8           (95, ASCII 32..126)
    advances count bytes  (pixels the pen moves after each glyph)
    cells    count * cell_w * cell_h coverage bytes, row-major per glyph

The header is followed by the advances table and then the alpha cells. The
old 13x15 and 8x16 fonts stay unchanged for the browser and the host tests.

Run from the repository root:

    python3 scripts/gen-font-hd.py
"""

from __future__ import annotations

import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "font"
PREVIEW = ROOT / "build" / "font-hd-preview.png"
FIRST = 32
COUNT = 95

SPECS = [
    ("angel-ui.fnt", 18, 24, False),
    ("angel-mono.fnt", 16, 22, True),
    ("angel-display.fnt", 72, 92, False),
    ("angel-display-compact.fnt", 44, 56, False),
]


def build(name: str, size: int, cell_height: int, mono: bool) -> tuple[int, int, bytes]:
    font = ImageFont.load_default(size=size)
    ascent, descent = font.getmetrics()
    advances = [int(round(font.getlength(chr(code)))) for code in range(FIRST, FIRST + COUNT)]
    cell_width = max(advances) if not mono else max(advances)
    if mono:
        cell_width = max(advances)
    baseline = min(cell_height - descent - 1, ascent + 1)
    cells = bytearray(COUNT * cell_width * cell_height)
    preview = Image.new("L", (cell_width * 16, cell_height * 7), 0)

    for index, code in enumerate(range(FIRST, FIRST + COUNT)):
        glyph = Image.new("L", (cell_width, cell_height), 0)
        draw = ImageDraw.Draw(glyph)
        char = chr(code)
        advance = font.getlength(char)
        if mono:
            offset = max(0, int(round((cell_width - advance) / 2)))
        else:
            offset = 0
        draw.text((offset, baseline), char, font=font, fill=255, anchor="ls")
        raw = glyph.tobytes()
        start = index * cell_width * cell_height
        cells[start:start + len(raw)] = raw
        column = index % 16
        row = index // 16
        preview.paste(glyph, (column * cell_width, row * cell_height))

    if mono:
        advances = [cell_width] * COUNT
    header = struct.pack("<8sBBBB", b"ANGLADV1", cell_width, cell_height, FIRST, COUNT)
    payload = bytes(advances) + bytes(cells)
    path = OUT / name
    data = header + payload
    if not path.exists() or path.read_bytes() != data:
        tmp = path.with_suffix(path.suffix + ".tmp")
        tmp.write_bytes(data)
        tmp.replace(path)
    print(
        f"[font] {path.relative_to(ROOT)}  {cell_width}x{cell_height}, "
        f"size {size}, {COUNT} glyphs, {path.stat().st_size} bytes"
    )
    return cell_width, cell_height, payload


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    tiles = []
    for name, size, height, mono in SPECS:
        width, cell_height, payload = build(name, size, height, mono)
        if name == "angel-mono.fnt":
            sheet = Image.new("L", (width * 16, cell_height * 6), 0)
            cells = payload[COUNT:]
            for index in range(COUNT):
                glyph = Image.frombytes(
                    "L", (width, cell_height),
                    cells[index * width * cell_height:(index + 1) * width * cell_height],
                )
                sheet.paste(glyph, ((index % 16) * width, (index // 16) * cell_height))
            tiles.append(sheet)
    if tiles:
        sheet = tiles[0]
        PREVIEW.parent.mkdir(parents=True, exist_ok=True)
        sheet.resize((sheet.width * 3, sheet.height * 3), Image.Resampling.NEAREST).save(PREVIEW)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
