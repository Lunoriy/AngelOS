#!/usr/bin/env bash
# Resolve the linux-syscalls-4 merge: keep main's init build and host test
# blocks, add the part 4 child probe build and host test block.
set -euo pipefail
python3 - <<'PY'
import subprocess


def show(ref, path):
    return subprocess.run(["git", "show", ref + ":" + path], capture_output=True, check=True).stdout.decode()


def put(path, text):
    open(path, "w", encoding="utf-8").write(text)


branch_build = show("origin/linux-syscalls-4", "scripts/build-user.sh")
start = branch_build.index('gcc "${CFLAGS[@]}" -c "$ROOT/user/linux-probe/child.c"')
tail = 'linux-probe-child.elf" bs=1 seek=7 conv=notrunc status=none\n'
end = branch_build.index(tail, start) + len(tail)
child_block = branch_build[start:end]

main_build = show("origin/main", "scripts/build-user.sh")
init_anchor = 'gcc "${LDFLAGS[@]}" "$OUT/runtime.o" "$OUT/initlib.o" "$OUT/init.o" -o "$OUT/init.elf"\n'
if init_anchor not in main_build:
    raise SystemExit("init build anchor missing on main")
put("scripts/build-user.sh", main_build.replace(init_anchor, init_anchor + child_block, 1))

anchor = "# Independent host-side proof that the guest's NVMe Write/Flush reached the"
main_test = show("origin/main", "scripts/test.sh")
branch_test = show("origin/linux-syscalls-4", "scripts/test.sh")
start = branch_test.index("# Host test for part 4 Linux work:")
end = branch_test.index(anchor, start)
if "part 4 Linux work" in main_test:
    raise SystemExit("part 4 host test already present on main")
put("scripts/test.sh", main_test.replace(anchor, branch_test[start:end] + anchor, 1))

for path in ("scripts/build-user.sh", "scripts/test.sh", "CHANGELOG.md"):
    body = open(path, encoding="utf-8").read()
    if "<<<<<<<" in body or ">>>>>>>" in body:
        raise SystemExit("conflict markers remain in " + path)
print("prep-ls4: resolved")
PY
bash -n scripts/test.sh
bash -n scripts/build-user.sh
echo "prep-ls4: ok"
