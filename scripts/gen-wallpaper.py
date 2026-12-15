#!/usr/bin/env python3
"""Generate the desktop wallpaper the kernel reads from the boot volume.

The kernel decodes one image format: a 24-bit uncompressed BMP, see
`kernel/src/wallpaper/mod.rs`. This script writes that file by hand, so it needs
no image library and no Pillow: 320x200, bottom-up rows, four-byte row padding,
and the picture is scaled to whatever the screen is.

The file lands in `build/esp/WALL.BMP`, the 8.3 name the boot-volume reader
resolves, next to the loader and the kernel. `scripts/build.sh` runs this, the
same way it runs `scripts/build-splash.py`: the image is generated, never
committed.

    python3 scripts/gen-wallpaper.py
"""

from __future__ import annotations

import struct
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "build" / "esp" / "WALL.BMP"

WIDTH = 320
HEIGHT = 200

# The desktop palette: the flat background colour, the title blue and the accent
# the window uses. The picture stays in that range so window text keeps contrast.
TOP = (0x0C, 0x10, 0x14)
BOTTOM = (0x16, 0x2C, 0x42)
ACCENT = (0xE8, 0x9A, 0x38)
BLUE = (0x3A, 0x6E, 0xA5)


def clamp(value: float) -> int:
    return max(0, min(255, int(round(value))))


def mix(base: tuple[float, float, float], other: tuple[int, int, int], amount: float):
    return (
        base[0] + (other[0] - base[0]) * amount,
        base[1] + (other[1] - base[1]) * amount,
        base[2] + (other[2] - base[2]) * amount,
    )


def pixel(x: int, y: int) -> tuple[int, int, int]:
    u = x / (WIDTH - 1)
    v = y / (HEIGHT - 1)
    # Vertical gradient, dark at the top.
    colour = (
        TOP[0] + (BOTTOM[0] - TOP[0]) * v,
        TOP[1] + (BOTTOM[1] - TOP[1]) * v,
        TOP[2] + (BOTTOM[2] - TOP[2]) * v,
    )
    # A wide, soft horizon glow: warm on the left, blue on the right.
    band = 1.0 - min(1.0, abs(v - 0.72) / 0.22)
    if band > 0.0:
        strength = band * band * 0.55
        colour = mix(colour, ACCENT, strength * (1.0 - u))
        colour = mix(colour, BLUE, strength * u)
    # A faint diagonal light so the blur behind a window has something to spread.
    diagonal = 1.0 - min(1.0, abs((u + v) - 1.05) / 0.35)
    if diagonal > 0.0:
        colour = mix(colour, BLUE, diagonal * diagonal * 0.35)
    # Vignette: the corners fall off, the middle stays readable.
    dx = u - 0.5
    dy = v - 0.5
    vignette = min(1.0, (dx * dx + dy * dy) * 2.4)
    colour = tuple(channel * (1.0 - 0.45 * vignette) for channel in colour)
    return (clamp(colour[0]), clamp(colour[1]), clamp(colour[2]))


def main() -> None:
    stride = ((WIDTH * 3 + 3) // 4) * 4
    pixels = bytearray()
    # BMP rows are stored bottom-up, three bytes per pixel in B, G, R order.
    for row in range(HEIGHT - 1, -1, -1):
        line = bytearray()
        for column in range(WIDTH):
            red, green, blue = pixel(column, row)
            line += bytes((blue, green, red))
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
