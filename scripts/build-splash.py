#!/usr/bin/env python3
"""Convert the official AngelOS! boot image to the kernel's validated raw RGBA asset.

The UEFI image has no PNG/JPEG decoder: decoding at build time keeps the boot
path small and makes malformed images a build-time error. Pillow is a build-time
tool only; it is never linked into AngelOS!.

Asset selection, in order:
  1. $ANGEL_SPLASH_ASSET (absolute or relative to the repository root)
  2. assets/boot/angelos.png
  3. assets/boot/angelos.jpg
  4. assets/boot/angelos.jpeg
  5. docs/images/banner-light.jpg (inverted: white art on black)

The light banner is a dark-on-light lockup.  It is inverted at build time so the
boot screen gets white artwork on a black background, exactly as requested; the
original file is never modified.  A preview is written to
build/splash/banner-inverted.png.

If no asset exists, a valid empty header is written. The kernel then clears the
framebuffer to black and reports "no official logo asset installed"; it does not
invent a substitute logo.
"""

from __future__ import annotations

import os
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "build" / "splash" / "angelos.rgba"
MAGIC = b"ANGLSRAW"
HEADER = struct.Struct("<8sIII")
MAX_DIMENSION = 8192
MAX_PIXELS = 16 * 1024 * 1024


def chosen_source() -> tuple[Path, bool] | None:
    override = os.environ.get("ANGEL_SPLASH_ASSET", "").strip()
    candidates: list[tuple[Path, bool]] = []
    if override:
        candidates.append((Path(override), os.environ.get("ANGEL_SPLASH_INVERT") == "1"))
    candidates.extend(
        [
            (ROOT / "assets" / "boot" / "angelos.png", False),
            (ROOT / "assets" / "boot" / "angelos.jpg", False),
            (ROOT / "assets" / "boot" / "angelos.jpeg", False),
            (ROOT / "docs" / "images" / "banner-light.jpg", True),
        ]
    )
    for candidate, invert in candidates:
        path = candidate if candidate.is_absolute() else ROOT / candidate
        if path.is_file():
            return path, invert
    return None


def write_empty() -> None:
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(HEADER.pack(MAGIC, 0, 0, 4))


def main() -> int:
    selected = chosen_source()
    if selected is None:
        write_empty()
        print(
            "[splash] no banner at assets/boot/angelos.png or docs/images/banner-light.jpg; "
            "black fallback generated"
        )
        return 0
    source, invert = selected

    try:
        from PIL import Image  # type: ignore[import-not-found]
    except ImportError:
        print(
            "[splash] ERROR: an asset exists, but Pillow is not installed.\n"
            "         Install Pillow (build-time only) or remove the asset.",
            file=sys.stderr,
        )
        return 1

    try:
        image = Image.open(source)
        image.load()
        if invert:
            from PIL import ImageOps

            rgb = ImageOps.invert(image.convert("RGB"))
            preview = OUT.parent / "banner-inverted.png"
            preview.parent.mkdir(parents=True, exist_ok=True)
            rgb.save(preview)
            rgba = rgb.convert("RGBA")
        else:
            rgba = image.convert("RGBA")
        grey = rgba.convert("L")
        rgba = Image.merge("RGBA", (grey, grey, grey, rgba.getchannel("A")))
    except Exception as error:  # Pillow raises several decoder-specific types.
        print(f"[splash] ERROR: cannot decode {source}: {error}", file=sys.stderr)
        return 1

    width, height = rgba.size
    if width <= 0 or height <= 0:
        print(f"[splash] ERROR: image has an empty size: {width}x{height}", file=sys.stderr)
        return 1
    if width > MAX_DIMENSION or height > MAX_DIMENSION:
        print(
            f"[splash] ERROR: image {width}x{height} exceeds the "
            f"{MAX_DIMENSION}x{MAX_DIMENSION} build limit",
            file=sys.stderr,
        )
        return 1
    if width * height > MAX_PIXELS:
        print(
            f"[splash] ERROR: image has {width * height} pixels; limit is {MAX_PIXELS}",
            file=sys.stderr,
        )
        return 1

    pixels = rgba.tobytes()
    expected = width * height * 4
    if len(pixels) != expected:
        print(
            f"[splash] ERROR: decoded pixel length {len(pixels)} != {expected}",
            file=sys.stderr,
        )
        return 1

    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(HEADER.pack(MAGIC, width, height, 4) + pixels)
    mode = "inverted to white-on-black" if invert else "used as supplied"
    print(
        f"[splash] asset {source.relative_to(ROOT)} -> {OUT.relative_to(ROOT)} "
        f"({width}x{height} RGBA8, {mode})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
