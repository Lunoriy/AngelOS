#!/usr/bin/env bash
# Prove the hybrid ISO keeps files on a USB stick and refuses writes on a CD.
#
#   bash scripts/iso-boot-proof.sh dist/AngelOS-0.1.0-x86_64.iso
#
# Three headless QEMU + OVMF boots:
#   1. cdrom       boot the ISO as a CD-ROM, reach the shell, try to write to
#                  /mnt and require the read-only refusal
#   2. usb-write   dd the ISO to a writable image, boot it through EHCI as a USB
#                  stick, write a file to the AngelFS volume and shut down
#   3. usb-verify  boot the same USB image again, read the file back, remove it
#                  and show the free blocks are restored
#
# Every boot waits for the prompt root@angelos in the COM1 serial log and is
# killed when it does not appear within 90 seconds. Each run records the time
# from QEMU start to the prompt as boot_seconds. Screenshots are 1280x800.
# The ISO itself is never modified; the USB copy lives in build/iso-proof and
# is removed when the proof ends.
#
# Output, next to the ISO in dist/:
#   serial.log, serial-clean.log                         CD-ROM run
#   shell.png                                            CD-ROM shell screenshot
#   usb-serial.log, usb-serial-clean.log                 USB write run
#   usb-shell.png                                        USB write screenshot
#   usb-reboot-serial.log, usb-reboot-serial-clean.log   USB verify run
#   usb-reboot-shell.png                                 USB verify screenshot
#   proof.txt                                            sizes, hashes, timings, result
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
USB_IMG="$OUT/usb.img"
BOOT_WAIT="${ANGEL_ISO_BOOT_WAIT:-90}"

mkdir -p "$OUT" "$DIST"
rm -f "$DIST/serial.log" "$DIST/serial-clean.log" \
    "$DIST/usb-serial.log" "$DIST/usb-serial-clean.log" \
    "$DIST/usb-reboot-serial.log" "$DIST/usb-reboot-serial-clean.log" \
    "$DIST/shell.png" "$DIST/usb-shell.png" "$DIST/usb-reboot-shell.png" \
    "$DIST/proof.txt" \
    "$OUT/cdrom.txt" "$OUT/usb-write.txt" "$OUT/usb-verify.txt" \
    "$OUT/cdrom.ppm" "$OUT/usb-write.ppm" "$OUT/usb-verify.ppm" \
    "$USB_IMG" "$MON"

clean_logs() {
    for base in serial usb-serial usb-reboot-serial; do
        if [ -s "$DIST/$base.log" ]; then
            sed 's/\x1b\[[0-9;?]*[ -\/]*[@-~]//g' "$DIST/$base.log" | tr -d '\r' \
                >"$DIST/$base-clean.log" || true
        fi
    done
}
cleanup() {
    clean_logs
    rm -f "$MON" "$VARS" "$USB_IMG" \
        "$OUT/cdrom.ppm" "$OUT/usb-write.ppm" "$OUT/usb-verify.ppm"
}
trap cleanup EXIT

