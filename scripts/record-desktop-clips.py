#!/usr/bin/env python3
"""Record the AngelOS QEMU desktop tour as seven independent MP4 clips.

Requires QEMU/OVMF, Pillow, ffmpeg with libx264, and the tools for make image.
Run from a tree containing the shell prompt and login blur changes:
    python3 scripts/record-desktop-clips.py
The image and the demo account are disposable. --reuse-image skips make-image.sh
and starts with a copy of a freshly built, unprovisioned disk image.
"""

import argparse
from contextlib import contextmanager
from io import BytesIO
import json
import math
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
from threading import Event, Thread
import time

from PIL import Image, ImageDraw, ImageOps

ROOT = Path(__file__).resolve().parents[1]
WORK = ROOT / "build" / "desktop-clips"
SIZE = (1280, 800)
FPS = 24


class Monitor:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(8)
        for attempt in range(200):
            try:
                self.socket.connect(str(path))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if attempt == 199:
                    raise
                time.sleep(.05)
        self.stream = self.socket.makefile("rwb")
        self.stream.readline()
        self.call("qmp_capabilities")

    def call(self, command, **arguments):
        self.stream.write(json.dumps({"execute": command, "arguments": arguments}).encode() + b"\n")
        self.stream.flush()
        while True:
            reply = json.loads(self.stream.readline())
            if "event" in reply:
                continue
            if "error" in reply:
                raise RuntimeError(f"{command}: {reply['error']}")
            return reply["return"]

    def close(self):
        self.stream.close()
        self.socket.close()


class Guest:
    def __init__(self, monitor):
        self.monitor = monitor

    def key(self, *keys, pause=.12):
        self.monitor.call("send-key", keys=[{"type": "qcode", "data": key} for key in keys],
                          **{"hold-time": 35})
        time.sleep(pause)

    def text(self, text, pause=.085):
        for char in text:
            self.key({" ": "spc", "/": "slash", "-": "minus", ".": "dot"}.get(char, char),
                     pause=pause)

    def command(self, name, pause=1):
        self.text(name)
        self.key("ret", pause=pause)

    def click(self, x, y):
        self.monitor.call("input-send-event", events=[
            {"type": "abs", "data": {"axis": axis, "value": round(pos * 32767 / (size - 1))}}
            for axis, pos, size in zip(("x", "y"), (x, y), SIZE)])
        time.sleep(.22)
        for down in (True, False):
            self.monitor.call("input-send-event", events=[
                {"type": "btn", "data": {"down": down, "button": "left"}}])
            time.sleep(.12)


def run_ffmpeg(*args, **kwargs):
    return subprocess.run([os.environ.get("FFMPEG", "ffmpeg"), "-hide_banner", "-loglevel", "error",
                           "-y", *map(str, args)], check=True, **kwargs)


def make_wallpaper():
    # Rings and a few drifting points give the guest decoder easy motion to
    # follow. Put the same design in the boot BMP so the blur is visible.
    frames = []
    for number in range(36):
        phase = number / 36
        frame = Image.new("RGB", (320, 200), (15, 15, 15))
        draw = ImageDraw.Draw(frame)
        for ring in range(1, 8):
            radius = (ring + phase) * 24
            fade = max(0, min(1, (radius - 24) / 27, (192 - radius) / 30))
            shade = int(15 + 90 * fade)
            draw.ellipse((160-radius, 100-radius*.72, 160+radius, 100+radius*.72),
                         outline=(shade,)*3, width=2)
        for point in range(4):
            angle = 2 * math.pi * (phase + point / 4)
            x, y = 160 + 63 * math.cos(angle), 100 + 45 * math.sin(angle)
            draw.ellipse((x-3, y-3, x+3, y+3), fill=(185,)*3)
        if number == 0:
            frame.save(WORK / "WALL.BMP")
        frames.append(frame.tobytes())
    run_ffmpeg("-f", "rawvideo", "-pixel_format", "rgb24", "-video_size", "320x200",
               "-framerate", "12", "-i", "-", "-an", "-c:v", "libx264", "-profile:v", "baseline",
               "-pix_fmt", "yuv420p", "-g", "1", "-bf", "0", WORK / "WALL.MP4",
               input=b"".join(frames))


def firmware_env():
    settings = subprocess.check_output(
        ["bash", "-c", 'source scripts/emulator-env.sh >&2 && env -0'], cwd=ROOT)
    return dict(entry.split("=", 1) for entry in settings.decode().split("\0") if "=" in entry)


