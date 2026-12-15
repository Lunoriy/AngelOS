#!/usr/bin/env bash
# Boot AngelOS! under OVMF/QEMU and prove the live window layer.
#
#   timeout 180 bash scripts/windows-proof.sh
#
# Drives the real PS/2 keyboard and mouse through the QEMU monitor:
#   1. close the Files window with Escape over the serial console
#   2. open three windows with the test hooks Alt+1, Alt+2, Alt+3
#   3. press Alt+Tab twice
#   4. click the close box of the middle window
# A screendump is taken after each state, the title bar pixels are read back
# from the PPM (the framebuffer) and checked, and the serial log records the
# colours the kernel itself read back from the GOP surface.
#
# Every QEMU run is bounded by the Python driver deadline (90 s) and by the
# caller's timeout. Output: build/windows-proof/
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

python3 -c 'import PIL' 2>/dev/null || {
    echo "[win-proof] Pillow not found (python3-pil)" >&2
    exit 1
}

OUT="$ROOT/build/windows-proof"
MON="$OUT/monitor.sock"
VARS="$OUT/OVMF_VARS.fd"
LOG="$OUT/serial.log"
mkdir -p "$OUT"
rm -f "$MON" "$VARS" "$LOG" "$OUT"/*.ppm "$OUT"/*.png "$OUT"/state-*.txt
cp -f "$OVMF_VARS" "$VARS"

python3 - "$ROOT" "$OUT" "$MON" "$VARS" "$LOG" "$ANGEL_QEMU" "$OVMF_CODE" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

root, out, mon_path, vars_fd, log_path, qemu, ovmf_code = sys.argv[1:8]
out = pathlib.Path(out)
log_path = pathlib.Path(log_path)
wait_budget = 90.0

log_file = open(log_path, "wb")
command = [
    qemu,
    "-machine", "q35",
    "-m", "512M",
    "-cpu", "max",
    "-smp", "1",
    "-vga", "std",
    "-display", "none",
    "-chardev", "stdio,id=con,mux=off",
    "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
    "-no-reboot",
    "-drive", "if=pflash,format=raw,readonly=on,file=" + ovmf_code,
    "-drive", "if=pflash,format=raw,file=" + vars_fd,
    "-drive", "format=raw,file=fat:rw:" + root + "/build/esp",
    "-monitor", "unix:" + mon_path + ",server=on,wait=off",
]
vm = subprocess.Popen(
    command,
    stdin=subprocess.PIPE,
    stdout=log_file,
    stderr=subprocess.STDOUT,
)

ansi_re = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")


def serial_text():
    try:
        raw = log_path.read_text(errors="replace")
    except OSError:
        return ""
    return ansi_re.sub("", raw).replace("\r", "")


class Monitor:
    def __init__(self, path):
        self.path = path

    def _connect(self, deadline):
        while True:
            try:
                sock = socket.socket(socket.AF_UNIX)
                sock.settimeout(1.0)
                sock.connect(self.path)
                return sock
            except OSError:
                if time.monotonic() > deadline:
                    return None
                time.sleep(0.05)

    def run(self, text):
        deadline = time.monotonic() + 10
        sock = self._connect(deadline)
        if sock is None:
            raise SystemExit("monitor socket did not come up")
        answer = b""
        try:
            sock.settimeout(0.5)
            time.sleep(0.05)
            try:
                sock.recv(4096)
            except OSError:
                pass
            sock.sendall(text.encode() + b"\n")
            start = time.monotonic()
            while b"(qemu)" not in answer and time.monotonic() - start < 8:
                try:
                    chunk = sock.recv(4096)
                except socket.timeout:
                    continue
                if not chunk:
                    break
                answer += chunk
        finally:
            sock.close()
        if b"(qemu)" not in answer:
            raise SystemExit("monitor did not answer `%s`: %s" % (text, answer[:200]))
        return answer.decode("utf-8", "replace")


monitor = Monitor(mon_path)
started = time.monotonic()


def wait_for(patterns, label, budget=wait_budget):
    deadline = min(started + budget, time.monotonic() + 45)
    while time.monotonic() < deadline:
        if vm.poll() is not None:
            raise SystemExit("QEMU exited with %d while waiting for %s" % (vm.returncode, label))
        text = serial_text()
        for pattern in patterns:
            if pattern in text:
                return text
        time.sleep(0.1)
    tail = "\n".join(serial_text().splitlines()[-15:])
    raise SystemExit("timeout waiting for %s; serial tail:\n%s" % (label, tail))


def shot(name):
    path = out / (name + ".ppm")
    monitor.run("screendump " + str(path))
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if path.is_file() and path.stat().st_size > 0:
            break
        time.sleep(0.05)
    if not path.is_file() or path.stat().st_size == 0:
        raise SystemExit("screendump wrote no file: " + str(path))
    return path


try:
    wait_for(["to shell prompt"], "the boot shell marker", budget=75)
    # The Files window waits for a key; Escape closes it as a person would.
    time.sleep(0.4)
    vm.stdin.write(b"\x1b")
    vm.stdin.flush()
    wait_for(["angelos login: ", "New password: ", "Password: "], "the login prompt", budget=45)
    time.sleep(0.4)

    # Open three cascaded windows with the test hooks Alt+1, Alt+2, Alt+3.
    for key in ("alt-1", "alt-2", "alt-3"):
        monitor.run("sendkey " + key)
        time.sleep(0.6)
    time.sleep(0.5)
    shot("state-1-open-three")

    # First Alt+Tab wraps from Window 3 to Window 1.
    monitor.run("sendkey alt-tab")
    time.sleep(0.6)
    shot("state-2-alt-tab-1")

    # Second Alt+Tab moves from Window 1 to Window 2 (the middle window).
    monitor.run("sendkey alt-tab")
    time.sleep(0.6)
    shot("state-3-alt-tab-2")

    # Click Window 2's close box. Cursor starts at 634,391; the box centre is
    # 710,184 on the 1280x800 frame: dx +76, dy -207.
    monitor.run("mouse_move 76 -207")
    time.sleep(0.4)
    monitor.run("mouse_button 1")
    time.sleep(0.25)
    monitor.run("mouse_button 0")
    time.sleep(0.8)
    shot("state-4-close-middle")
finally:
    try:
        monitor.run("quit")
    except (SystemExit, OSError):
        pass
    try:
        vm.stdin.close()
    except (OSError, ValueError):
        pass
    try:
        vm.wait(timeout=10)
    except subprocess.TimeoutExpired:
        vm.kill()
        vm.wait(timeout=5)
    log_file.close()

# Check the framebuffer pixels of every state and convert to PNG.
from PIL import Image

PROBES = {
    "Window 1": (654, 140),
    "Window 2": (698, 184),
    "Window 3": (742, 228),
}
ACCENT = (0xFF, 0xC1, 0x4D)
GREY = (0x4A, 0x50, 0x5A)
BACKGROUND = (0x10, 0x14, 0x18)
STATES = [
    ("state-1-open-three", "Window 3", {"Window 1": GREY, "Window 2": GREY, "Window 3": ACCENT}),
    ("state-2-alt-tab-1", "Window 1", {"Window 1": ACCENT, "Window 2": GREY, "Window 3": GREY}),
    ("state-3-alt-tab-2", "Window 2", {"Window 1": GREY, "Window 2": ACCENT, "Window 3": GREY}),
    ("state-4-close-middle", "Window 3", {"Window 1": GREY, "Window 2": BACKGROUND, "Window 3": ACCENT}),
]
for name, active, expected in STATES:
    ppm = out / (name + ".ppm")
    with Image.open(ppm) as image:
        rgb = image.convert("RGB")
        lines = ["%s active=%s" % (name, active)]
        for label, (x, y) in PROBES.items():
            got = rgb.getpixel((x, y))
            want = expected[label]
            lines.append("%s @%d,%d = #%02X%02X%02X (want #%02X%02X%02X) %s"
                         % (label, x, y, got[0], got[1], got[2], want[0], want[1], want[2],
                            "PASS" if got == want else "FAIL"))
            if got != want:
                raise SystemExit("pixel mismatch in %s: %s" % (name, "\n".join(lines)))
        (out / (name + ".txt")).write_text("\n".join(lines) + "\n")
        rgb.save(out / (name + ".png"), optimize=True)
        print("[win-proof] %s: %s" % (name, "; ".join(lines[1:])))

serial = serial_text()
must = [
    "[gfx] windows    open | active 'Window 1'",
    "[gfx] windows    open | active 'Window 3'",
    "Window 3 @742,228 title #FFC14D (active)",
    "alt+tab | active 'Window 1'",
    "Window 1 @654,140 title #FFC14D (active)",
    "alt+tab | active 'Window 2'",
    "Window 2 @698,184 title #FFC14D (active)",
    "click 710,184 -> close #2 | active 'Window 3'",
]
missing = [entry for entry in must if entry not in serial]
if missing:
    tail = "\n".join(serial.splitlines()[-25:])
    raise SystemExit("serial log is missing:\n  " + "\n  ".join(missing) + "\nserial tail:\n" + tail)
print("[win-proof] serial log lines present: %d required markers" % len(must))
print("[win-proof] PASS")
PY
