#!/usr/bin/env bash
# Match the timestamp columns that ls -l now prints for /home/angel and maskedfile.
set -euo pipefail
python3 - <<'PY'
from pathlib import Path

path = Path("scripts/test.sh")
text = path.read_text()
old_helper = """expect_absent() {
    if grep -qF -- "$1" "$CLEAN"; then
        echo "  FAIL  unexpected: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    absent: $1"
    fi
}

echo "[test] assertions\""""
new_helper = """expect_absent() {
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

echo "[test] assertions\""""
assert text.count(old_helper) == 1
text = text.replace(old_helper, new_helper)
old_dir = 'expect "[vfs] long      drwxr-xr-x owner=angel(1000) group=angel(1000) size=0 angel"'
new_dir = r"expect_re '\[vfs\] long +drwxr-xr-x owner=angel\(1000\) group=angel\(1000\) size=0 modified=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} accessed=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} angel'"
assert text.count(old_dir) == 1
text = text.replace(old_dir, new_dir)
old_file = 'expect "[vfs] long      -rw------- owner=angel(1000) group=angel(1000) size=1 maskedfile"'
new_file = r"expect_re '\[vfs\] long +-rw------- owner=angel\(1000\) group=angel\(1000\) size=1 modified=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} accessed=[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} maskedfile'"
assert text.count(old_file) == 1
text = text.replace(old_file, new_file)
path.write_text(text)
PY
rm -f scripts/prep/k-ls-timestamps.sh
bash -n scripts/test.sh
echo "prep-ls-timestamps: ok"
