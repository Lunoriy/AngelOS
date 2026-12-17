#!/usr/bin/env bash
# Record the real boot and the shell as a video.
#
#   bash scripts/boot-video.sh
#
# Boots the kernel headless, dumps the GOP framebuffer with the QEMU monitor
# `screendump` command every 100 ms, and encodes the frames with ffmpeg:
#
#   build/boot-video/angelos-boot.mp4        H.264, yuv420p, 10 fps, screen size
#   build/boot-video/angelos-boot-cover.png  one cover frame
#   build/boot-video/angelos-boot.txt        frame count, fps, duration, boot lines
#   build/boot-video/angelos-login.mp4       the login card, the error line and
#                                            the fade to the shell
#   build/boot-video/angelos-login-cover.png the card with its error line
#   build/boot-video/angelos-login.txt       the same report for that clip
#
# Two scenes, one workflow. The first boot ends at the text setup screen of a
# fresh image, because no root password ships; the clip answers it and signs in.
# That run writes the password to the `AngelData` partition, so the second scene
# boots the same image and gets the card instead of the prompt.
#
# The recording starts with the first frame and stops a few seconds after the
# shell prompt, so the clip is the boot itself and nothing else. Requirements:
# QEMU + OVMF (scripts/fetch-emulator.py installs both without root), ffmpeg,
# ffprobe and Pillow.
#
# ANGEL_VIDEO_SKIP_BUILD=1 uses the existing build/esp instead of rebuilding,
# ANGEL_VIDEO_KEEP_FRAMES=1 keeps the captured frames for inspection.
#
# The script fails when the boot does not reach the shell prompt, when QEMU
# refuses a `screendump`, or when the encode produces nothing. It never writes
# an empty video.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

OUT="${ANGEL_VIDEO_OUT:-$ROOT/build/boot-video}"
FRAMES="$OUT/frames"
LIST="$OUT/frames.txt"
CAPTURE="$OUT/capture.txt"
LOG="$ROOT/build/boot-video-serial.log"
CLEAN="$ROOT/build/boot-video-serial.txt"
MON="$ROOT/build/boot-video-monitor.sock"
MP4="$OUT/angelos-boot.mp4"
COVER="$OUT/angelos-boot-cover.png"
STATS="$OUT/angelos-boot.txt"

# The disk image the two scenes boot: an ESP plus the `AngelData` partition the
# account table lives on. Without that partition there is nowhere to keep a root
# password, so the second boot would show the first-boot setup screen again and
# never reach the login card.
IMAGE="$ROOT/build/AngelOS-baremetal.img"

# Scene two: the login card, its error line and the fade to the shell.
LOGIN_OUT="$OUT/login"
LOGIN_FRAMES="$LOGIN_OUT/frames"
LOGIN_LIST="$LOGIN_OUT/frames.txt"
LOGIN_CAPTURE="$LOGIN_OUT/capture.txt"
LOGIN_LOG="$ROOT/build/login-video-serial.log"
LOGIN_MON="$ROOT/build/login-video-monitor.sock"
LOGIN_WAIT="${ANGEL_VIDEO_LOGIN_WAIT:-120}"
LOGIN_TAIL="${ANGEL_VIDEO_LOGIN_TAIL:-3}"
LOGIN_MP4="$OUT/angelos-login.mp4"
LOGIN_COVER="$OUT/angelos-login-cover.png"
LOGIN_STATS="$OUT/angelos-login.txt"

FPS="${ANGEL_VIDEO_FPS:-10}"
BOOT_WAIT="${ANGEL_VIDEO_BOOT_WAIT:-60}"
SHELL_SECONDS="${ANGEL_VIDEO_SHELL_SECONDS:-10}"
INTERVAL="${ANGEL_VIDEO_INTERVAL:-0.1}"

command -v ffmpeg >/dev/null || { echo "[video] ffmpeg not found" >&2; exit 1; }
command -v ffprobe >/dev/null || { echo "[video] ffprobe not found" >&2; exit 1; }
python3 -c 'import PIL' 2>/dev/null || { echo "[video] Pillow not found (install python3-pil)" >&2; exit 1; }

