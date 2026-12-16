#!/usr/bin/env bash
# Take the screenshot set of AngelOS from one real boot.
#
#   bash scripts/screenshots.sh
#
# The script boots the kernel once in QEMU with OVMF, drives the shell over the
# serial console (the same way scripts/boot-video.sh does), dumps the GOP
# framebuffer with the QEMU monitor `screendump` command at each named screen
# and keeps one PNG per screen in build/screenshots/:
#
#   01-boot.png                  the boot console below the banner
#   02-files.png                 the Files window on the AngelFS root
#   03-shell-sysinfo.png         the shell prompt and `sysinfo`
#   04-shell-help.png            the terminal window with the command list
#   05-settings-appearance.png   the settings window, Appearance page
#   06-settings-network.png      the settings window, Network page
#   07-editor.png                the editor with a short text
#
# The last three screens are not on every branch, so they sit behind a flag:
# ANGEL_SCREENS_SETTINGS=1 and ANGEL_SCREENS_EDITOR=1. Without the flag, and on
# a branch that has neither window, the script prints what it skipped and why,
# and still succeeds.
#
# Every screen is a real frame of the same boot, and every frame goes through
# scripts/check-screen.py: it must not be blank, must not be one colour and must
# show the word the screen has to contain. A frame that fails the check fails
# the run, so a black frame can never be published.
#
# Wait conditions, one per screen. "Quiet" means the serial log stopped growing
# for 0.3 s and two frames 0.3 s apart are byte for byte the same.
#
#   01-boot      dump every 0.12 s from the loader handoff (`[loader] handoff`,
#                the last loader line, so the kernel console follows within one
#                frame) until the log says "Kernel initialization successful."
#                plus 0.2 s; keep the newest frame that shows the word "boot"
#                and does not show the word "Files". The Files window clears
#                the console text when it opens, so the newest frame with boot
#                text on it is the boot screen.
#   02-files     quiet, and the frame shows "Files".
#   03-sysinfo   the log carries the `uptime` row `sysinfo` prints, then quiet;
#                the frame shows "sysinfo" and "uptime".
#   04-help      the log carries the last `help` entry `shutdown`, then quiet;
#                the frame shows "shutdown".
#   05/06        the settings window is open and the frame shows the page title
#                "Appearance" or "Network"; page change is the Right arrow.
#   07-editor    the log carries the editor's own line, then quiet; the frame
#                shows the text that was typed.
#
# Env:
#   ANGEL_SCREENS_OUT         output directory (default build/screenshots)
#   ANGEL_SCREENS_SKIP_BUILD  1 uses the existing build/esp
#   ANGEL_SCREENS_SETTINGS    1 enables the two settings screens
#   ANGEL_SCREENS_EDITOR      1 enables the editor screen
#   ANGEL_SCREENS_BOOT_WAIT   seconds to reach the shell prompt (default 90)
#   ANGEL_SCREENS_KEEP_RAW    1 keeps the raw PPM frames
#
# Requirements: QEMU + OVMF (scripts/fetch-emulator.py installs both without
# root), Pillow, and the fonts the kernel embeds.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

OUT="${ANGEL_SCREENS_OUT:-$ROOT/build/screenshots}"
RAW="$OUT/raw"
LOG="$ROOT/build/screenshots-serial.log"
REPORT="$ROOT/build/screenshots-report.txt"
MON="$ROOT/build/screenshots-monitor.sock"
VARS="$ROOT/build/OVMF_VARS.fd"
BOOT_WAIT="${ANGEL_SCREENS_BOOT_WAIT:-90}"

