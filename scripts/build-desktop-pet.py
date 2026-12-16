#!/usr/bin/env python3
"""Convert the private base and supplemental atlases to straight ARGB frames."""
import argparse
from pathlib import Path
import sys

from PIL import Image, UnidentifiedImageError

SOURCE = (192, 208)
DEST = (96, 104)
ROWS = (6, 8, 8, 4, 5, 8, 6, 6, 6, 8, 8)
EXTRA_ROWS = (6, 6)
MAX_FILE_BYTES = 20 * 1024 * 1024


def convert(path: Path, columns: int, rows: tuple[int, ...]) -> bytes:
    if path.stat().st_size > MAX_FILE_BYTES:
        raise ValueError("atlas PNG exceeds 20 MiB")
    with Image.open(path) as src:
        expected = (SOURCE[0] * columns, SOURCE[1] * len(rows))
        if src.format != "PNG" or src.size != expected:
            raise ValueError(f"{path.name}: expected a {expected[0]} x {expected[1]} PNG")
        if getattr(src, "n_frames", 1) != 1:
            raise ValueError("expected a static PNG atlas, not an animated PNG")
        atlas = src.convert("RGBA")
    result = bytearray()
    for row, used in enumerate(rows):
        for col in range(columns):
            x, y = col * SOURCE[0], row * SOURCE[1]
            cell = atlas.crop((x, y, x + SOURCE[0], y + SOURCE[1]))
            alpha = cell.getchannel("A")
            if col >= used:
                if alpha.getbbox():
                    raise ValueError(f"unused cell is not transparent: row {row}, column {col}")
                continue
            if (not alpha.getbbox() or alpha.getextrema()[0] != 0
                    or any(edge.getbbox() for edge in (
                        alpha.crop((0, 0, SOURCE[0], 1)),
                        alpha.crop((0, SOURCE[1] - 1, SOURCE[0], SOURCE[1])),
                        alpha.crop((0, 0, 1, SOURCE[1])),
                        alpha.crop((SOURCE[0] - 1, 0, SOURCE[0], SOURCE[1])),
                    ))):
                raise ValueError(f"blank or clipped sprite: row {row}, column {col}")
            rgba = cell.resize(DEST, Image.Resampling.LANCZOS)
            red, green, blue, alpha = rgba.split()
            # In little-endian order a compositor pixel 0xAARRGGBB is BGRA.
            result.extend(Image.merge("RGBA", (blue, green, red, alpha)).tobytes())
    return bytes(result)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("atlas", type=Path)
    parser.add_argument("additional", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        args.output.write_bytes(
            convert(args.atlas, 8, ROWS) + convert(args.additional, 6, EXTRA_ROWS)
        )
    except FileNotFoundError as ex:
        print(f"desktop-pet: missing local sprite or output directory: {ex}", file=sys.stderr)
        return 1
    except (OSError, ValueError, UnidentifiedImageError) as ex:
        print(f"desktop-pet: {ex}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