mkdir -p "$OUT"
rm -rf "$FRAMES"
mkdir -p "$FRAMES"
rm -f "$MON" "$MP4" "$COVER" "$STATS" "$LIST" "$CAPTURE" "$CLEAN"

if [ "${ANGEL_VIDEO_SKIP_BUILD:-0}" != "1" ]; then
    bash "$ROOT/scripts/build.sh" >/dev/null
fi
# The image carries the ESP and the `AngelData` partition. `make-image.sh` builds
# the tree again, which is a no-op once the build above has run, and a single
# build when the caller skipped it.
if [ "${ANGEL_VIDEO_SKIP_IMAGE:-0}" != "1" ]; then
    bash "$ROOT/scripts/make-image.sh" >/dev/null
fi
[ -s "$IMAGE" ] || { echo "[video] no disk image at $IMAGE" >&2; exit 1; }

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"

echo "[video] boot    headless, -vga std, screendump every ${INTERVAL}s"
DRIVER_LOG="$(
    python3 - "$MON" "$FRAMES" "$LOG" "$CAPTURE" "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$IMAGE" \
        "$BOOT_WAIT" "$SHELL_SECONDS" "$INTERVAL" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

(
    mon_path,
    frames_dir,
    log_path,
    capture_path,
    qemu,
    ovmf_code,
    vars_fd,
    image,
    boot_wait,
    shell_seconds,
    interval,
) = sys.argv[1:12]

# The shell prompt is the proof that a login went through. The boot banner also
# says "to shell prompt", and it is printed before the gate, so it is no use as
# a trigger.
PROMPT = re.compile(r"^(\[[A-Z]{2}\] )?root@angelos:[^ ]*#", re.M)
boot_wait = float(boot_wait)
shell_seconds = float(shell_seconds)
interval = float(interval)

frames = pathlib.Path(frames_dir)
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
vm = subprocess.Popen(command, stdin=subprocess.PIPE,
                      stdout=log_file, stderr=subprocess.STDOUT)


class Monitor:
    """One monitor command per connection, with the exact QEMU error text."""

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
            raise SystemExit(
                "the QEMU monitor socket never came up: " + self.path
            )
        answer = b""
        try:
            # Drop the greeting so the answer below starts at our command.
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
                raise SystemExit(
                    "QEMU refused `%s`: %s" % (text, shown)
                )
        if b"(qemu)" not in answer:
            raise SystemExit(
                "the QEMU monitor did not answer `%s`: %s" % (text, shown[:300])
            )
        return shown


monitor = Monitor(mon_path)
started = time.monotonic()
captured = []
number = 0


def shot():
    global number
    number += 1
    path = frames / ("frame_%05d.ppm" % number)
    monitor.run("screendump " + str(path))
    if not path.exists() or path.stat().st_size == 0:
        raise SystemExit(
            "QEMU answered `screendump` but wrote no frame: " + str(path)
        )
    captured.append((time.monotonic() - started, path))


def serial():
    try:
        text = pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""
    # The console colours its output, so the needles are matched on plain text.
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


# The shell commands, as offsets from the moment the prompt shows up. The last
# one leaves about four seconds of output on screen before the recording ends.
schedule = [("clear", 0.6), ("help", 2.0), ("version", 3.6), ("sysinfo", 5.8)]
# The boot clip passes the login gate, so it is a real first boot: the one-time
# setup screen sets the root password that the login scene then uses, and the
# prompt after it signs in.
gate = [
    ("New password: ", b"angelos\r"),
    ("Retype new password: ", b"angelos\r"),
    ("angelos login: ", b"root\r"),
    ("Password: ", b"angelos\r"),
    # After a login the Files window takes the screen and hands it back on the
    # first key it does not use. One Escape, and the shell gets the console.
    ("Welcome, ", b"\x1b"),
]
gate_step = 0
sent = 0
shell_at = None
reason = ""

