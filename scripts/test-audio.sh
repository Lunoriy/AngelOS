#!/usr/bin/env bash
# Audio probe: host tests for the HDA code, then one QEMU run with an Intel
# HDA controller and hda-output codec behind a WAV capture device.
#
#   bash scripts/test-audio.sh
#
# The QEMU run boots the built ESP directory, sets the first-boot test
# password, logs in as root, runs `tone 440 300` at the shell and asks the
# monitor to quit. The serial log must carry the audio markers, the captured
# WAV must have signal, and the whole QEMU run has a 30 second limit.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/build"
export PATH="$HOME/.cargo/bin:$PATH"

# ---- serial driver (run as a child of the QEMU pipeline) -----------------
if [ "${1:-}" = "--driver" ]; then
    PROMPT_TIMEOUT="${TEST_PROMPT_TIMEOUT:-20}"
    WAIT_CURSOR="${TEST_WAIT_CURSOR:-0}"
    send_keys() {
        printf '%s\r' "$1"
    }
    wait_for() {
        local pattern="$1" timeout="$2" deadline now hit offset text bytes
        deadline=$(( $(date +%s) + timeout ))
        while :; do
            if [ -f "$TEST_LOG" ]; then
                sed 's/\x1b\[[0-9;]*m//g' "$TEST_LOG" >"$TEST_CLEAN"
                tail -c "+$((WAIT_CURSOR + 1))" "$TEST_CLEAN" >"$TEST_WINDOW"
                hit="$(LC_ALL=C grep -aboE -m 1 -- "$pattern" "$TEST_WINDOW" 2>/dev/null | sed -n '1p')"
                if [ -n "$hit" ]; then
                    offset="${hit%%:*}"
                    text="${hit#*:}"
                    bytes="$(printf '%s' "$text" | wc -c)"
                    WAIT_CURSOR=$((WAIT_CURSOR + offset + bytes))
                    return 0
                fi
            fi
            now=$(date +%s)
            if [ "$now" -ge "$deadline" ]; then
                printf '[audio] timeout after %ss waiting for: %s\n' "$timeout" "$pattern" >&2
                return 1
            fi
            sleep 0.1
        done
    }
    wait_for 'New password: ' "$PROMPT_TIMEOUT" || exit 1
    send_keys angelos
    wait_for 'Retype new password: ' 15 || exit 1
    send_keys angelos
    # Wait for the login prompt in one step: on a fast boot both lines can
    # arrive in the same poll window, and a separate wait would skip past it.
    wait_for 'angelos login: ' 20 || exit 1
    send_keys root
    wait_for 'Password: ' 15 || exit 1
    send_keys angelos
    wait_for 'root@[^[:space:]]*[#$] ' 15 || exit 1
    send_keys "tone 440 300"
    wait_for '\[audio\] tone .*440 Hz 300 ms.*ok' 15 || exit 1
    send_keys "volume 35"
    wait_for '\[audio\] volume     35% .*ok' 15 || exit 1
    send_keys "volume mute"
    wait_for '\[audio\] volume     35% \| mute on \| ok' 15 || exit 1
    send_keys "volume unmute"
    wait_for '\[audio\] volume     35% \| mute off \| ok' 15 || exit 1
    send_keys "cat /etc/settings.conf"
    wait_for 'mute=false' 10 || exit 1
    send_keys "play TONE.WAV"
    wait_for '\[audio\] play .*TONE.WAV.*44100 Hz 2 ch 16-bit.*ok' 15 || exit 1
    python3 - "$MON" <<'PY'
import socket, sys, time

for _ in range(50):
    try:
        monitor = socket.socket(socket.AF_UNIX)
        monitor.settimeout(1)
        monitor.connect(sys.argv[1])
        try:
            monitor.recv(4096)
        except OSError:
            pass
        monitor.sendall(b"quit\r\n")
        time.sleep(0.3)
        monitor.close()
        break
    except OSError:
        time.sleep(0.1)
PY
    exit 0
fi

