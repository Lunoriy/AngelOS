#!/usr/bin/env python3
"""Put the USB pointer of feat/usb-mouse into main's kernel/src/input.rs.

The merge takes the branch's input.rs, because git cannot decide between two
mouse implementations. That drops what feat/files-2 added to the same file:
`unread`, `pop_unread`, `Mouse`, `init_mouse` and `poll_mouse`.

Both halves are needed, so this script starts from main's file (`origin/main`,
which the merge has already replaced in the tree) and adds what the branch
brings, each piece at its own anchor in main's file:

  * the xhci_core use,
  * the POINTER/CLICKS state and `pointer()`,
  * the branch's `read_byte`, which pumps the pointer in its loop,
  * `try_mouse()` and `pump_pointer()`.
"""

import pathlib
import subprocess
import sys

PATH = "kernel/src/input.rs"
BRANCH = "origin/feat/usb-mouse"


def git(*args):
    done = subprocess.run(["git", *args], capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit("git " + " ".join(args) + " failed: " + done.stderr.strip())
    return done.stdout


def cut(lines, first, stop):
    """The lines from the one that starts with `first` up to the one that starts with `stop`."""
    start = [i for i, line in enumerate(lines) if line.startswith(first)]
    end = [i for i, line in enumerate(lines) if i > start[0] and line.startswith(stop)]
    if len(start) != 1 or not end:
        sys.exit("cannot cut %r in %s" % (first, PATH))
    return lines[start[0]:end[0]]


def before(lines, anchor, block):
    at = [i for i, line in enumerate(lines) if line.startswith(anchor)]
    if len(at) != 1:
        sys.exit("anchor %r found %d time(s) in %s" % (anchor, len(at), PATH))
    return lines[:at[0]] + block + lines[at[0]:]


def after(lines, anchor, block):
    at = [i for i, line in enumerate(lines) if line.startswith(anchor)]
    if len(at) != 1:
        sys.exit("anchor %r found %d time(s) in %s" % (anchor, len(at), PATH))
    return lines[:at[0] + 1] + block + lines[at[0] + 1:]


def main():
    branch = git("show", BRANCH + ":" + PATH).splitlines(keepends=True)
    lines = git("show", "origin/main:" + PATH).splitlines(keepends=True)

    use_line = [line for line in branch if line.startswith("use crate::xhci_core")]
    pointer = cut(branch, "/// Movement and button state of the USB mouse", "fn status()")
    read_byte = cut(branch, "/// Blocking read used by the shell", "/// True when the 8042")
    start = [i for i, line in enumerate(branch) if line.startswith("/// One mouse report")]
    mouse = branch[start[0]:]

    # main's read_byte cannot pump the pointer, so take the branch's function.
    at = [i for i, line in enumerate(lines) if line.startswith("/// Blocking read used by the shell")]
    if len(at) != 1:
        sys.exit("main's read_byte is not where the merge expects it")
    end = at[0]
    while lines[end] != "pub fn read_byte() -> u8 {\n":
        end += 1
    depth = 0
    while True:
        depth += lines[end].count("{") - lines[end].count("}")
        end += 1
        if depth == 0:
            break
    lines = lines[:at[0]] + read_byte + lines[end:]

    lines = after(lines, "use crate::serial;", use_line)
    lines = before(lines, "fn status() -> u8 {", pointer)
    lines = before(lines, "/// Bit 5 of the status register", mouse)

    text = "".join(lines)
    for name in ("fn unread", "pub struct Mouse", "fn init_mouse", "fn poll_mouse",
                 "fn pointer", "fn try_mouse", "fn pump_pointer"):
        if text.count(name) != 1:
            sys.exit("%s found %d time(s) in the result" % (name, text.count(name)))
    if "<<<<<<<" in text:
        sys.exit("the result has conflict markers")
    pathlib.Path(PATH).write_text(text, encoding="utf-8")
    print("input.rs: %d lines, main's mouse and the branch's pointer are both in"
          % len(text.splitlines()))


if __name__ == "__main__":
    main()