try:
    while True:
        tick = time.monotonic()
        shot()
        now = time.monotonic()
        if shell_at is None:
            text = serial()
            if gate_step < len(gate) and gate[gate_step][0] in text:
                vm.stdin.write(gate[gate_step][1])
                vm.stdin.flush()
                print("[video] gate     %.1fs sent %r"
                      % (now - started, gate[gate_step][1]))
                gate_step += 1
            if gate_step == len(gate) and PROMPT.search(text):
                shell_at = now
                print("[video] shell prompt at %.1fs" % (now - started))
            elif now - started > boot_wait:
                reason = "the boot did not reach the shell prompt after the gate"
                break
        else:
            elapsed = now - shell_at
            while sent < len(schedule) and elapsed >= schedule[sent][1]:
                vm.stdin.write(schedule[sent][0].encode() + b"\r")
                vm.stdin.flush()
                sent += 1
            if elapsed > shell_seconds:
                break
        rest = interval - (time.monotonic() - tick)
        if rest > 0:
            time.sleep(rest)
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
    log_file.close()

text = serial()
if reason:
    tail = "\n".join(text.splitlines()[-8:])
    raise SystemExit(reason + "; serial log tail:\n" + tail)
if "to shell prompt" not in text:
    raise SystemExit("the shell prompt is not in the serial log, the boot failed")
if gate_step < len(gate):
    raise SystemExit(
        "the login gate answered only %d of %d prompts" % (gate_step, len(gate))
    )
if sent < len(schedule):
    raise SystemExit(
        "the shell took only %d of %d commands before the window closed"
        % (sent, len(schedule))
    )
if len(captured) < 20:
    raise SystemExit("only %d frames were captured" % len(captured))

# Every frame is padded to the screen size of the shell, so the encode sees one
# resolution. The boot screens before the kernel takes over can differ.
from PIL import Image  # noqa: E402

last = [path for _, path in captured[-10:]]
sizes = {}
for path in last:
    with Image.open(path) as image:
        sizes[image.size] = sizes.get(image.size, 0) + 1
width, height = max(sizes, key=sizes.get)

normalised = frames / "fixed"
normalised.mkdir()
with Image.open(captured[0][1]) as first:
    first_size = first.size

