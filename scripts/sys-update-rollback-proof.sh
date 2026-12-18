#!/usr/bin/env bash
# End-to-end rollback proof under QEMU/OVMF.
#
#   1. builds the normal image (loader + KERNEL.ELF),
#   2. stages a broken KERNEL.NEW (a valid ELF64 header around a tiny stub that
#      exits QEMU before the kernel can confirm the update) and a pending
#      EFI/BOOT/UPDATE.STA marker on the disk,
#   3. boots the same disk twice: the loader counts attempts 1/2 and 2/2 and
#      starts KERNEL.NEW each time; no confirmation is written,
#   4. boots a third time: the attempts are exhausted, the loader rolls back
#      to KERNEL.ELF and marks the update failed; AngelOS starts normally,
#   5. boots a fourth time: the failed marker keeps the loader on KERNEL.ELF
#      and `update check` still reports the failed update.
#
# Log: docs/images/latest/sys-update-rollback.log
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

export PATH="$ROOT/build/tools/root/usr/bin:$ROOT/build/tools/root/usr/sbin:$ROOT/build/tools/root/sbin:$PATH"
if [ -d "$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu" ]; then
    export LD_LIBRARY_PATH="$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu:$ROOT/build/tools/root/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi

IMAGE="$ROOT/build/sys-update-rollback.img"
VARS="$ROOT/build/OVMF_VARS-sys-update-rollback.fd"
OUT_LOG="$ROOT/docs/images/latest/sys-update-rollback.log"
LOG1="$ROOT/build/sys-update-rollback-boot1.log"
LOG2="$ROOT/build/sys-update-rollback-boot2.log"
LOG3="$ROOT/build/sys-update-rollback-boot3.log"
LOG4="$ROOT/build/sys-update-rollback-boot4.log"
BROKEN="$ROOT/build/sys-update-broken-kernel-new.elf"
MARKER="$ROOT/build/sys-update-rollback-UPDATE.STA"

mkdir -p "$ROOT/build" "$ROOT/docs/images/latest"

# 1. Normal image: release loader and the real KERNEL.ELF.
ANGEL_UPDATE_TEST_KEY=0 ANGEL_LOCAL_FIXTURE=0 ANGEL_IMAGE_MB=128 \
    bash "$ROOT/scripts/make-image.sh" >/dev/null

# 2. Valid ELF64 wrapper with a stub that reports through QEMU's isa-debug-exit
#    device (out 0xf4 = 0x10 ends the VM) instead of running a real kernel. The
#    loader accepts and starts it; the kernel never confirms the update.
python3 - "$BROKEN" "$MARKER" <<'PY'
import hashlib, pathlib, struct, sys
broken_path, marker_path = sys.argv[1:3]
# mov dx, 0x00f4 ; mov eax, 0x10 ; out dx, eax ; hlt
code = bytes.fromhex("66 ba f4 00 b8 10 00 00 00 ef f4")
offset = 0x100
size = offset + len(code)
elf = bytearray(size)
elf[0:4] = b"\x7fELF"
elf[4] = 2      # ELFCLASS64
elf[5] = 1      # ELFDATA2LSB
elf[6] = 1      # EV_CURRENT
struct.pack_into(
    "<HHIQQQIHHHHHH", elf, 16,
    2,            # ET_EXEC
    62,           # EM_X86_64
    1,            # EV_CURRENT
    0x4000000,    # e_entry
    64,           # e_phoff
    0,            # e_shoff
    0,            # e_flags
    64,           # e_ehsize
    56,           # e_phentsize
    1,            # e_phnum
    0, 0, 0,
)
struct.pack_into(
    "<IIQQQQQQ", elf, 64,
    1,            # PT_LOAD
    7,            # PF_R | PF_W | PF_X
    offset,       # p_offset
    0x4000000,    # p_vaddr
    0x4000000,    # p_paddr
    len(code),    # p_filesz
    len(code),    # p_memsz
    0x1000,       # p_align
)
elf[offset:offset + len(code)] = code
pathlib.Path(broken_path).write_bytes(elf)
marker = (
    "version=1\n"
    "state=pending\n"
    "attempts=0\n"
    f"size={len(elf)}\n"
    f"sha256={hashlib.sha256(elf).hexdigest()}\n"
)
pathlib.Path(marker_path).write_text(marker, encoding="utf-8")
print(f"[sys-update-rollback] broken KERNEL.NEW {len(elf)} bytes sha256 {hashlib.sha256(elf).hexdigest()[:16]}")
PY

cp -f "$ROOT/build/AngelOS-baremetal.img" "$IMAGE"
cp -f "$OVMF_VARS" "$VARS"
OFFSET_BYTES=$((2048 * 512))
mcopy -i "$IMAGE@@$OFFSET_BYTES" -o "$BROKEN" ::/EFI/BOOT/KERNEL.NEW
mcopy -i "$IMAGE@@$OFFSET_BYTES" -o "$MARKER" ::/EFI/BOOT/UPDATE.STA
rm -f "$LOG1" "$LOG2" "$LOG3" "$LOG4"

run_qemu() {
    local log="$1" timeout_s="$2" actions="$3"
    (
        eval "$actions"
    ) | timeout "$timeout_s" "$ANGEL_QEMU" \
        -machine q35 -m 512M -cpu max -smp 2 -display none \
        -chardev stdio,id=con \
        -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
        -no-reboot \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
        -netdev user,id=net0 \
        -device e1000,netdev=net0,mac=52:54:00:12:34:56 \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$VARS" \
        -drive if=ide,index=0,format=raw,file="$IMAGE" \
        -monitor none >"$log" 2>&1 || true
}

echo "[sys-update-rollback] boot 1: marker pending, loader starts broken KERNEL.NEW (1/2)"
run_qemu "$LOG1" 60 'sleep 50'

