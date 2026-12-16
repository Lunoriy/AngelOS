#!/usr/bin/env bash
# Take the glass screenshot set of AngelOS from real QEMU UEFI boots.
#
#   bash scripts/screenshots.sh
#
# The script boots the disk image twice with QEMU and OVMF:
#
#   1. a first-boot provisioning boot over the serial console sets the root
#      password (`angelos`) and stores it in the image's AngelData partition;
#   2. a capture boot without a serial port, so the kernel draws the glass
#      login card. The QEMU monitor sends the keys over PS/2 and dumps the
#      1280x800 GOP framebuffer with `screendump`.
#
# One PNG per screen lands in build/screenshots/:
#
#   login.png     the glass login card with username and password fields
#   desktop.png   the glass desktop after login: topbar and shell prompt
#   terminal.png  the glass terminal window with the sysinfo output
#   tiling.png    the terminal and Files windows tiled side by side
#
# Every kept frame is a raw framebuffer dump of that boot and goes through
# scripts/check-screen.py: it must not be blank, must not be one colour and
# must show the words the screen has to contain. A frame that fails the check
# fails the run, so a black frame can never be published.
#
# The capture boot waits for each frame to pass its check instead of fixed
# sleeps: the login card takes a few seconds of PBKDF2 under TCG, and the
# terminal keeps printing service log lines after login. The login card
# check is followed by a second frame 0.2 s later, so a half-faded card is
# not kept.
#
# Env:
#   ANGEL_SCREENS_OUT         output directory (default build/screenshots)
#   ANGEL_SCREENS_SKIP_BUILD  1 uses the existing build/esp
#   ANGEL_SCREENS_SKIP_IMAGE  1 uses the existing build/AngelOS-baremetal.img
#   ANGEL_SCREENS_BOOT_WAIT   seconds for boot and each screen (default 90)
#   ANGEL_SCREENS_KEEP_RAW    1 keeps the raw PPM frames
#
# Requirements: QEMU + OVMF (scripts/fetch-emulator.py installs both without
# root), Pillow, parted/dosfstools/mtools for the image, and the fonts the
# kernel embeds.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

OUT="${ANGEL_SCREENS_OUT:-$ROOT/build/screenshots}"
RAW="$OUT/raw"
LOG="$ROOT/build/screenshots-serial.log"
REPORT="$ROOT/build/screenshots-report.txt"
MON="$ROOT/build/screenshots-monitor.sock"
PROV_MON="$ROOT/build/screenshots-provision.sock"
VARS="$ROOT/build/OVMF_VARS.fd"
IMAGE="$ROOT/build/AngelOS-baremetal.img"
BOOT_WAIT="${ANGEL_SCREENS_BOOT_WAIT:-90}"

command -v python3 >/dev/null || { echo "[screens] python3 not found" >&2; exit 1; }
python3 -c 'import PIL' 2>/dev/null || { echo "[screens] Pillow not found (install python3-pil)" >&2; exit 1; }
[ -f "$ROOT/assets/font/angel-13x15.fnt" ] || { echo "[screens] the console font is missing" >&2; exit 1; }
[ -f "$ROOT/kernel/src/terminal/font8x16.rs" ] || { echo "[screens] the window font is missing" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT" "$RAW"
rm -f "$MON" "$PROV_MON" "$LOG" "$REPORT"

# The image is fresh on every default run: the first boot has to ask for the
# root password before the card exists. make-image.sh runs build.sh itself.
if [ "${ANGEL_SCREENS_SKIP_IMAGE:-0}" != "1" ]; then
    bash "$ROOT/scripts/make-image.sh" >/dev/null
elif [ "${ANGEL_SCREENS_SKIP_BUILD:-0}" != "1" ]; then
    bash "$ROOT/scripts/build.sh" >/dev/null
fi
[ -f "$ROOT/build/esp/EFI/BOOT/KERNEL.ELF" ] || { echo "[screens] build/esp has no kernel; build first" >&2; exit 1; }
[ -f "$IMAGE" ] || { echo "[screens] missing disk image: $IMAGE (run scripts/make-image.sh)" >&2; exit 1; }

echo "[screens] boot      headless QEMU, OVMF, real framebuffer frames"
set +e
python3 - "$MON" "$PROV_MON" "$RAW" "$OUT" "$LOG" "$ANGEL_QEMU" "$OVMF_CODE" \
    "$OVMF_VARS" "$VARS" "$IMAGE" "$ROOT" "$BOOT_WAIT" >"$REPORT" 2>&1 <<'PY'
import importlib.util
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import time

from PIL import Image

(
    mon_path,
    prov_mon,
    raw_dir,
    out_dir,
    log_path,
    qemu,
    ovmf_code,
    ovmf_vars_src,
    vars_fd,
    image,
    root,
    boot_wait,
) = sys.argv[1:13]
boot_wait = float(boot_wait)

raw = pathlib.Path(raw_dir)
out = pathlib.Path(out_dir)

spec = importlib.util.spec_from_file_location(
    "check_screen", pathlib.Path(root) / "scripts" / "check-screen.py"
)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)

