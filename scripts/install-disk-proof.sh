#!/usr/bin/env bash
# Prove the ISO shell installs AngelOS onto a second disk that boots alone.
#
#   bash scripts/install-disk-proof.sh dist/AngelOS-0.1.0-x86_64.iso
#
# Seven headless QEMU + OVMF boots:
#   1. iso-install    boot the ISO as a CD-ROM with a blank 256 MiB AHCI disk,
#                     list disks, refuse a wrong confirmation, install with typed
#                     ERASE, verify GPT/FAT32/AngelFS and shut down
#   2. target-write   boot the installed disk alone (no ISO), set the root
#                     password, mount /mnt and write a file, shut down
#   3. target-verify  boot the installed disk alone again, mount /mnt, read the
#                     file back, take docs/images/install-disk-target.png, shut down
#   4. boot-refusal   boot the installed disk with a blank second AHCI disk,
#                     require the boot disk to be marked and refused as a target
#   5. nvme-install   boot the ISO as a CD-ROM with a blank SATA spare and a
#                     blank 1 GiB NVMe namespace, check the mixed list labels,
#                     refuse a wrong confirmation, install onto NVMe with ERASE
#   6. nvme-write     boot the installed NVMe namespace alone, mount /mnt and
#                     write a file, shut down
#   7. nvme-verify    boot the NVMe namespace alone again, read the file back,
#                     require the NVMe boot disk to be marked and refused, take
#                     docs/images/install-nvme-target.png, shut down
#
# Output in dist/: install-serial*.log, target-*.log, refusal-serial*.log,
# nvme-*-serial*.log, install-proof.txt. docs/images/install-nvme-target.png and
# docs/images/install-nvme-serial.log hold the NVMe proof. The disk images live
# in build/install-proof and are removed when the proof ends.
#
# Requirements: QEMU with OVMF (scripts/emulator-env.sh), python3 with Pillow.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

ISO="${1:-}"
if [ -z "$ISO" ] || [ ! -f "$ISO" ]; then
    echo "usage: bash scripts/install-disk-proof.sh <path-to-iso>" >&2
    exit 1
