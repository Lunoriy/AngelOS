#!/usr/bin/env bash
# Ring-3 userland proof on real emulated hardware (OVMF + QEMU).
#
#   bash scripts/ring3-proof.sh
#
# Boots AngelOS!, logs in on the serial console and runs the ring-3 ELFs that
# live on the boot volume (the ESP), not in the kernel image:
#
#   run r3hello                       write syscall, exits with 42
#   run r3cat <src> <dst> extra       prints argv, reads and copies a VFS file
#   run r3cat /tmp                    lists a VFS directory through readdir
#   run r3cat --badptr                bad syscall pointers return -EFAULT
#   run r3heap                       lazy brk heap grows and touches 8 pages
#   run r3fault                       unmapped write killed by #PF, shell returns
#   run r3priv                        CLI from ring 3 killed by #GP, shell returns
#   run r3hello                       runs again after faults
#
# The proof boots the GPT ESP image from scripts/make-image.sh because the
# kernel reads boot-volume files through its GPT/FAT32 reader (the QEMU
# `fat:rw:` drive used by smoke.sh has an MBR, not a GPT). The image carries
# R3HELLO.ELF, R3FAULT.ELF, R3PRIV.ELF, R3CAT.ELF and R3HEAP.ELF in its root.
#
# Output: build/ring3-proof/serial.log (raw), serial-clean.log (ANSI stripped)
#         docs/images/ring3-proof-serial.log (stripped ring-3 session excerpt)
#         docs/images/ring3-proof.png (framebuffer screenshot of the session)
#
# Requires QEMU + OVMF (scripts/emulator-env.sh), parted, dosfstools, mtools
# for make-image.sh, and Pillow for the PNG step.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
if ! . "$ROOT/scripts/emulator-env.sh"; then
    echo "[ring3-proof] QEMU/OVMF not available; install qemu-system-x86 and ovmf" >&2
    exit 1
fi

OUT="$ROOT/build/ring3-proof"
LOG="$OUT/serial.log"
CLEAN="$OUT/serial-clean.log"
MON="$OUT/monitor.sock"
VARS="$OUT/OVMF_VARS.fd"
SHOT="$OUT/ring3-proof.ppm"
PNG="$ROOT/docs/images/ring3-proof.png"
SERIAL_DOC="$ROOT/docs/images/ring3-proof-serial.log"
mkdir -p "$OUT" "$ROOT/docs/images"

IMAGE="$ROOT/build/AngelOS-baremetal.img"
if [ "${ANGEL_SKIP_BUILD:-0}" != "1" ] || [ ! -f "$IMAGE" ]; then
    if ! bash "$ROOT/scripts/make-image.sh" >"$OUT/build.log" 2>&1; then
        echo "[ring3-proof] GPT image build failed; see $OUT/build.log" >&2
        tail -n 20 "$OUT/build.log" >&2 || true
        exit 1
    fi
fi
if [ ! -f "$IMAGE" ]; then
    echo "[ring3-proof] missing GPT image $IMAGE; run scripts/make-image.sh" >&2
    exit 1
fi

rm -f "$MON" "$VARS" "$LOG" "$CLEAN" "$SHOT"
cp -f "$OVMF_VARS" "$VARS"

echo "[ring3-proof] booting AngelOS! (OVMF + QEMU, serial log $LOG)"
if ! python3 - "$ROOT" "$IMAGE" "$LOG" "$MON" "$VARS" "$SHOT" "$ANGEL_QEMU" "$OVMF_CODE" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

root, image, log_path, mon_path, vars_fd, shot_path, qemu, ovmf_code = sys.argv[1:9]
log_file = open(log_path, "wb")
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
    "-monitor", "unix:" + mon_path + ",server=on,wait=off",
]
vm = subprocess.Popen(
    command,
    stdin=subprocess.PIPE,
    stdout=log_file,
    stderr=subprocess.STDOUT,
)