for index, (_, path) in enumerate(captured, start=1):
    with Image.open(path) as image:
        frame = image.convert("RGB")
        if frame.size != (width, height):
            frame.thumbnail((width, height))
            canvas = Image.new("RGB", (width, height), (0, 0, 0))
            canvas.paste(frame, ((width - frame.width) // 2, (height - frame.height) // 2))
            frame = canvas
        frame.save(normalised / ("frame_%05d.ppm" % index))

lines = []
for index, (at, _) in enumerate(captured):
    following = captured[index + 1][0] if index + 1 < len(captured) else at + interval
    lines.append("file '%s'" % (normalised / ("frame_%05d.ppm" % (index + 1))))
    lines.append("duration %.3f" % max(0.04, following - at))
lines.append("file '%s'" % (normalised / ("frame_%05d.ppm" % len(captured))))
pathlib.Path(frames_dir).with_name("frames.txt").write_text("\n".join(lines) + "\n")

pathlib.Path(capture_path).write_text(
    "frames=%d\nscreen=%dx%d\nfirst=%dx%d\nseconds=%.3f\n"
    % (len(captured), width, height, first_size[0], first_size[1], captured[-1][0])
)
print("[video] screen  %dx%d (first frame %dx%d)" % (width, height, first_size[0], first_size[1]))
print("[video] frames  %d captured over %.1fs" % (len(captured), captured[-1][0]))
print("[video] serial  " + log_path)
PY
)"
echo "$DRIVER_LOG"

[ -s "$CAPTURE" ] || { echo "[video] the capture wrote no report" >&2; exit 1; }
FRAME_COUNT="$(sed -n 's/^frames=//p' "$CAPTURE")"
SCREEN="$(sed -n 's/^screen=//p' "$CAPTURE")"
FIRST="$(sed -n 's/^first=//p' "$CAPTURE")"
[ -n "$FRAME_COUNT" ] || { echo "[video] the capture report has no frame count" >&2; exit 1; }
[ -s "$LIST" ] || { echo "[video] no frame list was written" >&2; exit 1; }

echo "[video] encode  ${FRAME_COUNT} frames at ${FPS} fps"
if ! ffmpeg -hide_banner -loglevel error -y \
    -f concat -safe 0 -i "$LIST" \
    -vf "fps=${FPS},scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p" \
    -c:v libx264 -preset medium -crf 20 \
    -pix_fmt yuv420p -r "$FPS" -movflags +faststart \
    "$MP4"; then
    echo "[video] ffmpeg failed to encode $LIST" >&2
    exit 1
fi

probe_stream() {
    ffprobe -v error -select_streams v:0 -show_entries "stream=$1" -of csv=p=0 "$2"
}

# Encode one scene's frame list and refuse anything that is not a real clip.
# The result lands in the CLIP_* variables so each scene writes its own stats.
encode_clip() {  # <frames list> <mp4> <label>
    local list="$1" mp4="$2" label="$3"
    echo "[video] encode  $label: $(grep -c '^file ' "$list") frames at ${FPS} fps"
    if ! ffmpeg -hide_banner -loglevel error -y \
        -f concat -safe 0 -i "$list" \
        -vf "fps=${FPS},scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p" \
        -c:v libx264 -preset medium -crf 20 \
        -pix_fmt yuv420p -r "$FPS" -movflags +faststart \
        "$mp4"; then
        echo "[video] ffmpeg failed to encode $list" >&2
        return 1
    fi
    CLIP_CODEC="$(probe_stream codec_name "$mp4")"
    CLIP_PIXEL="$(probe_stream pix_fmt "$mp4")"
    CLIP_RATE="$(probe_stream r_frame_rate "$mp4")"
    CLIP_DURATION="$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$mp4")"
    CLIP_FRAMES="$(ffprobe -v error -count_frames -select_streams v:0 \
        -show_entries stream=nb_read_frames -of csv=p=0 "$mp4")"
    CLIP_SIZE="$(stat -c%s "$mp4")"
    [ "$CLIP_CODEC" = "h264" ] ||
        { echo "[video] $label is $CLIP_CODEC, not h264" >&2; return 1; }
    [ "$CLIP_PIXEL" = "yuv420p" ] ||
        { echo "[video] $label is $CLIP_PIXEL, not yuv420p" >&2; return 1; }
    [ "$CLIP_RATE" = "${FPS}/1" ] ||
        { echo "[video] $label is $CLIP_RATE, not ${FPS} fps" >&2; return 1; }
    [ "$CLIP_SIZE" -gt 0 ] || { echo "[video] $label is empty" >&2; return 1; }
    awk -v d="$CLIP_DURATION" 'BEGIN { exit !(d > 3) }' ||
        { echo "[video] $label is only ${CLIP_DURATION}s long" >&2; return 1; }
    return 0
}

# One still from a finished clip, as the preview for that scene.
clip_cover() {  # <mp4> <cover> <seconds> <label>
    if ! ffmpeg -hide_banner -loglevel error -y -ss "$3" -i "$1" \
        -frames:v 1 -update 1 "$2"; then
        echo "[video] ffmpeg failed to write the $4 cover at ${3}s" >&2
        return 1
    fi
    [ -s "$2" ] || { echo "[video] the $4 cover is empty" >&2; return 1; }
    return 0
}

encode_clip "$LIST" "$MP4" "the boot clip" || exit 1
BOOT_CODEC="$CLIP_CODEC"
BOOT_PIXEL="$CLIP_PIXEL"
BOOT_DURATION="$CLIP_DURATION"
BOOT_FRAMES="$CLIP_FRAMES"
BOOT_SIZE="$CLIP_SIZE"
cover_at="$(awk -v d="$BOOT_DURATION" 'BEGIN { printf "%.2f", (d > 1.5 ? d - 1.5 : 0) }')"
clip_cover "$MP4" "$COVER" "$cover_at" "boot clip" || exit 1

# The serial log carries ANSI colour codes. The cleaned copy is what the boot
# lines and the prompt check read, and the workflow checks it too.
sed 's/\x1b\[[0-9;]*m//g' "$LOG" | tr -d '\r' >"$CLEAN"
grep -q 'to shell prompt' "$CLEAN" ||
    { echo "[video] the boot did not reach the shell prompt" >&2; exit 1; }
grep -qE 'root@angelos:[^ ]*#' "$CLEAN" ||
    { echo "[video] the shell prompt is not in the serial log" >&2; exit 1; }

