#!/usr/bin/env bash
# Prep for the linux-syscalls merge: keep main's fault state and file times,
# union CHANGELOG.md and scripts/test.sh, and add the Linux call layer on top.
set -euo pipefail
python3 - <<'PY'
import pathlib, subprocess

def run(*args):
    return subprocess.run(["git", *args], capture_output=True)

def show(rev, path):
    return subprocess.run(["git", "show", f"{rev}:{path}"], check=True, capture_output=True).stdout

base = subprocess.run(["git", "merge-base", "origin/main", "origin/linux-syscalls"], check=True, capture_output=True).stdout.decode().strip()

def three(path, union=False):
    for name, rev in (("o", "origin/main"), ("b", base), ("t", "origin/linux-syscalls")):
        pathlib.Path("/tmp/pm_" + name).write_bytes(show(rev, path))
    if union:
        run("merge-file", "--union", "/tmp/pm_o", "/tmp/pm_b", "/tmp/pm_t")
        return pathlib.Path("/tmp/pm_o").read_text()
    pathlib.Path("/tmp/pm_m").write_bytes(pathlib.Path("/tmp/pm_o").read_bytes())
    run("merge-file", "-L", "main", "-L", "base", "-L", "branch", "/tmp/pm_m", "/tmp/pm_b", "/tmp/pm_t")
    return pathlib.Path("/tmp/pm_m").read_text()

def blocks(text):
    out = []
    lines = text.splitlines(True)
    i = 0
    cur = []
    while i < len(lines):
        if lines[i].startswith("<<<<<<< "):
            if cur:
                out.append(("p", "".join(cur)))
                cur = []
            i += 1
            m = []
            while not lines[i].startswith("======="):
                m.append(lines[i]); i += 1
            i += 1
            b = []
            while not lines[i].startswith(">>>>>>> "):
                b.append(lines[i]); i += 1
            i += 1
            out.append(("c", ("".join(m), "".join(b))))
        else:
            cur.append(lines[i]); i += 1
    if cur:
        out.append(("p", "".join(cur)))
    return out

def save(path, text):
    pathlib.Path(path).write_text(text)
    print("resolved", path)

for path in ["CHANGELOG.md", "scripts/test.sh"]:
    save(path, three(path, union=True))

out = []
for kind, val in blocks(three("kernel/src/process.rs")):
    if kind == "p":
        out.append(val)
    elif "use alloc::string::String;" in val[1]:
        out.append("use alloc::string::String;\n" + val[0].strip() + "\n")
    else:
        out.append(val[0] + val[1])
save("kernel/src/process.rs", "".join(out))

out = []
for kind, val in blocks(three("kernel/src/vfs.rs")):
    out.append(val if kind == "p" else val[0])
text = "".join(out)
text = text.replace(".atime", ".accessed").replace(".mtime", ".modified").replace(".ctime", ".created")
save("kernel/src/vfs.rs", text)

out = []
for kind, val in blocks(three("kernel/src/usb_mount.rs")):
    out.append(val if kind == "p" else val[0])
save("kernel/src/usb_mount.rs", "".join(out))

out = []
for kind, val in blocks(three("kernel/src/rtc.rs")):
    out.append(val if kind == "p" else val[0] + val[1])
save("kernel/src/rtc.rs", "".join(out))

p = "kernel/src/syscall.rs"
s = pathlib.Path(p).read_text()
s = s.replace("atime_sec: entry.atime,", "atime_sec: entry.accessed as i64,")
s = s.replace("mtime_sec: entry.mtime,", "mtime_sec: entry.modified as i64,")
s = s.replace("ctime_sec: entry.ctime,", "ctime_sec: entry.created as i64,")
save(p, s)
PY
