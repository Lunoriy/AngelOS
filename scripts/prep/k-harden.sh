#!/usr/bin/env bash
# Prep for the hardening branch k-harden: make the user-parallel self-test wait
# for its peak with a bounded deadline (10 s) instead of sampling once.
set -euo pipefail
python3 - <<'PY'
import pathlib
p = pathlib.Path("kernel/src/shell/part04.rs")
s = p.read_text()
old = "                for slot in 0..spawned {\n"
new = (
    "                // Wait for the peak with a bounded deadline (10 s): the IPI and\n"
    "                // the timer tick race with the spawn, so sample no longer once.\n"
    "                let limit = cpu::info().tsc_hz.saturating_mul(10);\n"
    "                while (sched::user_parallelism() as usize) < count\n"
    "                    && unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) < limit\n"
    "                {\n"
    "                    core::hint::spin_loop();\n"
    "                }\n"
    + old
)
assert s.count(old) == 1
p.write_text(s.replace(old, new))
PY
