#!/usr/bin/env bash
# Headless end-to-end boot test: OVMF -> loader -> separate KERNEL.ELF ->
# AngelOS! -> angel shell -> commands.
#
#   scripts/test.sh
#
# Drives real keyboard input through the emulated UART, then asserts on the
# serial log. The kernel must actually boot and answer; the Bluetooth controller
# is a protocol test double on COM2, not a radio.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

LOG="$ROOT/build/serial.log"
mkdir -p "$ROOT/build"
export PATH="$HOME/.cargo/bin:$PATH"
# Host tests read the anti-aliased font atlases; build.sh regenerates them too.
python3 "$ROOT/scripts/gen-font-hd.py" >/dev/null || exit 1

# Live serial log and the prompt-aware wait helpers for the QEMU driver.
TEST_LOG="$LOG"
TEST_CLEAN="$ROOT/build/serial-live.log"
TEST_WINDOW="$ROOT/build/serial-live.window"
# shellcheck source=scripts/testlib.sh
. "$ROOT/scripts/testlib.sh"

# Native Git crate on the AngelFS test harness: init, two commits, index bytes,
# checkout and error paths. The test also exports build/git-test-repo for the
# real host git check below.
echo "[test] git host test"
if ! cargo test -p angelgit --target x86_64-unknown-linux-gnu >"$ROOT/build/git-host.log" 2>&1; then
    echo "  FAIL  git host test, see build/git-host.log"
    exit 1
fi
echo "[test] git host test: PASS"

# Real Git proof on the exported repository, copied to a temporary directory so
# host git never sees the project checkout.
if command -v git >/dev/null 2>&1 && [ -d "$ROOT/build/git-test-repo/.git" ]; then
    GIT_TMP="$(mktemp -d)"
    cp -R "$ROOT/build/git-test-repo/." "$GIT_TMP/"
    if git -C "$GIT_TMP" fsck --strict --no-progress >"$ROOT/build/git-fsck.log" 2>&1 \
        && git -C "$GIT_TMP" cat-file -p HEAD >/dev/null 2>>"$ROOT/build/git-fsck.log" \
        && git -C "$GIT_TMP" log --oneline >/dev/null 2>>"$ROOT/build/git-fsck.log"; then
        echo "[test] git fsck --strict: PASS"
    else
        echo "  FAIL  git rejected build/git-test-repo, see build/git-fsck.log"
        rm -rf "$GIT_TMP"
        exit 1
    fi
    rm -rf "$GIT_TMP"
else
    echo "[test] git not installed or export missing: git fsck skipped"
fi

# Shell-path proof: the repo created through git init/add/commit/branch/checkout
# commands on AngelFS, checked with host git for strict objects, history, the
# system account identity and a clean index after checkout.
SHELL_REPO="$ROOT/build/git-shell-repo"
if command -v git >/dev/null 2>&1 && [ -d "$SHELL_REPO/.git" ]; then
    GIT_TMP="$(mktemp -d)"
    cp -R "$SHELL_REPO/." "$GIT_TMP/"
    GIT_LOG="$ROOT/build/git-shell-check.log"
    GIT_HISTORY="$ROOT/build/git-shell-log.log"
    if git -C "$GIT_TMP" fsck --strict --no-progress >"$GIT_LOG" 2>&1 \
        && git -C "$GIT_TMP" log --oneline --all >"$GIT_HISTORY" 2>>"$GIT_LOG" \
        && grep -q "first commit" "$GIT_HISTORY" \
        && grep -q "second commit" "$GIT_HISTORY" \
        && [ "$(git -C "$GIT_TMP" branch --show-current)" = "feature" ] \
        && [ "$(git -C "$GIT_TMP" log main -1 --format='%an <%ae>|%cn <%ce>')" = "root <root@angelos.local>|root <root@angelos.local>" ] \
        && [ -z "$(git -C "$GIT_TMP" status --porcelain)" ]; then
        echo "[test] git shell workflow fsck/log: PASS"
    else
        echo "  FAIL  git shell workflow check, see build/git-shell-check.log"
        rm -rf "$GIT_TMP"
        exit 1
    fi
    rm -rf "$GIT_TMP"
else
    echo "[test] git not installed or shell export missing: shell git check skipped"
fi


bash "$ROOT/scripts/test-browser.sh" || exit 1

rustc --edition 2021 --test "$ROOT/tests/orbital.rs" -o "$ROOT/build/orbital-test" || exit 1
"$ROOT/build/orbital-test" || exit 1

"$ROOT/scripts/build.sh" >/dev/null || exit 1

# Audio probe: host tests for the HDA driver, then one QEMU run with a WAV
# capture device and the guest shell command `tone 440 300`. Bounded to 30 s.
echo "[test] audio probe"
if timeout -k 2 30 "$ROOT/scripts/test-audio.sh" >"$ROOT/build/audio-probe-test.log" 2>&1; then
    sed -n '/^\[audio\]/p' "$ROOT/build/audio-probe-test.log" | tail -n 8
else
    echo "  FAIL  audio probe, see build/audio-probe-test.log"
    tail -n 30 "$ROOT/build/audio-probe-test.log" >&2
    exit 1
fi

# Boot from the real GPT/FAT image so AHCI and the GPT parser run against the
# same block device that a USB stick would expose.
"$ROOT/scripts/make-image.sh" >/dev/null || exit 1

# A separate 8 MiB raw disk for the NVMe path. The first bytes are a known
# payload, so the test proves that the controller read the namespace rather
# than a stale buffer.
NVME_IMG="$ROOT/build/nvme-test.img"
python3 - "$NVME_IMG" <<'PY'
import sys
path = sys.argv[1]
data = bytearray(8 * 1024 * 1024)
data[0:16] = b"ANGEL-NVME-TEST!"
with open(path, "wb") as image:
    image.write(data)
PY

# HCI test controller on the second UART. This is a protocol test double, not
# a Bluetooth radio; the kernel's H4 transport still has to pass real packets.
BT_SOCK="$ROOT/build/bt-hci.sock"
BT_LOG="$ROOT/build/bt-hci.log"
rm -f "$BT_SOCK"
python3 "$ROOT/scripts/bt-hci-emulator.py" --socket "$BT_SOCK" --log "$BT_LOG" >"$ROOT/build/bt-hci-stdout.log" 2>&1 &
BT_PID=$!
cleanup_bt() {
    if [ -n "${BT_PID:-}" ]; then
        kill "$BT_PID" 2>/dev/null || true
        wait "$BT_PID" 2>/dev/null || true
        BT_PID=""
    fi
    if [ -n "${SOCKET_HELPER_PID:-}" ]; then
        kill "$SOCKET_HELPER_PID" 2>/dev/null || true
        wait "$SOCKET_HELPER_PID" 2>/dev/null || true
        SOCKET_HELPER_PID=""
    fi
}
trap cleanup_bt EXIT INT TERM
for _ in $(seq 1 50); do
    [ -S "$BT_SOCK" ] && break
    sleep 0.1
