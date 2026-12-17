#!/usr/bin/env python3
"""Download Debian Bookworm Firefox ESR and its dependency libraries.

Stages everything scripts/build-linux-runtime.py packs into the LinuxRuntime
partition:

  build/firefox-debian/firefox.deb       Firefox ESR package
  build/firefox-debian/glibc/            extracted libc6 (loader and glibc)
  build/firefox-runtime/firefox/         extracted Firefox ESR tree
  build/firefox-runtime/sysroot/         extracted dependency packages

Usage: python3 scripts/fetch-firefox-runtime.py
"""
from __future__ import annotations

import concurrent.futures
import lzma
import pathlib
import re
import subprocess
import sys

MIRROR = "https://deb.debian.org/debian/"
ROOT = pathlib.Path(__file__).resolve().parent.parent
PACKAGES = ROOT / "build/tools/Packages.xz"
DEBIAN = ROOT / "build/firefox-debian"
RUNTIME = ROOT / "build/firefox-runtime"


def read_index() -> tuple[dict[str, dict[str, str]], dict[str, str]]:
    if not PACKAGES.exists():
        PACKAGES.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            ["curl", "-fsSL", MIRROR + "dists/bookworm/main/binary-amd64/Packages.xz", "-o", str(PACKAGES)],
            check=True,
        )
    index: dict[str, dict[str, str]] = {}
    provides: dict[str, str] = {}
    for entry in lzma.open(PACKAGES, "rt").read().split("\n\n"):
        fields = dict(
            line.split(": ", 1)
            for line in entry.splitlines()
            if ": " in line and not line.startswith(" ")
        )
        if "Filename" not in fields:
            continue
        name = fields["Package"]
        index[name] = fields
        for token in fields.get("Provides", "").split(","):
            provides.setdefault(token.strip().split(" ")[0], name)
    return index, provides


def direct(field: str, index: dict[str, dict[str, str]], provides: dict[str, str]):
    for dep in re.sub(r"\([^)]*\)", "", field).split(","):
        for alternative in dep.split("|"):
            name = alternative.strip().split(":")[0]
            name = name if name in index else provides.get(name)
            if name:
                yield name
                break


def download(relative: str, target: pathlib.Path) -> pathlib.Path:
    target.parent.mkdir(parents=True, exist_ok=True)
    if not target.exists():
        subprocess.run(["curl", "--retry", "2", "-fsSL", MIRROR + relative, "-o", str(target)], check=True)
    return target


def main() -> int:
    index, provides = read_index()
    for tool in ("dpkg-deb", "curl"):
        if subprocess.run(["sh", "-c", f"command -v {tool}"], capture_output=True).returncode != 0:
            raise SystemExit(f"missing required tool: {tool}")
    firefox_pkg = download(index["firefox-esr"]["Filename"], DEBIAN / "firefox.deb")
    libc_pkg = download(index["libc6"]["Filename"], DEBIAN / "libc6.deb")

    pending = list(direct(subprocess.check_output(["dpkg-deb", "-f", str(firefox_pkg), "Depends"], text=True), index, provides))
    pending.extend(("libwayland-client0", "libxkbcommon0", "libxshmfence1", "libgl1", "libegl1", "libgbm1", "libpulse0"))
    seen = {"libc6"}
    while pending:
        name = pending.pop()
        if name in seen:
            continue
        seen.add(name)
        deps = index[name]
        pending.extend(direct(deps.get("Depends", ""), index, provides))
        pending.extend(direct(deps.get("Pre-Depends", ""), index, provides))

    wanted = sorted(seen - {"libc6", "libc-bin", "firefox-esr"})
    packages = RUNTIME / "packages"
    packages.mkdir(parents=True, exist_ok=True)

    def fetch(name: str) -> pathlib.Path:
        relative = index[name]["Filename"]
        return download(relative, packages / relative.rsplit("/", 1)[-1])

    with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
        local = list(pool.map(fetch, wanted))
    if not (RUNTIME / "firefox/usr/lib/firefox-esr").is_dir():
        subprocess.run(["dpkg-deb", "-x", str(firefox_pkg), str(RUNTIME / "firefox")], check=True)
    if not (DEBIAN / "glibc/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2").exists():
        subprocess.run(["dpkg-deb", "-x", str(libc_pkg), str(DEBIAN / "glibc")], check=True)
    sysroot = RUNTIME / "sysroot"
    sysroot.mkdir(parents=True, exist_ok=True)
    for path in local:
        subprocess.run(["dpkg-deb", "-x", str(path), str(sysroot)], check=True)
    print(f"[firefox-runtime] ready: {len(wanted)} dependency packages + Firefox ESR + glibc")
    return 0


if __name__ == "__main__":
    sys.exit(main())
