#!/usr/bin/env bash
# Hand-merge init-real: keep main's fault state, Linux layer and host tests;
# add the init supervisor; give SYS_INIT_CTL's status copy a SMAP window.
set -euo pipefail
python3 - <<'PY'
import subprocess


def show(ref, path):
    out = subprocess.run(["git", "show", ref + ":" + path], capture_output=True)
    if out.returncode != 0:
        raise SystemExit("missing blob " + ref + ":" + path)
    return out.stdout.decode()


def put(path, text):
    open(path, "w", encoding="utf-8").write(text)


base = subprocess.run(["git", "merge-base", "origin/main", "origin/init-real"], capture_output=True, check=True).stdout.decode().strip()


def merge3(path):
    names = []
    for name, ref in (("main", "origin/main"), ("base", base), ("branch", "origin/init-real")):
        temp = "/tmp/prep-init-" + path.replace("/", "_") + "-" + name
        put(temp, show(ref, path))
        names.append(temp)
    result = subprocess.run(["git", "merge-file", "-L", "main", "-L", "base", "-L", "branch", "-p"] + names, capture_output=True)
    if result.returncode not in (0, 1):
        raise SystemExit(result.stderr.decode())
    return result.stdout.decode()


def resolve(text, choose):
    lines = text.splitlines(keepends=True)
    out = []
    i = 0
    while i < len(lines):
        if not lines[i].startswith("<<<<<<< "):
            out.append(lines[i])
            i += 1
            continue
        a, b = [], []
        i += 1
        while not lines[i].startswith("======="):
            a.append(lines[i])
            i += 1
        i += 1
        while not lines[i].startswith(">>>>>>> "):
            b.append(lines[i])
            i += 1
        i += 1
        out.append(choose("".join(a), "".join(b)))
    return "".join(out)


put("kernel/src/process.rs", resolve(merge3("kernel/src/process.rs"), lambda a, b: a if a.strip() else b))


def pick_syscall(a, b):
    if "SpinLock" in b and "SpinLock" not in a:
        return a + "use crate::sync::SpinLock;\n"
    return a + b


syscall = resolve(merge3("kernel/src/syscall.rs"), pick_syscall)
old = "                    status.bytes[..count].copy_from_slice(&bytes[..count]);\n"
new = ("                    paging::user_access_begin();\n"
       "                    status.bytes[..count].copy_from_slice(&bytes[..count]);\n"
       "                    paging::user_access_end();\n")
if syscall.count(old) != 1:
    raise SystemExit("SYS_INIT_CTL copy line not found exactly once")
put("kernel/src/syscall.rs", syscall.replace(old, new))

put("scripts/build-user.sh", resolve(merge3("scripts/build-user.sh"), lambda a, b: a + b))

anchor = "# Independent host-side proof that the guest's NVMe Write/Flush reached the"
main_test = show("origin/main", "scripts/test.sh")
branch_test = show("origin/init-real", "scripts/test.sh")
start = branch_test.index("# Host tests for init:")
end = branch_test.index(anchor, start)
if "Host tests for init" in main_test:
    raise SystemExit("init host test already present on main")
put("scripts/test.sh", main_test.replace(anchor, branch_test[start:end] + anchor, 1))

for path in ("kernel/src/process.rs", "kernel/src/syscall.rs", "scripts/build-user.sh", "scripts/test.sh", "CHANGELOG.md"):
    body = open(path, encoding="utf-8").read()
    if "<<<<<<<" in body or ">>>>>>>" in body:
        raise SystemExit("conflict markers remain in " + path)
print("prep-init: merged files resolved")
PY
bash -n scripts/test.sh
bash -n scripts/build-user.sh
if grep -q 'for app in .*init' scripts/build-user.sh; then
    echo "prep-init: init still in the plain app loop" >&2
    exit 1
fi
echo "prep-init: ok"
