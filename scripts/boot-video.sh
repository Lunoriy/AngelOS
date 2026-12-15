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

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"

echo "[video] boot    headless, -vga std, screendump every ${INTERVAL}s"
DRIVER_LOG="$(
    python3 - "$MON" "$FRAMES" "$LOG" "$CAPTURE" "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$ROOT" \
        "$BOOT_WAIT" "$SHELL_SECONDS" "$INTERVAL" <<'PY'
import pathlib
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
    root,
    boot_wait,
    shell_seconds,
    interval,
) = sys.argv[1:12]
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
    "-drive", "format=raw,file=fat:rw:" + root + "/build/esp",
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
        return pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""


# The shell commands, as offsets from the moment the prompt shows up. The last
# one leaves about four seconds of output on screen before the recording ends.
schedule = [("clear", 0.6), ("help", 2.0), ("version", 3.6), ("sysinfo", 5.8)]
sent = 0
shell_at = None
reason = ""

try:
    while True:
        tick = time.monotonic()
        shot()
        now = time.monotonic()
        if shell_at is None:
            if "to shell prompt" in serial():
                shell_at = now
                print("[video] shell prompt at %.1fs" % (now - started))
            elif now - started > boot_wait:
                reason = "the boot did not print `to shell prompt`"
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

probe() {
    ffprobe -v error -select_streams v:0 -show_entries "stream=$1" -of csv=p=0 "$MP4"
}

codec="$(probe codec_name)"
pixel="$(probe pix_fmt)"
width="$(probe width)"
height="$(probe height)"
rate="$(probe r_frame_rate)"
duration="$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$MP4")"
encoded_frames="$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$MP4")"
size="$(stat -c%s "$MP4")"

[ "$codec" = "h264" ] || { echo "[video] the encode is $codec, not h264" >&2; exit 1; }
[ "$pixel" = "yuv420p" ] || { echo "[video] the encode is $pixel, not yuv420p" >&2; exit 1; }
[ "$rate" = "${FPS}/1" ] || { echo "[video] the encode is $rate, not ${FPS} fps" >&2; exit 1; }
[ "$size" -gt 0 ] || { echo "[video] the encode is empty" >&2; exit 1; }
awk -v d="$duration" 'BEGIN { exit !(d > 3) }' ||
    { echo "[video] the clip is only ${duration}s long" >&2; exit 1; }

cover_at="$(awk -v d="$duration" 'BEGIN { printf "%.2f", (d > 1.5 ? d - 1.5 : 0) }')"
if ! ffmpeg -hide_banner -loglevel error -y -ss "$cover_at" -i "$MP4" \
    -frames:v 1 -update 1 "$COVER"; then
    echo "[video] ffmpeg failed to write the cover frame at ${cover_at}s" >&2
    exit 1
fi
[ -s "$COVER" ] || { echo "[video] the cover frame is empty" >&2; exit 1; }

# The serial log carries ANSI colour codes. The cleaned copy is what the boot
# lines and the prompt check read, and the workflow checks it too.
sed 's/\x1b\[[0-9;]*m//g' "$LOG" | tr -d '\r' >"$CLEAN"
grep -q 'to shell prompt' "$CLEAN" ||
    { echo "[video] the boot did not reach the shell prompt" >&2; exit 1; }
grep -qE 'root@angelos:[^ ]*#' "$CLEAN" ||
    { echo "[video] the shell prompt is not in the serial log" >&2; exit 1; }

BOOT_LINES="$(awk '
    /AngelOS! 0\.1\.0/ { block = $0 ORS; in_block = 1; next }
    in_block && /^  target/ { block = block $0 ORS; next }
    in_block && /^  build/ { block = block $0 ORS; next }
    in_block && /^  ownership/ { block = block $0 ORS; in_block = 0; next }
    /\[ boot \] ready/ { ready = $0 }
    /root@angelos:/ { prompt = $0 }
    END {
        if (block != "") printf "%s", block
        if (ready != "") print ready
        if (prompt != "") print prompt
    }
' "$CLEAN")"
[ -n "$BOOT_LINES" ] || { echo "[video] no boot lines were found in the serial log" >&2; exit 1; }

mib="$(awk -v b="$size" 'BEGIN { printf "%.1f", b / 1048576 }')"
revision="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)"
branch="$(git -C "$ROOT" rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
{
    echo "AngelOS! boot recording"
    echo "branch     $branch"
    echo "commit     $revision"
    echo "captured   $FRAME_COUNT frames, QEMU screendump every ${INTERVAL}s"
    echo "frames     $encoded_frames encoded"
    echo "fps        $FPS"
    echo "video      angelos-boot.mp4"
    echo "size       $size bytes ($mib MiB)"
    echo "duration   ${duration}s at ${FPS} fps"
    echo "screen     ${SCREEN} (first frame ${FIRST})"
    echo "codec      $codec, $pixel"
    echo "cover      angelos-boot-cover.png (frame at ${cover_at}s)"
    echo
    echo "boot lines"
    printf '%s\n' "$BOOT_LINES" | sed 's/^/  /'
} >"$STATS"

if [ "${ANGEL_VIDEO_KEEP_FRAMES:-0}" != "1" ]; then
    rm -rf "$FRAMES" "$LIST" "$CAPTURE"
fi

# A second scene for the login screen belongs here, after the boot clip is
# encoded: boot the same image with the login screen enabled, capture it the
# same way into build/boot-video/login/, and encode angelos-login.mp4. Do not
# add it until the login screen is real in the kernel; a placeholder scene
# would be a fake boot.

echo "[video] video   $MP4"
echo "[video] cover   $COVER"
echo "[video] stats   $STATS ($size bytes, ${duration}s, ${encoded_frames} frames)"
