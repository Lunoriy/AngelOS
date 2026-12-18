#!/usr/bin/env python3
"""Capture the current 1920x1080 screenshot set from real QEMU/OVMF boots.

Setup
-----
    python3 scripts/fetch-emulator.py        # or install QEMU + OVMF
    . scripts/emulator-env.sh
    python3 scripts/capture-latest-screenshots.py

The script builds a fresh disk image with scripts/make-image.sh. A first
provisioning boot over the serial console sets the root password to
`angelos` and completes the one-time assistant (user `admin`). A second boot
has no serial port, so the kernel draws the glass login card and desktop.
QEMU uses `-device VGA,xres=1920,yres=1080`; every frame is a `screendump`
(1920x1080) saved to docs/images/latest as an RGB PNG:

    boot-splash.png   kernel boot banner and live boot log
    boot-menu.png     UEFI boot menu (banner right, log left)
    login.png         glass login card over the blurred wallpaper
    login-blur.png    the same login frame (blurred backdrop)
    desktop.png       clean workspace 2 with the top bar clock centred
    tiling.png        Terminal and Files tiled side by side
    terminal.png      floating glass terminal with sysinfo
    dropdown.png      workspace 2 with the quick settings dropdown on the right
    shell.png         floating glass terminal with the shell prompt and version

usb-hid-desktop.png is kept from scripts/test-usb-hid-desktop.py (USB HID
keyboard and mouse proof). The script needs Python 3 with Pillow, QEMU, OVMF
and the image tools used by scripts/make-image.sh (parted, dosfstools, mtools).
"""
from __future__ import annotations

import os
import socket
import subprocess
import time
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "build" / "latest-shots"
OUT = ROOT / "docs" / "images" / "latest"
IMAGE = ROOT / "build" / "AngelOS-baremetal.img"
VARS = WORK / "OVMF_VARS.fd"
MON = WORK / "monitor.sock"
SERIAL = WORK / "serial.log"


def require_env() -> None:
    missing = [name for name in ("ANGEL_QEMU", "OVMF_CODE", "OVMF_VARS")
               if not os.environ.get(name)]
    if missing:
        raise SystemExit("missing " + ", ".join(missing)
                         + " (run: . scripts/emulator-env.sh)")


def qemu_args(serial: bool) -> list[str]:
    args = [
        os.environ["ANGEL_QEMU"], "-machine", "q35", "-m", "512M",
        "-cpu", "max", "-smp", "1", "-vga", "none",
        "-device", "VGA,xres=1920,yres=1080", "-display", "none",
        "-no-reboot",
        "-drive", f"if=pflash,format=raw,readonly=on,file={os.environ['OVMF_CODE']}",
        "-drive", f"if=pflash,format=raw,file={VARS}",
        "-drive", f"format=raw,file={IMAGE}",
        "-monitor", f"unix:{MON},server=on,wait=off",
    ]
    if serial:
        args += ["-chardev", "stdio,id=con",
                 "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con"]
    else:
        args += ["-serial", "none"]
    return args


def monitor(command: str, delay: float = 0.2) -> None:
    for _ in range(150):
        try:
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(2.0)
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
    raise SystemExit("QEMU monitor did not answer")


def screendump(tag: str) -> Image.Image:
    ppm = WORK / f"{tag}.ppm"
    ppm.unlink(missing_ok=True)
    monitor(f"screendump {ppm}", 0.3)
    for _ in range(80):
        if ppm.exists() and ppm.stat().st_size > 0:
            break
        time.sleep(0.1)
    image = Image.open(ppm).convert("RGB")
    ppm.unlink(missing_ok=True)
    return image


def save(image: Image.Image, name: str) -> None:
    if image.size != (1920, 1080):
        raise SystemExit(f"unexpected frame size {image.size}, expected 1920x1080")
    target = OUT / name
    palette = image.quantize(colors=16, method=Image.Quantize.MEDIANCUT,
                             dither=Image.Dither.NONE)
    palette.save(target, optimize=True)
    print(f"[shots] {target.relative_to(ROOT)}  {image.width}x{image.height}  "
          f"{target.stat().st_size} bytes", flush=True)


