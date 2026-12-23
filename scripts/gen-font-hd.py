#!/usr/bin/env python3
"""Generate the high-resolution anti-aliased fonts used by the desktop and boot.

The faces are rasterised once on the host with 8-bit coverage, so the kernel
and the UEFI loader need no font engine at run time. The desktop uses Inter,
the terminal JetBrains Mono (both SIL OFL 1.1, sources and licences in
assets/font/src); the boot title keeps Pillow's built-in Aileron.

  assets/font/angel-ui.fnt       body text for menus and windows
  assets/font/angel-small.fnt    captions, table headers and hints
  assets/font/angel-title.fnt    window and page headings
  assets/font/angel-big.fnt      clock, calculator and score digits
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

SOURCES = OUT / "src"
INTER = "Inter-Medium.ttf"
INTER_BOLD = "Inter-SemiBold.ttf"
JETBRAINS = "JetBrainsMono-Regular.ttf"

# name, face (None = Pillow's built-in Aileron), size, cell height, fixed pitch
SPECS = [
    ("angel-ui.fnt", INTER, 16, 24, False),
    ("angel-small.fnt", INTER, 13, 18, False),
    ("angel-title.fnt", INTER_BOLD, 22, 30, False),
    ("angel-big.fnt", INTER_BOLD, 44, 56, False),
    ("angel-mono.fnt", JETBRAINS, 17, 22, True),
    ("angel-display.fnt", None, 72, 92, False),
    ("angel-display-compact.fnt", None, 44, 56, False),
]


def load_face(face: str | None, size: int):
    if face is None:
        return ImageFont.load_default(size=size)
    return ImageFont.truetype(str(SOURCES / face), size=size)


def build(name: str, face: str | None, size: int, cell_height: int, mono: bool) -> tuple[int, int, bytes]:
    font = load_face(face, size)
    ascent, descent = font.getmetrics()
    advances = [int(round(font.getlength(chr(code)))) for code in range(FIRST, FIRST + COUNT)]
    cell_width = max(advances)
    if face is None:
        baseline = min(cell_height - descent - 1, ascent + 1)
    else:
        # Centre the band between cap height and descender in the cell.
        cap = -font.getbbox("H", anchor="ls")[1]
        drop = font.getbbox("g", anchor="ls")[3]
        baseline = (cell_height - cap - drop) // 2 + cap + max(0, drop // 3)
        baseline = min(baseline, cell_height - drop)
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
    for name, face, size, height, mono in SPECS:
        width, cell_height, payload = build(name, face, size, height, mono)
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
