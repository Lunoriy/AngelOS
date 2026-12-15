#!/usr/bin/env bash
# Prove that the finished hybrid ISO boots with OVMF and no disk.
#
#   bash scripts/iso-boot-proof.sh dist/AngelOS-0.1.0-x86_64.iso
#
# Two boots of the same file:
#   cdrom      QEMU -cdrom, El Torito EFI boot image
#   usb-stick  QEMU usb-storage, GPT EFI System Partition (the dd path)
#
# Each boot completes first-run setup and login over COM1, waits for the shell
# prompt, then dumps the framebuffer and quits. A missing prompt within 90
# seconds is an error. The ISO is never modified.
#
# Output, next to the ISO in dist/:
#   serial.log                 raw serial log of the CD-ROM boot
#   serial-clean.log           serial.log without ANSI colour codes
#   shell.png                  framebuffer at the CD-ROM shell prompt
#   usb-serial.log             raw serial log of the USB-stick boot
#   usb-serial-clean.log       usb-serial.log without ANSI colour codes
#   usb-shell.png              framebuffer at the USB-stick shell prompt
#   proof.txt                  sizes, hashes, prompt times and result
#
# Requirements: QEMU with OVMF (scripts/emulator-env.sh), python3 with Pillow.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

ISO="${1:-}"
if [ -z "$ISO" ] || [ ! -f "$ISO" ]; then
    echo "usage: bash scripts/iso-boot-proof.sh <path-to-iso>" >&2
    exit 1