def key(name: str, delay: float = 0.1) -> None:
    monitor("sendkey " + name, delay)


def type_text(text: str) -> None:
    names = {" ": "spc", ".": "dot", "/": "slash", "-": "minus",
             ",": "comma", "\n": "ret"}
    for char in text:
        key(names.get(char, char))


def command(text: str, wait: float = 0.6) -> None:
    type_text(text + "\n")
    time.sleep(wait)


def start_vm(serial: bool):
    VARS.write_bytes(Path(os.environ["OVMF_VARS"]).read_bytes())
    MON.unlink(missing_ok=True)
    if serial:
        log = open(SERIAL, "wb")
        vm = subprocess.Popen(qemu_args(True), stdin=subprocess.PIPE,
                              stdout=log, stderr=subprocess.STDOUT)
        return vm, log
    vm = subprocess.Popen(qemu_args(False), stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return vm, None


def stop_vm(vm, log=None) -> None:
    try:
        monitor("quit", 0.2)
    except SystemExit:
        pass
    try:
        vm.kill()
        vm.wait(timeout=5)
    except Exception:
        pass
    if log is not None:
        log.close()


def provision() -> None:
    """First boot over serial: set the password and finish first-time setup."""
    vm, log = start_vm(True)

    def text() -> str:
        return SERIAL.read_text(errors="replace").replace("\r", "")

    def wait(marker: str, timeout: float = 180, start: int = 0) -> int:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            found = text().find(marker, start)
            if found >= 0:
                return found + len(marker)
            time.sleep(0.1)
        raise SystemExit(f"timeout waiting for {marker!r}\n" + text()[-1500:])

    assert vm.stdin is not None
    try:
        wait("[loader] bootmenu   shown", 90)
        time.sleep(0.5)
        save(screendump("boot-menu"), "boot-menu.png")
        wait("New password: ", 180)
        vm.stdin.write(b"angelos\r"); vm.stdin.flush()
        wait("Retype new password: ", 60)
        vm.stdin.write(b"angelos\r"); vm.stdin.flush()
        wait("Password set for root.", 180)
        wait("angelos login: ", 60)
        vm.stdin.write(b"root\r"); vm.stdin.flush()
        wait("Password: ", 60)
        vm.stdin.write(b"angelos\r"); vm.stdin.flush()
        wait("Welcome, root.", 60)
        wait("Choice [en]: ", 60)
        vm.stdin.write(b"\r"); vm.stdin.flush()
        wait("Username (a-z, 0-9, _ or -): ", 30)
        vm.stdin.write(b"admin\r"); vm.stdin.flush()
        wait("  Password: ", 30)
        vm.stdin.write(b"angelos\r"); vm.stdin.flush()
        wait("  Repeat password: ", 30)
        vm.stdin.write(b"angelos\r"); vm.stdin.flush()
        wait("Time zone [", 30)
        vm.stdin.write(b"\r"); vm.stdin.flush()
        wait("Hostname [", 30)
        vm.stdin.write(b"\r"); vm.stdin.flush()
        wait("Setup complete.", 120)
        wait("[US] admin@angelos", 60)
    finally:
        stop_vm(vm, log)


def count_bright(image: Image.Image, x0: int, x1: int, y0: int, y1: int,
                 threshold: int = 450) -> int:
    px = image.load()
    total = 0
    for y in range(y0, y1, 4):
        for x in range(x0, x1, 4):
            r, g, b = px[x, y]
            if r + g + b > threshold:
                total += 1
    return total


def left_bright(image: Image.Image) -> int:
    """Bright text pixels in the left window area (0 on a clean desktop)."""
    return count_bright(image, 0, 650, 60, 1050, 600)


def popup_dark(image: Image.Image) -> int:
    px = image.load()
    total = 0
    for y in range(40, 384, 4):
        for x in range(1552, 1912, 4):
            r, g, b = px[x, y]
            if r + g + b < 300:
                total += 1
    return total


def move_mouse(dx: int, dy: int) -> None:
    for axis, delta in (("x", dx), ("y", dy)):
        while delta:
            step = max(-200, min(200, delta))
            monitor(f"mouse_move {step if axis == 'x' else 0} "
                    f"{step if axis == 'y' else 0}", 0.3)
            delta -= step
    time.sleep(0.4)


def click(button: int = 1) -> None:
    monitor(f"mouse_button {button}", 0.13)
    monitor("mouse_button 0", 0.55)
    time.sleep(0.5)


def capture() -> None:
    """Second boot without serial: frame polling and key/mouse input."""
    vm, _ = start_vm(False)
    splash = None
    login = None
    card_frames = 0
    try:
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            image = screendump("poll")
            if image.size != (1920, 1080):
                time.sleep(0.15)
                continue
            right = count_bright(image, 1150, 1820, 380, 760)
            low = count_bright(image, 1150, 1820, 520, 760)
            card = count_bright(image, 820, 1100, 380, 720)
            left = count_bright(image, 0, 700, 0, 1000)
            # Kernel splash: banner right, live boot log left.
            if right > 250 and low > 230 and left > 600:
                splash = image
            # Glass login card: card text present, no banner right.
            if right < 50 and card > 100:
                card_frames += 1
                login = image
                if card_frames >= 2:
                    break
            else:
                card_frames = 0
            time.sleep(0.15)
    finally:
        if splash is None or login is None:
            stop_vm(vm)
            raise SystemExit("did not see both the boot splash and the login card")
        save(splash, "boot-splash.png")
        save(login, "login.png")
        save(login, "login-blur.png")

    try:
        for name in ["r", "o", "o", "t", "tab", "a", "n", "g", "e", "l", "o", "s", "ret"]:
            key(name, 0.12)

        # Wait for the desktop to finish booting: terminal text on the left
        # and the top bar present.
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            image = screendump("ready")
            if image.size == (1920, 1080) and left_bright(image) > 300:
                break
            time.sleep(0.5)
        time.sleep(2.0)

        # Clean desktop on workspace 2 (retry if a key arrived during startup).
        for _ in range(6):
            monitor("sendkey meta_l-2", 0.6)
            time.sleep(1.5)
            desktop = screendump("desktop")
            if desktop.size == (1920, 1080) and left_bright(desktop) < 50:
                break
        else:
            raise SystemExit("could not switch to workspace 2 for desktop.png")
        save(desktop, "desktop.png")
        cursor = (960, 540)

        # Quick settings dropdown on workspace 2: top bar clock centred,
        # panel open on the right. Move from the login cursor to the pill.
        move_mouse(1840 - cursor[0], 16 - cursor[1])
        cursor = (1840, 16)
        for _ in range(4):
            click()
            time.sleep(0.8)
            dropdown = screendump("dropdown")
            if popup_dark(dropdown) > 1000:
                break
        else:
            raise SystemExit("quick settings dropdown did not open")
        save(dropdown, "dropdown.png")
        for _ in range(3):
            click()
            time.sleep(0.5)
            if popup_dark(screendump("close")) < 1000:
                break

        # Back on workspace 1: tiled Terminal and Files with a clean prompt.
        for _ in range(6):
            monitor("sendkey meta_l-1", 0.6)
            time.sleep(1.5)
            frame = screendump("ws1")
            if frame.size == (1920, 1080) and left_bright(frame) > 200:
                break
        for _ in range(6):
            command("clear", 1.2)
            tiling = screendump("tiling")
            if left_bright(tiling) < 400:
                break
        save(tiling, "tiling.png")

        # Close Files, float the terminal: clean glass terminal over wallpaper.
        monitor("sendkey alt-tab", 0.5)
        monitor("sendkey alt-f4", 0.9)
        monitor("sendkey meta_l-v", 0.9)
        time.sleep(1.0)
        command("clear", 0.6)
        command("sysinfo", 1.8)
        save(screendump("terminal"), "terminal.png")
        command("clear", 0.6)
        command("version", 1.4)
        save(screendump("shell"), "shell.png")
    finally:
        stop_vm(vm)


def main() -> int:
    require_env()
    WORK.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    subprocess.run(["bash", str(ROOT / "scripts" / "make-image.sh")], check=True)
    provision()
    capture()
    print("[shots] done")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