done
if [ ! -S "$BT_SOCK" ]; then
    echo "[test] HCI test controller did not create $BT_SOCK" >&2
    exit 1
fi

# Host TCP/UDP echo servers and the guest-server client used by socket-probe.
SOCKET_HELPER_LOG="$ROOT/build/socket-helper.log"
rm -f "$SOCKET_HELPER_LOG"
python3 "$ROOT/scripts/socket-echo-server.py" --guest-wait 600 >"$SOCKET_HELPER_LOG" 2>&1 &
SOCKET_HELPER_PID=$!
for _ in $(seq 1 30); do
    grep -qF "socket-echo: ready" "$SOCKET_HELPER_LOG" 2>/dev/null && break
    sleep 0.1
done
if ! grep -qF "socket-echo: ready" "$SOCKET_HELPER_LOG" 2>/dev/null; then
    echo "[test] host socket echo helper did not become ready" >&2
    cat "$SOCKET_HELPER_LOG" >&2 || true
    exit 1
fi

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
MON="$ROOT/build/qemu-monitor.sock"
rm -f "$MON" "$LOG" "$TEST_CLEAN" "$TEST_WINDOW"

CPUS="${ANGEL_TEST_CPUS:-2}"
APS=$((CPUS - 1))

echo "[test] booting AngelOS! (headless, scripted shell input, $CPUS vCPUs)"

(
    # The image is fresh, so the one-time root password screen comes first and
    # the login prompt after it. Wait for each prompt instead of sleeping: OVMF
    # and TCG boot time varies across hosts, and typing before the prompt loses
    # the first password characters.
    first_boot_login || {
        quit_qemu "$MON"
        exit 1
    }
    sleep 1
    printf 'sysinfo\r'
    sleep 2
    printf 'hw\r'
    sleep 2
    printf 'arch\r'
    sleep 1
    printf 'acpi\r'
    sleep 2
    printf 'bootinfo\r'
    sleep 1
    printf 'bluetooth init\r'
    sleep 2
    printf 'manager\r'
    sleep 1
    printf 'nvme test\r'
    sleep 2
    printf 'block info\r'
    sleep 2
    printf 'block test\r'
    sleep 5
    printf 'block queue\r'
    sleep 2
    printf 'nvme write\r'
    sleep 5
    printf 'pci list\r'
    sleep 2
    printf 'ahci\r'
    sleep 2
    printf 'gpt list\r'
    sleep 2
    printf 'apic\r'
    sleep 1
    printf 'apic test\r'
    sleep 2
    printf 'apic route\r'
    sleep 2
    printf 'irq info\r'
    sleep 2
    printf 'irq alloc\r'
    sleep 2
    printf 'irq test 1\r'
    sleep 3
    printf 'apic oneshot\r'
    sleep 2
    printf 'smp\r'
    sleep 2
    printf 'smp test\r'
    sleep 3
    printf 'sched test\r'
    sleep 3
    printf 'sched stats\r'
    sleep 1
    printf 'sched steal\r'
    sleep 4
    printf 'sched bench\r'
    sleep 4
    printf 'mem\r'
    sleep 2
    printf 'mem test 8\r'
    sleep 2
    printf 'mem stress 100000\r'
    sleep 3
    printf 'vm test\r'
    sleep 2
    printf 'heap test\r'
    sleep 3
    printf 'splash test\r'
    sleep 2
    printf 'profile latency\r'
    sleep 2
    printf 'bench\r'
    sleep 6
    printf 'uptime\r'
    sleep 2
    printf 'user test\r'
    sleep 24
    printf 'user security\r'
    sleep 8
    printf 'user cleanup\r'
    sleep 10
    printf 'ps\r'
    sleep 3
    printf 'kill 2 19\r'
    sleep 1
    printf 'ps\r'
    sleep 3
    printf 'kill 2 18\r'
    sleep 1
    printf 'ps\r'
    sleep 3
    printf 'kill 9999 15\r'
    sleep 1
    printf 'user run ipc_test\r'
    wait_for '\[user\] ipc_test (PASS|FAIL)' 180 || {
        quit_qemu "$MON"
        exit 1
    }
    wait_for_prompt || {
        quit_qemu "$MON"
        exit 1
    }
    printf 'linux-run /system/bin/linux-probe --threads\r'
    sleep 20
    printf 'linux-run /system/bin/linux-probe --exit-group\r'
    sleep 6
    printf 'linux-run /system/bin/linux-probe --thread-fault\r'
    sleep 6
    printf 'user run argspawn\r'
    sleep 3
    printf 'user smp\r'
    sleep 6
    printf 'user parallel\r'
    sleep 5
    printf 'user run ush\r'
    sleep 2
    printf 'hello\r'
    sleep 2
    printf 'info\r'
    sleep 2
    printf 'exit\r'
    sleep 2
    printf 'users\r'
    sleep 1
    printf 'users test\r'
    sleep 2
    printf 'whoami\r'
    sleep 1
    printf 'id\r'
    sleep 1
    printf 'home\r'
    sleep 1
    printf 'vfs test\r'
    sleep 2
    printf 'vfs format\r'
    sleep 1
    printf 'vfs inodes\r'
    sleep 1
    printf 'write /tmp/filecheck hello persistent file\r'
    sleep 2
    printf 'cat /tmp/filecheck\r'
    sleep 2
    printf 'ls /tmp\r'
    sleep 1
    printf 'rm /tmp/filecheck\r'
    sleep 2
    printf 'cat /tmp/filecheck\r'
    sleep 1
    printf 'ls /home\r'
    sleep 1
    printf 'mkdir /tmp/dircheck\r'
    sleep 1
    printf 'cd /tmp/dircheck\r'
    sleep 1
    printf 'pwd\r'
    sleep 1
    printf 'cd /tmp\r'
    sleep 1
    printf 'rmdir /tmp/dircheck\r'
    sleep 1
    printf 'user run permtest\r'
    sleep 2
    printf 'write /tmp/permfile hello permissions\r'
    sleep 2
    printf 'write /tmp/rootfile root data\r'
    sleep 1
    printf 'ls -l /tmp\r'
    sleep 1
    printf 'chmod 0640 /tmp/permfile\r'
    sleep 1
    printf 'umask\r'
    sleep 1
    printf 'umask 077\r'
    sleep 1
    printf 'write /tmp/umaskfile masked\r'
    sleep 1
    printf 'umask 022\r'
    sleep 1
    printf 'chown angel:angel /tmp/permfile\r'
    sleep 1
    printf 'user run id\r'
    sleep 2
    printf 'su angel\r'
    sleep 2
    printf 'whoami\r'
    sleep 1
    printf 'id\r'
    sleep 1
    printf 'home\r'
    sleep 1
    printf 'ls -l /home\r'
    sleep 1
    printf 'user run permtest\r'
    sleep 2
    printf 'write /etc/vfs-denied x\r'
    sleep 1
    printf 'chmod 0777 /tmp/rootfile\r'
    sleep 1
    printf 'chown angel:angel /tmp/rootfile\r'
    sleep 1
    printf 'write /home/angel/ownfile data\r'
    sleep 1
    printf 'chmod 0600 /home/angel/ownfile\r'
    sleep 1
    printf 'umask 077\r'
    sleep 1
    printf 'write /home/angel/maskedfile x\r'
    sleep 1
    printf 'ls -l /home/angel\r'
    sleep 1
    printf 'umask 022\r'
    sleep 1
    printf 'mkdir /root/denied\r'
    sleep 1
    printf 'ls /root\r'
    sleep 1
    printf 'mkdir /home/angel/work\r'
    sleep 1
    printf 'ls /home/angel\r'
    sleep 1
    printf 'rmdir /home/angel/work\r'
    sleep 1
    printf 'useradd bob\r'
    sleep 1
    printf 'sudo id\r'
    sleep 1
    printf 'wrong-password\r'
    sleep 1
    printf 'fly passwd -s root\r'
    sleep 1
    printf 'angel\r'
    sleep 2
    printf 'sudo useradd bob\r'
    sleep 1
    printf 'angel\r'
    sleep 2
    # useradd asks for the new password twice, with no echo.
    printf 'secret\r'
    sleep 1
    printf 'secret\r'
    sleep 2
    printf 'sudo passwd bob\r'
    sleep 1
    printf 'angel\r'
    sleep 1
    printf 'secret\r'
    sleep 1
    printf 'secret\r'
    sleep 2
    printf 'su bob\r'
    sleep 1
    printf 'secret\r'
    sleep 2
    printf 'whoami\r'
    sleep 1
    printf 'user run id\r'
    sleep 2
    printf 'su root\r'
    sleep 1
    printf 'angelos\r'
    sleep 2
    printf 'passwd -s bob\r'
    sleep 1
    printf 'userdel bob\r'
    sleep 2
    printf 'whoami\r'
    sleep 1
    printf 'nonsense\r'
    sleep 1
    printf 'linux-run /system/bin/linux-probe mmap\r'
    sleep 6
    printf 'linux-run /system/bin/socket-probe\r'
    sleep 20
    printf 'echo VECTOR_ALLOC_DONE\r'
    sleep 1
    printf 'fault\r'
    sleep 1
    # The shell halts after the intentional fault. Stop QEMU only after the
    # unique marker and the final fatal report have reached the serial log, so
    # a slow TCG run cannot lose queued shell output. Read the monitor greeting
    # first: QEMU 7's line editor otherwise drops an immediate command.
    python3 - "$MON" "$LOG" <<'PY'
import socket, sys, time
path, log_path = sys.argv[1], sys.argv[2]
marker_at = -1
for _ in range(1200):
    try:
        data = open(log_path, "rb").read()
    except OSError:
        data = b""
    if marker_at < 0:
        marker_at = data.find(b"VECTOR_ALLOC_DONE")
    if marker_at >= 0 and data.find(b"fatal: stage 2", marker_at) >= 0:
        break
    time.sleep(0.1)
for _ in range(50):
    try:
        monitor = socket.socket(socket.AF_UNIX)
        monitor.settimeout(1)
        monitor.connect(path)
        try:
            monitor.recv(4096)
        except OSError:
            pass
        monitor.sendall(b"quit\r\n")
        time.sleep(0.5)
        monitor.close()
        break
    except OSError:
        time.sleep(0.1)
PY
) | timeout 600 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp "$CPUS" \
    -display none \
    -chardev stdio,id=con,mux=off \
    -chardev socket,id=bt,path="$BT_SOCK" \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -device isa-serial,iobase=0x2f8,irq=3,chardev=bt \
    -netdev user,id=net0,hostfwd=tcp:127.0.0.1:47203-:47203 \
    -device e1000,netdev=net0,mac=52:54:00:12:34:56 \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file="$ROOT/build/AngelOS-baremetal.img" \
    -drive file="$NVME_IMG",if=none,format=raw,id=nvme0 \
    -device nvme,drive=nvme0,serial=ANGELNVME \
    -monitor unix:"$MON",server=on,wait=off \
    >"$LOG" 2>&1

