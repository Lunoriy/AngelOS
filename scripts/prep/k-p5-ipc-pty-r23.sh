#!/usr/bin/env bash
# Merge p5-ipc-pty onto main: apply the branch delta relative to its base,
# resolve the conflicts by content, and drop this helper before the prep commit.
set -euo pipefail
git checkout -q HEAD -- build/gates.txt
git fetch -q origin p5-ipc-pty
git diff 4dbf598ea8052f5fd09add337b0d66eb44f86411 origin/p5-ipc-pty -- . ':(exclude)build/gates.txt' > /tmp/p5-ipc-pty.diff
git apply --3way /tmp/p5-ipc-pty.diff || true
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
if [ "$unmerged" != "CHANGELOG.md kernel/src/elf.rs kernel/src/process.rs kernel/src/syscall.rs kernel/src/user.rs scripts/build-user.sh " ]; then
  echo "unexpected conflicts: $unmerged" >&2
  exit 1
fi
python3 - <<'PY'
import pathlib, re
pat = re.compile(r'^<<<<<<< [^\n]*\n(.*?)^=======\n(.*?)^>>>>>>> [^\n]*\n', re.S | re.M)
def resolve(path, fn):
    p = pathlib.Path(path)
    s = p.read_text()
    count = 0
    def cb(m):
        nonlocal count
        out = fn(m.group(1), m.group(2), count)
        count += 1
        return out
    s2 = pat.sub(cb, s)
    if count == 0 or '<<<<<<<' in s2 or '>>>>>>>' in s2:
        raise SystemExit(f'bad conflict state in {path}, blocks={count}')
    p.write_text(s2)
resolve('CHANGELOG.md', lambda o, t, i: o + t)
resolve('kernel/src/elf.rs', lambda o, t, i: o + t)
def proc(o, t, i):
    if i == 0:
        return o + t
    needle = '    clear_linux_state(index);\n'
    if needle not in o:
        raise SystemExit('expected clear_linux_state in release conflict')
    return o.replace(needle, '    crate::ipc::release_owner(pid(index));\n' + needle, 1)
resolve('kernel/src/process.rs', proc)
resolve('kernel/src/syscall.rs', lambda o, t, i: o + 'pub const SYS_IPC: u64 = 28;\n')
resolve('kernel/src/user.rs', lambda o, t, i: o + t)
combined = 'for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest ipc_test ipc_probe ipc_crash ipc_peer ipc_exchange ipc_net_probe; do\n'
resolve('scripts/build-user.sh', lambda o, t, i: combined)
p = pathlib.Path('user/runtime.h')
s = p.read_text()
if '#define SYS_IPC 20\n' not in s:
    raise SystemExit('expected SYS_IPC 20 in runtime.h')
p.write_text(s.replace('#define SYS_IPC 20\n', '#define SYS_IPC 28\n', 1))
PY
rm -f scripts/prep/k-p5-ipc-pty-r23.sh
