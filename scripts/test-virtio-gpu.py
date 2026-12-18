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

from PIL import Image


ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "build"
PROMPT = "root@angelos:/root#"


def wait_for(probe, description, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {description}")


def screenshot(socket_path, ppm):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(5)
        connection.connect(str(socket_path))
        with connection.makefile("rwb") as stream:
            json.loads(stream.readline())
            for name, args in (
                ("qmp_capabilities", {}),
                ("screendump", {"filename": str(ppm)}),
            ):
                stream.write(json.dumps({"execute": name, "arguments": args}).encode() + b"\n")
                stream.flush()
                while True:
                    reply = json.loads(stream.readline())
                    if "error" in reply:
                        raise RuntimeError(reply["error"])
                    if "return" in reply:
                        break


def run(args):
    log = BUILD / f"gpu-{args.machine}-{'gop' if args.fallback else 'virtio'}-serial.log"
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
        display = ["-vga", "std"] if args.fallback else ["-vga", "none", "-device", "virtio-gpu-pci"]
        command = [
            os.environ["ANGEL_QEMU"], "-machine", args.machine, "-m", "512M",
            "-cpu", "max", "-smp", "1", "-display", "none", *display,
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
                send("clear")
                start = len(serial())
                send("gpu")
                marker = (
                    r"\[ gpu \] scanout: firmware framebuffer" if args.fallback else
                    r"virtio-gpu modern PCI \| scanout \d+ (\d+)x(\d+) \| active \| [1-9]\d* transfers"
                )
                match = wait_for(lambda: re.search(marker, serial()[start:]), "GPU command output")
                mode = None if args.fallback else tuple(int(size) for size in match.groups())
                wait_for(lambda: PROMPT in serial()[start + match.end():], "next shell prompt")
                ppm = work / "desktop.ppm"
                screenshot(monitor, ppm)
                with Image.open(ppm) as image:
                    if mode is not None and image.size != mode:
                        raise RuntimeError(f"GPU reported {mode} but QEMU captured {image.size}")
                    if image.getcolors(maxcolors=15) is not None:
                        raise RuntimeError("QEMU returned a blank or incomplete desktop")
                    image.save(args.screenshot, optimize=True)
                print(f"PASS {args.machine}: {args.screenshot} ({log})")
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
    parser.add_argument("--fallback", action="store_true", help="boot with standard VGA and no virtio-gpu")
    parser.add_argument("--disk", type=Path, help="fresh GPT image from scripts/make-image.sh")
    parser.add_argument("--screenshot", type=Path, default=BUILD / "gpu-desktop.png")
    run(parser.parse_args())


if __name__ == "__main__":
    main()
