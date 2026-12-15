#!/usr/bin/env python3
"""Count the settings host tests across the three files that hold them.

`host_result` counts `#[test]` lines in one source file. The settings cases are
split over `tests/settings.rs` and its two case files, so the same rule is
applied here over all three.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PATH = ROOT / "scripts/test.sh"

OLD = '''    if ! host_result "settings host test" "$SETTINGS_HOST_LOG" "$ROOT/tests/settings.rs"; then
        FAILED_HOST=1
    fi'''

NEW = '''    SETTINGS_FILES="$ROOT/tests/settings.rs $ROOT/tests/settings/pages.rs $ROOT/tests/settings/values.rs"
    SETTINGS_DECLARED="$(grep -ch '^#\\[test\\]' $SETTINGS_FILES | awk '{ total += $1 } END { print total }')"
    SETTINGS_PASSED="$(sed -n 's/^test result: ok\\. \\([0-9]\\+\\) passed; 0 failed;.*/\\1/p' \\
        "$SETTINGS_HOST_LOG" | tail -n 1)"
    if [ -n "$SETTINGS_PASSED" ] && [ "$SETTINGS_PASSED" -eq "$SETTINGS_DECLARED" ]; then
        echo "[test] settings host test: PASS ($SETTINGS_PASSED/$SETTINGS_DECLARED tests)"
    else
        echo "  FAIL  settings host test: $SETTINGS_PASSED of $SETTINGS_DECLARED declared tests ran, see build/settings-host.log"
        FAILED_HOST=1
    fi'''

text = PATH.read_text(encoding="utf-8")
count = text.count(OLD)
if count != 1:
    print(f"[patch] scripts/test.sh: anchor appears {count} times")
    sys.exit(1)
PATH.write_text(text.replace(OLD, NEW, 1), encoding="utf-8")
print("[patch] scripts/test.sh: counts every settings test file")