fi
case "$ISO" in
    /*) ;;
    *) ISO="$ROOT/$ISO" ;;
esac

python3 -c 'import PIL' 2>/dev/null || {
    echo "[install-proof] Pillow not found (install python3-pil)" >&2
    exit 1
}

OUT="$ROOT/build/install-proof"
DIST="$ROOT/dist"
IMAGES="$ROOT/docs/images"
MON="$OUT/monitor.sock"
VARS="$OUT/OVMF_VARS.fd"
TARGET="$OUT/target.img"
SPARE="$OUT/spare.img"
NVME_TARGET="$OUT/nvme-target.img"
NVME_SATA="$OUT/nvme-sata.img"
SCREENSHOT="$IMAGES/install-disk-target.png"
NVME_SCREENSHOT="$IMAGES/install-nvme-target.png"
NVME_LOG="$IMAGES/install-nvme-serial.log"
BOOT_WAIT="${ANGEL_ISO_BOOT_WAIT:-90}"

mkdir -p "$OUT" "$DIST" "$IMAGES"
rm -f "$DIST/install-proof.txt" \
    "$DIST"/install-serial*.log "$DIST"/target-serial*.log "$DIST"/refusal-serial*.log \
    "$DIST"/nvme-*-serial*.log \
    "$SCREENSHOT" "$NVME_SCREENSHOT" "$NVME_LOG" "$MON" \
    "$TARGET" "$SPARE" "$NVME_TARGET" "$NVME_SATA"
rm -rf "$OUT/stage"
mkdir -p "$OUT/stage"

clean_logs() {
    for base in install-serial target-write-serial target-verify-serial refusal-serial \
        nvme-install-serial nvme-write-serial nvme-verify-serial; do
        if [ -s "$DIST/$base.log" ]; then
            sed 's/\x1b\[[0-9;?=]*[@-~]//g' "$DIST/$base.log" | tr -d '\r' \
                >"$DIST/$base-clean.log" || true
        fi
    done
}
cleanup() {
    clean_logs
    rm -f "$MON" "$VARS" "$TARGET" "$SPARE" "$NVME_TARGET" "$NVME_SATA"
    rm -f "$OUT"/*.ppm "$OUT"/*.txt 2>/dev/null || true
    rm -rf "$OUT/stage"
}
trap cleanup EXIT

# One staged QEMU run. The driver handles login, the mode-specific checks and
# the screenshot. `stage` names the mode.
run_stage() {
    local stage="$1" log="$2" png="$3" status
    rm -f "$MON" "$log" "$png"
    cp -f "$OVMF_VARS" "$VARS"
    set +e
    python3 - "$stage" "$ISO" "$TARGET" "$SPARE" "$log" "$png" "$MON" \
        "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$BOOT_WAIT" "$OUT" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

(
    stage,
    iso,
    target,
    spare,
    log_path,
    png_path,
    mon_path,
    qemu,
    ovmf_code,
    vars_fd,
    boot_wait,
    out_dir,
) = sys.argv[1:13]
boot_wait = float(boot_wait)

log_file = open(log_path, "wb")
command_line = [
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
nvme_target = str(pathlib.Path(out_dir) / "nvme-target.img")
nvme_sata = str(pathlib.Path(out_dir) / "nvme-sata.img")
nvme_args = [
    "-drive", "file=" + nvme_target + ",if=none,format=raw,id=nvme0",
    "-device", "nvme,drive=nvme0,serial=ANGELNVME",
]
if stage == "iso-install":
    command_line += [
        "-cdrom", iso,
        "-drive", "if=ide,index=1,format=raw,file=" + target,
    ]
elif stage == "nvme-install":
    command_line += [
        "-cdrom", iso,
        "-drive", "if=ide,index=1,format=raw,file=" + nvme_sata,
    ] + nvme_args
elif stage in ("target-write", "target-verify"):
    command_line += ["-drive", "if=ide,index=0,format=raw,file=" + target]
elif stage in ("nvme-write", "nvme-verify"):
    command_line += nvme_args
elif stage == "boot-refusal":
    command_line += [
        "-drive", "if=ide,index=0,format=raw,file=" + target,
        "-drive", "if=ide,index=1,format=raw,file=" + spare,
    ]
else:
    raise SystemExit("unknown stage: " + stage)
command_line += ["-monitor", "unix:" + mon_path + ",server=on,wait=off"]

vm = subprocess.Popen(
    command_line,
    stdin=subprocess.PIPE,
    stdout=log_file,
    stderr=subprocess.STDOUT,
)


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


ansi_re = re.compile(r"\x1b\[[0-9;?=]*[@-~]")
prompt_re = re.compile(r"root@angelos:[^ \r\n]*#")


def serial():
    try:
        raw = pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""
    return ansi_re.sub("", raw).replace("\r", "")


def write_keys(data):
    try:
        vm.stdin.write(data)
        vm.stdin.flush()
    except (BrokenPipeError, ValueError):
        pass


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
scan = 0
reason = ""
shell_at = None
extras = {}
shot = None


def wait_for(pattern, timeout, what):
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


def send_line(text):
    write_keys(text.encode() + b"\r")


def take_screenshot():
    global shot
    time.sleep(0.8)
    ppm = str(pathlib.Path(png_path).with_suffix(".ppm"))
    monitor.run("screendump " + ppm)
    if not pathlib.Path(ppm).is_file() or pathlib.Path(ppm).stat().st_size == 0:
        raise SystemExit("QEMU wrote no screenshot: " + ppm)
    shot = ppm_size(ppm)
    if shot != (1280, 800):
        raise SystemExit("the screenshot is %dx%d, expected 1280x800" % shot)


# Wait for login and shell. A fresh medium asks for a root password first.
marker_seen = False
next_escape = None
escape_count = 0
login_stage = "boot"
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
            if "Welcome, root." in text or "angelos login: " not in text:
                shell_at = time.monotonic() - started
                break
        if time.monotonic() - started > boot_wait:
            reason = "the prompt root@angelos did not appear within %.0fs" % boot_wait
            break
        time.sleep(0.05)

    if not reason:
        if stage == "iso-install":
            command("install list", r"\[installer\] disk 0", 30, "installer disk list")
            text = serial()
            if "[installer] source     CD-ROM" not in text:
                raise SystemExit("installer did not read its payload from the CD-ROM")
            if "target candidate" not in text:
                raise SystemExit("the blank target disk was not listed as a candidate")
            if "whole disk only" not in text or "Secure Boot is not supported" not in text:
                raise SystemExit("installer did not state the whole-disk and Secure Boot limits")
            extras["list"] = "PASS"

            command("install 0", r"Type ERASE to destroy this disk: ", 30, "confirmation prompt")
            send_line("no")
            wait_for(r"\[installer\] aborted\s+confirmation was not ERASE", 20, "wrong confirmation refusal")
            extras["wrong_confirmation_refused"] = "PASS"

            command("install 0", r"Type ERASE to destroy this disk: ", 30, "second confirmation prompt")
            send_line("ERASE")
            wait_for(r"\[installer\] verify\s+GPT, FAT32,", 180, "GPT and FAT32 verification")
            wait_for(r"\[installer\] verify\s+AngelFS", 60, "AngelFS verification")
            wait_for(r"\[installer\] install\s+disk 0: PASS", 60, "install completion")
            extras["install"] = "PASS"
            extras["typed_confirmation"] = "PASS"
        elif stage == "target-write":
            if "[loader] medium     disk" not in serial():
                raise SystemExit("installed disk did not boot with boot medium disk")
            command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 30, "AngelFS mount on installed disk")
            command(
                "write /mnt/install-proof.txt hello from installed disk",
                r"\[vfs\] write\s+/mnt/install-proof\.txt",
                30,
                "write file on installed disk",
            )
            command(
                "cat /mnt/install-proof.txt",
                r"hello from installed disk",
                30,
                "read file back on installed disk",
            )
            extras["written_from_disk"] = "PASS"
        elif stage == "target-verify":
            if "[loader] medium     disk" not in serial():
                raise SystemExit("installed disk did not boot with boot medium disk")
            command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 30, "AngelFS mount after reboot")
            command(
                "cat /mnt/install-proof.txt",
                r"hello from installed disk",
                30,
                "persisted file after reboot",
            )
            extras["persisted"] = "PASS"
            take_screenshot()
        elif stage == "boot-refusal":
            command("install list", r"\[installer\] disks", 30, "installer disk list")
            wait_for(r"\[installer\] disk \d+", 20, "disk rows")
            text = serial()
            match = re.search(r"\[installer\] disk\s+(\d+)[^\n]*BOOT DISK", text)
            if not match:
                raise SystemExit("the running boot disk was not marked BOOT DISK in:\n" + text[-1200:])
            index = match.group(1)
            extras["boot_disk_index"] = index
            command(
                "install " + index,
                r"carries the running AngelOS boot signature",
                30,
                "boot disk refusal",
            )
            extras["boot_disk_refused"] = "PASS"
        elif stage == "nvme-install":
            command("install list", r"\[installer\] disks", 30, "mixed installer disk list")
            wait_for(r"\[installer\] disk \d+\s+nvme", 20, "NVMe disk row")
            text = serial()
            sata_match = re.search(r"\[installer\] disk\s+(\d+)\s+sata[^\n]*", text)
            nvme_match = re.search(
                r"\[installer\] disk\s+(\d+)\s+nvme[^\n]*target candidate[^\n]*", text
            )
            if sata_match is None:
                raise SystemExit("mixed list has no sata row in:\n" + text[-1200:])
            if nvme_match is None:
                raise SystemExit("mixed list has no candidate nvme row in:\n" + text[-1200:])
            if sata_match.group(1) == nvme_match.group(1):
                raise SystemExit("sata and nvme rows share an index")
            if "1 GiB 0 MiB" not in nvme_match.group(0):
                raise SystemExit("NVMe row has no exact GiB size: " + nvme_match.group(0))
            index = nvme_match.group(1)
            extras["mixed_list"] = "PASS"
            extras["sata_index"] = sata_match.group(1)
            extras["nvme_index"] = index

            command(
                "install " + index,
                r"Type ERASE to destroy this disk: ",
                30,
                "NVMe confirmation prompt",
            )
            send_line("no")
            wait_for(
                r"\[installer\] aborted\s+confirmation was not ERASE",
                20,
                "NVMe wrong confirmation refusal",
            )
            extras["nvme_wrong_confirmation_refused"] = "PASS"

            command(
                "install " + index,
                r"Type ERASE to destroy this disk: ",
                30,
                "second NVMe confirmation prompt",
            )
            send_line("ERASE")
            wait_for(r"\[installer\] progress\s+1/6 partition table", 30, "NVMe partition table step")
            wait_for(r"\[installer\] progress\s+2/6 ESP filesystem", 30, "NVMe ESP step")
            wait_for(r"\[installer\] progress\s+3/6 boot loader", 60, "NVMe loader step")
            wait_for(r"\[installer\] progress\s+4/6 kernel payload", 120, "NVMe kernel step")
            wait_for(r"\[installer\] progress\s+5/6 data partition", 120, "NVMe data partition step")
            wait_for(r"\[installer\] progress\s+6/6 verify", 120, "NVMe verify step")
            wait_for(r"\[installer\] verify\s+GPT, FAT32,", 180, "NVMe GPT and FAT32 verification")
            wait_for(r"\[installer\] verify\s+AngelFS", 60, "NVMe AngelFS verification")
            wait_for(
                r"\[installer\] install\s+disk " + index + r": PASS",
                60,
                "NVMe install completion",
            )
            extras["nvme_install"] = "PASS"
            extras["progress"] = "PASS"
            extras["nvme_typed_confirmation"] = "PASS"
        elif stage == "nvme-write":
            if "[loader] medium     disk" not in serial():
                raise SystemExit("installed NVMe disk did not boot with boot medium disk")
            if "[ nvme ] namespace" not in serial():
                raise SystemExit("installed NVMe disk did not bring up the NVMe namespace")
            command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 30, "AngelFS mount on installed NVMe disk")
            command(
                "write /mnt/install-proof.txt hello from NVMe install",
                r"\[vfs\] write\s+/mnt/install-proof\.txt",
                30,
                "write file on installed NVMe disk",
            )
            command(
                "cat /mnt/install-proof.txt",
                r"hello from NVMe install",
                30,
                "read file back on installed NVMe disk",
            )
            extras["nvme_written_from_disk"] = "PASS"
        elif stage == "nvme-verify":
            if "[loader] medium     disk" not in serial():
                raise SystemExit("installed NVMe disk did not boot with boot medium disk")
            if "[ nvme ] namespace" not in serial():
                raise SystemExit("installed NVMe disk did not bring up the NVMe namespace after reboot")
            command("angelfs mount /mnt", r"\[angelfs\] mount\s+/mnt", 30, "AngelFS mount after NVMe reboot")
            command(
                "cat /mnt/install-proof.txt",
                r"hello from NVMe install",
                30,
                "persisted file after NVMe reboot",
            )
            extras["nvme_persisted"] = "PASS"
            take_screenshot()
            command("install list", r"\[installer\] disks", 30, "NVMe boot disk list")
            wait_for(r"\[installer\] disk \d+\s+nvme[^\n]*BOOT DISK", 20, "NVMe boot disk marked")
            text = serial()
            match = re.search(r"\[installer\] disk\s+(\d+)\s+nvme[^\n]*BOOT DISK", text)
            if not match:
                raise SystemExit("the running NVMe boot disk was not marked BOOT DISK in:\n" + text[-1200:])
            index = match.group(1)
            extras["nvme_boot_disk_index"] = index
            command(
                "install " + index,
                r"carries the running AngelOS boot signature",
                30,
                "NVMe boot disk refusal",
            )
            extras["nvme_boot_disk_refused"] = "PASS"
        else:
            raise SystemExit("unknown stage: " + stage)

        command(
            "shutdown now",
            r"\[angel\] shutting down through ACPI S5",
            30,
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
if stage in ("target-verify", "nvme-verify") and shot is None:
    raise SystemExit("the target boot produced no screenshot")

lines = [
    "stage=%s" % stage,
    "boot_seconds=%.2f" % (shell_at or 0.0),
    "result=PASS",
]
if shot is not None:
    lines += ["screenshot=%s" % pathlib.Path(png_path).name, "width=%d" % shot[0], "height=%d" % shot[1]]
for key in sorted(extras):
    lines.append("%s=%s" % (key, extras[key]))
(pathlib.Path(out_dir) / (stage + ".txt")).write_text("\n".join(lines) + "\n")
print("[install-proof] %s PASS" % stage)
PY
    status=$?
    set -e
    if [ "$status" -ne 0 ]; then
        if [ -s "$log" ]; then
            echo "[install-proof] $stage failed; serial log tail:" >&2
            tail -n 25 "$log" >&2 || true
        fi
        return "$status"
    fi
    if [ "$stage" = "target-verify" ] || [ "$stage" = "nvme-verify" ]; then
        source_ppm="$OUT/target-verify.ppm"
        target_png="$SCREENSHOT"
        if [ "$stage" = "nvme-verify" ]; then
            source_ppm="$OUT/nvme-verify.ppm"
            target_png="$NVME_SCREENSHOT"
        fi
        python3 - "$source_ppm" "$target_png" <<'PY'
import sys
from PIL import Image

source, target = sys.argv[1], sys.argv[2]
with Image.open(source) as image:
    image.convert("RGB").save(target, optimize=True)
PY
    fi
    cat "$OUT/$stage.txt" 2>/dev/null || true
}

truncate -s 256M "$TARGET"
truncate -s 256M "$SPARE"
truncate -s 256M "$NVME_SATA"
truncate -s 1G "$NVME_TARGET"

run_stage iso-install "$DIST/install-serial.log" ""
# Host-side check of the installed target before booting it.
python3 - "$TARGET" <<'PY'
import struct
import sys
from pathlib import Path

image = Path(sys.argv[1])
with image.open("rb") as handle:
    handle.seek(512)
    header = handle.read(512)
    assert header[:8] == b"EFI PART", "target has no GPT header"
    count, size = struct.unpack_from("<II", header, 80)
    handle.seek(1024)
    table = handle.read(count * size)
esp = None
angel = None
for index in range(count):
    entry = table[index * size:(index + 1) * size]
    if entry[:16] == b"\0" * 16:
        continue
    first, last = struct.unpack_from("<QQ", entry, 32)
    name = entry[56:128].decode("utf-16le", "ignore").split("\0")[0]
    kind = entry[:16].hex()
    if kind == "28732ac11ff8d211ba4b00a0c93ec93b":
        esp = (first, last)
    if name == "AngelData":
        angel = (first, last)
assert esp is not None, "target GPT has no EFI System Partition"
assert esp[1] - esp[0] + 1 == 64 * 1024 * 2, "ESP is not 64 MiB"
assert angel is not None, "target GPT has no AngelData partition"
with image.open("rb") as handle:
    handle.seek((angel[0] + 2048) * 512)
    magic = handle.read(8)
assert magic == b"ANGELFS\0", "AngelData has no AngelFS superblock: %r" % magic
print("[install-proof] host GPT/FAT32/ESP/AngelFS check PASS: esp=%s data=%s" % (esp, angel))
PY

run_stage target-write "$DIST/target-write-serial.log" ""
run_stage target-verify "$DIST/target-verify-serial.log" "$OUT/target-verify.png"

# The refusal run boots the installed disk and attaches a blank spare. The
# installer must mark the running disk and refuse it without touching the spare.
run_stage boot-refusal "$DIST/refusal-serial.log" ""
clean_logs
python3 - "$SPARE" <<'PY'
import sys
from pathlib import Path
spare = Path(sys.argv[1])
with spare.open("rb") as handle:
    if any(handle.read(1024 * 1024)):
        raise SystemExit("the spare disk was modified during the refusal run")
print("[install-proof] spare disk untouched PASS")
PY

# NVMe proof: mixed list with a blank SATA spare and a blank 1 GiB NVMe target,
# install onto the NVMe namespace, then boot that namespace alone twice.
run_stage nvme-install "$DIST/nvme-install-serial.log" ""
python3 - "$NVME_TARGET" "$NVME_SATA" <<'PY'
import struct
import sys
from pathlib import Path

image = Path(sys.argv[1])
with image.open("rb") as handle:
    handle.seek(512)
    header = handle.read(512)
    assert header[:8] == b"EFI PART", "NVMe target has no GPT header"
    count, size = struct.unpack_from("<II", header, 80)
    handle.seek(1024)
    table = handle.read(count * size)
esp = None
angel = None
for index in range(count):
    entry = table[index * size:(index + 1) * size]
    if entry[:16] == b"\0" * 16:
        continue
    first, last = struct.unpack_from("<QQ", entry, 32)
    name = entry[56:128].decode("utf-16le", "ignore").split("\0")[0]
    kind = entry[:16].hex()
    if kind == "28732ac11ff8d211ba4b00a0c93ec93b":
        esp = (first, last)
    if name == "AngelData":
        angel = (first, last)
assert esp is not None, "NVMe target GPT has no EFI System Partition"
assert esp[1] - esp[0] + 1 == 64 * 1024 * 2, "NVMe ESP is not 64 MiB"
assert angel is not None, "NVMe target GPT has no AngelData partition"
with image.open("rb") as handle:
    handle.seek((angel[0] + 2048) * 512)
    magic = handle.read(8)
    handle.seek(esp[0] * 512)
    fat_boot = handle.read(512)
assert magic == b"ANGELFS\0", "NVMe AngelData has no AngelFS superblock: %r" % magic
assert fat_boot[510:512] == b"\x55\xaa", "NVMe ESP has no FAT boot signature"
sata = Path(sys.argv[2])
with sata.open("rb") as handle:
    if any(handle.read(1024 * 1024)):
        raise SystemExit("the mixed SATA spare was modified during NVMe install")
print("[install-proof] host NVMe GPT/FAT32/ESP/AngelFS check PASS: esp=%s data=%s" % (esp, angel))
PY
run_stage nvme-write "$DIST/nvme-write-serial.log" ""
run_stage nvme-verify "$DIST/nvme-verify-serial.log" "$OUT/nvme-verify.png"

clean_logs
{
    echo "== nvme-install (ISO CD-ROM + blank SATA spare + blank 1 GiB NVMe target) =="
    cat "$DIST/nvme-install-serial-clean.log" 2>/dev/null || true
    echo
    echo "== nvme-write (installed NVMe target alone, file written) =="
    cat "$DIST/nvme-write-serial-clean.log" 2>/dev/null || true
    echo
    echo "== nvme-verify (installed NVMe target alone again, file read back and boot disk refused) =="
    cat "$DIST/nvme-verify-serial-clean.log" 2>/dev/null || true
} > "$NVME_LOG"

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
expect "$DIST/install-serial-clean.log" "[loader] medium     CD-ROM"
expect "$DIST/install-serial-clean.log" "[ core ] bootinfo     validated | medium CD-ROM"
expect "$DIST/install-serial-clean.log" "[installer] source     CD-ROM"
expect "$DIST/install-serial-clean.log" "whole disk only"
expect "$DIST/install-serial-clean.log" "[installer] aborted    confirmation was not ERASE"
expect "$DIST/install-serial-clean.log" "[installer] write      FAT32 ESP"
expect "$DIST/install-serial-clean.log" "[installer] verify     AngelFS"
expect "$DIST/install-serial-clean.log" "[installer] install    disk 0: PASS"
expect "$DIST/target-write-serial-clean.log" "[loader] medium     disk"
expect "$DIST/target-write-serial-clean.log" "[angelfs] mount     /mnt"
expect "$DIST/target-write-serial-clean.log" "[vfs] write     /mnt/install-proof.txt"
expect "$DIST/target-verify-serial-clean.log" "[loader] medium     disk"
expect "$DIST/target-verify-serial-clean.log" "[vfs] cat       /mnt/install-proof.txt"
expect "$DIST/target-verify-serial-clean.log" "hello from installed disk"
expect "$DIST/refusal-serial-clean.log" "BOOT DISK"
expect "$DIST/refusal-serial-clean.log" "carries the running AngelOS boot signature"
expect "$DIST/refusal-serial-clean.log" "[angel] shutting down through ACPI S5"
expect "$DIST/nvme-install-serial-clean.log" "sata |"
expect "$DIST/nvme-install-serial-clean.log" "nvme | QEMU NVMe Ctrl"
expect "$DIST/nvme-install-serial-clean.log" "1 GiB 0 MiB"
expect "$DIST/nvme-install-serial-clean.log" "[installer] progress   1/6 partition table"
expect "$DIST/nvme-install-serial-clean.log" "[installer] progress   2/6 ESP filesystem"
expect "$DIST/nvme-install-serial-clean.log" "[installer] progress   3/6 boot loader"
expect "$DIST/nvme-install-serial-clean.log" "[installer] progress   4/6 kernel payload"
expect "$DIST/nvme-install-serial-clean.log" "[installer] progress   5/6 data partition"
expect "$DIST/nvme-install-serial-clean.log" "[installer] progress   6/6 verify"
expect "$DIST/nvme-install-serial-clean.log" "[installer] write      FAT32 ESP"
expect "$DIST/nvme-install-serial-clean.log" "[installer] verify     AngelFS"
expect "$DIST/nvme-install-serial-clean.log" "[installer] install    disk 1: PASS"
expect "$DIST/nvme-write-serial-clean.log" "[loader] medium     disk"
expect "$DIST/nvme-write-serial-clean.log" "[ nvme ] namespace"
expect "$DIST/nvme-write-serial-clean.log" "[angelfs] mount     /mnt"
expect "$DIST/nvme-write-serial-clean.log" "[vfs] write     /mnt/install-proof.txt"
expect "$DIST/nvme-write-serial-clean.log" "hello from NVMe install"
expect "$DIST/nvme-verify-serial-clean.log" "[loader] medium     disk"
expect "$DIST/nvme-verify-serial-clean.log" "[ nvme ] namespace"
expect "$DIST/nvme-verify-serial-clean.log" "[vfs] cat       /mnt/install-proof.txt"
expect "$DIST/nvme-verify-serial-clean.log" "hello from NVMe install"
expect "$DIST/nvme-verify-serial-clean.log" "BOOT DISK"
expect "$DIST/nvme-verify-serial-clean.log" "carries the running AngelOS boot signature"
expect "$DIST/nvme-verify-serial-clean.log" "[angel] shutting down through ACPI S5"

if [ "$FAILED" -ne 0 ]; then
    echo "[install-proof] FAILED: $FAILED checks" >&2
    exit 1
fi
if [ ! -s "$SCREENSHOT" ] || [ ! -s "$NVME_SCREENSHOT" ] || [ ! -s "$NVME_LOG" ]; then
    echo "[install-proof] missing screenshot or NVMe serial log" >&2
    exit 1
fi

{
    echo "AngelOS disk installer proof"
    echo "date       $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "commit     ${GITHUB_SHA:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)}"
    echo "iso        ${ISO#"$ROOT"/}"
    echo "firmware   $OVMF_CODE"
    echo "qemu       $ANGEL_QEMU"
    echo "screenshot docs/images/$(basename "$SCREENSHOT")"
    echo "screenshot docs/images/$(basename "$NVME_SCREENSHOT")"
    echo "serial     docs/images/$(basename "$NVME_LOG")"
    echo
    for stage in iso-install target-write target-verify boot-refusal nvme-install nvme-write nvme-verify; do
        name="$stage"
        case "$stage" in
            iso-install) label="[iso-install: ISO CD-ROM + blank AHCI target, typed ERASE]" ;;
            target-write) label="[target-write: installed disk alone, file written]" ;;
            target-verify) label="[target-verify: installed disk alone again, file read back]" ;;
            boot-refusal) label="[boot-refusal: installed disk + spare, boot disk refused]" ;;
            nvme-install) label="[nvme-install: ISO CD-ROM + SATA spare + blank 1 GiB NVMe target, typed ERASE]" ;;
            nvme-write) label="[nvme-write: installed NVMe disk alone, file written]" ;;
            nvme-verify) label="[nvme-verify: installed NVMe disk alone again, file read back and boot disk refused]" ;;
        esac
        echo "$label"
        cat "$OUT/$name.txt" 2>/dev/null || true
        echo
    done
    echo "result     PASS"
} >"$DIST/install-proof.txt"

cat "$DIST/install-proof.txt"
echo "[install-proof] logs, proof and screenshot are ready"
