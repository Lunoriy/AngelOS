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
SHOT_DRAG = OUT / "usb-hid-drag.png"
LOG = OUT / "usb-hid-desktop.log"


def main() -> int:
    WORK.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    for path in (SERIAL, MON, SHOT, SHOT_DRAG, LOG):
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

    monitor_sock: list[socket.socket | None] = [None]

    def monitor(command: str, delay: float = 0.25) -> None:
        for _ in range(100):
            try:
                if monitor_sock[0] is None:
                    sock = socket.socket(socket.AF_UNIX)
                    sock.settimeout(2)
                    sock.connect(str(MON))
                    monitor_sock[0] = sock
                sock = monitor_sock[0]
                sock.sendall((command + "\n").encode())
                time.sleep(delay)
                # Drain the prompt and any command echo without closing the
                # connection, so rapid commands keep exact timing (double click).
                sock.setblocking(False)
                try:
                    while sock.recv(4096):
                        pass
                except OSError:
                    pass
                sock.setblocking(True)
                return
            except OSError:
                if monitor_sock[0] is not None:
                    try:
                        monitor_sock[0].close()
                    except OSError:
                        pass
                monitor_sock[0] = None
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

    def double_click(button: int = 1) -> None:
        """Two short presses inside the kernel double-click window."""
        monitor(f"mouse_button {button}", 0.07)
        monitor("mouse_button 0", 0.07)
        monitor(f"mouse_button {button}", 0.07)
        monitor("mouse_button 0", 0.35)

    def mouse_down(button: int = 1) -> None:
        monitor(f"mouse_button {button}", 0.18)

    def mouse_move(dx: int, dy: int, dz: int = 0) -> None:
        if dz:
            monitor(f"mouse_move {dx} {dy} {dz}", 0.3)
        else:
            monitor(f"mouse_move {dx} {dy}", 0.18)

    def mouse_up() -> None:
        monitor("mouse_button 0", 0.35)

    def screendump(path: Path) -> None:
        ppm = WORK / f"{path.stem}.ppm"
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
        palette.save(path, optimize=True)
        ppm.unlink(missing_ok=True)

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

        # Double click the terminal title strip: tiled -> floating.
        pos = len(text())
        move_to(200, 46); double_click()
        wait("[mouse] double     Terminal at 200,46 | title bar restore", 10, pos)

        # Drag the floating terminal by its title strip with mouse down,
        # intermediate moves and mouse up.
        pos = len(text())
        move_to(200, 46)
        mouse_down(1)
        mouse_move(80, 40)
        mouse_move(100, 60)
        cursor[0], cursor[1] = cursor[0] + 180, cursor[1] + 100
        mouse_up()
        wait("[mouse] drag       start AngelOS terminal", 10, pos)
        wait("[mouse] drag       drop AngelOS terminal", 10, pos)
        wait("| window ", 10, pos)
        time.sleep(0.4)
        screendump(SHOT_DRAG)

        # Wheel over the terminal scrolls the scrollback.
        pos = len(text())
        move_to(400, 300)
        mouse_move(0, 0, 1)
        wait("[mouse] wheel      Terminal", 10, pos)

        # Double click the title strip again: floating -> tiled (maximize).
        pos = len(text())
        move_to(400, 46); double_click()
        wait("[mouse] double     Terminal at 400,46 | title bar maximize", 10, pos)

        # Drag in the terminal body selects text (terminal is the right tile
        # after maximize restored it beside Files).
        pos = len(text())
        move_to(800, 200)
        mouse_down(1)
        mouse_move(80, 0)
        mouse_move(80, 0)
        cursor[0], cursor[1] = cursor[0] + 160, cursor[1]
        mouse_up()
        wait("[mouse] select     Terminal at", 10, pos)
        wait("cols ", 10, pos)

        # Wheel over the open quick-settings dropdown steps its value.
        move_to(1180, 16); click()
        wait("[mouse] action     Toggle", 10)
        pos = len(text())
        move_to(1180, 100)
        mouse_move(0, 0, -1)
        wait("[mouse] wheel      panel", 10, pos)
        move_to(700, 300); click()

        # Let the last frame present, then capture the desktop.
        time.sleep(2)
        screendump(SHOT)

        clean = text().replace("\x1b", "<ESC>")
        checks = [
            "USB HID boot keyboard is live",
            "[ xhci ] mouse       slot",
            "[ xhci ] mouse       report received",
            "[ xhci ] mouse       report protocol",
            "[mouse] action     ToggleStart",
            "[mouse] action     OpenTerminal",
            "[mouse] action     Toggle",
            "[mouse] action     Profile",
            "[mouse] focus      Files",
            "[mouse] focus      Terminal",
            "[mouse] menu       context",
            "[mouse] double     Terminal at 200,46 | title bar restore",
            "[mouse] drag       start AngelOS terminal",
            "[mouse] drag       drop AngelOS terminal",
            "[mouse] wheel      Terminal",
            "[mouse] double     Terminal at 400,46 | title bar maximize",
            "[mouse] select     Terminal",
            "[mouse] wheel      panel",
            "AngelOS! 0.1.0",
        ]
        missing = [marker for marker in checks if marker not in clean]
        if missing:
            raise SystemExit("usb-hid-desktop: missing log markers: " + ", ".join(missing))
        LOG.write_text(clean, encoding="utf-8")
        print(f"[usb-hid] {SHOT.relative_to(ROOT)}  {SHOT.stat().st_size} bytes")
        print(f"[usb-hid] {SHOT_DRAG.relative_to(ROOT)}  {SHOT_DRAG.stat().st_size} bytes")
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