ANSI = re.compile(rb"\x1b\[[0-9;]*[A-Za-z]")
PROMPT = rb"[A-Za-z0-9_.-]+@angelos:[^\s]*[#$] "
HELLO = rb"Ring3 boot-volume ELF: hello from ring 3"
BOOT_LOAD = rb"\[run\] boot +r3hello\.ELF \| [0-9]+ bytes from the boot volume"
BOOT_CAT = rb"\[run\] boot +r3cat\.ELF \| [0-9]+ bytes from the boot volume"
BOOT_HEAP = rb"\[run\] boot +r3heap\.ELF \| [0-9]+ bytes from the boot volume"
EXIT42 = rb"\[run\] r3hello pid [0-9]+ exit status 42"
EXIT_CAT = rb"\[run\] r3cat pid [0-9]+ exit status 0"
EXIT_HEAP = rb"\[run\] r3heap pid [0-9]+ exit status 0"
CAT_CONTENT = rb"Hello from the VFS"
PF_FAULT = (
    rb"\[user\] fault +cpu=[0-9]+ vector 14 error=0x6 rip=0x[0-9a-f]+ "
    rb"cr2=0x7ffffffff000 pid=[0-9]+ reason=page fault: not-present write state=(killed|not responding)"
)
FAULT_EXIT = rb"\[run\] r3fault pid [0-9]+ exit status -1"
GP_FAULT = (
    rb"\[user\] fault +cpu=[0-9]+ vector 13 .*reason=general protection fault state=(killed|not responding)"
)
PRIV_EXIT = rb"\[run\] r3priv pid [0-9]+ exit status -1"


def tail():
    try:
        data = ANSI.sub(b"", pathlib.Path(log_path).read_bytes())
    except OSError:
        return ""
    return "\n".join(data.decode("utf-8", "replace").splitlines()[-20:])


def wait_for(pattern, timeout, minimum=1, label=""):
    start = time.monotonic()
    while time.monotonic() - start < timeout:
        try:
            data = ANSI.sub(b"", pathlib.Path(log_path).read_bytes())
        except OSError:
            data = b""
        if len(re.findall(pattern, data)) >= minimum:
            return
        if vm.poll() is not None:
            raise SystemExit("QEMU exited before %s\n%s" % (label or pattern, tail()))
        time.sleep(0.1)
    raise SystemExit(
        "timeout waiting for %s (at least %d)\n%s"
        % (label or pattern.decode("utf-8", "replace"), minimum, tail())
    )


def send(text):
    vm.stdin.write(text.encode() + b"\r")
    vm.stdin.flush()


def monitor(text):
    deadline = time.monotonic() + 10
    while True:
        try:
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(2)
            sock.connect(mon_path)
            break
        except OSError:
            if time.monotonic() > deadline:
                raise SystemExit("monitor socket unavailable: " + mon_path)
            time.sleep(0.1)
    try:
        sock.recv(4096)
    except OSError:
        pass
    sock.sendall(text.encode() + b"\n")
    time.sleep(0.5)
    sock.close()


