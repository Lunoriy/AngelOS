#!/usr/bin/env bash
# Close the fault-recovery host test block in scripts/test.sh.
set -euo pipefail
python3 - <<'PY'
path = "scripts/test.sh"
text = open(path, encoding="utf-8").read()
needle = '    echo "  FAIL  fault recovery host test did not build or run, see build/fault-host.log"\n'
if needle in text:
    head, tail = text.split(needle, 1)
    if not tail.startswith("    FAILED_HOST=1\nfi\n"):
        open(path, "w", encoding="utf-8").write(head + needle + "    FAILED_HOST=1\nfi\n" + tail)
PY
bash -n scripts/test.sh
