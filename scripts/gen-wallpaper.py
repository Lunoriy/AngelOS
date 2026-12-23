#!/usr/bin/env python3
"""Generate the desktop wallpaper the kernel reads from the boot volume.

The kernel decodes one image format: a 24-bit uncompressed BMP, see
`kernel/src/wallpaper/mod.rs`. This script writes that file by hand, so it needs
no image library and no Pillow: 960x540, bottom-up rows, four-byte row padding,
and the picture is scaled to whatever the screen is.

The file lands in `build/esp/WALL.BMP`, the 8.3 name the boot-volume reader
resolves, next to the loader and the kernel. `scripts/build.sh` runs this, the
same way it runs `scripts/build-splash.py`: the image is generated, never
committed.

    python3 scripts/gen-wallpaper.py
"""

from __future__ import annotations

import math
import struct
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "build" / "esp" / "WALL.BMP"

WIDTH = 960
HEIGHT = 540

# Folded sheets of light, back to front. Only neutral shades.
# (height at the left, amplitude, wavelength, phase, slope, shade at the edge)
SHEETS = (
    (0.30, 0.070, 1.35, 0.4, 0.10, 46),
    (0.44, 0.085, 1.10, 1.9, 0.04, 58),
    (0.58, 0.075, 1.55, 3.3, -0.05, 50),
    (0.73, 0.060, 1.20, 4.6, -0.02, 64),
    (0.88, 0.050, 1.45, 0.9, -0.06, 40),
)
BASE = 13.0


def edge(sheet, u: float) -> float:
    height, amplitude, length, phase, slope, _ = sheet
    angle = 2 * math.pi * u / length + phase
    return height + slope * u + amplitude * (math.sin(angle) + 0.35 * math.sin(2.3 * angle + 1.0))


def picture() -> list[bytearray]:
    """One byte per pixel, top row first."""
    # The edge of each sheet and the light along it depend on the column only.
    columns = []
    for x in range(WIDTH):
        u = x / (WIDTH - 1)
        columns.append([(edge(sheet, u),
            sheet[5] * (0.35 + 0.65 * (0.5 + 0.5 * math.cos(2 * math.pi * (u - 0.62) * 0.8 + index * 0.7))))
            for index, sheet in enumerate(SHEETS)])
    rows = []
    for y in range(HEIGHT):
        v = y / (HEIGHT - 1)
        row = bytearray(WIDTH)
        for x, sheets in enumerate(columns):
            value = BASE + 9.0 * (1.0 - v)
            for top, light in sheets:
                depth = v - top
                if depth < 0.0:
                    # The sheet in front throws a soft shadow on this one.
                    if depth > -0.06:
                        value *= 1.0 - 0.45 * (1.0 + depth / 0.06) ** 2
                    continue
                # Bright at the fold, dark further down.
                shade = 9.0 + light * math.exp(-depth * 9.0)
                rim = 34.0 * math.exp(-depth * HEIGHT / 1.6) * light / 64.0
                # One soft pixel at the fold.
                cover = min(1.0, depth * HEIGHT)
                value += (shade + rim - value) * cover
            # Ordered rounding, or the slow ramps show bands.
            row[x] = max(0, min(255, int(value + (BAYER[y & 7][x & 7] + 0.5) / 64)))
        rows.append(row)
    return rows


def bayer(size: int) -> list[list[int]]:
    if size == 1:
        return [[0]]
    half = bayer(size // 2)
    return [[4 * half[y % (size // 2)][x % (size // 2)] + ((0, 2), (3, 1))[y * 2 // size][x * 2 // size]
             for x in range(size)] for y in range(size)]


BAYER = bayer(8)


def main() -> None:
    if OUT.exists() and OUT.stat().st_mtime > Path(__file__).stat().st_mtime:
        print(f"[wallpaper] {OUT} is up to date")
        return
    stride = ((WIDTH * 3 + 3) // 4) * 4
    pixels = bytearray()
    # BMP rows are stored bottom-up, three bytes per pixel in B, G, R order.
    for row in reversed(picture()):
        line = bytearray(3 * WIDTH)
        for channel in range(3):
            line[channel::3] = row
        line += b"\x00" * (stride - WIDTH * 3)
        pixels += line

    header = bytearray()
    header += b"BM"
    header += struct.pack("<IHHI", 54 + len(pixels), 0, 0, 54)
    header += struct.pack(
        "<IiiHHIIiiII",
        40,  # header size
        WIDTH,
        HEIGHT,  # positive height: rows are bottom-up
        1,  # planes
        24,  # bits per pixel
        0,  # BI_RGB, no compression
        len(pixels),
        2835,  # 72 dpi on both axes
        2835,
        0,
        0,
    )

    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(bytes(header) + bytes(pixels))
    print(f"[wallpaper] {OUT} {WIDTH}x{HEIGHT} 24-bit, {OUT.stat().st_size} bytes")


if __name__ == "__main__":
    main()