command -v python3 >/dev/null || { echo "[screens] python3 not found" >&2; exit 1; }
python3 -c 'import PIL' 2>/dev/null || { echo "[screens] Pillow not found (install python3-pil)" >&2; exit 1; }
[ -f "$ROOT/assets/font/angel-13x15.fnt" ] || { echo "[screens] the console font is missing" >&2; exit 1; }
[ -f "$ROOT/kernel/src/terminal/font8x16.rs" ] || { echo "[screens] the window font is missing" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT" "$RAW"
rm -f "$MON" "$LOG" "$REPORT"

if [ "${ANGEL_SCREENS_SKIP_BUILD:-0}" != "1" ]; then
    bash "$ROOT/scripts/build.sh" >/dev/null
fi
[ -f "$ROOT/build/esp/EFI/BOOT/KERNEL.ELF" ] || { echo "[screens] build/esp has no kernel; build first" >&2; exit 1; }
cp -f "$OVMF_VARS" "$VARS"

# A screen needs the command that opens it. The flag turns the screen on; the
# command has to be in the tree as well, or the shot cannot be taken.
SETTINGS=0
if [ "${ANGEL_SCREENS_SETTINGS:-0}" = "1" ]; then
    if grep -q '"settings"' "$ROOT/kernel/src/shell.rs"; then
        SETTINGS=1
    else
        echo "[screens] settings  skipped: this branch has no 'settings' command"
    fi
fi
EDITOR=0
if [ "${ANGEL_SCREENS_EDITOR:-0}" = "1" ]; then
    if [ -d "$ROOT/kernel/src/editor" ]; then
        EDITOR=1
    else
        echo "[screens] editor    skipped: this branch has no editor (kernel/src/editor)"
    fi
fi

echo "[screens] boot      headless QEMU, OVMF, screendump per screen"
set +e
python3 - "$MON" "$RAW" "$LOG" "$OUT" "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$ROOT" \
    "$SETTINGS" "$EDITOR" "$BOOT_WAIT" >"$REPORT" 2>&1 <<'PY'
import pathlib
import socket
import subprocess
import sys
import time

from PIL import Image

(
    mon_path,
    raw_dir,
    log_path,
    out_dir,
    qemu,
    ovmf_code,
    vars_fd,
    root,
    settings_screens,
    editor_screen,
    boot_wait,
) = sys.argv[1:12]
settings_screens = settings_screens == "1"
editor_screen = editor_screen == "1"
boot_wait = float(boot_wait)

raw = pathlib.Path(raw_dir)
out = pathlib.Path(out_dir)

import importlib.util

spec = importlib.util.spec_from_file_location(
    "check_screen", pathlib.Path(root) / "scripts" / "check-screen.py"
)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)

# What each screen has to show: file name, check word, font, description.
SCREENS = {
    "01-boot": ("boot", "console", "the boot console below the banner, with the kernel log"),
    "02-files": ("Files", "console", "the Files window on the AngelFS root"),
    "03-shell-sysinfo": ("sysinfo", "console", "the shell prompt and the sysinfo output"),
    "04-shell-help": ("shutdown", "console", "the terminal window with the command list"),
    "05-settings-appearance": ("Appearance", "window", "the settings window on the Appearance page"),
    "06-settings-network": ("Network", "window", "the settings window on the Network page"),
    "07-editor": ("notes", "console", "the editor with a short text"),
}
kept = []


def say(text):
    print("[screens] " + text, flush=True)


log_file = open(log_path, "wb")


def serial():
    try:
        return pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""