BOOT_LINES="$(awk '
    /\[ boot \] ready/ { ready = $0 }
    /AngelOS! 0\.1\.0  \(release build/ { block = $0 ORS; in_block = 1; next }
    in_block && /^  (kernel|profile|uptime|boot|cpu|memory|interrupts|cpus)/ { block = block $0 ORS; next }
    in_block && /^(\[[A-Z]{2}\] )?root@angelos:/ { block = block $0 ORS; in_block = 0 }
    END {
        if (ready != "") print ready
        printf "%s", block
    }
' "$CLEAN")"
[ -n "$BOOT_LINES" ] || { echo "[video] no boot lines were found in the serial log" >&2; exit 1; }

mib="$(awk -v b="$BOOT_SIZE" 'BEGIN { printf "%.1f", b / 1048576 }')"
revision="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)"
branch="$(git -C "$ROOT" rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
{
    echo "AngelOS! boot recording"
    echo "branch     $branch"
    echo "commit     $revision"
    echo "captured   $FRAME_COUNT frames, QEMU screendump every ${INTERVAL}s"
    echo "frames     $BOOT_FRAMES encoded"
    echo "fps        $FPS"
    echo "video      angelos-boot.mp4"
    echo "size       $BOOT_SIZE bytes ($mib MiB)"
    echo "duration   ${BOOT_DURATION}s at ${FPS} fps"
    echo "screen     ${SCREEN} (first frame ${FIRST})"
    echo "codec      $BOOT_CODEC, $BOOT_PIXEL"
    echo "cover      angelos-boot-cover.png (frame at ${cover_at}s)"
    echo
    echo "boot lines"
    printf '%s\n' "$BOOT_LINES" | sed 's/^/  /'
} >"$STATS"

if [ "${ANGEL_VIDEO_KEEP_FRAMES:-0}" != "1" ]; then
    rm -rf "$FRAMES" "$LIST" "$CAPTURE"
fi

# ---------------------------------------------------------------------------
# Scene two: the login card
# ---------------------------------------------------------------------------
# The boot clip ends at the shell of a first boot, and that boot is where the
# one-time setup screen sets the root password on the new `AngelData` partition.
# The second scene boots the same image again: the password is stored now, so
# the boot draws the card instead of the prompt. The driver waits for the card
# before it takes the first frame, types a wrong password once, holds the error
# line while the dots are on screen, then types the right one and keeps
# recording through the fade until the shell prompt is back.

rm -rf "$LOGIN_FRAMES"
mkdir -p "$LOGIN_FRAMES"
rm -f "$LOGIN_MON" "$LOGIN_MP4" "$LOGIN_COVER" "$LOGIN_STATS" \
    "$LOGIN_LIST" "$LOGIN_CAPTURE" "$LOGIN_LOG"
cp -f "$OVMF_VARS" "$VARS"

echo "[video] login   same image, second boot, card driven over the UART"
LOGIN_DRIVER_LOG="$(
    python3 - "$LOGIN_MON" "$LOGIN_FRAMES" "$LOGIN_LOG" "$LOGIN_CAPTURE" \
        "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$IMAGE" \
        "$LOGIN_WAIT" "$LOGIN_TAIL" "$INTERVAL" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

(
    mon_path,
    frames_dir,
    log_path,
    capture_path,
    qemu,
    ovmf_code,
    vars_fd,
    image,
    login_wait,
    tail_seconds,
    interval,
) = sys.argv[1:12]
login_wait = float(login_wait)
tail_seconds = float(tail_seconds)
interval = float(interval)

frames = pathlib.Path(frames_dir)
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
vm = subprocess.Popen(command, stdin=subprocess.PIPE,
                      stdout=log_file, stderr=subprocess.STDOUT)


class Monitor:
    """One monitor command per connection, with the exact QEMU error text."""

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
            raise SystemExit(
                "the QEMU monitor socket never came up: " + self.path
            )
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
            raise SystemExit(
                "the QEMU monitor did not answer `%s`: %s" % (text, shown[:300])
            )
        return shown


def serial():
    try:
        text = pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""
    # The console colours its output, so the needles are matched on plain text.
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


monitor = Monitor(mon_path)


def stop():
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
    log_file.close()


# The first frame is the card, not the firmware: the clip is the login scene.
deadline = time.monotonic() + login_wait
while "[login] screen" not in serial():
    if time.monotonic() > deadline:
        tail = "\n".join(serial().splitlines()[-10:])
        stop()
        raise SystemExit("the login card never appeared; serial log tail:\n" + tail)
    time.sleep(0.2)

started = time.monotonic()
captured = []
number = 0


def shot():
    global number
    number += 1
    path = frames / ("frame_%05d.ppm" % number)
    monitor.run("screendump " + str(path))
    if not path.exists() or path.stat().st_size == 0:
        raise SystemExit(
            "QEMU answered `screendump` but wrote no frame: " + str(path)
        )
    captured.append((time.monotonic() - started, path))


# The scene, in order: a user name, a wrong password, the refusal held for a
# moment, the right password, the fade, and one Escape so the Files window hands
# the screen to the shell. A step with a needle waits for that line in the serial
# log first, so the pace follows the guest and not a sleep.
steps = [
    ("[login] screen", b"root\t", 0.7),
    (None, b"wrongpw\r", 0.0),
    ("[login] failure", None, 2.5),
    (None, b"angelos\r", 0.0),
    (None, None, 1.0),
    (None, b"\x1b", 0.0),
    ("root@angelos:", None, 0.0),
]

step = 0
due = started
done_at = None
marks = {}
reason = ""

try:
    while True:
        tick = time.monotonic()
        shot()
        now = time.monotonic()
        text = serial()
        if step < len(steps):
            needle, keys, hold = steps[step]
            if now >= due and (needle is None or needle in text):
                if keys:
                    vm.stdin.write(keys)
                    vm.stdin.flush()
                    print("[video] login    %.1fs sent %r" % (now - started, keys))
                    marks["typed_%d" % step] = now - started
                if needle == "[login] failure":
                    marks["error_line"] = now - started
                if needle == "root@angelos:":
                    marks["shell"] = now - started
                due = now + hold
                step += 1
                if step == len(steps):
                    done_at = due
        elif now >= done_at + tail_seconds:
            break
        if now - started > login_wait + tail_seconds + 30:
            reason = "the login scene did not finish"
            break
        rest = interval - (time.monotonic() - tick)
        if rest > 0:
            time.sleep(rest)
finally:
    stop()

text = serial()
if reason:
    raise SystemExit(reason + "; serial log tail:\n" + "\n".join(text.splitlines()[-8:]))
if step < len(steps):
    raise SystemExit(
        "the login scene stopped at step %d of %d; serial log tail:\n%s"
        % (step, len(steps), "\n".join(text.splitlines()[-8:]))
    )
if len(captured) < 20:
    raise SystemExit("only %d login frames were captured" % len(captured))

from PIL import Image  # noqa: E402

with Image.open(captured[0][1]) as first:
    width, height = first.size
for _, path in captured:
    with Image.open(path) as image_file:
        if image_file.size != (width, height):
            raise SystemExit(
                "a login frame changed size: %s is %s, expected %dx%d"
                % (path, image_file.size, width, height)
            )

lines = []
for index, (at, _) in enumerate(captured):
    following = captured[index + 1][0] if index + 1 < len(captured) else at + interval
    lines.append("file '%s'" % captured[index][1])
    lines.append("duration %.3f" % max(0.04, following - at))
lines.append("file '%s'" % captured[-1][1])
pathlib.Path(capture_path).with_name("frames.txt").write_text("\n".join(lines) + "\n")

lines = [
    "frames=%d" % len(captured),
    "screen=%dx%d" % (width, height),
    "seconds=%.3f" % captured[-1][0],
]
for name in ("error_line", "shell"):
    if name in marks:
        lines.append("%s=%.2f" % (name, marks[name]))
pathlib.Path(capture_path).write_text("\n".join(lines) + "\n")
print("[video] login   %d frames over %.1fs at %dx%d"
      % (len(captured), captured[-1][0], width, height))
print("[video] login   serial " + log_path)
PY
)"
echo "$LOGIN_DRIVER_LOG"