STATUS=$?
# The shell halts the CPU; QEMU stays alive until the timeout fires.
if [ "$STATUS" -ne 0 ] && [ "$STATUS" -ne 124 ]; then
    echo "[test] qemu exited with status $STATUS" >&2
fi

CLEAN="$ROOT/build/serial-clean.log"
sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"

# Host test for the compositor core: blending, damage, clipping, z-order and
# the cursor damage counter. It runs on the host first, so a regression in the
# frame path fails here instead of only inside the emulator.
# Both host tests are libtest binaries, so the evidence is their own summary:
# every declared #[test] must have run and none of them may fail. A build and
# an exit status alone would not show a test that the binary never ran.
host_result() {
    local name="$1" log="$2"
    shift 2
    local declared=0 passed source
    for source in "$@"; do
        declared=$((declared + $(grep -cE '^[[:space:]]*#\[test\]' "$source")))
    done
    passed="$(sed -n 's/^test result: ok\. \([0-9]\+\) passed; 0 failed;.*/\1/p' "$log" | tail -n 1)"
    if [ -z "$passed" ]; then
        echo "  FAIL  $name: no 'test result: ok. ... 0 failed' line in $log"
        return 1
    fi
    if [ "$passed" -eq 0 ] || [ "$passed" -ne "$declared" ]; then
        echo "  FAIL  $name: $passed of $declared declared tests ran, see $log"
        return 1
    fi
    echo "[test] $name: PASS ($passed/$declared tests)"
    return 0
}

FAILED_HOST=0
RUSTC="$(command -v rustc)"
[ -n "$RUSTC" ] || RUSTC="$HOME/.cargo/bin/rustc"
echo "[test] wallpaper video policy host test"
if gcc -std=c11 -fno-builtin -Wall -Wextra -Werror \
    "$ROOT/tests/wallpaper_codec.c" "$ROOT/user/video_codec.c" \
    -o "$ROOT/build/wallpaper_codec_test" \
    && "$ROOT/build/wallpaper_codec_test"; then
    echo "  ok    wallpaper decoder host test"
else
    echo "  FAIL  wallpaper decoder host test"
    FAILED_HOST=1
fi
VIDEO_HOST_LOG="$ROOT/build/wallpaper-video-host.log"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/wallpaper_video.rs" -o "$ROOT/build/wallpaper_video_test" \
    >"$VIDEO_HOST_LOG" 2>&1 && "$ROOT/build/wallpaper_video_test" >>"$VIDEO_HOST_LOG" 2>&1; then
    echo "  ok    wallpaper video policy host test"