@contextmanager
def vm(name, image, env, *, provision=False):
    qmp_path = WORK / (name + ".sock")
    frames_path = qmp_path.with_suffix(".frames.sock")
    for endpoint in (qmp_path, frames_path):
        endpoint.unlink(missing_ok=True)
    vars_path = WORK / (name + ".fd")
    shutil.copyfile(env["OVMF_VARS"], vars_path)
    with (WORK / (name + ".log")).open("wb") as log:
        args = [env["ANGEL_QEMU"], "-machine", "q35", "-m", "512M", "-cpu", "max", "-smp", "2",
                "-vga", "std", "-display", "none", "-no-reboot", "-nic", "none",
                "-drive", f"if=pflash,format=raw,readonly=on,file={env['OVMF_CODE']}",
                "-drive", f"if=pflash,format=raw,file={vars_path}",
                "-drive", f"format=raw,file={image}",
                "-qmp", f"unix:{qmp_path},server=on,wait=off"]
        if provision:
            args += ["-serial", "stdio"]
        else:
            args += ["-qmp", f"unix:{frames_path},server=on,wait=off",
                     "-S", "-serial", "none", "-device", "qemu-xhci,id=xhci",
                     "-device", "usb-tablet,bus=xhci.0"]
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT,
                              env=env) as process:
            try:
                yield process, qmp_path
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)
                for endpoint in (qmp_path, frames_path):
                    endpoint.unlink(missing_ok=True)


def provision_account(image, env, password):
    log = WORK / "setup.log"
    with vm("setup", image, env, provision=True) as (process, path):
        offset = 0

        def after(marker, answer=None):
            nonlocal offset
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and process.poll() is None:
                data = log.read_bytes()
                found = data.find(marker.encode(), offset)
                if found >= 0:
                    offset = found + len(marker)
                    if answer is not None:
                        process.stdin.write((answer + "\r").encode())
                        process.stdin.flush()
                    return
                time.sleep(.08)
            raise RuntimeError(f"Setup did not reach {marker!r}; see {log}")

        after("New password: ", password)
        after("Retype new password: ", password)
        after("angelos login: ", "root")
        after("Password: ", password)
        after("root@angelos:", "useradd demo")
        after("New password: ", password)
        after("Retype new password: ", password)
        after("home-dir")
        after("root@angelos:")
        monitor = Monitor(path)
        try:
            monitor.call("quit")
            process.wait(timeout=10)
        finally:
            monitor.close()


def framebuffer(monitor, filename):
    monitor.call("screendump", filename=str(filename), format="ppm")
    ppm = filename.read_bytes()
    if ppm.startswith(b"P6\n1280 800\n255\n"):
        return ppm.split(b"\n", 3)[3]
    # The initial OVMF VGA mode can be smaller than the guest GOP mode.
    source = Image.open(BytesIO(ppm)).convert("RGB")
    source.thumbnail(SIZE, Image.Resampling.NEAREST)
    return ImageOps.pad(source, SIZE, method=Image.Resampling.NEAREST).tobytes()


@contextmanager
def capture(path, name, output):
    """Sample the framebuffer on its own QMP connection and keep wall time."""
    stop, ready = Event(), Event()
    errors = []
    raw = WORK / "frames.rgb"
    shot = WORK / "frame.ppm"

    def record():
        monitor = None
        try:
            monitor = Monitor(path.with_suffix(".frames.sock"))
            start = time.monotonic()
            count = 0
            missed = 0
            with raw.open("wb") as stream:
                while not stop.is_set():
                    frame = framebuffer(monitor, shot)
                    index = int((time.monotonic() - start) * FPS)
                    while count < index and count > 0:
                        stream.write(previous)
                        count += 1
                        missed += 1
                    stream.write(frame)
                    previous = frame
                    count += 1
                    ready.set()
                    stop.wait(max(0, start + count / FPS - time.monotonic()))
            print(f"{name}: {count} frames, {missed} repeated to keep timing", flush=True)
        except Exception as error:
            errors.append(error)
            ready.set()
        finally:
            if monitor:
                monitor.close()

    thread = Thread(target=record)
    thread.start()
    try:
        if not ready.wait(15):
            raise RuntimeError(f"{name}: framebuffer capture never started")
        if errors:
            raise errors[0]
        yield
    finally:
        stop.set()
        thread.join()
    if errors:
        raise errors[0]
    run_ffmpeg("-f", "rawvideo", "-pixel_format", "rgb24", "-video_size", "1280x800",
               "-framerate", FPS, "-i", raw, "-an", "-c:v", "libx264", "-preset", "slow",
               "-crf", "19", "-pix_fmt", "yuv420p", "-movflags", "+faststart", output / f"{name}.mp4")
    raw.unlink()


