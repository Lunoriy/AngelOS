#!/usr/bin/env bash
# Align the ipc_test signal-default test with the kernel threads/signal work:
# process::Info now has a trailing threads field and stopped is state 4.
set -euo pipefail
python3 - <<'PY'
from pathlib import Path

path = Path("user/ipc_test.c")
text = path.read_text()
old_struct = """    u32 gid;
    char name[16];
} proc_info;"""
new_struct = """    u32 gid;
    char name[16];
    u32 threads;
} proc_info;"""
assert text.count(old_struct) == 1
text = text.replace(old_struct, new_struct)
old_state = """    user_sleep(150);
    if (process_state(child) != 3) {"""
new_state = """    user_sleep(150);
    /* Process state 4 is stopped; state 3 is not-responding. */
    if (process_state(child) != 4) {"""
assert text.count(old_state) == 1
text = text.replace(old_state, new_state)
path.write_text(text)
PY
rm -f scripts/prep/k-ipc-signals.sh
echo "prep-ipc-signals: ok"