else
    echo "  FAIL  wallpaper video policy host test, see build/wallpaper-video-host.log"
    FAILED_HOST=1
fi
echo "[test] compositor host test"
GFX_HOST_LOG="$ROOT/build/gfx-host.log"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/gfx.rs" -o "$ROOT/build/gfx_test" \
    >"$GFX_HOST_LOG" 2>&1 && "$ROOT/build/gfx_test" >>"$GFX_HOST_LOG" 2>&1; then
    if ! host_result "compositor host test" "$GFX_HOST_LOG" "$ROOT/tests/gfx.rs" "$ROOT"/kernel/src/wallpaper/h264/*.rs; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  compositor host test did not build or run, see build/gfx-host.log"
    FAILED_HOST=1
fi

WM_HOST_LOG="$ROOT/build/wm-host.log"
echo "[test] window manager host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/wm.rs" -o "$ROOT/build/wm_test" \
    >"$WM_HOST_LOG" 2>&1 && "$ROOT/build/wm_test" >>"$WM_HOST_LOG" 2>&1; then
    if ! host_result "window manager host test" "$WM_HOST_LOG" "$ROOT/tests/wm.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  window manager host test did not build or run, see build/wm-host.log"
    FAILED_HOST=1
fi

# Host tests for scanout, output layout, input and CPU discovery.
for name in output virtio_gpu multitouch usb_hotplug smp; do
    HOST_LOG="$ROOT/build/$name-host.log"
    echo "[test] $name host test"
    if "$RUSTC" --edition 2021 --test "$ROOT/tests/$name.rs" -o "$ROOT/build/${name}_test" \
        >"$HOST_LOG" 2>&1 && "$ROOT/build/${name}_test" >>"$HOST_LOG" 2>&1; then
        if ! host_result "$name host test" "$HOST_LOG" "$ROOT/tests/$name.rs"; then
            FAILED_HOST=1
        fi
    else
        echo "  FAIL  $name host test did not build or run, see build/$name-host.log"
        FAILED_HOST=1
    fi
done

for name in login_screen shell_config masking; do
    HOST_LOG="$ROOT/build/$name-host.log"
    echo "[test] $name host test"
    if "$RUSTC" --edition 2021 --test "$ROOT/tests/$name.rs" -o "$ROOT/build/$name-test" \
        >"$HOST_LOG" 2>&1 && "$ROOT/build/$name-test" >>"$HOST_LOG" 2>&1; then
        if ! host_result "$name host test" "$HOST_LOG" "$ROOT/tests/$name.rs"; then
            FAILED_HOST=1
        fi
    else
        echo "  FAIL  $name host test did not build or run, see build/$name-host.log"
        FAILED_HOST=1
    fi
done

# Host test for the terminal widget: the text grid, wrapping at the right edge,
# the scroll at the last row, the scrollback ring, the rounded-corner coverage,
# the background blend over a known colour, the opaque text rule, the cursor
# damage rectangle and the embedded 8x16 font. It compiles the widget and the
# compositor core into one binary, so it fails here and not only in an emulator.
TERMINAL_HOST_LOG="$ROOT/build/terminal-host.log"
echo "[test] terminal host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/terminal.rs" -o "$ROOT/build/terminal_test" \
    >"$TERMINAL_HOST_LOG" 2>&1 && "$ROOT/build/terminal_test" >>"$TERMINAL_HOST_LOG" 2>&1; then
    if ! host_result "terminal host test" "$TERMINAL_HOST_LOG" "$ROOT/tests/terminal.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  terminal host test did not build or run, see build/terminal-host.log"
    FAILED_HOST=1
fi

# Host test for the DNS client: query and answer parsing, compressed names,
# CNAME chains, pointer loops, malformed packets, the 1 s/3 s retry state
# machine and the 32-entry TTL cache. It builds the no_std codec as a host rlib
# and feeds it fake packets, so no NIC or emulator is involved.
DNS_HOST_LOG="$ROOT/build/dns-host.log"
DNS_RLIB="$ROOT/build/libangeldns.rlib"
echo "[test] dns host test"
if "$RUSTC" --edition 2021 --crate-name angeldns --crate-type rlib \
    "$ROOT/libs/angeldns/src/lib.rs" -o "$DNS_RLIB" \
    >"$DNS_HOST_LOG" 2>&1 \
    && "$RUSTC" --edition 2021 --test "$ROOT/tests/dns.rs" \
        --extern angeldns="$DNS_RLIB" -o "$ROOT/build/dns_test" \
        >>"$DNS_HOST_LOG" 2>&1 \
    && "$ROOT/build/dns_test" >>"$DNS_HOST_LOG" 2>&1; then
    if ! host_result "dns host test" "$DNS_HOST_LOG" "$ROOT/tests/dns.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  dns host test did not build or run, see build/dns-host.log"
    FAILED_HOST=1
fi

# Host tests for the from-scratch H.264 baseline decoder and MP4 reader:
# synthetic box/bitstream unit tests plus byte-exact comparison of checked-in
# ffmpeg clips against their raw yuv420p reference output.
echo "[test] h264 host test"
H264_HOST_LOG="$ROOT/build/h264-host.log"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/h264.rs" -o "$ROOT/build/h264_test" \
    >"$H264_HOST_LOG" 2>&1 && "$ROOT/build/h264_test" >>"$H264_HOST_LOG" 2>&1; then
    if ! host_result "h264 host test" "$H264_HOST_LOG" "$ROOT/tests/h264.rs" "$ROOT"/kernel/src/wallpaper/h264/*.rs; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  h264 host test did not build or run, see build/h264-host.log"
    FAILED_HOST=1
fi

# Host tests for the password hash and the login prompt. tests/crypto.rs checks
# SHA-256, HMAC-SHA-256 and PBKDF2 against the published vectors; tests/login.rs
# checks the password rules, the lockout counter and that the prompt never
# echoes a password. Both compile the kernel modules into a host binary, so a
# broken hash fails here instead of only at the login screen.
echo "[test] crypto and login host tests"
for name in crypto login; do
    HOST_LOG="$ROOT/build/$name-host.log"
    if "$RUSTC" --edition 2021 --test "$ROOT/tests/$name.rs" -o "$ROOT/build/${name}_test" \
        >"$HOST_LOG" 2>&1 && "$ROOT/build/${name}_test" >>"$HOST_LOG" 2>&1; then
        if ! host_result "$name host test" "$HOST_LOG" "$ROOT/tests/$name.rs"; then
            FAILED_HOST=1
        fi
    else
        echo "  FAIL  $name host test did not build or run, see build/$name-host.log"
        FAILED_HOST=1
    fi
done

# Host test for the pre-auth gate and the serial path beside it. It compiles
# kernel/src/auth_gate.rs and the real kernel/src/serial.rs with the kernel
# sinks stubbed, so a broken gate or serial path fails on the host.
AUTH_HOST_LOG="$ROOT/build/auth-gate-host.log"
echo "[test] auth gate host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/auth_gate.rs" -o "$ROOT/build/auth_gate_test" \
    >"$AUTH_HOST_LOG" 2>&1 && "$ROOT/build/auth_gate_test" >>"$AUTH_HOST_LOG" 2>&1; then
    if ! host_result "auth gate host test" "$AUTH_HOST_LOG" "$ROOT/tests/auth_gate.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  auth gate host test did not build or run, see build/auth-gate-host.log"
    FAILED_HOST=1
fi

# Host test for the permission matrix, root bypass, umask, errno values,
# Linux stat layout and symbolic mode formatting used by `ls -l`.
PERM_HOST_LOG="$ROOT/build/permissions-host.log"
echo "[test] permissions host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/permissions.rs" -o "$ROOT/build/permissions_test" \
    >"$PERM_HOST_LOG" 2>&1 && "$ROOT/build/permissions_test" >>"$PERM_HOST_LOG" 2>&1; then
    if ! host_result "permissions host test" "$PERM_HOST_LOG" "$ROOT/tests/permissions.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  permissions host test did not build or run, see build/permissions-host.log"
    FAILED_HOST=1
fi

# Host test for AngelFS permission metadata and old-image defaults.
ANGELFS_PERM_LOG="$ROOT/build/angelfs-permissions-host.log"
echo "[test] angelfs permissions host test"
if (cd "$ROOT" && PATH="$HOME/.cargo/bin:$PATH" cargo test -p angelfs --target x86_64-unknown-linux-gnu --test permissions) \
    >"$ANGELFS_PERM_LOG" 2>&1; then
    if ! host_result "angelfs permissions host test" "$ANGELFS_PERM_LOG" "$ROOT/libs/angelfs/tests/permissions.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  angelfs permissions host test did not build or run, see build/angelfs-permissions-host.log"
    FAILED_HOST=1
fi

# Host test for the editor buffer: insert, delete, line split and join at the
# cursor, the cursor over long lines, the view that scrolls to keep it visible,
# the status and help rows, and the save that refuses a read-only file. It
# compiles the buffer and screen model only; nothing here boots the kernel.
EDITOR_HOST_LOG="$ROOT/build/editor-host.log"
echo "[test] editor host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/editor.rs" -o "$ROOT/build/editor_test" \
    >"$EDITOR_HOST_LOG" 2>&1 && "$ROOT/build/editor_test" >>"$EDITOR_HOST_LOG" 2>&1; then
    if ! host_result "editor host test" "$EDITOR_HOST_LOG" "$ROOT/tests/editor.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  editor host test did not build or run, see build/editor-host.log"
    FAILED_HOST=1
fi

# Host test for ring-3 fault recovery: handled vectors kill only the faulting
# process, ring-0 and double faults still panic, cleanup releases the slot and
# its memory, surfaces and handles, and a second fault in the same slot becomes
# not responding. It compiles the pure fault policy only; nothing boots here.
FAULT_HOST_LOG="$ROOT/build/fault-host.log"
echo "[test] fault recovery host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/fault_recovery.rs" -o "$ROOT/build/fault_test" \
    >"$FAULT_HOST_LOG" 2>&1 && "$ROOT/build/fault_test" >>"$FAULT_HOST_LOG" 2>&1; then
    if ! host_result "fault recovery host test" "$FAULT_HOST_LOG" "$ROOT/tests/fault_recovery.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  fault recovery host test did not build or run, see build/fault-host.log"
    FAILED_HOST=1
fi
# Host test for the Linux syscall layer: dispatch, argument and negative errno
# conversion, user pointer validation, -ENOSYS for unsupported calls and the
# per-process fd table. Nothing here boots the kernel.
LINUX_HOST_LOG="$ROOT/build/linux-syscall-host.log"
echo "[test] linux syscall host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/linux_syscall.rs" -o "$ROOT/build/linux_syscall_test" \
    >"$LINUX_HOST_LOG" 2>&1 && "$ROOT/build/linux_syscall_test" >>"$LINUX_HOST_LOG" 2>&1; then
    if ! host_result "linux syscall host test" "$LINUX_HOST_LOG" \
        "$ROOT/tests/linux_syscall.rs" \
        "$ROOT/tests/linux_syscall_extra.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  linux syscall host test did not build or run, see build/linux-syscall-host.log"
    FAILED_HOST=1
fi

# Host test for the part 3 Linux ELF path: OSABI detection and marker,
# static-only loader rejections, and checked argument/errno mapping.
LINUX_ELF_HOST_LOG="$ROOT/build/linux-elf-host.log"
echo "[test] linux ELF loader host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/linux_syscall_part3.rs" -o "$ROOT/build/linux_elf_test" \
    >"$LINUX_ELF_HOST_LOG" 2>&1 && "$ROOT/build/linux_elf_test" >>"$LINUX_ELF_HOST_LOG" 2>&1; then
    if ! host_result "linux ELF loader host test" "$LINUX_ELF_HOST_LOG" "$ROOT/tests/linux_syscall_part3.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  linux ELF loader host test did not build or run, see build/linux-elf-host.log"
    FAILED_HOST=1
fi

# Host tests for file-backed Linux mappings: lazy page-in, private
# copy-on-write, shared writeback, mprotect and munmap range reuse.
LINUX_MMAP_HOST_LOG="$ROOT/build/linux-mmap-host.log"
echo "[test] linux mmap host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/linux_mmap.rs" -o "$ROOT/build/linux_mmap_test" \
    >"$LINUX_MMAP_HOST_LOG" 2>&1 && "$ROOT/build/linux_mmap_test" >>"$LINUX_MMAP_HOST_LOG" 2>&1; then
    if ! host_result "linux mmap host test" "$LINUX_MMAP_HOST_LOG" "$ROOT/tests/linux_mmap.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  linux mmap host test did not build or run, see build/linux-mmap-host.log"
    FAILED_HOST=1
fi

# Host tests for init: /etc/init.conf parser, start order, cycle detection and
# restart backoff. Pure C, no emulator; the same module runs in user/init.c.
echo "[test] init host test"
INIT_HOST_LOG="$ROOT/build/init-host.log"
if gcc -std=c11 -O2 -Wall -Wextra -Werror "$ROOT/tests/init.c" "$ROOT/user/initlib.c" \
    -o "$ROOT/build/init_host_test" >"$INIT_HOST_LOG" 2>&1 &&
    "$ROOT/build/init_host_test" >>"$INIT_HOST_LOG" 2>&1 &&
    grep -q '0 failures: PASS' "$INIT_HOST_LOG"; then
    echo "[test] init host test: PASS ($(sed -n 's/^\[init-host\] //p' "$INIT_HOST_LOG" | tail -n 1))"
else
    echo "  FAIL  init host test did not build or run, see build/init-host.log"
    FAILED_HOST=1
fi

# Host test for part 4 Linux work: execve argument copying and close-on-exec,
# ioctl termios and fstat isatty, AF_INET SOCK_STREAM syscalls with non-blocking
# EAGAIN, and the pure TCP state machine transitions.
LINUX_PART4_HOST_LOG="$ROOT/build/linux-part4-host.log"
echo "[test] linux exec/socket host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/linux_syscall_part4.rs" -o "$ROOT/build/linux_part4_test" \
    >"$LINUX_PART4_HOST_LOG" 2>&1 && "$ROOT/build/linux_part4_test" >>"$LINUX_PART4_HOST_LOG" 2>&1; then
    if ! host_result "linux exec/socket host test" "$LINUX_PART4_HOST_LOG" "$ROOT/tests/linux_syscall_part4.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  linux exec/socket host test did not build or run, see build/linux-part4-host.log"
    FAILED_HOST=1
fi

# Host test for the keyboard layouts: the complete US and DE tables for every
# scancode and all three planes, runtime switching and the Ctrl+Alt+L combo,
# saving the layout in /etc/settings.conf while keeping the other lines, the
# UTF-8 decoder and terminal slots, the masked password path, and the editor
# round trip with German in the file name and in the file.
KEYMAP_HOST_LOG="$ROOT/build/keymap-host.log"
echo "[test] keymap host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/keymap.rs" -o "$ROOT/build/keymap_test" \
    >"$KEYMAP_HOST_LOG" 2>&1 && "$ROOT/build/keymap_test" >>"$KEYMAP_HOST_LOG" 2>&1; then
    if ! host_result "keymap host test" "$KEYMAP_HOST_LOG" "$ROOT/tests/keymap.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  keymap host test did not build or run, see build/keymap-host.log"
    FAILED_HOST=1
fi

# Host test for the settings model: the page list and its order, every control
# and the setting or action behind it, the transparency range, the persistence
# round trip, and what the About, Display and Network pages report for a known
# state. It compiles the model alone, so a control that only looks real fails
# here and not only in the emulator.
SETTINGS_HOST_LOG="$ROOT/build/settings-host.log"
echo "[test] settings host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/settings.rs" -o "$ROOT/build/settings_test" \
    >"$SETTINGS_HOST_LOG" 2>&1 && "$ROOT/build/settings_test" >>"$SETTINGS_HOST_LOG" 2>&1; then
    SETTINGS_FILES="$ROOT/tests/settings.rs $ROOT/tests/settings/pages.rs $ROOT/tests/settings/values.rs"
    SETTINGS_DECLARED="$(grep -ch '^#\[test\]' $SETTINGS_FILES | awk '{ total += $1 } END { print total }')"
    SETTINGS_PASSED="$(sed -n 's/^test result: ok\. \([0-9]\+\) passed; 0 failed;.*/\1/p' \
        "$SETTINGS_HOST_LOG" | tail -n 1)"
    if [ -n "$SETTINGS_PASSED" ] && [ "$SETTINGS_PASSED" -eq "$SETTINGS_DECLARED" ]; then
        echo "[test] settings host test: PASS ($SETTINGS_PASSED/$SETTINGS_DECLARED tests)"
    else
        echo "  FAIL  settings host test: $SETTINGS_PASSED of $SETTINGS_DECLARED declared tests ran, see build/settings-host.log"
        FAILED_HOST=1
    fi