def wait_for_greeter(monitor):
    # The initial username input has a light, straight edge across the card.
    # Look for that edge across several columns in the known GOP layout.
    offset = (348 * SIZE[0] + 480) * 3
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        frame = framebuffer(monitor, WORK / "probe.ppm")
        if all(frame[offset + x * 3] >= 210 for x in range(0, 300, 30)):
            return
        time.sleep(.16)
    raise RuntimeError("Login card not detected in guest framebuffer")


def wait_for_top_bar(monitor):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        frame = framebuffer(monitor, WORK / "probe.ppm")
        if sum(frame[(y * SIZE[0] + x) * 3] > 180
               for y in range(7, 25) for x in range(1140, 1260)) > 24:
            return
        time.sleep(.2)
    raise RuntimeError("Desktop top bar not detected after login")


def confirm_motion(monitor):
    filename = WORK / "probe.ppm"
    first = framebuffer(monitor, filename)
    time.sleep(.4)
    second = framebuffer(monitor, filename)
    band = slice(220 * SIZE[0] * 3, 700 * SIZE[0] * 3, 99)
    if sum(a != b for a, b in zip(first[band], second[band])) < 300:
        raise RuntimeError("Wallpaper did not move on workspace 2")


def tour(path, password, output):
    monitor = Monitor(path)
    guest = Guest(monitor)
    try:
        with capture(path, "boot", output):
            monitor.call("cont")
            wait_for_greeter(monitor)
            time.sleep(1.2)

        with capture(path, "login", output):
            time.sleep(.45)
            guest.text("demo")
            guest.key("tab")
            guest.text(password)
            guest.key("ret", pause=.6)
            wait_for_top_bar(monitor)
            time.sleep(2)
            guest.command("video mp4 boot", pause=1.3)
            guest.key("meta_l", "2", pause=1.2)
            confirm_motion(monitor)
            time.sleep(.6)

        with capture(path, "desktop-wallpaper", output):
            time.sleep(4)

        # This build has one persistent shell terminal. Bring it into view
        # floating, and use Files to demonstrate a second tile and a close.
        guest.key("meta_l", "1")
        guest.key("meta_l", "e")
        guest.key("meta_l", "q", pause=.6)
        guest.command("clear", pause=.35)
        guest.key("meta_l", "v")
        guest.key("meta_l", "2")
        with capture(path, "terminal-open", output):
            time.sleep(.5)
            guest.key("meta_l", "1", pause=1)
            guest.command("ls")
            guest.command("git init")
            guest.command("theme")

        with capture(path, "terminal-two-tile", output):
            time.sleep(.4)
            guest.key("meta_l", "e", pause=.7)
            guest.key("alt", "tab", pause=.45)
            guest.key("meta_l", "v", pause=.85)
            guest.key("alt", "tab", pause=.45)
            guest.key("meta_l", "shift", "left", pause=1)
            guest.key("meta_l", "ctrl", "right", pause=1)

        with capture(path, "terminal-close", output):
            time.sleep(.5)
            guest.key("meta_l", "q", pause=1.1)
            guest.key("meta_l", "2", pause=1.25)

        with capture(path, "apps-tour", output):
            time.sleep(.5)
            guest.key("meta_l", "1", pause=.45)
            guest.key("meta_l", "e", pause=1.2)
            guest.key("meta_l", "q", pause=.45)
            guest.command("settings", pause=1.35)
            guest.key("ctrl", "c", pause=.45)
            guest.command("browser", pause=1.45)
            guest.key("ctrl", "w", pause=.5)
            guest.key("meta_l", "2", pause=.5)
            guest.click(1205, 15)
            time.sleep(1.3)
            guest.click(1205, 15)
            time.sleep(.8)
    finally:
        monitor.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reuse-image", action="store_true")
    parser.add_argument("--output", type=Path, default=ROOT / "docs" / "videos" / "clips")
    options = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    options.output.mkdir(parents=True, exist_ok=True)
    os.chdir(ROOT)
    tools = ROOT / "build" / "tools" / "root"
    os.environ["PATH"] = os.pathsep.join([str(tools / part) for part in ("usr/bin", "usr/sbin", "sbin")]
                                         + [os.environ["PATH"]])
    if not options.reuse_image:
        subprocess.run(["bash", "scripts/make-image.sh"], check=True)
    env = firmware_env()
    image = WORK / "tour.img"
    shutil.copyfile(ROOT / "build" / "AngelOS-baremetal.img", image)
    make_wallpaper()
    for name in ("WALL.BMP", "WALL.MP4"):
        subprocess.run(["mcopy", "-o", "-i", f"{image}@@1048576", WORK / name, f"::/{name}"], check=True)
    password = secrets.token_hex(3)
    provision_account(image, env, password)
    with vm("tour", image, env) as (_, path):
        tour(path, password, options.output)


if __name__ == "__main__":
    main()
