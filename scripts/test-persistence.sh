#!/usr/bin/env bash
# Four real boots against the same writable image. The first boot creates a
# directory, a file with content and a password-protected account; the second
# boot must find all three, then removes the file; the third removes the
# directory and account, and the fourth must see neither. QEMU/OVMF is the only
# evidence used.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"
IMAGE="$ROOT/build/persistence.img"
VARS="$ROOT/build/OVMF_VARS-persistence.fd"
LOG1="$ROOT/build/persistence-1.log"
LOG2="$ROOT/build/persistence-2.log"
LOG3="$ROOT/build/persistence-3.log"
LOG4="$ROOT/build/persistence-4.log"

cp -f "$ROOT/build/AngelOS-baremetal.img" "$IMAGE"
cp -f "$OVMF_VARS" "$VARS"

boot() {
    local log="$1"
    local actions="$2"
    (
        eval "$actions"
    ) | timeout 75 "$ANGEL_QEMU" \
        -machine q35 -m 512M -cpu max -smp 2 -display none \
        -chardev stdio,id=con,mux=off \
        -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
        -no-reboot \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$VARS" \
        -drive format=raw,file="$IMAGE" \
        -monitor none >"$log" 2>&1
}

boot "$LOG1" "sleep 9; angel_set_root_password; angel_login; printf 'mkdir /home/angel/keep\r'; sleep 2; printf 'write /home/angel/keep/note hello angel\r'; sleep 2; printf 'cat /home/angel/keep/note\r'; sleep 1; printf 'ls /home/angel/keep\r'; sleep 1; printf 'ls /home/angel\r'; sleep 1; printf 'vfs info\r'; sleep 1; printf 'useradd bob\r'; sleep 2; printf 'secret\r'; sleep 1; printf 'secret\r'; sleep 2; printf 'passwd bob\r'; sleep 2; printf 'secret\r'; sleep 1; printf 'secret\r'; sleep 2; printf 'passwd -s bob\r'; sleep 1; printf 'shutdown\r'; sleep 2"
boot "$LOG2" "sleep 9; angel_login; printf 'cat /home/angel/keep/note\r'; sleep 2; printf 'ls /home/angel/keep\r'; sleep 1; printf 'rm /home/angel/keep/note\r'; sleep 2; printf 'cat /home/angel/keep/note\r'; sleep 1; printf 'ls /home/angel/keep\r'; sleep 1; printf 'ls /home/angel\r'; sleep 2; printf 'vfs info\r'; sleep 1; printf 'passwd -s bob\r'; sleep 2; printf 'users\r'; sleep 1; printf 'shutdown\r'; sleep 2"
boot "$LOG3" "sleep 9; angel_login; printf 'rmdir /home/angel/keep\r'; sleep 2; printf 'ls /home/angel\r'; sleep 1; printf 'vfs info\r'; sleep 1; printf 'userdel bob\r'; sleep 2; printf 'ls /home\r'; sleep 1; printf 'shutdown\r'; sleep 2"
boot "$LOG4" "sleep 9; angel_login; printf 'cat /home/angel/keep/note\r'; sleep 2; printf 'ls /home/angel\r'; sleep 2; printf 'vfs info\r'; sleep 1; printf 'users\r'; sleep 1; printf 'shutdown\r'; sleep 2"

clean() { sed 's/\x1b\[[0-9;]*m//g' "$1"; }
clean "$LOG1" >"$ROOT/build/persistence-1-clean.log"
clean "$LOG2" >"$ROOT/build/persistence-2-clean.log"
clean "$LOG3" >"$ROOT/build/persistence-3-clean.log"
clean "$LOG4" >"$ROOT/build/persistence-4-clean.log"

FAILED=0
expect() {
    if grep -qF -- "$2" "$1"; then
        echo "  ok    $2"
    else
        echo "  FAIL  missing in $(basename "$1"): $2"
        FAILED=$((FAILED + 1))
    fi
}
expect "$ROOT/build/persistence-1-clean.log" "[vfs] mkdir     /home/angel/keep"
expect "$ROOT/build/persistence-1-clean.log" "[vfs] write     /home/angel/keep/note (11 bytes, mode=0o644)"
expect "$ROOT/build/persistence-1-clean.log" "hello angel"
expect "$ROOT/build/persistence-1-clean.log" "[users] useradd   bob"
expect "$ROOT/build/persistence-1-clean.log" "[users] passwd    bob updated"
expect "$ROOT/build/persistence-2-clean.log" "hello angel"
expect "$ROOT/build/persistence-2-clean.log" "[vfs] rm        /home/angel/keep/note"
expect "$ROOT/build/persistence-2-clean.log" "[vfs] error     cat /home/angel/keep/note: file does not exist"
expect "$ROOT/build/persistence-2-clean.log" "[vfs] entry     keep"
expect "$ROOT/build/persistence-2-clean.log" "persistent directories"
expect "$ROOT/build/persistence-2-clean.log" "[users] passwd    bob: unlocked, password set"
expect "$ROOT/build/persistence-2-clean.log" "[users] account   bob"
expect "$ROOT/build/persistence-3-clean.log" "[vfs] rmdir     /home/angel/keep"
expect "$ROOT/build/persistence-3-clean.log" "0 entries"
expect "$ROOT/build/persistence-3-clean.log" "[users] userdel   bob uid=1001 removed"
if grep -qF "entry     keep" "$ROOT/build/persistence-4-clean.log"; then
    echo "  FAIL  removed directory still listed after reboot"
    FAILED=$((FAILED + 1))
else
    echo "  ok    removed directory is gone after reboot"
fi
expect "$ROOT/build/persistence-4-clean.log" "0 entries"
expect "$ROOT/build/persistence-4-clean.log" "persistent on AngelData"
if grep -qF "[users] account   bob" "$ROOT/build/persistence-4-clean.log"; then
    echo "  FAIL  deleted account still listed after reboot"
    FAILED=$((FAILED + 1))
else
    echo "  ok    deleted account is gone after reboot"
fi
expect "$ROOT/build/persistence-4-clean.log" "[vfs] error     cat /home/angel/keep/note: file does not exist"
expect "$ROOT/build/persistence-4-clean.log" "[users] account   root"

if [ "$FAILED" -ne 0 ]; then
    echo "[persistence] FAILED: $FAILED checks" >&2
    exit 1
fi
echo "[persistence] PASS: directories, files and accounts survived real reboots"
