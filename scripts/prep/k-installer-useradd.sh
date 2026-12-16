#!/usr/bin/env bash
# useradd now asks for the new password twice; drive both prompts in the
# installed-disk boot check and allow enough time for them.
set -euo pipefail
python3 - <<'PY'
from pathlib import Path

path = Path("scripts/test-installer.sh")
text = path.read_text()
old = """    printf 'mkdir /home/angel/keep\\r'
    sleep 2
    printf 'useradd bob\\r'
    sleep 2
    printf 'shutdown\\r'
    sleep 3
) | timeout 30 \"$ANGEL_QEMU\" \\"""
new = """    printf 'mkdir /home/angel/keep\\r'
    sleep 2
    printf 'useradd bob\\r'
    sleep 1
    # useradd asks for the new password twice, with no echo.
    printf 'secret\\r'
    sleep 1
    printf 'secret\\r'
    sleep 2
    printf 'shutdown\\r'
    sleep 3
) | timeout 35 \"$ANGEL_QEMU\" \\"""
assert text.count(old) == 1
text = text.replace(old, new)
path.write_text(text)
PY
rm -f scripts/prep/k-installer-useradd.sh
bash -n scripts/test-installer.sh
echo "prep-installer-useradd: ok"
