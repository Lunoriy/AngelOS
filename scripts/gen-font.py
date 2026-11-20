#!/usr/bin/env python3
"""Generate the fixed-cell framebuffer font used by ANGEL's boot console.

The font is rendered once at build/development time with Pillow's built-in
Aileron face and stored as a tiny binary asset.  The UEFI/kernel image contains
no font engine: `kernel/src/splash.rs` only expands 8-bit alpha cells.

Format (little endian):
    magic  b"ANGLFONT"   (8 bytes)
    cell_w u8
    cell_h u8
    first  u8            (32, ASCII space)
    count  u8            (95, ASCII 32..126)
    cells  count * cell_w * cell_h alpha bytes, row-major per glyph

Run from the repository root:
    python3 scripts/gen-font.py
"""

from __future__ import annotations

import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "font" / "angel-13x15.fnt"
PREVIEW = ROOT / "build" / "font-preview.png"

CELL_W = 13
CELL_H = 15
FIRST = 32
COUNT = 95
BASELINE = CELL_H - 3


def main() -> int:
    font = ImageFont.load_default(size=13)
    cells = bytearray(COUNT * CELL_W * CELL_H)
    preview = Image.new("RGB", (CELL_W * 16, CELL_H * 7), (0, 0, 0))
    preview_draw = ImageDraw.Draw(preview)

    for index, codepoint in enumerate(range(FIRST, FIRST + COUNT)):
        glyph = Image.new("L", (CELL_W, CELL_H), 0)
        draw = ImageDraw.Draw(glyph)
        draw.text((0, BASELINE), chr(codepoint), font=font, fill=255, anchor="ls")
        glyph_bytes = glyph.tobytes()
        start = index * CELL_W * CELL_H
        cells[start : start + len(glyph_bytes)] = glyph_bytes
        col = index % 16
        row = index // 16
        preview.paste(
            glyph.point(lambda value: 255 if value else 0),
            (col * CELL_W, row * CELL_H),
        )

    header = struct.pack("<8sBBBB", b"ANGLFONT", CELL_W, CELL_H, FIRST, COUNT)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(header + bytes(cells))
    PREVIEW.parent.mkdir(parents=True, exist_ok=True)
    preview.resize((preview.width * 2, preview.height * 2), Image.Resampling.NEAREST).save(PREVIEW)
    print(
        f"[font] {OUT.relative_to(ROOT)}  {CELL_W}x{CELL_H}, "
        f"{COUNT} glyphs, {OUT.stat().st_size} bytes"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
