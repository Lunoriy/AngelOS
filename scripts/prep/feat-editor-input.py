#!/usr/bin/env python3
"""Give the editor merge the four keys it adds to kernel/src/input.rs.

The merge takes the branch's input.rs, because both sides changed it. That drops
what main has since the branch base: the PS/2 mouse, the USB pointer and a
six-byte escape buffer. The branch needs only its new keys, and main's buffer
already holds the four bytes they use, so this script keeps main's file and
inserts the keys main does not have yet.
"""

import pathlib
import re
import subprocess
import sys

PATH = "kernel/src/input.rs"
BRANCH = "origin/feat/editor"


def git(*args):
    done = subprocess.run(["git", *args], capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit("git " + " ".join(args) + " failed: " + done.stderr.strip())
    return done.stdout


def main():
    branch = git("show", BRANCH + ":" + PATH).splitlines(keepends=True)
    lines = git("show", "origin/main:" + PATH).splitlines(keepends=True)

    start = [i for i, line in enumerate(branch) if line.strip().startswith("0x47 => pending")]
    end = [i for i, line in enumerate(branch)
           if start and i > start[0] and line.strip().startswith("0x1C =>")]
    if len(start) != 1 or not end:
        sys.exit("the new keys of the branch are not where the merge expects them")
    keys = branch[start[0]:end[0]]

    at = [i for i, line in enumerate(lines) if line.strip().startswith("0x4D => pending(")]
    if len(at) != 1:
        sys.exit("main's escape table is not where the merge expects it")

    # main may already have some of these keys; a key twice would not compile.
    have = set(re.findall(r"0x([0-9A-F]{2}) =>", "".join(lines)))
    keys = [line for line in keys
            if re.search(r"0x([0-9A-F]{2}) =>", line).group(1) not in have]
    if not keys:
        sys.exit("main already has every key of the branch")

    lines = lines[:at[0] + 1] + keys + lines[at[0] + 1:]
    text = "".join(lines)
    for probe in ("0x47 => pending", "0x4F => pending",
                  "pub struct Mouse", "fn pump_pointer", "fn unread"):
        if text.count(probe) != 1:
            sys.exit("%r found %d time(s) in the result" % (probe, text.count(probe)))
    if len(re.findall(r"0x53 => pending", text)) != 1:
        sys.exit("the Delete key is not in the table exactly once")
    pathlib.Path(PATH).write_text(text, encoding="utf-8")
    print("input.rs: %d lines, %d key(s) in: %s"
          % (len(text.splitlines()), len(keys), " ".join(k.strip().split()[0] for k in keys)))


if __name__ == "__main__":
    main()