# Run one QEMU boot. Arguments: mode serial-path screenshot-ppm screenshot-png
# timing-file. The Python driver owns the QEMU process and kills it at the
# deadline, so a stuck boot cannot hold the runner.
run_boot() {
    local mode="$1" log="$2" ppm="$3" png="$4" timing="$5" status
    rm -f "$MON" "$log" "$ppm" "$png" "$timing"
    cp -f "$OVMF_VARS" "$VARS"
    set +e
    python3 - "$mode" "$ISO" "$USB_IMG" "$log" "$ppm" "$png" "$MON" \
        "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$BOOT_WAIT" "$timing" \
        "$OUT/usb-write.txt" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

(
    mode,
    iso,
    usb_img,
    log_path,
    ppm_path,
    png_path,
    mon_path,
    qemu,
    ovmf_code,
    vars_fd,
    boot_wait,
    timing_path,
    write_timing_path,
) = sys.argv[1:14]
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
else:
    command += [
        "-drive", "if=none,id=usbstick,format=raw,file=" + usb_img,
        "-device", "ich9-usb-ehci1,id=ehci",
        "-device", "usb-storage,drive=usbstick,bus=ehci.0,removable=on,bootindex=1",
    ]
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
marker_seen = False
next_escape = None
escape_count = 0
login_stage = "boot"
scan = 0
reason = ""
shell_at = None
prompt = ""
shot = None
extras = {}


def write_keys(data):
    try:
        vm.stdin.write(data)
        vm.stdin.flush()
    except (BrokenPipeError, ValueError):
        pass


def wait_for(pattern, timeout, what):
    """Wait for a regex in serial output written after the current scan point."""
    global scan
    mark = scan
    deadline = time.monotonic() + timeout
    compiled = re.compile(pattern)
    while time.monotonic() < deadline:
        if vm.poll() is not None:
            raise SystemExit(
                "QEMU exited with status %d while waiting for %s" % (vm.returncode, what)
            )
        text = serial()
        match = compiled.search(text, mark)
        if match:
            scan = match.end()
            return match
        time.sleep(0.05)
    tail = "\n".join(serial().splitlines()[-15:])
    raise SystemExit("timed out waiting for %s; serial log tail:\n%s" % (what, tail))


def command(text, pattern, timeout, what):
    global scan
    scan = len(serial())
    write_keys(text.encode() + b"\r")
    return wait_for(pattern, timeout, what)


def free_blocks(after_sending):
    match = after_sending
    return int(match.group(1))


overall_deadline = started + boot_wait + 90

try:
    while True:
        now = time.monotonic()
        if now > overall_deadline:
            reason = "the proof run exceeded its deadline"
            break
        if vm.poll() is not None:
            reason = "QEMU exited with status %d before the shell prompt" % vm.returncode
            break
        text = serial()
        if not marker_seen and "to shell prompt" in text:
            marker_seen = True
            next_escape = now + 0.6
        if marker_seen and escape_count < 6 and next_escape is not None and now >= next_escape:
            if "New password:" not in text and "angelos login:" not in text:
                write_keys(b"\x1b")
                escape_count += 1
                next_escape = now + 0.4
            else:
                next_escape = None
        if login_stage == "boot":
            if "New password: " in text:
                write_keys(b"angelos\r")
                login_stage = "retype"
                scan = len(text)
            elif "angelos login: " in text:
                write_keys(b"root\r")
                login_stage = "password"
                scan = len(text)
        elif login_stage == "retype":
            if "Retype new password: " in text[scan:]:
                scan = len(text)
                write_keys(b"angelos\r")
                login_stage = "login"
        elif login_stage == "login":
            if "angelos login: " in text[scan:]:
                scan = len(text)
                write_keys(b"root\r")
                login_stage = "password"
        elif login_stage == "password":
            if "Password: " in text[scan:]:
                scan = len(text)
                write_keys(b"angelos\r")
                login_stage = "welcome"
        elif login_stage == "welcome":
            if "Welcome, root." in text[scan:]:
                scan = len(text)
                login_stage = "prompt"
        match = prompt_re.search(text)
        if match and login_stage in ("prompt", "boot", "login") and marker_seen:
            # A prompt only appears after login; require Welcome or a fresh prompt.
            # Some fast boots show the login screen before the Files-window
            # Escape keys are sent, so do not require an Escape count here.
            if "Welcome, root." in text or "angelos login: " not in text:
                shell_at = time.monotonic() - started
                prompt = match.group(0)
                break
        if time.monotonic() - started > boot_wait:
            reason = "the prompt root@angelos did not appear within %.0fs" % boot_wait
            break
        time.sleep(0.05)

    if not reason:
        time.sleep(0.8)
        monitor.run("screendump " + ppm_path)
        if not pathlib.Path(ppm_path).is_file() or pathlib.Path(ppm_path).stat().st_size == 0:
            raise SystemExit("QEMU wrote no screenshot: " + ppm_path)
        shot = ppm_size(ppm_path)
        if shot != (1280, 800):
            raise SystemExit(
                "the screenshot is %dx%d, expected 1280x800" % shot
            )

        if mode == "cdrom":
            ms = command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 20, "AngelFS mount on CD-ROM")
            extras["mount"] = "PASS"
            command(
                "write /mnt/cd-probe.txt should not persist",
                r"\[vfs\] error\s+write /mnt/cd-probe\.txt: read-only media \(CD-ROM\)",
                20,
                "read-only write refusal on CD-ROM",
            )
            extras["write_refused"] = "PASS"
            text = serial()
            if "read-only media (CD-ROM) | writes refused" not in text:
                raise SystemExit("the CD-ROM boot log did not mark AngelData read-only")
            extras["store_read_only"] = "PASS"
        elif mode == "usb-write":
            command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 20, "AngelFS mount on USB")
            extras["mount"] = "PASS"
            info = command("angelfs info", r"free blocks (\d+)", 20, "AngelFS free blocks before write")
            before = free_blocks(info)
            extras["free_before"] = str(before)
            command(
                "write /mnt/iso-persist.txt keep me across reboot",
                r"\[vfs\] write\s+/mnt/iso-persist\.txt \(",
                20,
                "write /mnt/iso-persist.txt",
            )
            extras["write"] = "PASS"
            command(
                "cat /mnt/iso-persist.txt",
                r"keep me across reboot",
                20,
                "read back /mnt/iso-persist.txt",
            )
            extras["read_back"] = "PASS"
            info = command("angelfs info", r"free blocks (\d+)", 20, "AngelFS free blocks after write")
            after = free_blocks(info)
            extras["free_after_write"] = str(after)
            if after >= before:
                raise SystemExit("writing a file did not reduce the free blocks (%d -> %d)" % (before, after))
        elif mode == "usb-verify":
            command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 20, "AngelFS mount after reboot")
            extras["mount"] = "PASS"
            info = command("angelfs info", r"free blocks (\d+)", 20, "AngelFS free blocks before delete")
            before_delete = free_blocks(info)
            extras["free_before_delete"] = str(before_delete)
            command(
                "cat /mnt/iso-persist.txt",
                r"keep me across reboot",
                20,
                "persisted file content after reboot",
            )
            extras["persisted"] = "PASS"
            command(
                "rm /mnt/iso-persist.txt",
                r"\[vfs\] rm\s+/mnt/iso-persist\.txt",
                20,
                "remove /mnt/iso-persist.txt",
            )
            extras["remove"] = "PASS"
            info = command("angelfs info", r"free blocks (\d+)", 20, "AngelFS free blocks after delete")
            after_delete = free_blocks(info)
            extras["free_after_delete"] = str(after_delete)
            if after_delete <= before_delete:
                raise SystemExit(
                    "deleting the file did not free blocks (%d -> %d)"
                    % (before_delete, after_delete)
                )
            extras["freed_blocks"] = str(after_delete - before_delete)
            extras["space_restored"] = "PASS"
            command(
                "cat /mnt/iso-persist.txt",
                r"\[vfs\] error\s+cat /mnt/iso-persist\.txt: file does not exist",
                20,
                "removed file is gone",
            )
            extras["removed_gone"] = "PASS"
        else:
            raise SystemExit("unknown boot mode: " + mode)

        command(
            "shutdown now",
            r"\[angel\] shutting down through ACPI S5",
            20,
            "ACPI shutdown",
        )
        extras["shutdown"] = "ACPI S5"
        exit_deadline = time.monotonic() + 15
        while vm.poll() is None and time.monotonic() < exit_deadline:
            time.sleep(0.1)
