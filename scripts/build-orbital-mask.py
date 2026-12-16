#!/usr/bin/env python3
"""Rasterize and losslessly pack the approved AngelOS! boot artwork."""
from pathlib import Path
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
source = Image.open(ROOT / 'docs/images/banner-light.jpg').convert('L')
mask = source.point(lambda p: max(0, min(255, 246 - p)))
box = mask.point(lambda p: 255 if p > 20 else 0).getbbox()
if box is None:
    raise SystemExit('approved artwork is empty')
mask = mask.crop(box)
w, h = mask.size
scale = min(480 / w, 120 / h)
w, h = round(w * scale), round(h * scale)
mask = mask.resize((w, h), Image.Resampling.LANCZOS)
pixels = mask.tobytes()
packed = bytearray(w.to_bytes(2, 'little') + h.to_bytes(2, 'little'))
pos = 0
while pos < len(pixels):
    run = 1
    while pos + run < len(pixels) and pixels[pos + run] == pixels[pos] and run < 255:
        run += 1
    if run >= 3:
        packed.extend((0, run, pixels[pos]))
        pos += run
        continue
    start = pos
    pos += 1
    while pos < len(pixels) and pos - start < 255:
        run = 1
        while pos + run < len(pixels) and pixels[pos + run] == pixels[pos] and run < 3:
            run += 1
        if run >= 3:
            break
        pos += 1
    packed.append(pos - start)
    packed.extend(pixels[start:pos])
out = ROOT / 'assets/boot/orbital.rle'
out.write_bytes(packed)
print(f'[orbital] approved artwork mask {w}x{h}, {len(packed)} packed bytes')