# ---- 1. host tests -------------------------------------------------------
echo "[audio] host tests: tests/audio.rs"
HOST_BIN="$ROOT/build/audio_test"
HOST_LOG="$ROOT/build/audio-host.log"
if ! rustc --edition 2021 --test "$ROOT/tests/audio.rs" -o "$HOST_BIN" >"$HOST_LOG" 2>&1 \
    || ! "$HOST_BIN" >>"$HOST_LOG" 2>&1; then
    cat "$HOST_LOG"
    echo "[audio] FAIL host tests did not build or run"
    exit 1
fi
DECLARED="$(grep -c '^#\[test\]' "$ROOT/tests/audio.rs")"
PASSED="$(sed -n 's/^test result: ok\. \([0-9]\+\) passed; 0 failed;.*/\1/p' "$HOST_LOG" | tail -n 1)"
if [ -z "$PASSED" ] || [ "$PASSED" -eq 0 ] || [ "$PASSED" -ne "$DECLARED" ]; then
    cat "$HOST_LOG"
    echo "[audio] FAIL host tests: ${PASSED:-0} of $DECLARED declared tests ran"
    exit 1
fi
echo "[audio] host tests: PASS ($PASSED/$DECLARED)"

# ---- 2. QEMU WAV capture probe ------------------------------------------
if ! . "$ROOT/scripts/emulator-env.sh"; then
    echo "[audio] QEMU/OVMF not available; QEMU probe skipped, host tests passed"
    exit 0
fi
if ! "$ANGEL_QEMU" -audiodev help 2>&1 | grep -qx 'wav'; then
    echo "[audio] QEMU has no wav audio backend; QEMU probe skipped, host tests passed"
    exit 0
fi
if [ ! -f "$ROOT/build/esp/EFI/BOOT/KERNEL.ELF" ]; then
    echo "[audio] FAIL missing build/esp/EFI/BOOT/KERNEL.ELF; run scripts/build.sh first"
    exit 1
fi

LOG="$ROOT/build/audio-probe.log"
CLEAN="$ROOT/build/audio-probe-clean.log"
WINDOW="$ROOT/build/audio-probe-window.log"
WAV="$ROOT/build/audio-probe.wav"
VARS="$ROOT/build/audio-probe-vars.fd"
MON="$ROOT/build/audio-probe-monitor.sock"
LIMIT=30
rm -f "$LOG" "$CLEAN" "$WINDOW" "$WAV" "$MON"
cp -f "$OVMF_VARS" "$VARS"
export ROOT LOG WAV VARS MON
export TEST_LOG="$LOG" TEST_CLEAN="$CLEAN" TEST_WINDOW="$WINDOW"

# A 44.1 kHz, 16-bit stereo WAV on the boot volume for the shell `play` path.
python3 - "$ROOT/build/esp/TONE.WAV" <<'PY'
import math
import struct
import sys
import wave

path = sys.argv[1]
rate = 44100
frames = 13230  # 300 ms
with wave.open(path, 'wb') as out:
    out.setnchannels(2)
    out.setsampwidth(2)
    out.setframerate(rate)
    data = bytearray()
    for index in range(frames):
        value = int(12000 * math.sin(2 * math.pi * 440 * index / rate))
        data += struct.pack('<hh', value, value)
    out.writeframes(data)
print(f'[audio] test wav   {path} ({len(data) + 44} bytes, 44100 Hz stereo 16-bit)')
PY

echo "[audio] booting QEMU with intel-hda + hda-output and a WAV capture (limit ${LIMIT}s)"
timeout -k 2 "$LIMIT" bash -c '
    "$ROOT/scripts/test-audio.sh" --driver | "$ANGEL_QEMU" \
        -machine q35 \
        -m 512M \
        -cpu max \
        -smp 1 \
        -display none \
        -vga none \
        -nic none \
        -chardev stdio,id=con \
        -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
        -device intel-hda \
        -device hda-output,audiodev=snd \
        -audiodev wav,id=snd,path="$WAV",out.frequency=48000 \
        -no-reboot \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$VARS" \
        -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
        -monitor unix:"$MON",server=on,wait=off
' >"$LOG" 2>&1
STATUS=$?

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"
FAILED=0
pass() { echo "  ok    $1"; }
fail() {
    echo "  FAIL  $1"
    FAILED=$((FAILED + 1))
}