else
    echo "  FAIL  settings host test did not build or run, see build/settings-host.log"
    FAILED_HOST=1
fi

# Host tests for the user-space socket table and the socket syscall ABI.
SOCKET_CORE_HOST_LOG="$ROOT/build/socket-core-host.log"
echo "[test] socket table host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/socket_core.rs" -o "$ROOT/build/socket_core_test" \
    >"$SOCKET_CORE_HOST_LOG" 2>&1 && "$ROOT/build/socket_core_test" >>"$SOCKET_CORE_HOST_LOG" 2>&1; then
    if ! host_result "socket table host test" "$SOCKET_CORE_HOST_LOG" "$ROOT/tests/socket_core.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  socket table host test did not build or run, see build/socket-core-host.log"
    FAILED_HOST=1
fi

SOCKET_SYSCALL_HOST_LOG="$ROOT/build/socket-syscall-host.log"
echo "[test] socket syscall host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/socket_syscalls.rs" -o "$ROOT/build/socket_syscalls_test" \
    >"$SOCKET_SYSCALL_HOST_LOG" 2>&1 && "$ROOT/build/socket_syscalls_test" >>"$SOCKET_SYSCALL_HOST_LOG" 2>&1; then
    if ! host_result "socket syscall host test" "$SOCKET_SYSCALL_HOST_LOG" "$ROOT/tests/socket_syscalls.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  socket syscall host test did not build or run, see build/socket-syscall-host.log"
    FAILED_HOST=1