echo "[sys-update-rollback] boot 2: loader starts broken KERNEL.NEW again (2/2)"
run_qemu "$LOG2" 60 'sleep 50'

echo "[sys-update-rollback] boot 3: attempts exhausted, loader falls back to KERNEL.ELF and AngelOS boots"
run_qemu "$LOG3" 190 '
sleep 16
angel_first_boot
sleep 2
printf "\r"
sleep 1
printf "angel\r"
sleep 1
printf "angelpass\r"
sleep 1
printf "angelpass\r"
sleep 1
printf "\r"
sleep 1
printf "\r"
sleep 1
printf "\r"
sleep 3
printf "su root\r"
sleep 1
printf "angelos\r"
sleep 2
printf "update check\r"
sleep 3
printf "shutdown -y\r"
sleep 3
'

echo "[sys-update-rollback] boot 4: failed marker keeps the loader on KERNEL.ELF"
run_qemu "$LOG4" 95 '
sleep 16
angel_login
sleep 3
printf "update check\r"
sleep 3
printf "shutdown -y\r"
sleep 3
'

strip_ansi() {
    sed 's/\x1b\[[0-9;?]*[A-Za-z]//g' "$1" | tr -d '\r'
}
strip_ansi "$LOG1" >"$ROOT/build/sys-update-rollback-boot1-clean.log"
strip_ansi "$LOG2" >"$ROOT/build/sys-update-rollback-boot2-clean.log"
strip_ansi "$LOG3" >"$ROOT/build/sys-update-rollback-boot3-clean.log"
strip_ansi "$LOG4" >"$ROOT/build/sys-update-rollback-boot4-clean.log"
mtype -i "$IMAGE@@$OFFSET_BYTES" ::/EFI/BOOT/UPDATE.STA >"$ROOT/build/sys-update-rollback-final-marker.txt" 2>/dev/null || true

{
    echo "== AngelOS system update rollback proof =="
    echo "broken KERNEL.NEW: $(stat -c%s "$BROKEN") bytes sha256 $(sha256sum "$BROKEN" | cut -d' ' -f1)"
    echo "max attempts: 2 (libs/angel-update MAX_ATTEMPTS)"
    echo
    echo "== boot 1: pending marker, attempt 1/2 starts broken KERNEL.NEW =="
    cat "$ROOT/build/sys-update-rollback-boot1-clean.log"
    echo
    echo "== boot 2: pending marker, attempt 2/2 starts broken KERNEL.NEW =="
    cat "$ROOT/build/sys-update-rollback-boot2-clean.log"
    echo
    echo "== boot 3: attempts exhausted, rollback to KERNEL.ELF, normal system start =="
    cat "$ROOT/build/sys-update-rollback-boot3-clean.log"
    echo
    echo "== boot 4: failed marker, loader stays on KERNEL.ELF =="
    cat "$ROOT/build/sys-update-rollback-boot4-clean.log"
    echo
    echo "== final EFI/BOOT/UPDATE.STA on the disk =="
    cat "$ROOT/build/sys-update-rollback-final-marker.txt"
} >"$OUT_LOG"

FAILED=0
expect() {
    if grep -qF -- "$2" "$1"; then
        echo "  ok    $2"
    else
        echo "  FAIL  missing in $(basename "$1"): $2"
        FAILED=$((FAILED + 1))
    fi
}
reject() {
    if grep -qF -- "$2" "$1"; then
        echo "  FAIL  unexpected in $(basename "$1"): $2"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    absent: $2"
    fi
}

B1="$ROOT/build/sys-update-rollback-boot1-clean.log"
B2="$ROOT/build/sys-update-rollback-boot2-clean.log"
B3="$ROOT/build/sys-update-rollback-boot3-clean.log"
B4="$ROOT/build/sys-update-rollback-boot4-clean.log"
M="$ROOT/build/sys-update-rollback-final-marker.txt"

expect "$B1" "[loader] update     pending update; trying KERNEL.NEW"
expect "$B1" "[loader] update     marker pending | attempts 1/2"
expect "$B1" "[loader] file       KERNEL.NEW"
expect "$B1" "[loader] kernel"
expect "$B1" "[loader] jump"
reject "$B1" "[update] boot confirmed"

expect "$B2" "[loader] update     pending update; trying KERNEL.NEW"
expect "$B2" "[loader] update     marker pending | attempts 2/2"
expect "$B2" "[loader] file       KERNEL.NEW"
expect "$B2" "[loader] kernel"
reject "$B2" "[update] boot confirmed"

expect "$B3" "[loader] update     update attempts exhausted; rolling back to KERNEL.ELF"
expect "$B3" "[loader] update     marker failed | attempts 2/2"
expect "$B3" "[loader] file       KERNEL.ELF"
expect "$B3" "Setup complete. Welcome to AngelOS!"
expect "$B3" "[update] marker     failed | attempts 2/2"
expect "$B3" "[update] state      last update failed; the loader uses EFI/BOOT/KERNEL.ELF"
reject "$B3" "[loader] file       KERNEL.NEW"

expect "$B4" "[loader] update     failed update marker; booting KERNEL.ELF"
expect "$B4" "[loader] file       KERNEL.ELF"
expect "$B4" "[update] marker     failed | attempts 2/2"
expect "$M" "state=failed"
expect "$M" "attempts=2"

if [ "$FAILED" -ne 0 ]; then
    echo "[sys-update-rollback] FAILED: $FAILED checks; logs: $LOG1 $LOG2 $LOG3 $LOG4" >&2
    exit 1
fi
echo "[sys-update-rollback] PASS - broken KERNEL.NEW tried twice, rolled back to KERNEL.ELF, marker failed"
echo "[sys-update-rollback] log: $OUT_LOG"