if [ "$STATUS" -eq 124 ]; then
    fail "QEMU probe exceeded ${LIMIT} seconds"
elif [ "$STATUS" -ne 0 ]; then
    fail "QEMU probe exited with status $STATUS"
fi

echo "[audio] assertions"
if grep -qF -- '[audio] controller' "$CLEAN" && grep -qF -- 'GCAP' "$CLEAN"; then
    pass "controller found through PCI class 04/03"
else
    fail "missing controller line"
fi
if grep -qE -- '\[audio\] codec .*48000 Hz 16-bit stereo' "$CLEAN"; then
    pass "codec path configured at 48 kHz, 16-bit stereo"
else
    fail "missing codec configuration line"
fi
if grep -qE -- '\[audio\] boot beep .*ok' "$CLEAN"; then
    pass "boot beep played"
else
    fail "boot beep did not complete"
fi
if grep -qE -- '\[audio\] tone .*440 Hz 300 ms .* ok' "$CLEAN"; then
    pass "shell tone 440 300 completed"
else
    fail "shell tone 440 300 did not report ok"
fi
if grep -qE -- '\[audio\] volume     35% .* ok' "$CLEAN" \
    && grep -qE -- '\[audio\] volume     35% \| mute on \| ok' "$CLEAN" \
    && grep -qE -- '\[audio\] volume     35% \| mute off \| ok' "$CLEAN"; then
    pass "shell volume set, mute and unmute completed"
else
    fail "shell volume/mute commands did not report ok"
fi
if grep -qF -- 'volume=35' "$CLEAN" && grep -qF -- 'mute=false' "$CLEAN"; then
    pass "volume and mute saved to /etc/settings.conf"
else
    fail "volume/mute settings were not saved"
fi
if grep -qE -- '\[audio\] play .*TONE.WAV.*44100 Hz 2 ch 16-bit.* ok' "$CLEAN"; then
    pass "shell play TONE.WAV completed (44.1 kHz stereo WAV via HDA)"
else
    fail "shell play TONE.WAV did not report ok"
fi

echo "[audio] capture analysis"
if [ ! -s "$WAV" ]; then
    fail "missing WAV capture $WAV"
else
    if python3 - "$WAV" <<'PY'
import math
import struct
import sys
import wave

path = sys.argv[1]
try:
    capture = wave.open(path, 'rb')
except Exception as error:
    print(f'  FAIL  cannot open WAV: {error}')
    sys.exit(1)
channels = capture.getnchannels()
width = capture.getsampwidth()
rate = capture.getframerate()
frames = capture.getnframes()
raw = capture.readframes(frames)
capture.close()
if width != 2 or frames <= 0 or len(raw) < 2:
    print(f'  FAIL  WAV has no 16-bit PCM frames (rate={rate}, channels={channels}, width={width}, frames={frames})')
    sys.exit(1)
samples = struct.unpack('<%dh' % (len(raw) // 2), raw[: len(raw) // 2 * 2])
peak = max(abs(value) for value in samples)
rms = math.sqrt(sum(value * value for value in samples) / len(samples))
duration = frames / rate if rate else 0.0
print(f'  info  WAV {rate} Hz, {channels} ch, {width * 8}-bit, {frames} frames, {duration:.3f} s')
print(f'  info  peak {peak} ({peak * 100.0 / 32767:.1f}% FS), RMS {rms:.1f}')
if peak < 1000 or rms < 500:
    print('  FAIL  WAV capture is silent or nearly silent')
    sys.exit(1)
PY
    then
        pass "WAV capture is not silent"
    else
        FAILED=$((FAILED + 1))
    fi
fi

sed -n '/\[audio\]/p' "$CLEAN" | head -n 24

if [ "$FAILED" -ne 0 ]; then
    echo "[audio] $FAILED probe assertion(s) failed; serial log: $CLEAN" >&2
    tail -n 25 "$CLEAN" >&2
    exit 1
fi
mkdir -p "$ROOT/docs/images/latest"
cp "$CLEAN" "$ROOT/docs/images/latest/audio-hda.log"
echo "[audio] log       docs/images/latest/audio-hda.log"
echo "[audio] PASS - HDA controller, codec, stream, WAV playback and capture agree"
