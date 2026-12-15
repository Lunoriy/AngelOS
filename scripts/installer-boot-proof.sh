#!/usr/bin/env bash
# Installer boot proof: the installer writes a disk, and that disk boots alone.
#
#   bash scripts/installer-boot-proof.sh
#
# The installer image is the standalone UEFI installer from Route 2c of
# docs/handbook/04-install-on-hardware.md. It boots straight into its own
# `installer>` prompt and reads its commands from COM1.
#
# Four QEMU runs, each with its own serial log in build/installer-boot/:
#
#   01-refuse-boot-disk  `install 0` is refused: disk 0 is the installer medium
#   02-refuse-no-erase   `install 1` with a word that is not ERASE writes nothing
#   03-install           `install 1` then ERASE writes the target and verifies it
#   04-boot-installed    the target alone: loader, kernel and the shell prompt
#
# The script fails when a refusal line is missing, when a refused run changes
# the target disk, when the install does not report PASS, or when the installed
# disk does not reach the shell prompt. The exit code of QEMU is never trusted.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

OUT="$ROOT/build/installer-boot"
INSTALLER_IMG="$ROOT/build/AngelOS-installer.img"
TARGET="$OUT/target.img"
# 160 MiB on purpose: the medium must be large enough to be a target, so the
# refusal of disk 0 in run 01 can only come from its boot signature and not
# from its size.
INSTALLER_MB="${ANGEL_INSTALLER_MB:-160}"
TARGET_MB="${ANGEL_TARGET_MB:-128}"