[ -s "$LOGIN_CAPTURE" ] || { echo "[video] the login capture wrote no report" >&2; exit 1; }
[ -s "$LOGIN_LIST" ] || { echo "[video] the login capture wrote no frame list" >&2; exit 1; }

LOGIN_FRAMES_COUNT="$(sed -n 's/^frames=//p' "$LOGIN_CAPTURE")"
LOGIN_SCREEN="$(sed -n 's/^screen=//p' "$LOGIN_CAPTURE")"
LOGIN_SECS="$(sed -n 's/^seconds=//p' "$LOGIN_CAPTURE")"
ERROR_AT="$(sed -n 's/^error_line=//p' "$LOGIN_CAPTURE")"
SHELL_AT="$(sed -n 's/^shell=//p' "$LOGIN_CAPTURE")"

sed 's/\x1b\[[0-9;]*m//g' "$LOGIN_LOG" | tr -d '\r' >"$LOGIN_LOG.txt"
grep -q '\[login\] screen     card' "$LOGIN_LOG.txt" ||
    { echo "[video] the card was not drawn in the login run" >&2; exit 1; }
grep -q '\[login\] failure' "$LOGIN_LOG.txt" ||
    { echo "[video] the wrong password was not refused in the login run" >&2; exit 1; }
grep -qE '^(\[[A-Z]{2}\] )?root@angelos:[^ ]*#' "$LOGIN_LOG.txt" ||
    { echo "[video] the login run did not reach the shell prompt" >&2; exit 1; }