finally:
    try:
        if vm.poll() is None:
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

lines = [
    "mode=%s" % mode,
    "boot_seconds=%.2f" % shell_at,
    "prompt=%s" % prompt,
    "screenshot=%s" % pathlib.Path(png_path).name,
    "width=%d" % shot[0],
    "height=%d" % shot[1],
    "result=PASS",
]
for key in sorted(extras):
    lines.append("%s=%s" % (key, extras[key]))
pathlib.Path(timing_path).write_text("\n".join(lines) + "\n")
print(
    "[iso-proof] %s prompt root@angelos at %.2fs, screenshot %dx%d"
    % (mode, shell_at, shot[0], shot[1])
)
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

# Run 1: CD-ROM, read-only partition and refused write.
run_boot cdrom "$DIST/serial.log" "$OUT/cdrom.ppm" "$DIST/shell.png" "$OUT/cdrom.txt"

# Run 2 and 3 use the same writable copy of the ISO, written like a USB stick.
dd if="$ISO" of="$USB_IMG" bs=4M status=none
if [ ! -s "$USB_IMG" ]; then
    echo "[iso-proof] could not create the USB copy $USB_IMG" >&2
    exit 1
fi
run_boot usb-write "$DIST/usb-serial.log" "$OUT/usb-write.ppm" "$DIST/usb-shell.png" "$OUT/usb-write.txt"
run_boot usb-verify "$DIST/usb-reboot-serial.log" "$OUT/usb-verify.ppm" "$DIST/usb-reboot-shell.png" "$OUT/usb-verify.txt"