try:
    wait_for(rb"Kernel initialization successful\.", 120, 1, "kernel ready")
    wait_for(rb"New password: |angelos login: ", 120, 1, "first-boot or login prompt")
    seen = ANSI.sub(b"", pathlib.Path(log_path).read_bytes())
    if b"New password: " in seen:
        send("angelos")
        wait_for(rb"Retype new password: ", 60, 1, "password retype prompt")
        send("angelos")
        wait_for(rb"Password set for root\.", 60, 1, "password set")
        wait_for(rb"angelos login: ", 60, 1, "login prompt")
    send("root")
    wait_for(rb"Password: ", 60, 1, "login password prompt")
    send("angelos")
    wait_for(PROMPT, 90, 1, "shell prompt after login")

    send("write /tmp/r3src Hello from the VFS")
    wait_for(rb"\[vfs\] write +/tmp/r3src", 30, 1, "shell created the test file")
    wait_for(PROMPT, 30, 2, "shell prompt after write")

    send("run r3hello")
    wait_for(BOOT_LOAD, 30, 1, "boot-volume load line")
    wait_for(HELLO, 30, 1, "ring-3 hello output")
    wait_for(EXIT42, 30, 1, "r3hello exit status 42")
    wait_for(PROMPT, 30, 3, "shell prompt after r3hello")

    send("run r3cat /tmp/r3src /tmp/r3dst extra")
    wait_for(BOOT_CAT, 30, 1, "r3cat boot-volume load")
    wait_for(rb"r3cat argc=4", 30, 1, "r3cat argc")
    wait_for(rb"r3cat argv\[1\]=/tmp/r3src", 30, 1, "r3cat argv[1]")
    wait_for(rb"r3cat argv\[3\]=extra", 30, 1, "r3cat argv[3]")
    wait_for(CAT_CONTENT, 30, 1, "r3cat printed file contents")
    wait_for(rb"r3cat read /tmp/r3src \(18 bytes\)", 30, 1, "r3cat read count")
    wait_for(rb"r3cat wrote /tmp/r3dst \(18 bytes\)", 30, 1, "r3cat copy count")
    wait_for(EXIT_CAT, 30, 1, "r3cat copy exit status 0")
    wait_for(PROMPT, 30, 4, "shell prompt after r3cat copy")

    send("run r3cat /tmp/r3dst")
    wait_for(rb"r3cat read /tmp/r3dst \(18 bytes\)", 30, 1, "r3cat read copied file")
    wait_for(EXIT_CAT, 30, 2, "r3cat copied exit status 0")
    wait_for(PROMPT, 30, 5, "shell prompt after r3cat copied")

    send("run r3cat /tmp")
    wait_for(rb"r3cat dir /tmp: r3dst", 30, 1, "r3cat readdir first entry")
    wait_for(rb"r3cat dir /tmp: r3src", 30, 1, "r3cat readdir second entry")
    wait_for(EXIT_CAT, 30, 3, "r3cat directory exit status 0")
    wait_for(PROMPT, 30, 6, "shell prompt after r3cat directory")

    send("run r3cat --badptr")
    wait_for(rb"r3cat bad pointer rejected", 30, 1, "r3cat bad pointer check")
    wait_for(EXIT_CAT, 30, 4, "r3cat bad pointer exit status 0")
    wait_for(PROMPT, 30, 7, "shell prompt after r3cat bad pointer")

    send("run r3heap")
    wait_for(BOOT_HEAP, 30, 1, "r3heap boot-volume load")
    wait_for(rb"r3heap argc=1", 30, 1, "r3heap argc")
    wait_for(rb"r3heap touched 8 lazy pages ok", 30, 1, "r3heap lazy pages")
    wait_for(rb"r3heap limit refused", 30, 1, "r3heap limit")
    wait_for(EXIT_HEAP, 30, 1, "r3heap exit status 0")
    wait_for(PROMPT, 30, 8, "shell prompt after r3heap")

    send("run r3fault")
    wait_for(PF_FAULT, 30, 1, "ring-3 page fault report")
    wait_for(FAULT_EXIT, 30, 1, "r3fault exit status -1")
    wait_for(PROMPT, 30, 9, "shell prompt after r3fault")

    send("run r3priv")
    wait_for(GP_FAULT, 30, 1, "ring-3 general protection report")
    wait_for(PRIV_EXIT, 30, 1, "r3priv exit status -1")
    wait_for(PROMPT, 30, 10, "shell prompt after r3priv")

    send("run r3hello")
    wait_for(EXIT42, 30, 2, "second r3hello exit status 42")
    wait_for(PROMPT, 30, 11, "shell prompt after second r3hello")
    time.sleep(1.0)
    monitor("screendump " + shot_path)
    time.sleep(0.8)
    print("[ring3-proof] session complete; screenshot requested")
finally:
    try:
        monitor("quit")
    except SystemExit:
        vm.terminate()
    try:
        vm.wait(timeout=15)
    except subprocess.TimeoutExpired:
        vm.terminate()
        try:
            vm.wait(timeout=5)
        except subprocess.TimeoutExpired:
            vm.kill()
    log_file.close()
PY
then
    echo "[ring3-proof] VM session failed; see $LOG" >&2
    sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN" 2>/dev/null || true
    tail -n 30 "$CLEAN" >&2 || true
    exit 1