encode_clip "$LOGIN_LIST" "$LOGIN_MP4" "the login clip" || exit 1
LOGIN_CODEC="$CLIP_CODEC"
LOGIN_PIXEL="$CLIP_PIXEL"
LOGIN_DURATION="$CLIP_DURATION"
LOGIN_ENCODED="$CLIP_FRAMES"
LOGIN_SIZE="$CLIP_SIZE"
# The still of the card with the error line on it, which is the point of scene.
login_cover_at="3.00"
clip_cover "$LOGIN_MP4" "$LOGIN_COVER" "$login_cover_at" "login clip" || exit 1

login_mib="$(awk -v b="$LOGIN_SIZE" 'BEGIN { printf "%.1f", b / 1048576 }')"
{
    echo "AngelOS! login recording"
    echo "branch     $branch"
    echo "commit     $revision"
    echo "captured   $LOGIN_FRAMES_COUNT frames after the card appeared"
    echo "frames     $LOGIN_ENCODED encoded"
    echo "fps        $FPS"
    echo "video      angelos-login.mp4"
    echo "size       $LOGIN_SIZE bytes ($login_mib MiB)"
    echo "duration   ${LOGIN_DURATION}s at ${FPS} fps"
    echo "screen     $LOGIN_SCREEN"
    echo "codec      $LOGIN_CODEC, $LOGIN_PIXEL"
    echo "cover      angelos-login-cover.png (frame at ${login_cover_at}s)"
    echo
    echo "what it shows"
    echo "  0.0s       the card over the blurred, darkened wallpaper"
    echo "  0.7s       user name typed, password dots after the wrong one"
    echo "  ${ERROR_AT}s       error line: wrong user or password"
    echo "  ${SHELL_AT}s       the shell prompt is back after the fade"
    echo "  card       $(grep -o 'card [0-9]*x[0-9]* at [0-9]*,[0-9]*' "$LOGIN_LOG.txt" | head -1)"
    echo "  capture    ${LOGIN_SECS}s of screen"
} >"$LOGIN_STATS"

if [ "${ANGEL_VIDEO_KEEP_FRAMES:-0}" != "1" ]; then
    rm -rf "$LOGIN_FRAMES" "$LOGIN_LIST" "$LOGIN_CAPTURE"
fi

echo "[video] boot    $MP4"
echo "[video] boot    $COVER"
echo "[video] boot    $STATS ($BOOT_SIZE bytes, ${BOOT_DURATION}s, $BOOT_FRAMES frames)"
echo "[video] login   $LOGIN_MP4"
echo "[video] login   $LOGIN_COVER"
echo "[video] login   $LOGIN_STATS ($LOGIN_SIZE bytes, ${LOGIN_DURATION}s, $LOGIN_ENCODED frames)"
