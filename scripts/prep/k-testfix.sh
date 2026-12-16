#!/usr/bin/env bash
# Close the fault-recovery host test block in scripts/test.sh: the union merge
# with linux-syscalls dropped its else-branch closing lines.
set -euo pipefail
python3 - <<'PY'
path = "scripts/test.sh"
with open(path, "r", encoding="utf-8") as handle:
    text = handle.read()
needle = '    echo "  FAIL  fault recovery host test did not build or run, see build/fault-host.log"\n'
if needle in text:
    head, tail = text.split(needle, 1)
    if not tail.startswith("    FAILED_HOST=1\nfi\n"):
        text = head + needle + "    FAILED_HOST=1\nfi\n" + tail
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(text)
PY
bash -n scripts/test.sh
echo "test.sh syntax ok"