mkdir -p "$OUT"
rm -f "$OUT"/*.log "$OUT"/*.txt "$OUT"/*.fifo "$OUT"/OVMF_VARS-*.fd

FAILED=0
QEMU_PID=""
QEMU_IN=""
LOG=""
BLANK_SHA=""

note() { printf '[proof] %s\n' "$*"; }
ok() { printf '  ok    %s\n' "$*"; }
bad() { printf '  FAIL  %s\n' "$*" >&2; FAILED=$((FAILED + 1)); }
sha() { sha256sum "$1" | cut -d' ' -f1; }

stop_guest() {
    if [ -n "${QEMU_IN:-}" ]; then
        exec {QEMU_IN}>&-
        QEMU_IN=""
    fi
    if [ -n "${QEMU_PID:-}" ]; then
        kill "$QEMU_PID" 2>/dev/null || true
        wait "$QEMU_PID" 2>/dev/null || true
        QEMU_PID=""
    fi
}

# The proof file holds the lines that matter, so the job summary needs no
# download. It is rewritten after every run and also before a failure exits.
write_proof() {
    {
        echo "installer boot proof"
        echo "target disk:             build/installer-boot/target.img (${TARGET_MB} MiB)"
        echo "installer medium:        build/AngelOS-installer.img (${INSTALLER_MB} MiB)"
        echo "target sha256 before:    ${BLANK_SHA:-not created}"
        if [ -f "$TARGET" ]; then
            echo "target sha256 now:       $(sha "$TARGET")"
        fi
        echo
        for name in 01-refuse-boot-disk 02-refuse-no-erase 03-install 04-boot-installed; do
            echo "== ${name}"
            if [ -f "$OUT/${name}.log" ]; then
                sed -e 's/\x1b\[[0-9;]*m//g' -e 's/\r*$//' "$OUT/${name}.log" |
                    grep -E \
                        '^\[installer\] (disks|disk [0-9]|confirm|error|aborted|write|verify|install|next)|^\[loader\]|^\[ boot \] ready|^\[ vfs \] store|^\[ pm *\] power|^root@angelos' ||
                    true
            else
                echo "(no log)"
            fi
            echo
        done
    } >"$OUT/proof.txt"
}

die() {
    printf '[proof] FAIL  %s\n' "$*" >&2
    stop_guest
    if [ -n "$LOG" ] && [ -f "$LOG" ]; then
        printf -- '----- last 20 lines of %s\n' "$LOG" >&2
        tail -n 20 "$LOG" >&2 || true
        printf -- '-----\n' >&2
    fi
    write_proof
    printf '[proof] the serial logs are in %s\n' "$OUT" >&2
    exit 1
}

# One guest: a fresh OVMF variables store per run, so no boot entry from an
# earlier run can point the firmware at a disk that is no longer attached.
start_guest() { # $1 run name, then the -drive arguments
    local name="$1"
    shift
    LOG="$OUT/${name}.log"
    local vars="$OUT/OVMF_VARS-${name}.fd"
    local fifo="$OUT/${name}.fifo"
    rm -f "$LOG" "$LOG.txt" "$fifo"
    mkfifo "$fifo"
    cp -f "$OVMF_VARS" "$vars"
    "$ANGEL_QEMU" \
        -machine q35 -m 512M -cpu max -smp 2 \
        -display none -serial stdio -monitor none -no-reboot \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$vars" \
        "$@" <"$fifo" >"$LOG" 2>&1 &
    QEMU_PID=$!
    exec {QEMU_IN}>"$fifo"
    note "run ${name}"
}

send() {
    printf '%s\r' "$*" >&"$QEMU_IN" || die "could not type '$*' into the guest; it stopped"
}

# Serial output is coloured and ends its lines with CR, so every match and
# every stored copy runs through strip_to.
strip_to() { # $1 destination file
    sed -e 's/\x1b\[[0-9;]*m//g' -e 's/\r*$//' "$LOG" >"$1"
}

wait_for() { # $1 extended regex, $2 timeout in seconds, $3 what it proves
    local pattern="$1" budget="$2" label="$3"
    local deadline=$((SECONDS + budget))
    while [ "$SECONDS" -lt "$deadline" ]; do
        strip_to "$OUT/.poll.txt" 2>/dev/null || true
        if grep -qE -- "$pattern" "$OUT/.poll.txt"; then
            return 0
        fi
        sleep 1
    done
    bad "nothing on the serial log within ${budget}s: ${label}"
    return 1
}

check_log() { # $1 extended regex, $2 what it proves
    strip_to "$LOG.txt"
    if grep -qE -- "$1" "$LOG.txt"; then
        ok "$2"
    else
        bad "$2"
    fi
}

check_absent() { # $1 extended regex, $2 what it proves
    strip_to "$LOG.txt"
    if grep -qE -- "$1" "$LOG.txt"; then
        bad "$2"
    else
        ok "$2"
    fi
}

finish_run() {
    stop_guest
    strip_to "$LOG.txt"
    write_proof
}

installer_prompt() { # $1 run name
    wait_for 'installer> ' 120 "the installer prompt in run $1" ||
        die "run $1 did not reach the installer prompt"
}

note "building the installer image (${INSTALLER_MB} MiB)"
if ! ANGEL_INSTALLER_MB="$INSTALLER_MB" bash "$ROOT/scripts/make-installer.sh" >"$OUT/make-installer.log" 2>&1; then
    die "scripts/make-installer.sh failed; see $OUT/make-installer.log"
fi
[ -f "$INSTALLER_IMG" ] || die "no $INSTALLER_IMG after make-installer.sh"
note "installer image: $(stat -c%s "$INSTALLER_IMG") bytes"

if [ "$TARGET_MB" -lt 128 ]; then
    die "the target must be at least 128 MiB, but ANGEL_TARGET_MB=$TARGET_MB"
fi
note "creating an empty ${TARGET_MB} MiB target disk"
rm -f "$TARGET"
truncate -s "${TARGET_MB}M" "$TARGET"
BLANK_SHA="$(sha "$TARGET")"
note "target sha256 before any run: $BLANK_SHA"
write_proof

# ---------------------------------------------------------------- run 01
note "run 01: the boot disk must be refused as a target"
start_guest 01-refuse-boot-disk \
    -drive if=ide,index=0,format=raw,file="$INSTALLER_IMG" \
    -drive if=ide,index=1,format=raw,file="$TARGET"
installer_prompt 01
check_log '\[installer\] disk 0[[:space:]]+.*writable \| BOOT DISK$' \
    "disk 0 is listed as a writable BOOT DISK, so only its signature can refuse it"
check_log '\[installer\] disk 1[[:space:]]+.*writable \| target candidate$' \
    "disk 1 is listed as a writable target candidate"
send install 0
wait_for '\[installer\] error[[:space:]]+disk 0 is not a writable 128\+ MiB target \(or is the boot disk\)' 60 \
    "the refusal of disk 0" ||
    die "install 0 was not refused"
check_log '\[installer\] error[[:space:]]+disk 0 is not a writable 128\+ MiB target \(or is the boot disk\)' \
    "refusal 1/2: disk 0 is refused, and it is not a size refusal"
finish_run
if [ "$(sha "$TARGET")" = "$BLANK_SHA" ]; then
    ok "the target is unchanged after the boot-disk refusal"
else
    bad "the target changed after the boot-disk refusal"
fi

# ---------------------------------------------------------------- run 02
note "run 02: a missing ERASE word must write nothing"
start_guest 02-refuse-no-erase \
    -drive if=ide,index=0,format=raw,file="$INSTALLER_IMG" \
    -drive if=ide,index=1,format=raw,file="$TARGET"
installer_prompt 02
send install 1
wait_for '\[installer\] confirm[[:space:]]+type ERASE to replace the partition table' 60 \
    "the typed confirmation prompt" ||
    die "install 1 did not ask for the confirmation word"
send yes
wait_for '\[installer\] aborted[[:space:]]+confirmation was not ERASE' 60 \
    "the abort after a wrong word" ||
    die "a wrong confirmation word was not refused"
check_log 'confirm> yes' "the wrong word reached the installer"
check_log '\[installer\] aborted[[:space:]]+confirmation was not ERASE' \
    "refusal 2/2: confirmation was not ERASE"
finish_run
if [ "$(sha "$TARGET")" = "$BLANK_SHA" ]; then
    ok "the target is unchanged after the missing ERASE"
else
    bad "the target changed although the confirmation word was wrong"
fi

# ---------------------------------------------------------------- run 03
note "run 03: the installer writes the empty second disk"
start_guest 03-install \
    -drive if=ide,index=0,format=raw,file="$INSTALLER_IMG" \
    -drive if=ide,index=1,format=raw,file="$TARGET"
installer_prompt 03
send install 1
wait_for '\[installer\] confirm[[:space:]]+type ERASE to replace the partition table' 60 \
    "the typed confirmation prompt" ||
    die "install 1 did not ask for the confirmation word"
send ERASE
wait_for '\[installer\] install[[:space:]]+disk 1: PASS' 300 "the finished install" ||
    die "the installer did not report 'install disk 1: PASS'"
check_log 'confirm> ERASE' "the word ERASE reached the installer"
check_log '\[installer\] verify[[:space:]]+GPT primary\+backup, FAT32, BOOTX64.EFI' \
    "the installer read the partition table, the ESP and the loader back"
check_log '\[installer\] verify[[:space:]]+.*KERNEL.ELF.*: PASS' \
    "the installer read the kernel back with a matching payload"
check_log '\[installer\] install[[:space:]]+disk 1: PASS' "install 1: PASS"
# The installer has no power-off command: it returns to its own prompt. The
# flush and the readback above happened before PASS, so stopping QEMU here is
# the power-off of this run, and run 04 is the proof that nothing was lost.
finish_run
if [ "$(sha "$TARGET")" != "$BLANK_SHA" ]; then
    ok "the target changed: the installer wrote to disk 1"
else
    bad "the target is unchanged after a reported PASS"
fi
if [ "$(dd if="$TARGET" bs=1 skip=512 count=8 status=none)" = "EFI PART" ]; then
    ok "the target carries a GPT header at LBA 1"
else
    bad "no GPT header at LBA 1 of the target"
fi

# ---------------------------------------------------------------- run 04
note "run 04: boot the installed disk alone"
start_guest 04-boot-installed \
    -drive if=ide,index=0,format=raw,file="$TARGET"
wait_for 'root@angelos:.*# ' 180 "the shell prompt from the installed disk" ||
    die "the installed disk did not reach the shell prompt"
check_log '\[loader\] file[[:space:]]+KERNEL.ELF' "the loader read KERNEL.ELF from the installed disk"
check_log '\[loader\] handoff[[:space:]]+ExitBootServices' "the loader handed over to the kernel"
check_log '\[ boot \] ready[[:space:]]+[0-9]+ ms to shell prompt' "the kernel reported its time to the shell prompt"
check_log '\[ vfs \] store[[:space:]]+AngelData' "the VFS found the AngelData partition the installer wrote"
check_absent '\[installer\]' "no installer line in this log: the payload came from the installed disk"
send 'shutdown now'
if wait_for '\[ pm[[:space:]]*\] power[[:space:]]+S5' 60 "the ACPI S5 power off"; then
    ok "the installed system powered off through ACPI S5"
fi
finish_run

write_proof
if [ "$FAILED" -ne 0 ]; then
    printf '[proof] %d check(s) failed; the serial logs are in %s\n' "$FAILED" "$OUT" >&2
    exit 1
fi
printf '[proof] PASS - the installer refused twice, wrote disk 1, and disk 1 booted alone to the shell prompt\n'
