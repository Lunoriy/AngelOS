#!/usr/bin/env python3
"""Keep main's kernel/src/main.rs and add the module and use lines of a branch.

Usage: main-rs-merge.py OURS LINES OUT

OURS is main's version of kernel/src/main.rs (stage 2 of the merge).
LINES is the list of `mod` and `use` lines the branch adds, one per line.
OUT is the file to write.
"""

import sys


def main(argv):
    if len(argv) != 4:
        print("usage: main-rs-merge.py OURS LINES OUT", file=sys.stderr)
        return 2
    ours_path, lines_path, out_path = argv[1], argv[2], argv[3]
    with open(ours_path, encoding="utf-8") as handle:
        ours = handle.read()
    with open(lines_path, encoding="utf-8") as handle:
        wanted = handle.read().splitlines()

    present = {line.strip() for line in ours.splitlines()}
    add = [line for line in wanted if line.strip() and line.strip() not in present]

    lines = ours.splitlines(keepends=True)
    at = 0
    for index, line in enumerate(lines):
        if line.lstrip().startswith(("mod ", "pub mod ", "use ")):
            at = index + 1
    lines[at:at] = [line + "\n" for line in add]

    with open(out_path, "w", encoding="utf-8") as handle:
        handle.write("".join(lines))
    print("main.rs added:", len(add), "line(s)")
    for line in add:
        print("  " + line.strip())
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
