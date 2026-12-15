#!/usr/bin/env python3
"""Rebuild kernel/src/shell.rs for a merge of feat/editor.

The branch keeps kernel/src/shell.rs as a module head and moves the body to
kernel/src/shell/part01.rs .. part12.rs. Branches merged after the branch base
change shell.rs as well, so the parts of the branch are stale after the merge.

This script:
  1. rebuilds the branch's shell.rs from its twelve parts,
  2. takes the change between the branch base and that file: the real change of
     the branch,
  3. merges that change into main's shell.rs,
  4. splits the result at the same boundaries the branch uses.

It runs in the checkout of the merge, before the gates.
"""

import difflib
import pathlib
import subprocess
import sys

SHELL = pathlib.Path("kernel/src/shell.rs")
PART = "kernel/src/shell/part%02d.rs"
BRANCH = "origin/feat/editor"


def git(*args):
    done = subprocess.run(["git", *args], capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit("git " + " ".join(args) + " failed: " + done.stderr.strip())
    return done.stdout


def main():
    parts = [pathlib.Path(PART % k) for k in range(1, 13)]
    missing = [str(p) for p in parts if not p.exists()]
    if missing:
        sys.exit("the merge did not bring these parts: " + " ".join(missing))

    base_commit = git("merge-base", "origin/main", BRANCH).strip()
    base = git("show", base_commit + ":kernel/src/shell.rs")
    ours = git("show", "origin/main:kernel/src/shell.rs")
    theirs = "".join(p.read_text(encoding="utf-8") for p in parts)

    pathlib.Path("/tmp/prep-ours.rs").write_text(ours, encoding="utf-8")
    pathlib.Path("/tmp/prep-base.rs").write_text(base, encoding="utf-8")
    pathlib.Path("/tmp/prep-theirs.rs").write_text(theirs, encoding="utf-8")

    done = subprocess.run(
        ["git", "merge-file", "-p", "/tmp/prep-ours.rs", "/tmp/prep-base.rs",
         "/tmp/prep-theirs.rs"],
        capture_output=True, text=True)
    merged = done.stdout
    if done.returncode != 0 or "<<<<<<<" in merged:
        sys.exit("the change of the branch does not merge into main's shell.rs")

    branch_lines = theirs.splitlines(keepends=True)
    lines = merged.splitlines(keepends=True)

    # The branch cuts its parts at these line numbers of its own shell.rs.
    cuts, total = [], 0
    for part in parts:
        total += len(part.read_text(encoding="utf-8").splitlines(keepends=True))
        cuts.append(total)
    if total != len(branch_lines):
        sys.exit("the parts of the branch do not add up to the branch shell.rs")

    # Carry the same boundaries over to the merged file by aligning the two.
    where = list(range(len(branch_lines)))
    matcher = difflib.SequenceMatcher(None, branch_lines, lines, autojunk=False)
    for tag, a, b, c, d in matcher.get_opcodes():
        if tag == "equal":
            for step in range(b - a):
                where[a + step] = c + step
        else:
            for step in range(a, b):
                where[step] = c
    bounds = [0] + [where[cut - 1] + 1 for cut in cuts]
    bounds[-1] = len(lines)
    if bounds[0] != 0 or any(x >= y for x, y in zip(bounds, bounds[1:])):
        sys.exit("the boundaries of the branch do not fit the merged shell.rs")

    pieces = ["".join(lines[a:b]) for a, b in zip(bounds, bounds[1:])]
    if "".join(pieces) != merged:
        sys.exit("the parts do not add up to the merged shell.rs")
    for part, piece in zip(parts, pieces):
        part.write_text(piece, encoding="utf-8")
    SHELL.write_text(git("show", BRANCH + ":kernel/src/shell.rs"), encoding="utf-8")

    print("shell.rs split into 12 parts, %d lines, %d bytes"
          % (len(lines), len(merged)))


if __name__ == "__main__":
    main()