def wait_log(text, timeout, since=0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if text in serial()[since:]:
            return True
        time.sleep(0.1)
    return False


def monitor(command):
    sock = None
    for _ in range(100):
        try:
            candidate = socket.socket(socket.AF_UNIX)
            candidate.settimeout(2.0)
            candidate.connect(mon_path)
            sock = candidate
            break
        except OSError:
            time.sleep(0.05)
    if sock is None:
        raise SystemExit("the QEMU monitor socket never came up: " + mon_path)
    answer = b""
    started = time.monotonic()
    try:
        while b"(qemu)" not in answer and time.monotonic() - started < 10:
            try:
                chunk = sock.recv(4096)
            except socket.timeout:
                continue
            if not chunk:
                break
            answer += chunk
        sock.sendall(command.encode() + b"\n")
        answer = b""
        started = time.monotonic()
        while b"(qemu)" not in answer and time.monotonic() - started < 20:
            try:
                chunk = sock.recv(4096)
            except socket.timeout:
                continue
            if not chunk:
                break
            answer += chunk
    finally:
        sock.close()
    shown = answer.decode("utf-8", "replace")
    lowered = shown.lower()
    for bad in ("error", "invalid", "not supported", "could not"):
        if bad in lowered:
            raise SystemExit("QEMU refused `%s`: %s" % (command, shown.strip()))
    if b"(qemu)" not in answer:
        raise SystemExit("the monitor did not answer `%s`: %s" % (command, shown[:200]))


def dump(name):
    path = raw / (name + ".ppm")
    if path.exists():
        path.unlink()
    monitor("screendump " + str(path))
    if not path.exists() or path.stat().st_size == 0:
        raise SystemExit("QEMU answered screendump but wrote no frame: " + str(path))
    return path


def quiet(gap=0.3, rounds=40):
    """True when the serial log stopped growing for `gap` seconds."""
    size = len(serial())
    time.sleep(gap)
    for _ in range(rounds):
        now = len(serial())
        if now == size:
            return True
        size = now
        time.sleep(gap)
    return False


def settle(name, rounds=10, gap=0.3):
    """Two frames `gap` apart that are byte for byte the same: the screen settled."""
    previous = dump(name)
    for _ in range(rounds):
        time.sleep(gap)
        current = dump(name)
        if current.read_bytes() == previous.read_bytes():
            return current
        previous = current
    return previous


def verify(path, name):
    """Run the check for one screen; a failure ends the run."""
    word, font, shows = SCREENS[name]
    ok, reason, detail = checker.check_file(str(path), word, font)
    if not ok:
        message = "[screens] FAIL    %s: %s" % (name, reason)
        if detail:
            message += "\n" + detail
        serial_tail = "\n".join(serial().splitlines()[-12:])
        raise SystemExit(message + "\nserial tail:\n" + serial_tail)
    say("%-24s %s" % (name, reason))
    kept.append(name)
    return path


def keep(path, name):
    target = raw / (name + ".ppm")
    if path != target:
        target.write_bytes(path.read_bytes())
        path.unlink()
    return target


def send(keys):
    vm.stdin.write(keys.encode())
    vm.stdin.flush()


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
vm = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=log_file,
                      stderr=subprocess.STDOUT)

