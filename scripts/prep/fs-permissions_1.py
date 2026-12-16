import re
import subprocess


def show(ref, path):
    out = subprocess.run(["git", "show", ref + ":" + path], capture_output=True)
    if out.returncode != 0:
        raise SystemExit("missing blob " + ref + ":" + path)
    return out.stdout.decode()


def merge3(path, union=False):
    base = subprocess.run(
        ["git", "merge-base", "origin/main", "origin/fs-permissions"],
        capture_output=True,
        check=True,
    ).stdout.decode().strip()
    names = []
    for name, ref in (("main", "origin/main"), ("base", base), ("branch", "origin/fs-permissions")):
        tmp = "/tmp/prep-fsperm-" + path.replace("/", "_") + "-" + name
        open(tmp, "w", encoding="utf-8").write(show(ref, path))
        names.append(tmp)
    args = ["git", "merge-file", "-L", "HEAD", "-L", "base", "-L", "origin/fs-permissions"]
    if union:
        args.append("--union")
    args += ["-p"] + names
    result = subprocess.run(args, capture_output=True)
    if result.returncode < 0 or result.returncode > 127 or (union and result.returncode != 0):
        raise SystemExit(result.stderr.decode())
    return result.stdout.decode()


conflicted = [
    "kernel/src/process.rs",
    "kernel/src/shell/part02.rs",
    "kernel/src/shell/part05.rs",
    "kernel/src/shell/part12.rs",
    "kernel/src/syscall.rs",
    "kernel/src/user.rs",
    "libs/angelfs/src/body_a.rs",
    "libs/angelfs/src/body_b.rs",
    "scripts/build-user.sh",
    "user/runtime.h",
]
for path in conflicted:
    open(path, "w", encoding="utf-8").write(merge3(path))
open("CHANGELOG.md", "w", encoding="utf-8").write(merge3("CHANGELOG.md", union=True))

open("/tmp/vfs_br.rs", "w", encoding="utf-8").write(show("origin/fs-permissions", "kernel/src/vfs.rs"))