# What each glass screen has to show: file name, checks (word, font), words
# that must be absent, and the description in the report.
SCREENS = {
    "login": {
        "checks": [("Username", "card")],
        "absent": [],
        "shows": "the glass login card",
    },
    "desktop": {
        "checks": [("root@angelos", "window")],
        "absent": [("Files", "window")],
        "shows": "the glass desktop and shell prompt after login",
    },
    "terminal": {
        "checks": [("sysinfo", "window"), ("uptime", "window")],
        "absent": [("Files", "window")],
        "shows": "the glass terminal window with the sysinfo output",
    },
    "tiling": {
        "checks": [("root@angelos", "window"), ("Files", "window")],
        "absent": [],
        "shows": "the terminal and Files windows tiled side by side",
    },
}
PUBLISH = ["login", "desktop", "terminal", "tiling"]
kept = []


def say(text):
    print("[screens] " + text, flush=True)


log_file = open(log_path, "wb")


def log_tail(lines=12):
    try:
        text = pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""
    return "\n".join(text.splitlines()[-lines:])


def wait_serial(marker, timeout, start=0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        try:
            text = pathlib.Path(log_path).read_text(errors="replace")
        except OSError:
            text = ""
        found = text.find(marker, start)
        if found >= 0:
            return found + len(marker)
        time.sleep(0.1)
    raise SystemExit(
        "[screens] FAIL    the serial console never printed %r\nserial tail:\n%s"
        % (marker, log_tail())
    )


def monitor(path, command):
    sock = None
    for _ in range(200):
        try:
            candidate = socket.socket(socket.AF_UNIX)
            candidate.settimeout(2.0)
            candidate.connect(path)
            sock = candidate
            break
        except OSError:
            time.sleep(0.05)
    if sock is None:
        raise SystemExit("the QEMU monitor socket never came up: " + path)
    answer = b""
    started = time.monotonic()
    try:
        while b"(qemu)" not in answer and time.monotonic() - started < 10:
            try:
                chunk = sock.recv(4096)
            except socket.timeout:
                continue
            if not chunk:
                break
            answer += chunk
        sock.sendall(command.encode() + b"\n")
        answer = b""
        started = time.monotonic()
        while b"(qemu)" not in answer and time.monotonic() - started < 20:
            try:
                chunk = sock.recv(4096)
            except socket.timeout:
                continue
            if not chunk:
                break
            answer += chunk
    finally:
        sock.close()
    shown = answer.decode("utf-8", "replace")
    lowered = shown.lower()
    for bad in ("error", "invalid", "not supported", "could not"):
        if bad in lowered:
            raise SystemExit("QEMU refused `%s`: %s" % (command, shown.strip()))
    if b"(qemu)" not in answer:
        raise SystemExit("the monitor did not answer `%s`: %s" % (command, shown[:200]))


def quit_vm(vm, path):
    try:
        monitor(path, "quit")
    except SystemExit:
        pass
    try:
        if vm.stdin:
            vm.stdin.close()
    except (BrokenPipeError, ValueError, OSError):
        pass
    try:
        vm.wait(timeout=15)
    except subprocess.TimeoutExpired:
        vm.kill()
        try:
            vm.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass


def dump(tag):
    path = raw / (tag + ".ppm")
    if path.exists():
        path.unlink()
    monitor(mon_path, "screendump " + str(path))
    if not path.exists() or path.stat().st_size == 0:
        raise SystemExit("QEMU answered screendump but wrote no frame: " + str(path))
    return path


def send_keys(keys, delay=0.08):
    for key in keys:
        monitor(mon_path, "sendkey " + key)
        time.sleep(delay)


def passes(path, name):
    spec = SCREENS[name]
    reason = ""
    first = True
    for word, font in spec["checks"]:
        ok, why, detail = checker.check_file(str(path), word, font)
        if not ok:
            return False, why, detail
        if first:
            reason = why
            first = False
    for word, font in spec["absent"]:
        ok, _, _ = checker.check_file(str(path), word, font)
        if ok:
            return False, "the word %r should not be on the screen" % word, ""
    return True, reason, ""


def record(name, path, reason):
    say("%-24s %s" % (name, reason))
    kept.append(name)
    return path


def wait_screen(name, timeout):
    end = time.monotonic() + timeout
    last_reason = "the frame never matched"
    last_detail = ""
    while time.monotonic() < end:
        path = dump(name)
        ok, reason, detail = passes(path, name)
        if ok:
            time.sleep(0.2)
            path = dump(name)
            ok, reason, detail = passes(path, name)
            if ok:
                return record(name, path, reason)
        last_reason = reason
        last_detail = detail
        time.sleep(0.25)
    message = "[screens] FAIL    %s: %s" % (name, last_reason)
    if last_detail:
        message += "\n" + last_detail
    raise SystemExit(message + "\nserial tail:\n" + log_tail())


def provision_image():
    """First boot over serial: set the root password and wait for the shell."""
    if os.path.exists(prov_mon):
        os.unlink(prov_mon)
    shutil.copyfile(ovmf_vars_src, vars_fd)
    command = [
        qemu,
        "-machine", "q35",
        "-m", "512M",
        "-cpu", "max",
        "-smp", "1",
        "-vga", "std",
        "-display", "none",
        "-chardev", "stdio,id=con",
        "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
        "-no-reboot",
        "-drive", "if=pflash,format=raw,readonly=on,file=" + ovmf_code,
        "-drive", "if=pflash,format=raw,file=" + vars_fd,
        "-drive", "format=raw,file=" + image,
        "-monitor", "unix:" + prov_mon + ",server=on,wait=off",
    ]
    vm = subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=log_file, stderr=subprocess.STDOUT
    )
    try:
        pos = wait_serial("New password:", boot_wait)
        vm.stdin.write(b"angelos\r")
        vm.stdin.flush()
        pos = wait_serial("Retype new password:", boot_wait, pos)
        vm.stdin.write(b"angelos\r")
        vm.stdin.flush()
        pos = wait_serial("Password set for root.", boot_wait, pos)
        pos = wait_serial("angelos login:", boot_wait, pos)
        vm.stdin.write(b"root\r")
        vm.stdin.flush()
        pos = wait_serial("Password:", boot_wait, pos)
        vm.stdin.write(b"angelos\r")
        vm.stdin.flush()
        pos = wait_serial("Welcome, root.", boot_wait, pos)
        wait_serial("[US] root@angelos:/root#", boot_wait, pos)
    except BrokenPipeError:
        raise SystemExit(
            "[screens] FAIL    QEMU closed the serial console during provisioning\n"
            "serial tail:\n" + log_tail()
        )
    finally:
        quit_vm(vm, prov_mon)


