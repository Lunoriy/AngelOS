#!/usr/bin/env python3
"""Boot OVMF, log in over serial, and capture the desktop from QEMU."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile
import time

from PIL import Image, ImageGrab


ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "build"
PROMPT = "root@angelos:~#"


def wait_for(probe, description, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {description}")


def qmp(socket_path, name, args):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(5)
        connection.connect(str(socket_path))
        with connection.makefile("rwb") as stream:
            json.loads(stream.readline())
            for command, params in (("qmp_capabilities", {}), (name, args)):
                stream.write(json.dumps({"execute": command, "arguments": params}).encode() + b"\n")
                stream.flush()
                while True:
                    reply = json.loads(stream.readline())
                    if "error" in reply:
                        raise RuntimeError(reply["error"])
                    if "return" in reply:
                        break
            return reply["return"]


def capture(monitor, work, virgl):
    if virgl:
        # QEMU 7.2 screendump has no surface for an OpenGL scanout. Capture
        # the fullscreen SDL window from the X11 display instead.
        return ImageGrab.grab(xdisplay=os.environ["DISPLAY"])
    ppm = work / "desktop.ppm"
    qmp(monitor, "screendump", {"filename": str(ppm)})
    return Image.open(ppm)


def run(args):
    backend = "virgl" if args.virgl else "gop" if args.fallback else "virtio"
    log = BUILD / f"gpu-{args.machine}-{backend}-serial.log"
    with tempfile.TemporaryDirectory(prefix="gpu-", dir=BUILD) as directory:
        work = Path(directory)
        vars_file = work / "vars.fd"
        shutil.copyfile(os.environ["OVMF_VARS"], vars_file)
        if args.disk:
            disk = work / "disk.img"
            shutil.copyfile(args.disk, disk)
            drive = str(disk)
        else:
            esp = work / "esp"
            shutil.copytree(BUILD / "esp", esp)
            drive = f"fat:rw:{esp}"
        monitor = work / "qmp"
        if args.virgl:
            device = f"virtio-gpu-gl-pci,xres={args.width},yres={args.height}"
            display = ["-display", "sdl,gl=on", "-vga", "none", "-device", device]
        elif args.fallback:
            display = ["-display", "none", "-vga", "std"]
        else:
            display = ["-display", "none", "-vga", "none", "-device", "virtio-gpu-pci"]
        command = [
            os.environ["ANGEL_QEMU"], "-machine", args.machine, "-m", "512M",
            "-cpu", "max", "-smp", "1", *display,
            "-monitor", "none", "-serial", "stdio", "-no-reboot",
            "-drive", f"if=pflash,format=raw,readonly=on,file={os.environ['OVMF_CODE']}",
            "-drive", f"if=pflash,format=raw,file={vars_file}",
            "-drive", f"format=raw,file={drive}",
            "-qmp", f"unix:{monitor},server=on,wait=off",
        ]
        with log.open("wb") as output, subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=output, stderr=subprocess.STDOUT
        ) as vm:
            def serial():
                if vm.poll() is not None:
                    raise RuntimeError(f"QEMU exited {vm.returncode}; see {log}")
                text = log.read_text(errors="replace")
                if "[fault] exception" in text:
                    raise RuntimeError(f"kernel fault; see {log}")
                return re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", text).replace("\r", "")

            def send(text):
                vm.stdin.write((text + "\r").encode())
                vm.stdin.flush()

            try:
                # Consume each marker from the last match so a fast guest
                # response cannot arrive before we start watching for it.
                start = 0
                for prompt, answer in [
                    ("New password:", "angelos"), ("Retype new password:", "angelos"),
                    ("angelos login:", "root"), ("Password:", "angelos"),
                ]:
                    index = wait_for(lambda: serial().find(prompt, start) + 1, prompt)
                    start = index - 1 + len(prompt)
                    send(answer)
                wait_for(lambda: PROMPT in serial()[start:], "desktop shell")
                # The supervisor draws terminal output while a user page
                # table is active. Wait for it before checking scanout.
                wait_for(lambda: "[init] status" in serial(), "supervisor output")
                def gpu_info():
                    start = len(serial())
                    send("gpu")
                    marker = (
                        r"\[ gpu \] scanout: firmware framebuffer" if args.fallback else
                        r"virtio-gpu modern PCI \| scanout \d+ (\d+)x(\d+) \| active \| [1-9]\d* transfers"
                    )
                    match = wait_for(lambda: re.search(marker, serial()[start:]), "GPU command output")
                    wait_for(lambda: PROMPT in serial()[start + match.end():], "next shell prompt")
                    mode = None if args.fallback else tuple(int(size) for size in match.groups())
                    return mode, serial()[start:]

                def hmp(command):
                    return qmp(monitor, "human-monitor-command", {"command-line": command})

                send("clear")
                mode, report = gpu_info()
                if args.virgl:
                    scene = r"VirGL compositing active \| ([1-9]\d*) frames"
                    before = re.search(scene, report)
                    if not before or "RGB reference match" not in report:
                        raise RuntimeError("VirGL compositing or its CPU reference check did not pass")
                    hmp("sendkey meta_l-pgdn")
                    time.sleep(0.6)
                    hmp("sendkey meta_l-pgup")
                    time.sleep(0.6)
                    send("clear")
                    mode, report = gpu_info()
                    after = re.search(scene, report)
                    if not after or int(after[1]) <= int(before[1]):
                        raise RuntimeError("VirGL did not present another desktop frame")
                if not args.fallback:
                    cursor = r"cursor plane active \| (\d+) updates"
                    before = re.search(cursor, report)
                    if not before:
                        raise RuntimeError("virtio cursor plane did not start")
                    hmp("mouse_move 35 22")
                    time.sleep(0.3)
                    mode, report = gpu_info()
                    after = re.search(cursor, report)
                    if not after or int(after[1]) <= int(before[1]):
                        raise RuntimeError("pointer movement did not update the cursor plane")
                if args.panel_screenshot:
                    hmp("mouse_move 10000 -10000")
                    time.sleep(0.2)
                    hmp(f"mouse_move -{args.width - 100} 17")
                    time.sleep(0.3)
                    hmp("mouse_button 1")
                    time.sleep(0.1)
                    hmp("mouse_button 0")
                    time.sleep(0.6)
                    with capture(monitor, work, args.virgl) as panel:
                        panel.save(args.panel_screenshot, optimize=True)
                    hmp("mouse_button 1")
                    time.sleep(0.1)
                    hmp("mouse_button 0")
                    time.sleep(0.4)
                if args.clear_shot:
                    send("clear")
                    time.sleep(0.4)
                with capture(monitor, work, args.virgl) as image:
                    if mode is not None and image.size != mode:
                        raise RuntimeError(f"GPU reported {mode} but QEMU captured {image.size}")
                    if image.getcolors(maxcolors=15) is not None:
                        raise RuntimeError("QEMU returned a blank or incomplete desktop")
                    image.save(args.screenshot, optimize=True)
                print(f"PASS {args.machine} {backend}: {args.screenshot} ({log})")
            finally:
                if vm.poll() is None:
                    vm.terminate()
                    try:
                        vm.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        vm.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--machine", default="q35", choices=["q35", "pc"])
    backends = parser.add_mutually_exclusive_group()
    backends.add_argument("--fallback", action="store_true", help="boot with standard VGA and no virtio-gpu")
    backends.add_argument("--virgl", action="store_true", help="use virtio-gpu-gl-pci on a dedicated X11 display")
    parser.add_argument("--disk", type=Path, help="fresh GPT image from scripts/make-image.sh")
    parser.add_argument("--width", type=int, default=1280, help="VirGL display width")
    parser.add_argument("--height", type=int, default=800, help="VirGL display height")
    parser.add_argument("--panel-screenshot", type=Path, help="also save the open quick settings dropdown")
    parser.add_argument("--clear-shot", action="store_true", help="clear the terminal before the desktop capture")
    parser.add_argument("--screenshot", type=Path, default=BUILD / "gpu-desktop.png")
    run(parser.parse_args())


if __name__ == "__main__":
    main()
