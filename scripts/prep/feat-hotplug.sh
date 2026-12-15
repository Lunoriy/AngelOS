#!/usr/bin/env bash
# Prep for the feat/hotplug merge.
#
# The branch changes kernel/src/vfs.rs in a few places. The table write goes to
# the same lines main changed since the branch base, so the merge marks the file
# conflicted and the conflict rule takes the branch file whole. That drops the
# functions main added since the branch base: vfs::rename and vfs::read_at,
# which pkg_shell.rs and shell/part05.rs call. The gates then stop at
# "cannot find function rename in module vfs".
#
# Fix the cause: merge the file again in three ways. The base is the branch
# base, main's copy is the current main and the branch copy is the branch. The
# only conflict is the module comment. main's text stays, because it has the
# newer file size limit, and the branch paragraph about the read-only USB
# window is added after it.
set -euo pipefail
python3 - <<'PY'
import pathlib
import subprocess

def show(rev, path):
    return subprocess.run(["git", "show", f"{rev}:{path}"], check=True,
                          capture_output=True).stdout

path = "kernel/src/vfs.rs"
base = subprocess.run(["git", "merge-base", "origin/main", "origin/feat/hotplug"],
                      check=True, capture_output=True, text=True).stdout.strip()
work = pathlib.Path("/tmp/vfs-merge")
work.mkdir(exist_ok=True)
(work / "main.rs").write_bytes(show("origin/main", path))
(work / "base.rs").write_bytes(show(base, path))
(work / "branch.rs").write_bytes(show("origin/feat/hotplug", path))
subprocess.run(["git", "merge-file", "-L", "main", "-L", "base", "-L", "branch",
                str(work / "main.rs"), str(work / "base.rs"),
                str(work / "branch.rs")], check=False)
text = (work / "main.rs").read_text()

open_mark = "<<<<<<< main\n"
mid_mark = "=======\n"
end_mark = ">>>>>>> branch\n"
start = text.index(open_mark)
mid = text.index(mid_mark, start)
end = text.index(end_mark, mid)
main_side = text[start + len(open_mark):mid]
branch_side = text[mid + len(mid_mark):end]
usb_at = branch_side.index("//!\n//! A USB stick")
text = text[:start] + main_side + branch_side[usb_at:] + text[end + len(end_mark):]
assert "<<<<<<<" not in text and ">>>>>>>" not in text
assert "pub fn rename(" in text and "pub fn read_at(" in text
pathlib.Path(path).write_text(text)
print("vfs.rs: three-way merge with main's functions kept")
PY