def capture():
    """Boot without serial so the glass card appears; drive it with PS/2 keys."""
    if os.path.exists(mon_path):
        os.unlink(mon_path)
    shutil.copyfile(ovmf_vars_src, vars_fd)
    command = [
        qemu,
        "-machine", "q35",
        "-m", "512M",
        "-cpu", "max",
        "-smp", "1",
        "-vga", "std",
        "-display", "none",
        "-serial", "none",
        "-no-reboot",
        "-drive", "if=pflash,format=raw,readonly=on,file=" + ovmf_code,
        "-drive", "if=pflash,format=raw,file=" + vars_fd,
        "-drive", "format=raw,file=" + image,
        "-monitor", "unix:" + mon_path + ",server=on,wait=off",
    ]
    vm = subprocess.Popen(
        command, stdin=subprocess.DEVNULL, stdout=log_file, stderr=subprocess.STDOUT
    )
    try:
        wait_screen("login", boot_wait)
        send_keys(["r", "o", "o", "t", "tab", "a", "n", "g", "e", "l", "o", "s", "ret"])
        wait_screen("tiling", boot_wait)
        # Focus the Files window and close it; the terminal then fills the
        # work area, which is the desktop screen with the prompt.
        monitor(mon_path, "sendkey alt-tab")
        time.sleep(0.5)
        monitor(mon_path, "sendkey alt-f4")
        time.sleep(0.5)
        wait_screen("desktop", boot_wait)
        send_keys(["s", "y", "s", "i", "n", "f", "o", "ret"])
        wait_screen("terminal", boot_wait)
    finally:
        quit_vm(vm, mon_path)


def main():
    try:
        provision_image()
        log_file.write(b"\n[screens] capture boot without serial\n")
        log_file.flush()
        capture()
        say("")
        for name in PUBLISH:
            if name not in kept:
                continue
            source = raw / (name + ".ppm")
            with Image.open(source) as frame:
                picture = frame.convert("RGB")
            target = out / (name + ".png")
            picture.save(target, optimize=True)
            scale = 1
            while target.stat().st_size >= 1024 * 1024 and scale < 8:
                scale += 1
                picture = picture.quantize(colors=256 - scale * 16).convert("RGB")
                picture.save(target, optimize=True)
            size = target.stat().st_size
            if size >= 1024 * 1024:
                raise SystemExit("%s is still %d bytes after scaling down" % (target, size))
            say("%-24s %-52s %8d bytes" % (name + ".png", SCREENS[name]["shows"], size))
        say("")
        say("%d screen(s) checked and written to %s" % (len(kept), out))
    finally:
        log_file.close()


main()
PY
STATUS=$?
set -e

cat "$REPORT"
if [ "$STATUS" -ne 0 ]; then
    echo "[screens] failed; serial log: $LOG" >&2
    exit "$STATUS"
fi

if [ "${ANGEL_SCREENS_KEEP_RAW:-0}" != "1" ]; then
    rm -rf "$RAW"
fi

echo "[screens] png       $OUT"
echo "[screens] serial    $LOG"
