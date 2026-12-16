#!/usr/bin/env bash
# Keep sleepyield actively yielding long enough for two vCPUs to overlap in
# the user-parallel peak measurement, then sleep for a full second.
set -euo pipefail
python3 - <<'PY'
from pathlib import Path

path = Path("user/sleepyield.c")
text = path.read_text()
old = """int main(void) {
    for (int index = 0; index < 10; index++) {
        user_yield();
    }
    // Keep the test processes alive long enough that the BSP+AP spawn
    // sequencing cannot hide the overlap assertion; this is a real sleep.
    // The shell's synchronous wait has a 5 s timeout, so 2 s keeps the
    // `user test` path and the parallel-overlap path consistent.
    if (user_sleep(2000) != 0) {"""
new = """int main(void) {
    // Yield actively for about a second (250 Hz ticks): the BSP and AP children
    // must both be running ring-3 code at the same time for the parallel test,
    // even when the host schedules the two vCPUs with a delay.
    for (int index = 0; index < 250; index++) {
        user_yield();
    }
    // Keep the test processes alive for a real sleep as well; 1 s plus the
    // yields stays well inside the shell's 5 s synchronous wait timeout.
    if (user_sleep(1000) != 0) {"""
assert text.count(old) == 1
text = text.replace(old, new)
path.write_text(text)
PY
rm -f scripts/prep/k-parallel-yield.sh
echo "prep-parallel-yield: ok"
