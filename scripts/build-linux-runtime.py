#!/usr/bin/env python3
"""Pack the Firefox/glibc runtime tree into an ANGRLNX1 partition image.

The kernel's linux_runtime module reads this read-only archive from the GPT
partition named LinuxRuntime. Layout (little endian):

  sector 0        "ANGRLNX1" + u64 record count
  sector 1..      records, 256 bytes each: u64 relative_lba, u64 length,
                  NUL-padded path (240 bytes), sorted by path
  data sectors    file contents, each file starting on a sector boundary
"""
from __future__ import annotations

import argparse
import os
import stat
import sys
from pathlib import Path

SECTOR = 512
RECORD = 256
MAX_RECORDS = 4096
PREFIX = "/linux"

FIREFOX_TREE = "build/firefox-runtime/firefox/usr/lib/firefox-esr"
GLIBC_TREES = (
    "build/firefox-runtime/glibc/lib/x86_64-linux-gnu",
    "build/firefox-debian/glibc/lib/x86_64-linux-gnu",
)
SYSROOT_LIBS = (
    "build/firefox-runtime/sysroot/lib/x86_64-linux-gnu",
    "build/firefox-runtime/sysroot/usr/lib/x86_64-linux-gnu",
)


def add_file(files: dict[str, Path], virtual: str, source: Path) -> None:
    resolved = source.resolve()
    if not resolved.is_file():
        return
    encoded = virtual.encode()
    if len(encoded) >= RECORD - 16:
        raise SystemExit(f"path too long for record: {virtual}")
    if not virtual.startswith(PREFIX + "/"):
        raise SystemExit(f"path outside {PREFIX}: {virtual}")
    files[virtual] = resolved


def collect(root: Path) -> dict[str, Path]:
    files: dict[str, Path] = {}
    firefox = root / FIREFOX_TREE
    if not firefox.is_dir():
        raise SystemExit(f"missing runtime tree: {firefox}")
    for path in sorted(firefox.rglob("*")):
        if path.is_file() or path.is_symlink():
            rel = path.relative_to(firefox).as_posix()
            add_file(files, f"/linux/firefox/{rel}", path)
    glibc = next((root / tree for tree in GLIBC_TREES if (root / tree).is_dir()), None)
    if glibc is None:
        raise SystemExit("missing glibc tree for the runtime")
    for path in sorted(glibc.iterdir()):
        if path.is_file() or path.is_symlink():
            add_file(files, f"/linux/lib/{path.name}", path)
    # System DSOs from the extracted Debian dependency sysroot. Files already
    # supplied by glibc win so the loader's own libc stays consistent.
    for relative in SYSROOT_LIBS:
        directory = root / relative
        if not directory.is_dir():
            continue
        for path in sorted(directory.iterdir()):
            if not (path.is_file() or path.is_symlink()):
                continue
            name = path.name
            if not (".so" in name or name.startswith("ld-linux")):
                continue
            virtual = f"/linux/lib/{name}"
            if virtual not in files:
                add_file(files, virtual, path)
    # Minimal font set and fontconfig config for Firefox text rendering.
    fonts = root / "build/firefox-runtime/sysroot/usr/share/fonts/truetype/dejavu"
    if fonts.is_dir():
        for path in sorted(fonts.glob("*.ttf")):
            add_file(files, f"/linux/usr/share/fonts/truetype/dejavu/{path.name}", path)
    config = root / "assets/linux/fonts.conf"
    if config.is_file():
        add_file(files, "/linux/etc/fonts/fonts.conf", config)
    return files


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--output", required=True, help="raw partition image")
    args = parser.parse_args()

    root = Path(args.root).resolve()
    files = collect(root)
    if not files:
        raise SystemExit("no runtime files found")
    paths = sorted(files)
    if len(paths) > MAX_RECORDS:
        raise SystemExit(f"too many files: {len(paths)} > {MAX_RECORDS}")

    record_sectors = (len(paths) * RECORD + SECTOR - 1) // SECTOR
    data_start = 1 + record_sectors
    layout = []
    sector = data_start
    total_bytes = 0
    for virtual in paths:
        source = files[virtual]
        size = source.stat().st_size
        layout.append((virtual, source, size, sector))
        sector += (size + SECTOR - 1) // SECTOR
        total_bytes += size

    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    with open(output, "wb") as image:
        header = bytearray(SECTOR)
        header[:8] = b"ANGRLNX1"
        header[8:16] = len(paths).to_bytes(8, "little")
        image.write(header)
        records = bytearray(record_sectors * SECTOR)
        for index, (virtual, _, size, start) in enumerate(layout):
            offset = index * RECORD
            records[offset:offset + 8] = start.to_bytes(8, "little")
            records[offset + 8:offset + 16] = size.to_bytes(8, "little")
            name = virtual.encode()
            records[offset + 16:offset + 16 + len(name)] = name
        image.write(records)
        written_sector = data_start
        for virtual, source, size, start in layout:
            if start != written_sector:
                image.seek(start * SECTOR)
                written_sector = start
            with open(source, "rb") as data:
                remaining = size
                while remaining:
                    chunk = data.read(min(remaining, 8 * 1024 * 1024))
                    if not chunk:
                        raise SystemExit(f"short read: {source}")
                    image.write(chunk)
                    remaining -= len(chunk)
            pad = (-size) % SECTOR
            if pad:
                image.write(b"\0" * pad)
            written_sector = start + (size + SECTOR - 1) // SECTOR
    size_bytes = sector * SECTOR
    print(
        f"[linux-runtime] {len(paths)} files, {total_bytes // (1024 * 1024)} MiB payload, "
        f"{size_bytes // (1024 * 1024)} MiB image -> {output}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