fi
case "$ISO" in
    /*) ;;
    *) ISO="$ROOT/$ISO" ;;
esac

python3 -c 'import PIL' 2>/dev/null || {
    echo "[iso-proof] Pillow not found (install python3-pil)" >&2
    exit 1
}

OUT="$ROOT/build/iso-proof"
DIST="$ROOT/dist"
MON="$OUT/monitor.sock"
VARS="$OUT/OVMF_VARS.fd"
BOOT_WAIT="${ANGEL_ISO_BOOT_WAIT:-90}"

mkdir -p "$OUT" "$DIST"
rm -f "$DIST/serial.log" "$DIST/serial-clean.log" \
    "$DIST/usb-serial.log" "$DIST/usb-serial-clean.log" \
    "$DIST/shell.png" "$DIST/usb-shell.png" "$DIST/proof.txt" \
    "$OUT/cdrom.txt" "$OUT/usb.txt" "$MON" \
    "$OUT/cdrom.ppm" "$OUT/usb.ppm"
cp -f "$OVMF_VARS" "$VARS"

clean_logs() {
    for base in serial usb-serial; do
        if [ -s "$DIST/$base.log" ]; then
            sed 's/\x1b\[[0-9;]*m//g' "$DIST/$base.log" | tr -d '\r' \
                >"$DIST/$base-clean.log" || true
        fi
    done
}
cleanup() {
    clean_logs
    rm -f "$MON" "$VARS" "$OUT/cdrom.ppm" "$OUT/usb.ppm"
}
trap cleanup EXIT

# Run one QEMU boot. Arguments: mode serial-path screenshot-ppm
# screenshot-png timing-file. The Python driver follows the QEMU process and
# kills it at the deadline, so a stuck boot cannot hold the runner.
run_boot() {
    local mode="$1" log="$2" ppm="$3" png="$4" timing="$5" status
    rm -f "$MON" "$log" "$ppm" "$png" "$timing"
    set +e
    python3 - "$mode" "$ISO" "$log" "$ppm" "$png" "$MON" \
        "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$BOOT_WAIT" "$timing" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

(
    mode,
    iso,
    log_path,
    ppm_path,
    png_path,
    mon_path,
    qemu,
    ovmf_code,
    vars_fd,
    boot_wait,
    timing_path,
) = sys.argv[1:12]
boot_wait = float(boot_wait)

log_file = open(log_path, "wb")
command = [
    qemu,
    "-machine", "q35",
    "-m", "2048M",
    "-cpu", "max",
    "-smp", "1",
    "-vga", "std",
    "-display", "none",
    "-nic", "none",
    "-chardev", "stdio,id=con",
    "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
    "-no-reboot",
    "-drive", "if=pflash,format=raw,readonly=on,file=" + ovmf_code,
    "-drive", "if=pflash,format=raw,file=" + vars_fd,
]
if mode == "cdrom":
    command += ["-cdrom", iso]
elif mode == "usb-stick":
    command += [
        "-drive", "if=none,id=usbstick,format=raw,readonly=on,file=" + iso,
        "-device", "ich9-usb-ehci1,id=ehci",
        "-device", "usb-storage,drive=usbstick,bus=ehci.0,removable=on,bootindex=1",
    ]
else:
    raise SystemExit("unknown boot mode: " + mode)
command += ["-monitor", "unix:" + mon_path + ",server=on,wait=off"]

vm = subprocess.Popen(
    command,
    stdin=subprocess.PIPE,
    stdout=log_file,
    stderr=subprocess.STDOUT,
)


class Monitor:
    """One QEMU monitor command per connection."""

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
            raise SystemExit("the QEMU monitor socket never came up: " + self.path)
        answer = b""
        try:
            start = time.monotonic()
            while b"(qemu)" not in answer and time.monotonic() - start < 10:
                try:
                    chunk = sock.recv(4096)
                except socket.timeout:
                    continue
                if not chunk:
                    break
                answer += chunk
            answer = b""
            sock.sendall(text.encode() + b"\n")
            start = time.monotonic()
            while b"(qemu)" not in answer and time.monotonic() - start < 15:
                try:
                    chunk = sock.recv(4096)
                except socket.timeout:
                    continue
                if not chunk:
                    break
                answer += chunk
        finally:
            sock.close()
        shown = answer.decode("utf-8", "replace").strip()
        lowered = shown.lower()
        for bad in ("error", "invalid", "not supported", "could not", "unsupported"):
            if bad in lowered:
                raise SystemExit("QEMU refused `%s`: %s" % (text, shown))
        if b"(qemu)" not in answer:
            raise SystemExit("the QEMU monitor did not answer `%s`: %s" % (text, shown[:300]))
        return shown


ansi_re = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
prompt_re = re.compile(r"root@angelos:[^ \r\n]*#")
# Same disposable VM password as scripts/login-input.sh, not a shipped default.
test_password = b"angelos\r"
login_steps = (
    ("New password: ", test_password),
    ("Retype new password: ", test_password),
    ("angelos login: ", b"root\r"),
    ("Password: ", test_password),
    ("Welcome, root.", None),
)


def serial():
    try:
        raw = pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""
    return ansi_re.sub("", raw).replace("\r", "")


def ppm_size(path):
    with open(path, "rb") as handle:
        if handle.readline().strip() != b"P6":
            raise SystemExit("screendump is not a binary PPM: " + path)
        line = handle.readline()
        while line.startswith(b"#"):
            line = handle.readline()
        width, height = map(int, line.split())
    return width, height


monitor = Monitor(mon_path)
started = time.monotonic()
marker_at = None
escape_sent = False
login_step = 0
serial_offset = 0
reason = ""
shell_at = None
prompt = ""
shot = None

try:
    while True:
        now = time.monotonic()
        if vm.poll() is not None:
            reason = "QEMU exited with status %d before the shell prompt" % vm.returncode
            break
        text = serial()
        if marker_at is None and "to shell prompt" in text:
            marker_at = now
        if (
            marker_at is not None
            and not escape_sent
            and now - marker_at >= 0.6
            and login_step == 0
            and "New password: " not in text
            and "angelos login: " not in text
        ):
            # The kernel opens the Files window before the shell. Escape closes
            # it, as a person would, and then the shell can print its prompt.
            try:
                vm.stdin.write(b"\x1b")
                vm.stdin.flush()
            except (BrokenPipeError, ValueError):
                pass
            escape_sent = True
        if marker_at is not None and login_step < len(login_steps):
            # A boot with an initialized account starts directly at login.
            if login_step == 0 and "New password: " not in text and "angelos login: " in text:
                login_step = 2
            expected, keys = login_steps[login_step]
            found = text.find(expected, serial_offset)
            if found != -1:
                # Consume the prompt so it cannot satisfy another login step.
                serial_offset = found + len(expected)
                if keys is not None:
                    vm.stdin.write(keys)
                    vm.stdin.flush()
                login_step += 1
        match = prompt_re.search(text, serial_offset)
        if match and login_step == len(login_steps):
            shell_at = now - started
            prompt = match.group(0)
            break
        if now - started > boot_wait:
            if marker_at is None:
                reason = "the serial log did not print `to shell prompt` within %.0fs" % boot_wait
            elif login_step < len(login_steps):
                expected, _ = login_steps[login_step]
                reason = "login did not reach %r within %.0fs" % (expected.strip(), boot_wait)
            else:
                reason = "the prompt root@angelos did not appear within %.0fs" % boot_wait
            break
        time.sleep(0.1)

    if not reason:
        # Let the framebuffer draw the prompt before the dump.
        time.sleep(1.0)
        monitor.run("screendump " + ppm_path)
        if not pathlib.Path(ppm_path).is_file() or pathlib.Path(ppm_path).stat().st_size == 0:
            raise SystemExit("QEMU wrote no screenshot: " + ppm_path)
        shot = ppm_size(ppm_path)
        if shot != (1280, 800):
            raise SystemExit(
                "the screenshot is %dx%d, expected 1280x800" % shot
            )
finally:
    try:
        monitor.run("quit")
    except SystemExit:
        pass
    try:
        vm.stdin.close()
    except (BrokenPipeError, ValueError):
        pass
    try:
        vm.wait(timeout=20)
    except subprocess.TimeoutExpired:
        vm.kill()
        vm.wait(timeout=10)
    log_file.close()

if reason:
    tail = "\n".join(serial().splitlines()[-12:])
    raise SystemExit(reason + "; serial log tail:\n" + tail)
if shell_at is None or shot is None:
    raise SystemExit("the boot did not produce a prompt and a screenshot")
if shot[0] <= 0 or shot[1] <= 0:
    raise SystemExit("the screenshot has an empty size")

pathlib.Path(timing_path).write_text(
    "mode=%s\n"
    "boot_seconds=%.2f\n"
    "prompt=%s\n"
    "screenshot=%s\n"
    "width=%d\n"
    "height=%d\n"
    % (mode, shell_at, prompt, pathlib.Path(png_path).name, shot[0], shot[1])
)
print("[iso-proof] %s shell prompt at %.2fs, screenshot %dx%d" % (mode, shell_at, shot[0], shot[1]))
PY
    status=$?
    set -e
    if [ "$status" -ne 0 ]; then
        if [ -s "$log" ]; then
            echo "[iso-proof] $mode failed; serial log tail:" >&2
            tail -n 20 "$log" >&2 || true
        fi
        return "$status"
    fi
    python3 - "$ppm" "$png" <<'PY'
import sys
from PIL import Image

source, target = sys.argv[1], sys.argv[2]
with Image.open(source) as image:
    image.convert("RGB").save(target, optimize=True)
PY
    cat "$timing"
}

run_boot cdrom "$DIST/serial.log" "$OUT/cdrom.ppm" "$DIST/shell.png" "$OUT/cdrom.txt"
run_boot usb-stick "$DIST/usb-serial.log" "$OUT/usb.ppm" "$DIST/usb-shell.png" "$OUT/usb.txt"

# Generate the clean logs before proof.txt and the final status line.
clean_logs

HASH="$(sha256sum "$ISO" | awk '{print $1}')"
BYTES="$(stat -c%s "$ISO")"
COMMIT="${GITHUB_SHA:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)}"
{
    echo "AngelOS ISO boot proof"
    echo "date       $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "commit     $COMMIT"
    echo "iso        ${ISO#"$ROOT"/}"
    echo "bytes      $BYTES"
    echo "sha256     $HASH"
    echo "firmware   $OVMF_CODE"
    echo "qemu       $ANGEL_QEMU"
    echo "signed     no: no release signing key is available to this workflow"
    echo
    echo "[cdrom: QEMU -cdrom, no disk]"
    cat "$OUT/cdrom.txt"
    echo
    echo "[usb-stick: same ISO as USB storage, no disk]"
    cat "$OUT/usb.txt"
    echo
    echo "result     PASS"
} >"$DIST/proof.txt"

cat "$DIST/proof.txt"
echo "[iso-proof] logs and screenshot are in $DIST"
