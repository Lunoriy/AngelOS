#!/usr/bin/env python3
"""USB HID desktop proof: qemu-xhci keyboard and mouse drive the real desktop.

One QEMU + OVMF boot with `qemu-xhci`, a USB keyboard and a USB mouse.
The keyboard sets the first-boot password, logs in, opens the terminal and
types a command. The mouse moves the cursor and clicks the start menu, the
quick-settings dropdown, a window and the desktop context menu. The serial
log and a desktop frame are saved under docs/images/latest.

Run from the repository root after scripts/build.sh:

    . scripts/emulator-env.sh
    python3 scripts/test-usb-hid-desktop.py
"""
from __future__ import annotations

import os
import socket
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "build" / "usb-hid-desktop"
OUT = ROOT / "docs" / "images" / "latest"
SERIAL = WORK / "serial.log"
MON = WORK / "monitor.sock"
VARS = WORK / "OVMF_VARS.fd"
SHOT = OUT / "usb-hid-desktop.png"
LOG = OUT / "usb-hid-desktop.log"


def main() -> int:
    WORK.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    for path in (SERIAL, MON, SHOT, LOG):
        path.unlink(missing_ok=True)
    VARS.write_bytes(Path(os.environ["OVMF_VARS"]).read_bytes())

    args = [
        os.environ["ANGEL_QEMU"], "-machine", "q35", "-m", "512M", "-cpu", "max",
        "-smp", "1", "-vga", "std", "-display", "none",
        "-chardev", "stdio,id=con",
        "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
        "-no-reboot",
        "-drive", f"if=pflash,format=raw,readonly=on,file={os.environ['OVMF_CODE']}",
        "-drive", f"if=pflash,format=raw,file={VARS}",
        "-drive", f"format=raw,file=fat:rw:{ROOT / 'build' / 'esp'}",
        "-device", "qemu-xhci,id=xhci0",
        "-device", "usb-kbd,bus=xhci0.0",
        "-device", "usb-mouse,bus=xhci0.0",
        "-monitor", f"unix:{MON},server=on,wait=off",
    ]
    serial = open(SERIAL, "wb")
    process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=serial,
                               stderr=subprocess.STDOUT)

    def text() -> str:
        return SERIAL.read_text(errors="replace").replace("\r", "")

    def wait(marker: str, timeout: float, start: int = 0) -> int:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            pos = text().find(marker, start)
            if pos >= 0:
                return pos + len(marker)
            time.sleep(0.1)
        raise SystemExit(f"usb-hid-desktop: timeout waiting for {marker!r}\n"
                         + text()[-2000:])

    def monitor(command: str, delay: float = 0.25) -> None:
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
                time.sleep(delay)
                sock.close()
                return
            except OSError:
                time.sleep(0.1)
        raise SystemExit("usb-hid-desktop: QEMU monitor did not answer")

    def key(name: str) -> None:
        monitor(f"sendkey {name}", 0.12)

    def type_text(value: str) -> None:
        names = {" ": "spc", ".": "dot", "/": "slash", "-": "minus"}
        for char in value:
            key(names.get(char, char))

    cursor = [634, 391]

    def move_to(x: int, y: int) -> None:
        dx, dy = x - cursor[0], y - cursor[1]
        if dx:
            monitor(f"mouse_move {dx} 0", 0.25)
        if dy:
            monitor(f"mouse_move 0 {dy}", 0.25)
        cursor[0], cursor[1] = x, y
        time.sleep(0.15)

    def click(button: int = 1) -> None:
        monitor(f"mouse_button {button}", 0.15)
        monitor("mouse_button 0", 0.5)
        time.sleep(0.35)

    try:
        wait("[loader] bootmenu   shown", 60)
        time.sleep(0.5)
        # USB keyboard only: first-boot password, login, shell command.
        wait("New password: ", 180)
        type_text("angelos"); key("ret")
        wait("Retype new password: ", 60)
        type_text("angelos"); key("ret")
        pos = wait("Password set for root.", 120)
        pos = wait("angelos login: ", 60, pos)
        type_text("root"); key("ret")
        wait("Password: ", 60)
        type_text("angelos"); key("ret")
        pos = wait("[ gfx ] output", 120)
        wait("root@angelos:", 60, pos)
        wait("USB HID boot keyboard is live", 30)
        time.sleep(5)

        # Start menu: click the pill, then its Terminal row.
        move_to(208, 16); click()
        wait("[mouse] action     ToggleStart", 10)
        move_to(60, 36 + 64 + 17); click()
        wait("[mouse] action     OpenTerminal", 10)
        type_text("version"); key("ret")
        wait("AngelOS! 0.1.0", 10, pos)

        # Quick settings dropdown: open it, then click the Performance row.
        move_to(1180, 16); click()
        wait("[mouse] action     Toggle", 10)
        move_to(1000, 40 + 86 + 22); click()
        wait("[mouse] action     Profile", 10)

        # Focus the Files window on the right, then the terminal on the left.
        move_to(900, 300); click()
        wait("[mouse] focus      Files", 10)
        move_to(300, 300); click()
        wait("[mouse] focus      Terminal", 10)
        wait("[mouse] focus      Terminal at 300,300", 10)

        # Right click: open the desktop context menu, then click its first row.
        pos = len(text())
        move_to(700, 300); click(2)
        wait("[mouse] menu       context at 700,300", 10)
        move_to(780, 325); click()
        wait("[mouse] action     OpenTerminal", 10, pos)

        # Let the last frame present, then capture the desktop.
        time.sleep(2)
        ppm = WORK / "desktop.ppm"
        ppm.unlink(missing_ok=True)
        monitor(f"screendump {ppm}", 0.6)
        deadline = time.monotonic() + 5
        while not (ppm.exists() and ppm.stat().st_size > 0) and time.monotonic() < deadline:
            time.sleep(0.1)
        from PIL import Image
        image = Image.open(ppm).convert("L")
        if image.size != (1280, 800):
            raise SystemExit(f"usb-hid-desktop: unexpected frame size {image.size}")
        palette = image.quantize(colors=4, method=Image.Quantize.MEDIANCUT,
                                 dither=Image.Dither.NONE).convert("P")
        palette.save(SHOT, optimize=True)
        ppm.unlink(missing_ok=True)

        clean = text().replace("\x1b", "<ESC>")
        checks = [
            "USB HID boot keyboard is live",
            "[ xhci ] mouse       slot",
            "[ xhci ] mouse       report received",
            "[mouse] action     ToggleStart",
            "[mouse] action     OpenTerminal",
            "[mouse] action     Toggle",
            "[mouse] action     Profile",
            "[mouse] focus      Files",
            "[mouse] focus      Terminal",
            "[mouse] menu       context",
            "AngelOS! 0.1.0",
        ]
        missing = [marker for marker in checks if marker not in clean]
        if missing:
            raise SystemExit("usb-hid-desktop: missing log markers: " + ", ".join(missing))
        LOG.write_text(clean, encoding="utf-8")
        print(f"[usb-hid] {SHOT.relative_to(ROOT)}  {SHOT.stat().st_size} bytes")
        print(f"[usb-hid] {LOG.relative_to(ROOT)}  {LOG.stat().st_size} bytes")
        print("[usb-hid] PASS - USB keyboard and USB mouse drove the desktop")
    finally:
        try:
            monitor("quit", 0.2)
        except SystemExit:
            pass
        time.sleep(0.5)
        if process.poll() is None:
            process.kill()
        process.wait()
        serial.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
