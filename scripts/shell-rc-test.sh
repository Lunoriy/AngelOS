#!/usr/bin/env bash
# Headless proof of the shell configuration:
#   - /etc/shell.conf gives default aliases and prompt on first boot
#   - a new account gets /etc/skel/.angelrc
#   - ~/.angelrc sets alias, theme, zsh-style prompt, function and variable
#   - reopening the shell (su) loads the rc file again
#   - source <file> runs a script, comments and a bad line do not kill the shell
#   - Tab completes commands and directory paths
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/shell-rc-serial.log"
CLEAN="$ROOT/build/shell-rc-clean.log"
MON="$ROOT/build/shell-rc-monitor.sock"
mkdir -p "$ROOT/build"

if [ "${ANGEL_SHELL_RC_SKIP_BUILD:-0}" != "1" ]; then
    "$ROOT/scripts/build.sh" >/dev/null || {
        echo "[shell-rc] build failed" >&2
        exit 1
    }
fi

VARS="$ROOT/build/OVMF_VARS-shell-rc.fd"
cp -f "$OVMF_VARS" "$VARS"
rm -f "$MON"

driver() {
    python3 - "$MON" <<'PY'
import socket, sys, time

monitor_path = sys.argv[1]
out = sys.stdout.buffer


def monitor(command):
    for _ in range(50):
        try:
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(2)
            sock.connect(monitor_path)
            try:
                sock.recv(4096)
            except OSError:
                pass
            sock.sendall(command.encode() + b"\n")
            time.sleep(0.3)
            sock.close()
            return
        except OSError:
            time.sleep(0.1)
    raise SystemExit("monitor socket unavailable")


def send(text, wait=1.0):
    time.sleep(wait)
    out.write(text.encode() + b"\r")
    out.flush()


RC = (
    'write /home/luna/.angelrc "version = 1\\n'
    'theme = \\"compact\\"\\n'
    'prompt = \\"{layout} %n@%d%# \\"\\n'
    'alias hi = \\"echo hello from alias\\"\\n'
    'fn greet = \\"echo hi $1 and \\$USER\\"\\n'
    'var TAG = \\"dev\\"\\n"'
)
SCRIPT = (
    'write /home/luna/demo.sh "# demo script\\n'
    'alias say = \\"echo sourced\\"\\n'
    'set SCRIPT ok\\n'
    'broken \\"quote\\n'
    'echo \\$SCRIPT\\n"'
)
BAD = 'write /home/luna/.angelrc "version = 1\\ntheme = \\"nope\\"\\n"'

# First boot: root password screen, then login.
send("angelos", 22)
send("angelos", 2)
send("root", 2)
send("angelos", 3)

# System defaults from /etc/shell.conf.
send("alias", 1)
send("ll /etc", 1)

# A new account copies /etc/skel/.angelrc into its home.
send("useradd luna", 1)
send("pw", 1)
send("pw", 2)
send("ls /etc/skel", 1)

# Personal rc file, then reopen the shell as luna.
send(RC, 1)
send("su luna", 2)
send("theme", 1)
send("hi", 1)
send("greet ada", 1)
send("echo $TAG $USER", 1)
send("set X 42", 1)
send("echo $X", 1)
send("unset X", 1)
send("theme next", 1)
send("theme", 1)

# source a script with a comment and one broken line.
send(SCRIPT, 1)
send("source /home/luna/demo.sh", 2)
send("say", 1)

# Tab completion for a command and a directory path.
time.sleep(1)
out.write(b"vers\t")
out.flush()
send("", 1)
time.sleep(1)
out.write(b"cd /home/lun\t")
out.flush()
send("", 1)
send("ls", 1)

# A broken rc line reports an error and the shell stays alive.
send(BAD, 1)
send("reload", 1)
send("echo alive", 1)
send(RC, 1)
send("reload", 1)
send("hi", 1)

# Reopen the shell again: the rc file is read on every switch.
send("su root", 1)
send("angelos", 2)
send("su luna", 2)
send("greet ada", 1)
send("echo $TAG", 1)
time.sleep(1)
monitor("quit")
PY
}

echo "[shell-rc] booting AngelOS! (headless, -smp 1)"
driver | timeout 140 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp 1 \
    -display none \
    -chardev stdio,id=con \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
    -monitor unix:"$MON",server=on,wait=off \
    >"$LOG" 2>&1

sed -e 's/\x1b\[[0-9;?=]*[A-Za-z]//g' -e 's/\r$//' "$LOG" >"$CLEAN"

FAILED=0
expect() {
    if grep -qF -- "$1" "$CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}

echo "[shell-rc] assertions"
expect "ll = \"ls -l\""
expect "shell.conf"
expect "[users] useradd   luna"
expect "entry     .angelrc"
expect "[users] switch    root -> luna"
expect "compact with custom prompt (themes: studio, classic, compact, diagnostic)"
expect "hello from alias"
expect "hi ada and luna"
expect "dev luna"
expect "[US] luna@~$"
expect "[shell] theme     diagnostic"
expect "sourced"
expect "[shell] source    /home/luna/demo.sh:4: unterminated quote"
expect "ok"
expect "AngelOS! 0.1.0"
expect "cd /home/luna/"
expect "entry     demo.sh"
expect "[shell] config    /home/luna/.angelrc:2: unknown theme"
expect "alive"
expect "[shell] config    reloaded"
expect "[users] switch    luna -> root"
if [ "$(grep -cF '[users] switch    root -> luna' "$CLEAN")" -lt 2 ]; then
    echo "  FAIL  the shell did not reopen as luna twice"
    FAILED=$((FAILED + 1))
else
    echo "  ok    shell reopened as luna twice"
fi

if [ "$FAILED" -ne 0 ]; then
    echo "[shell-rc] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

mkdir -p "$ROOT/docs/images/latest"
cp -f "$CLEAN" "$ROOT/docs/images/latest/shell-rc.log"
echo "[shell-rc] PASS - defaults, ~/.angelrc, source, completion and error recovery work"
