#!/usr/bin/env bash
# Capture real framebuffer screenshots of a running AngelOS! in QEMU.
#
#   scripts/screenshot.sh
#
# Boots the kernel headless (no window), drives a few shell commands over the
# serial console and dumps the GOP framebuffer with the QEMU monitor
# `screendump` command. Output: docs/images/screenshot-*.png
#
# Each session is bounded: it stops after about 30 seconds. Requirements: QEMU
# + OVMF (scripts/fetch-emulator.py installs both without root) and Pillow for
# the PPM -> PNG step.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

OUT="$ROOT/docs/images"
RAW="$ROOT/build/screenshots"
MON="$ROOT/build/qemu-monitor.sock"
LOG="$ROOT/build/screenshot-serial.log"
mkdir -p "$OUT" "$RAW"

bash "$ROOT/scripts/build.sh" >/dev/null

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"

# The driver sends keystrokes to QEMU stdin, asks the monitor for a framebuffer
# dump at the marked moments, and quits the VM when the session is done.
driver() {
    local session="$1"
    python3 - "$MON" "$RAW" "$session" <<'PY'
import socket, sys, time

monitor_path, outdir, session = sys.argv[1], sys.argv[2], sys.argv[3]

SESSIONS = {
    "shell": [
        ("wait", 20), ("cmd", "clear"), ("wait", 1), ("cmd", "version"),
        ("wait", 1), ("shot", "screenshot-shell"), ("cmd", "sysinfo"),
        ("wait", 2), ("shot", "screenshot-sysinfo"),
    ],
    "vfs": [
        ("wait", 20), ("cmd", "clear"), ("wait", 1), ("cmd", "vfs test"),
        ("wait", 2), ("cmd", "vfs format"), ("wait", 1),
        ("cmd", "write /readme.txt built on AngelFS files up to 256 KiB"), ("wait", 1),
        ("cmd", "cat /readme.txt"), ("wait", 1), ("cmd", "ls /"),
        ("wait", 2), ("shot", "screenshot-angelfs"),
    ],
    "tests": [
        ("wait", 20), ("cmd", "clear"), ("wait", 1), ("cmd", "vfs test"),
        ("wait", 2), ("cmd", "heap test"), ("wait", 2), ("cmd", "vm test"),
        ("wait", 2), ("cmd", "mem test 8"), ("wait", 2),
        ("shot", "screenshot-tests"),
    ],
    "ush": [
        ("wait", 20), ("cmd", "clear"), ("wait", 1), ("cmd", "user run ush"),
        ("wait", 3), ("cmd", "hello"), ("wait", 2), ("cmd", "info"),
        ("wait", 2), ("shot", "screenshot-ush"),
    ],
}

# The image is fresh on every run, so each session starts with the one-time
# root password screen and then the login. `angelos` is the test password from
# scripts/login-input.sh, not a shipped default.
LOGIN = [("cmd", "angelos"), ("wait", 2), ("cmd", "angelos"), ("wait", 2),
         ("cmd", "root"), ("wait", 1), ("cmd", "angelos"), ("wait", 3)]
for name in list(SESSIONS):
    SESSIONS[name] = SESSIONS[name][:1] + LOGIN + SESSIONS[name][1:]


def monitor(command):
    for _ in range(50):
        try:
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(2)
            sock.connect(monitor_path)
            try:
                sock.recv(4096)
            except OSError:
                pass
            sock.sendall(command.encode() + b"\n")
            time.sleep(0.4)
            sock.close()
            return
        except OSError:
            time.sleep(0.1)
    raise SystemExit("monitor socket unavailable: " + monitor_path)


for action, value in SESSIONS[session]:
    if action == "wait":
        time.sleep(value)
    elif action == "cmd":
        sys.stdout.write(value + "\r")
        sys.stdout.flush()
    elif action == "shot":
        monitor("screendump %s/%s.ppm" % (outdir, value))
monitor("quit")
PY
}

for session in shell vfs tests ush; do
    rm -f "$MON"
    echo "[shot ] session $session"
    driver "$session" | timeout 70 "$ANGEL_QEMU" \
        -machine q35 \
        -m 512M \
        -cpu max \
        -smp 1 \
        -vga std \
        -display none \
        -chardev stdio,id=con \
        -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
        -no-reboot \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$VARS" \
        -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
        -monitor unix:"$MON",server=on,wait=off \
        >"$LOG" 2>&1 || true
done

python3 - "$RAW" "$OUT" <<'PY'
import pathlib, sys
from PIL import Image

raw, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
for ppm in sorted(raw.glob("*.ppm")):
    image = Image.open(ppm).convert("RGB")
    target = out / (ppm.stem + ".png")
    image.save(target, optimize=True)
    print("[shot ]", target.relative_to(out.parent.parent), image.size)
    # The hero image: the boot banner without the log text below it.
    if ppm.stem == "screenshot-shell":
        hero = image.crop((0, 0, image.width, int(image.height * 0.58)))
        hero.save(out / "banner.png", optimize=True)
        print("[shot ]", (out / "banner.png").relative_to(out.parent.parent), hero.size)
PY

echo "[shot ] done; serial log: $LOG"