fi

# Independent host-side proof that the guest's NVMe Write/Flush reached the
# backing image, not just a RAM buffer. LBA 1 carries the documented pattern.
echo "[test] NVMe host readback"
if python3 - "$NVME_IMG" <<'PY'
import sys
path = sys.argv[1]
data = open(path, 'rb').read()
pattern = b'ANGEL-BLOCK-WRITE'
payload = data[512:1024]
ok = payload.startswith(pattern) and all(
    payload[i] == ((i & 0xff) ^ 0xA5) for i in range(len(pattern), 512)
)
print('[test] LBA 1 pattern: ' + ('PASS' if ok else 'FAIL'))
sys.exit(0 if ok else 1)
PY
then
    :
else
    echo "  FAIL  host readback: NVMe LBA 1 pattern missing"
    FAILED_HOST=1
fi

FAILED=0
FAILED=$((FAILED + ${FAILED_HOST:-0}))
expect() {
    if ! grep -qF -- "$1" "$CLEAN"; then
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    $1"
    fi
}

expect_absent() {
    if grep -qF -- "$1" "$CLEAN"; then
        echo "  FAIL  unexpected: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    absent: $1"
    fi
}

expect_re() {
    if ! grep -qE -- "$1" "$CLEAN"; then
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    $1"
    fi
}

