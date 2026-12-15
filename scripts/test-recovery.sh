#!/usr/bin/env bash
# Recovery test for the persistent directory store: create data, damage the
# primary ANGELDIR superblock on the host, boot again and require the backup
# superblock to recover the tree. The next boot must still see the data and the
# primary superblock must have been rewritten.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"
IMAGE="$ROOT/build/recovery.img"
VARS="$ROOT/build/OVMF_VARS-recovery.fd"
LOG1="$ROOT/build/recovery-1.log"
LOG2="$ROOT/build/recovery-2.log"
LOG3="$ROOT/build/recovery-3.log"

"$ROOT/scripts/make-image.sh" >/dev/null || exit 1
cp -f "$ROOT/build/AngelOS-baremetal.img" "$IMAGE"
cp -f "$OVMF_VARS" "$VARS"

boot() {
    local log="$1"
    local actions="$2"
    (eval "$actions") | timeout 75 "$ANGEL_QEMU" \
        -machine q35 -m 512M -cpu max -smp 2 -display none \
        -chardev stdio,id=con,mux=off \
        -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
        -no-reboot \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$VARS" \
        -drive format=raw,file="$IMAGE" \
        -monitor none >"$log" 2>&1
}

boot "$LOG1" "sleep 9; angel_set_root_password; angel_login; printf 'mkdir /home/angel/recover\\r'; sleep 2; printf 'write /home/angel/recover/note hello recovery\\r'; sleep 2; printf 'cat /home/angel/recover/note\\r'; sleep 1; printf 'vfs info\\r'; sleep 1; printf 'shutdown\\r'; sleep 2"

BASE="$(python3 - "$IMAGE" <<'PY'
import struct
import sys

data = open(sys.argv[1], 'rb').read()
header = data[512:1024]
if header[:8] != b'EFI PART':
    raise SystemExit('no GPT header')
entries_lba = struct.unpack_from('<Q', header, 72)[0]
count = struct.unpack_from('<I', header, 80)[0]
size = struct.unpack_from('<I', header, 84)[0]
for index in range(count):
    offset = entries_lba * 512 + index * size
    entry = data[offset:offset + size]
    if entry[:16] == b'\x00' * 16:
        continue
    first_lba = struct.unpack_from('<Q', entry, 32)[0]
    name = entry[56:128].decode('utf-16le', errors='ignore').split('\x00', 1)[0]
    if name == 'AngelData':
        print(first_lba)
        break
else:
    raise SystemExit('AngelData partition not found')
PY
)" || { echo "[recovery] could not locate AngelData" >&2; exit 1; }
echo "[recovery] AngelData LBA $BASE"

# Damage only the primary superblock. The backup at BASE+1 remains intact.
python3 - "$IMAGE" "$BASE" <<'PY'
import sys

path = sys.argv[1]
base = int(sys.argv[2])
with open(path, 'r+b') as image:
    image.seek(base * 512)
    image.write(b'\x00' * 512)
    image.flush()
PY

boot "$LOG2" "sleep 9; angel_login; printf 'cat /home/angel/recover/note\\r'; sleep 2; printf 'vfs info\\r'; sleep 1; printf 'shutdown\\r'; sleep 2"
boot "$LOG3" "sleep 9; angel_login; printf 'cat /home/angel/recover/note\\r'; sleep 2; printf 'vfs info\\r'; sleep 1; printf 'shutdown\\r'; sleep 2"

clean() { sed 's/\x1b\[[0-9;]*m//g' "$1"; }
clean "$LOG1" >"$ROOT/build/recovery-1-clean.log"
clean "$LOG2" >"$ROOT/build/recovery-2-clean.log"
clean "$LOG3" >"$ROOT/build/recovery-3-clean.log"

FAILED=0
expect() {
    if grep -qF -- "$2" "$1"; then
        echo "  ok    $2"
    else
        echo "  FAIL  missing in $(basename "$1"): $2"
        FAILED=$((FAILED + 1))
    fi
}
expect "$ROOT/build/recovery-1-clean.log" "hello recovery"
expect "$ROOT/build/recovery-1-clean.log" "persistent on AngelData"
expect "$ROOT/build/recovery-2-clean.log" "hello recovery"
expect "$ROOT/build/recovery-2-clean.log" "persistent directories: PASS"
expect "$ROOT/build/recovery-3-clean.log" "hello recovery"
expect "$ROOT/build/recovery-3-clean.log" "persistent directories: PASS"

if python3 - "$IMAGE" "$BASE" <<'PY'
import sys

path = sys.argv[1]
base = int(sys.argv[2])
with open(path, 'rb') as image:
    image.seek(base * 512)
    magic = image.read(8)
print('[recovery] primary superblock magic:', magic.decode('ascii', errors='replace'))
raise SystemExit(0 if magic == b'ANGELDIR' else 1)
PY
then
    echo "  ok    primary superblock was healed from backup"
else
    echo "  FAIL  primary superblock was not healed"
    FAILED=$((FAILED + 1))
fi

if [ "$FAILED" -ne 0 ]; then
    echo "[recovery] FAILED: $FAILED checks" >&2
    exit 1
fi
echo "[recovery] PASS: primary superblock damage recovered from backup"