# Generate the clean logs before proof.txt and the final status line.
clean_logs

FAILED=0
expect() {
    local file="$1" text="$2"
    if grep -qF -- "$text" "$file"; then
        echo "  ok    $(basename "$file"): $text"
    else
        echo "  FAIL  $(basename "$file") missing: $text"
        FAILED=$((FAILED + 1))
    fi
}

expect "$DIST/serial-clean.log" "[ ahci ] atapi       ATAPI CD-ROM"
expect "$DIST/serial-clean.log" "read-only media (CD-ROM) | writes refused"
expect "$DIST/serial-clean.log" "[angelfs] mount     /mnt"
expect "$DIST/serial-clean.log" "[vfs] error     write /mnt/cd-probe.txt: read-only media (CD-ROM)"
expect "$DIST/serial-clean.log" "[angel] shutting down through ACPI S5"

expect "$DIST/usb-serial-clean.log" "[ ehci ] ready       USB mass storage"
expect "$DIST/usb-serial-clean.log" "AngelFS volume present"
expect "$DIST/usb-serial-clean.log" "[angelfs] mount     /mnt"
expect "$DIST/usb-serial-clean.log" "[vfs] write     /mnt/iso-persist.txt (21 bytes, mode=0o644)"
expect "$DIST/usb-serial-clean.log" "keep me across reboot"
expect "$DIST/usb-serial-clean.log" "[angel] shutting down through ACPI S5"

expect "$DIST/usb-reboot-serial-clean.log" "[ ehci ] ready       USB mass storage"
expect "$DIST/usb-reboot-serial-clean.log" "[angelfs] mount     /mnt"
expect "$DIST/usb-reboot-serial-clean.log" "[vfs] cat       /mnt/iso-persist.txt (21 bytes)"
expect "$DIST/usb-reboot-serial-clean.log" "keep me across reboot"
expect "$DIST/usb-reboot-serial-clean.log" "[vfs] rm        /mnt/iso-persist.txt"
expect "$DIST/usb-reboot-serial-clean.log" "[vfs] error     cat /mnt/iso-persist.txt: file does not exist"
expect "$DIST/usb-reboot-serial-clean.log" "[angel] shutting down through ACPI S5"

if [ "$FAILED" -ne 0 ]; then
    echo "[iso-proof] FAILED: $FAILED checks" >&2
    exit 1
fi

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
    if [ -f "$ISO.minisig" ] && [ -f "$ISO.sha256" ]; then
        echo "signed     yes: detached minisign signature and checksum next to the ISO"
    else
        echo "signed     no: no detached signature next to the ISO"
    fi
    echo
    echo "[cdrom: QEMU -cdrom, no disk, write refused]"
    cat "$OUT/cdrom.txt"
    echo
    echo "[usb-write: ISO written to a USB image, EHCI usb-storage, file written]"
    cat "$OUT/usb-write.txt"
    echo
    echo "[usb-verify: same USB image rebooted, file read, removed, space free]"
    cat "$OUT/usb-verify.txt"
    echo
    echo "result     PASS"
} >"$DIST/proof.txt"

cat "$DIST/proof.txt"
echo "[iso-proof] logs and screenshots are in $DIST"