echo "[test] assertions"
expect "AngelOS!"
expect "Built for Performance. Engineered for Control."
expect "Kernel initialization successful."
expect "firmware released"
expect "own IDT, PIC remapped"
expect "to shell prompt"
expect "AngelOS! 0.1.0  (release build"
expect "own ring-0 code/data descriptors"
expect "double-fault stack, active"
expect "triggering breakpoint to verify exception entry"
expect "exception 3 (breakpoint)"
expect "fatal: stage 2 has no fault recovery"
expect "self-test    8 frames written and verified: PASS"
expect "4-level, own CR3"
expect "NX/W^X active"
expect "hardening    CR4.SMEP=yes | CR4.SMAP=yes"
expect "text RX"
expect "NX/W^X: 9 checks: PASS"
expect "alloc/free cycles, 1000 coalescing rounds: PASS"
expect "map/translate/unmap: PASS"
expect "GlobalAlloc: Box, Vec"
expect "[heap] self-test"
expect "checks: PASS"
expect "[splash] self-test    21 checks, 0 failures: PASS"
expect "[ gfx ] compositor  back buffer"
expect "damage tracking on"
expect "MADT cpus=$CPUS"
expect "ISA IRQ overrides"
expect "[loader] file       KERNEL.ELF"
expect "[ core ] bootinfo     validated"
expect "[bootinfo] header"
expect "[bootinfo] framebuffer"
expect "[bootinfo] memory"
expect "[bootinfo] kernel"
expect "validation: PASS"
expect "memory map re-parsed from handoff"
expect "[bt] transport  COM2 115200 8N1"
expect "[bt] controller  HCI"
expect "BD_ADDR 01:EE:DD:CC:BB:AA"
expect "[bt] self-test  controller bring-up: PASS"
expect "[pm] network    1 controller"
expect "[pm] bluetooth  HCI COM2 initialized=yes"
expect "[pm] disk       AHCI read/write"
expect "[pm] usb        0 controller"
expect "[pm] display    GOP"
expect "[pm] hdmi/dp    no connector manager"
expect "[pm] nvme       read/write"
expect "[ nvme ] controller"
expect "[nvme] read        LBA 0"
expect "first 41 4e 47 45 (ANGEL-NV)"
expect "[nvme] self-test  read-only LBA-0 path: PASS"
expect "[block] device    ahci | available yes | sector 512 B | sectors unknown | blocks; capacity not queried"
expect "[block] device    nvme | available yes | sector 512 B | sectors 16384 | ok"
expect "[nvme] write      LBA 1 | 512 bytes | write 0x0000 flush 0x0000 read 0x0000 | mismatches 0"
expect "[nvme] self-test  write/readback LBA 1: PASS (ok)"
expect "[block] self-test  16 checks, 0 failures: PASS"
expect "[block] queue      software depth 1 | nvme io depth 4 | async no"
expect "MCFG ecam=0x"
expect "[ pci ] ecam       segment 0 buses"
expect "[pci] 00:1f.2"
expect "mass-storage/SATA"
expect "msi=yes"
expect "pcie=yes"
expect "[ ahci ] controller"
expect "[ ahci ] sector 0"
expect "signature 0xaa55"
expect "[ahci] controller"
expect "[ gpt ] header"
expect "header CRC yes"
expect "entries CRC yes"
expect "[ gpt ] partition"
expect "EFI system"
expect "[gpt] partition"
expect "fadt       pm_timer=0x"
expect "hpet       base=0x"
expect "MMIO probed=yes"
expect "LAPIC timer"
expect "[apic] lapic"
expect "ioapic     "
expect "[apic] delivery"
expect "source      LAPIC timer"
expect "[apic] irq        ISA IRQ0 -> GSI 2 -> vector 0x50"
expect "delivered in"
expect "[irq] vectors     0x60-0xfe"
expect "[irq] ahci        link 0 PIRQ 0x0a -> GSI 16 -> vector 0x60"
expect "dest cpu 1 apic 1 -> handler cpu 1 apic 1"
expect "159 vectors allocated, 159 free after, reuse=yes unique=yes: PASS"
expect "1 interrupt(s), sector read=yes: PASS"
expect "[apic] oneshot    vector 0x51"
expect "HPET"
expect "PASS"
expect_absent "FAIL"
expect "[ smp ] cpus"
expect "APs online $APS/$APS"
expect "[smp] parallel"
expect "[smp] alloc"
expect "[smp] ipi"
expect "[sched] threads"
expect "[sched] steal"
expect "[sched] bench"
expect "[smp] cpu 0"
expect "| online"
expect "ANGEL ULTRA LOW LATENCY active"
expect "tick         1000 Hz"
expect "ANGEL BENCH"
expect "3 samples per metric, median"
expect "memcpy"
expect "alu"
expect "frame alloc"
expect "command not found: nonsense"
expect "linux-probe: mmap private read "
expect "linux-probe: mmap private write "
expect "linux-probe: mmap file unchanged"
expect "linux-probe: mmap shared write "
expect "linux-probe: mmap file updated"
expect "linux-probe: mmap exit 0"
expect "[linux] /system/bin/linux-probe PASS"
expect "[user] summary 15 checks, 0 failures: PASS"
expect "Hello from C++ on AngelOS!"
expect "[user] hello_cpp PASS"
expect "Hello from Rust on AngelOS!"
expect "[user] hello_rust PASS"
expect "[user] python PASS"
expect "python-subset: native Python 3 subset"
expect "sum = 15"
expect "arithmetic OK"
expect "python-subset: self-test PASS"
expect "ring: cs=51 CPL=3 PASS"
expect "[user] security summary 0 failures: PASS"
expect "user        malformed ELF (w+x) rejected: WriteExecute: PASS"
expect "[user] cleanup"
expect "args: argc=3 argv[0]=args argv[1]=alpha argv[2]=beta env[0]=ANGEL=1: PASS"
expect "argspawn PASS"
expect "[user] smp        Ring-3 process on AP 1: PASS"
expect "[user] parallel"
expect "angel-ush:"
# The init supervisor heartbeat can legally interleave with ush output. Require
# both observable fragments instead of byte-adjacent output across processes.
expect "ush [US] root@angelos:"
expect "Hello AngelOS! from Ring 3"
expect "[user] ush PASS"
expect "[init] angel-init service supervisor"
expect "[init] start attempt=1"
expect "[init] child pid=2"
expect "[svc] start attempt=1"
expect "[svc] simulated failure"
expect "[init] child exit=1"
expect "[init] restart policy: starting next attempt"
expect "[init] start attempt=2"
expect "[svc] start attempt=2"
expect "[svc] heartbeat"
expect "[svc] clean stop"
expect "[init] child exit=0"
expect "[init] start attempt=3"
expect "[init] long-lived service started"
expect "[svc] long-lived"
expect "[init] supervisor alive"
expect "[ps] pid ppid state uid gid name threads"
expect "[ps] pid=1 ppid=0 state=run uid=0 gid=0 name=init"
expect "[ps] pid=2 ppid=1 state=run uid=0 gid=0 name=service"
expect "[ps]   thread pid=1 tid=1"
expect "[ps]   thread pid=2 tid=2"
expect "[ps] done"
expect "[kill] pid=2 sig=19: sent"
expect "[ps] pid=2 ppid=1 state=stopped uid=0 gid=0 name=service"
expect "[kill] pid=2 sig=18: sent"
expect "[kill] pid=9999 sig=15: no such process"
expect "[ipc] blocking and EOF: PASS"
expect "[ipc] ring buffer wraparound: PASS"
expect "[ipc] blocking write full: PASS"
expect "[ipc] EPIPE on closed reader: PASS"
expect "[ipc] dup/dup2 numbers: PASS"
expect "[ipc] wait4 status: PASS"
expect "[ipc] signals default actions: PASS"
expect "[ipc] pending: survived blocked return"
expect "[ipc] pending return to ring 3: PASS"
expect "[ipc] both sides block no deadlock: PASS"
expect "[ipc] summary 9 checks, 0 failures: PASS"
expect "linux-probe: threads tid PASS"
expect "linux-probe: threads bad-flags PASS"
expect "linux-probe: threads result=2000 PASS"
expect "linux-probe: threads shared-fd PASS"
expect "linux-probe: threads stack-isolation PASS"
expect "linux-probe: threads exit-one PASS"
expect "linux-probe: threads futex-order PASS"
expect "linux-probe: threads teardown PASS"
expect "linux-probe: exit-group start"
expect "linux-probe: exit-group worker calls exit_group"
expect_absent "linux-probe: exit-group survived"
expect "[linux] '/system/bin/linux-probe' exited with status 7"
expect "linux-probe: fault-thread start"
expect "linux-probe: fault-thread worker triggers"
expect_absent "linux-probe: fault-thread survived"
expect_absent "linux-probe: fault-thread main survived"
expect "[linux] '/system/bin/linux-probe' exited with status -1"
expect "ANGEL USER MANAGER"
expect "[users] account   root uid=0 gid=0 home=/root"
expect "[users] account   angel uid=1000 gid=1000 home=/home/angel"
expect "[users] self-test 27 checks, 0 failures: PASS"
expect "[users] whoami    root"
expect "[users] id        uid=0(root) gid=0(root)"
expect "[users] home      /root"
expect "[users] home-dir  directory owner=0:0 mode=0o700"
expect "[vfs] self-test 85 checks, 0 failures: PASS"
expect "[vfs] format    dir v1 | files v1 | accounts v2 | backup superblocks yes | migration no"
expect "[vfs] inode     ino ppid type  name | live VFS table"
expect "[vfs] inode     0   0    dir  / | size 0"
expect "[vfs] write     /tmp/filecheck (21 bytes, mode=0o644)"
expect "hello persistent file"
expect "[vfs] entry     filecheck"
expect "[vfs] rm        /tmp/filecheck"
expect "[vfs] error     cat /tmp/filecheck: file does not exist"
expect "[vfs] entry     angel"
expect "[vfs] mkdir     /tmp/dircheck"
expect "[vfs] cwd       /tmp/dircheck"
expect "[vfs] rmdir     /tmp/dircheck"
expect "[user] permtest PASS"
expect "[vfs] long      -rw-r--r-- owner=root(0) group=root(0)"
expect "[vfs] chmod     /tmp/permfile mode=0o640 (-rw-r-----) owner=0:0"
expect "[vfs] umask     0o022"
expect "[vfs] umask     0o077 (was 0o022)"
expect "[vfs] write     /tmp/umaskfile (6 bytes, mode=0o600)"
expect "[vfs] chown     /tmp/permfile owner=1000:1000 (angel(1000):angel(1000))"
expect "angel-id: uid=0 gid=0 ring=3"
expect "[users] switch    root -> angel"
expect "[users] whoami    angel"
expect "[users] id        uid=1000(angel) gid=1000(angel)"
expect "[users] home      /home/angel"
expect "[users] home-dir  directory owner=1000:1000 mode=0o755"
expect_re '\[vfs\] long +drwxr-xr-x owner=angel\(1000\) group=angel\(1000\) size=0 modified=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} accessed=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} angel'
expect "[vfs] error     write /etc/vfs-denied: permission denied"
expect "[vfs] error     chmod /tmp/rootfile: operation not permitted"
expect "[vfs] error     chown /tmp/rootfile: operation not permitted"
expect "[vfs] chmod     /home/angel/ownfile mode=0o600 (-rw-------) owner=1000:1000"
expect "[vfs] write     /home/angel/maskedfile (1 bytes, mode=0o600)"
expect_re '\[vfs\] long +-rw------- owner=angel\(1000\) group=angel\(1000\) size=1 modified=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} accessed=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} maskedfile'
expect "[vfs] error     mkdir /root/denied: permission denied"
expect "[vfs] error     ls /root: permission denied"
expect "[vfs] mkdir     /home/angel/work"
expect "[vfs] rmdir     /home/angel/work"
expect "permission denied: 'useradd' requires root"
expect "[users] sudo      authentication failed for angel"
expect "[users] passwd    root: unlocked, password set"
expect "[users] passwd    bob: unlocked, password set"
expect "[users] useradd   bob uid=1001 gid=1001 home=/home/bob"
expect "[users] passwd    bob updated"
expect "[users] switch    angel -> bob"
expect "[users] whoami    bob"
expect "angel-id: uid=1001 gid=1001 ring=3"
expect "[users] switch    bob -> root"
expect "[users] userdel   bob uid=1001 removed"
expect "[users] whoami    root"
expect "socket-probe: PASS tcp_nonblocking_connect_names"
expect "socket-probe: PASS tcp_blocking_connect_echo"
expect "socket-probe: PASS tcp_sendmsg_recvmsg"
expect "socket-probe: PASS tcp_poll_select_timeout"
expect "socket-probe: PASS udp_sendto_recvfrom"
expect "socket-probe: PASS udp_connected_echo"
expect "socket-probe: PASS udp_errors_nonblocking"
expect "socket-probe: PASS nonblocking_accept_eagain"
expect "socket-probe: PASS tcp_server_two_connections"
expect "socket-probe: PASS socketpair_exchange"
expect "socket-probe: PASS options_and_error_codes"
expect "socket-probe: 11 passed, 0 failed"
expect "socket-probe: exit 0"
expect "[linux] /system/bin/socket-probe PASS"
if grep -qF "guest server two connections ok" "$SOCKET_HELPER_LOG"; then
    echo "  ok    socket helper two guest connections"
else
    echo "  FAIL  socket helper two guest connections missing in $SOCKET_HELPER_LOG"
    FAILED=$((FAILED + 1))
fi
# The login gate in front of the shell: the one-time root password screen, the
# login itself, and the parameters it runs with.
expect "[login] gate       password prompt before the shell"
expect "angelos login: "
expect "Password set for root."
expect "Welcome, root."
# A wrong password in the middle of the run is refused and logged.
expect "[login] failure   angel wrong password (1/3)"

if [ "$FAILED" -ne 0 ]; then
    echo "[test] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

echo "[test] PASS - kernel booted, took the machine and answered from the shell"