fi

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"
sed -n '/write \/tmp\/r3src/,$p' "$CLEAN" >"$SERIAL_DOC"

python3 - "$SHOT" "$PNG" <<'PY'
import pathlib, sys
from PIL import Image

raw, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
if not raw.is_file() or raw.stat().st_size == 0:
    raise SystemExit("screendump missing: " + str(raw))
image = Image.open(raw).convert("RGB")
image = image.quantize(colors=2, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
image.save(out, optimize=True)
print("[ring3-proof] screenshot", out, image.size)
PY
if [ ! -s "$PNG" ]; then
    echo "[ring3-proof] screenshot not written: $PNG" >&2
    exit 1
fi

FAILED=0
expect_fixed() {
    if grep -qF -- "$1" "$CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}
expect_re() {
    if grep -qE -- "$1" "$CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}
expect_count() {
    local pattern="$1" least="$2" count
    count="$(grep -cE -- "$pattern" "$CLEAN" || true)"
    if [ "$count" -ge "$least" ]; then
        echo "  ok    $count x $pattern"
    else
        echo "  FAIL  expected $least x '$pattern', got $count"
        FAILED=$((FAILED + 1))
    fi
}

echo "[ring3-proof] assertions"
expect_re '\[run\] boot +r3hello\.ELF \| [0-9]+ bytes from the boot volume'
expect_fixed "Ring3 boot-volume ELF: hello from ring 3"
expect_fixed "write syscall ok | chosen exit status 42"
expect_re '\[run\] r3hello pid [0-9]+ exit status 42'
expect_count '\[run\] r3hello pid [0-9]+ exit status 42' 2
expect_re '\[run\] boot +r3cat\.ELF \| [0-9]+ bytes from the boot volume'
expect_re 'r3cat argc=4'
expect_re 'r3cat argv\[1\]=/tmp/r3src'
expect_re 'r3cat argv\[2\]=/tmp/r3dst'
expect_re 'r3cat argv\[3\]=extra'
expect_re 'r3cat read /tmp/r3src \(18 bytes\)'
expect_re 'r3cat wrote /tmp/r3dst \(18 bytes\)'
expect_re 'r3cat dir /tmp: r3dst'
expect_re 'r3cat dir /tmp: r3src'
expect_fixed "Hello from the VFS"
expect_count 'Hello from the VFS' 2
expect_re 'r3cat bad pointer rejected'
expect_re '\[run\] r3cat pid [0-9]+ exit status 0'
expect_count '\[run\] r3cat pid [0-9]+ exit status 0' 4
expect_re '\[run\] boot +r3heap\.ELF \| [0-9]+ bytes from the boot volume'
expect_fixed "r3heap argc=1"
expect_fixed "r3heap touched 8 lazy pages ok"
expect_fixed "r3heap limit refused"
expect_re '\[run\] r3heap pid [0-9]+ exit status 0'
expect_re '\[user\] fault +cpu=[0-9]+ vector 14 error=0x6 rip=0x[0-9a-f]+ cr2=0x7ffffffff000 pid=[0-9]+ reason=page fault: not-present write state=(killed|not responding)'
expect_re '\[run\] r3fault pid [0-9]+ exit status -1'
expect_re '\[user\] fault +cpu=[0-9]+ vector 13 .*reason=general protection fault state=(killed|not responding)'
expect_re '\[run\] r3priv pid [0-9]+ exit status -1'
expect_fixed "Kernel initialization successful."
expect_count '[[:alnum:]_.-]+@angelos:[^[:space:]]*[#$] ' 11

if [ "$FAILED" -ne 0 ]; then
    echo "[ring3-proof] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

echo "[ring3-proof] PASS - ring-3 argv, file read/write/readdir, lazy heap pages and bad-pointer checks work; page fault and #GP terminated only the child; shell stayed alive"
echo "[ring3-proof] serial   $CLEAN"
echo "[ring3-proof] serial   $SERIAL_DOC"
echo "[ring3-proof] image    $PNG"
