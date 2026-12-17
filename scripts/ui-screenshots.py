#!/usr/bin/env python3
"""Capture the refreshed shell screens from one real QEMU UEFI boot.

The boot menu, the desktop and the three menus are drawn by the kernel and
the UEFI loader on the 1280x800 GOP framebuffer.  The serial console drives
first-boot password setup, login and the monitor socket dumps each frame.
The PNG files land in docs/images/latest and are saved as 32-gray palettes so
they stay small enough for the repository.

Run from the repository root after scripts/build.sh:

    . scripts/emulator-env.sh
    python3 scripts/ui-screenshots.py
"""
from __future__ import annotations

import os
import socket
import subprocess
import time
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "build" / "ui-shots"
OUT = ROOT / "docs" / "images" / "latest"
SERIAL = WORK / "serial.log"
MON = WORK / "monitor.sock"
VARS = WORK / "OVMF_VARS.fd"


def main() -> int:
    WORK.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    VARS.write_bytes(Path(os.environ["OVMF_VARS"]).read_bytes())
    MON.unlink(missing_ok=True)
    serial = open(SERIAL, "wb")
    process = subprocess.Popen(
        [
            os.environ["ANGEL_QEMU"],
            "-machine", "q35", "-m", "512M", "-cpu", "max", "-smp", "1",
            "-vga", "std", "-display", "none",
            "-chardev", "stdio,id=con",
            "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
            "-no-reboot",
            "-drive", f"if=pflash,format=raw,readonly=on,file={os.environ['OVMF_CODE']}",
            "-drive", f"if=pflash,format=raw,file={VARS}",
            "-drive", f"format=raw,file=fat:rw:{ROOT / 'build' / 'esp'}",
            "-monitor", f"unix:{MON},server=on,wait=off",
        ],
        stdin=subprocess.PIPE,
        stdout=serial,
        stderr=subprocess.STDOUT,
    )

    def text() -> str:
        return SERIAL.read_text(errors="replace").replace("\r", "")

    def wait(marker: str, timeout: float, start: int = 0) -> int:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            found = text().find(marker, start)
            if found >= 0:
                return found + len(marker)
            time.sleep(0.1)
        raise SystemExit(f"ui-screenshots: timeout waiting for {marker!r}\n" + text()[-1500:])

    def send(keys: str) -> None:
        assert process.stdin is not None
        process.stdin.write(keys.encode())
        process.stdin.flush()

    def monitor(command: str) -> None:
        for _ in range(100):
            try:
                sock = socket.socket(socket.AF_UNIX)
                sock.settimeout(2)
                sock.connect(str(MON))
                try:
                    sock.recv(4096)
                except OSError:
                    pass
                sock.sendall((command + "\n").encode())
                time.sleep(0.25)
                sock.close()
                return
            except OSError:
                time.sleep(0.1)
        raise SystemExit("ui-screenshots: QEMU monitor did not answer")

    def shot(name: str) -> None:
        ppm = WORK / f"{name}.ppm"
        ppm.unlink(missing_ok=True)
        monitor(f"screendump {ppm}")
        for _ in range(50):
            if ppm.exists() and ppm.stat().st_size > 0:
                break
            time.sleep(0.1)
        image = Image.open(ppm).convert("L")
        assert image.size == (1280, 800), image.size
        palette = image.quantize(colors=32, method=Image.Quantize.MEDIANCUT,
                                 dither=Image.Dither.NONE).convert("P")
        target = OUT / f"{name}.png"
        palette.save(target, optimize=True)
        ppm.unlink(missing_ok=True)
        print(f"[ui-shots] {target.relative_to(ROOT)}  {target.stat().st_size} bytes", flush=True)

    cursor = [634, 391]

    def move_to(x: int, y: int) -> None:
        dx, dy = x - cursor[0], y - cursor[1]
        if dx:
            monitor(f"mouse_move {dx} 0")
        if dy:
            monitor(f"mouse_move 0 {dy}")
        cursor[0], cursor[1] = x, y
        time.sleep(0.25)

    def click(button: int = 1) -> None:
        monitor(f"mouse_button {button}")
        time.sleep(0.15)
        monitor("mouse_button 0")
        time.sleep(0.6)

    try:
        wait("[loader] bootmenu   shown", 60)
        time.sleep(0.4)
        shot("boot-menu")
        wait("New password: ", 180)
        send("angelos\r")
        pos = wait("Retype new password: ", 60)
        send("angelos\r")
        pos = wait("Password set for root.", 120)
        pos = wait("angelos login: ", 60, pos)
        send("root\r")
        pos = wait("Password: ", 60)
        send("angelos\r")
        pos = wait("[ gfx ] output", 120, pos)
        wait("root@angelos:", 60, pos)
        time.sleep(8)
        shot("desktop")
        move_to(1180, 16)
        click()
        shot("quick-settings")
        move_to(1180, 16)
        click()
        time.sleep(0.4)
        move_to(208, 16)
        click()
        shot("start-menu")
        move_to(208, 16)
        click()
        time.sleep(0.4)
        move_to(640, 400)
        click(2)
        shot("context-menu")
    finally:
        try:
            monitor("quit")
        except SystemExit:
            pass
        time.sleep(0.5)
        process.kill()
        process.wait()
        serial.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