try:
    # 01 boot: the banner is on screen and the log is printing. Dump a frame
    # every 0.12 s and keep the newest one that still shows boot text.
    if not wait_log("[loader] handoff", boot_wait):
        raise SystemExit("the loader never handed the kernel over; serial tail:\n"
                         + "\n".join(serial().splitlines()[-12:]))
    frames = []
    started = time.monotonic()
    while time.monotonic() - started < boot_wait:
        if len(frames) < 24:
            frames.append(dump("candidate-%02d" % len(frames)))
        if "Kernel initialization successful." in serial():
            time.sleep(0.2)
            if len(frames) < 24:
                frames.append(dump("candidate-%02d" % len(frames)))
            break
        time.sleep(0.12)
    else:
        raise SystemExit("the kernel never printed 'Kernel initialization successful.'")
    chosen = None
    for path in reversed(frames):
        ok, _, _ = checker.check_file(str(path), "boot", "console")
        if not ok:
            continue
        # A file named boot.log in the Files window is not the boot screen.
        files_window, _, _ = checker.check_file(str(path), "Files", "console")
        if files_window:
            continue
        chosen = path
        break
    if chosen is None:
        raise SystemExit("no boot frame shows the word 'boot'; %d frames dumped" % len(frames))
    kept_path = keep(chosen, "01-boot")
    for path in frames:
        if path.exists():
            path.unlink()
    verify(kept_path, "01-boot")

    # 02 Files: it opens by itself before the shell starts.
    shot = None
    for _ in range(12):
        candidate = dump("files")
        ok, _, _ = checker.check_file(str(candidate), SCREENS["02-files"][0], "console")
        if ok:
            shot = candidate
            break
        time.sleep(0.25)
    if shot is None:
        raise SystemExit("the Files window never appeared; serial tail:\n"
                         + "\n".join(serial().splitlines()[-12:]))
    settled = settle("files")
    verify(keep(settled, "02-files"), "02-files")

    # 03 sysinfo: the first byte typed closes the Files window, the rest reaches
    # the shell. Wait for the `uptime` row sysinfo prints, then for quiet.
    if not quiet():
        raise SystemExit("the serial log never went quiet before the first command")
    mark = len(serial())
    send("sysinfo\r")
    if not wait_log("uptime", boot_wait, since=mark):
        raise SystemExit("`sysinfo` printed no uptime row; serial tail:\n"
                         + "\n".join(serial().splitlines()[-12:]))
    quiet()
    verify(keep(settle("sysinfo"), "03-shell-sysinfo"), "03-shell-sysinfo")

    # 04 the command list in the terminal window.
    mark = len(serial())
    send("help\r")
    if not wait_log("shutdown", boot_wait, since=mark):
        raise SystemExit("`help` printed no command list; serial tail:\n"
                         + "\n".join(serial().splitlines()[-12:]))
    quiet()
    verify(keep(settle("help"), "04-shell-help"), "04-shell-help")

    if settings_screens:
        mark = len(serial())
        send("settings\r")
        shot = None
        for _ in range(20):
            candidate = dump("settings")
            ok, _, _ = checker.check_file(str(candidate), "Appearance", "window")
            if ok:
                shot = candidate
                break
            time.sleep(0.3)
        if shot is None:
            raise SystemExit("the settings window never showed the Appearance page")
        verify(keep(settle("settings-appearance"), "05-settings-appearance"),
               "05-settings-appearance")
        if shot.exists():
            shot.unlink()
        send("\x1b[C")
        shot = None
        for _ in range(20):
            candidate = dump("settings-network")
            ok, _, _ = checker.check_file(str(candidate), "Network", "window")
            if ok:
                shot = candidate
                break
            time.sleep(0.3)
        if shot is None:
            raise SystemExit("the settings window never showed the Network page")
        verify(keep(settle("settings-network"), "06-settings-network"),
               "06-settings-network")
        if shot.exists():
            shot.unlink()
        send("\x1b")
        if not wait_log("[settings]", 15, since=mark):
            raise SystemExit("the settings window never closed")
    else:
        say("settings   skipped: ANGEL_SCREENS_SETTINGS is not 1")

    if editor_screen:
        mark = len(serial())
        send("edit /notes.txt\r")
        if not wait_log("[editor]", boot_wait, since=mark):
            raise SystemExit("the editor never came up; serial tail:\n"
                             + "\n".join(serial().splitlines()[-12:]))
        quiet()
        verify(keep(settle("editor"), "07-editor"), "07-editor")
    else:
        say("editor     skipped: ANGEL_SCREENS_EDITOR is not 1")

    # Publish: one PNG a screen, each smaller than 1 MiB.
    say("")
    for name in kept:
        source = raw / (name + ".ppm")
        with Image.open(source) as image:
            picture = image.convert("RGB")
        target = out / (name + ".png")
        picture.save(target, optimize=True)
        scale = 1
        while target.stat().st_size >= 1024 * 1024 and scale < 8:
            scale += 1
            picture = picture.quantize(colors=256 - scale * 16).convert("RGB")
            picture.save(target, optimize=True)
        size = target.stat().st_size
        if size >= 1024 * 1024:
            raise SystemExit("%s is still %d bytes after scaling down" % (target, size))
        say("%-24s %-52s %8d bytes" % (name + ".png", SCREENS[name][2], size))
    say("")
    say("%d screen(s) checked and written to %s" % (len(kept), out))
finally:
    try:
        monitor("quit")
    except SystemExit:
        pass
    try:
        vm.stdin.close()
    except (BrokenPipeError, ValueError):
        pass
    try:
        vm.wait(timeout=30)
    except subprocess.TimeoutExpired:
        vm.kill()
    log_file.close()
PY
STATUS=$?
set -e

cat "$REPORT"
if [ "$STATUS" -ne 0 ]; then
    echo "[screens] failed; serial log: $LOG" >&2
    exit "$STATUS"
fi

if [ "${ANGEL_SCREENS_KEEP_RAW:-0}" != "1" ]; then
    rm -rf "$RAW"
fi

echo "[screens] png       $OUT"
echo "[screens] serial    $LOG"
