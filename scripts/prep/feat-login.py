#!/usr/bin/env python3
"""Put the login gate of feat/login into main's kernel/src/main.rs.

The merge only takes the `mod crypto;` and `mod login;` lines of the branch, so
the gate that asks for the password before the shell is missing and nothing
below it waits for a login. This script takes that one block, and the line that
announces it, from the branch and puts them into main's file.

It is the only block of main.rs that a branch may add besides its `mod` and
`use` lines: it calls the login module, and the feature cannot work without it.
"""

import pathlib
import subprocess
import sys

PATH = "kernel/src/main.rs"
BRANCH = "origin/feat/login"


def git(*args):
    done = subprocess.run(["git", *args], capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit("git " + " ".join(args) + " failed: " + done.stderr.strip())
    return done.stdout


def main():
    branch = git("show", BRANCH + ":" + PATH).splitlines(keepends=True)
    # The merged file, not origin/main's copy: the merge already added the
    # `mod crypto;` and `mod login;` lines, and this script has to keep them.
    lines = pathlib.Path(PATH).read_text(encoding="utf-8").splitlines(keepends=True)

    # The line that announces the gate, in front of the network section.
    mark = [i for i, line in enumerate(branch) if '"[login] gate' in line]
    if len(mark) != 1:
        sys.exit("the [login] gate line is not where the merge expects it")
    start = mark[0]
    while start > 0 and not branch[start].lstrip().startswith("kprintln!("):
        start -= 1
    end = mark[0]
    while not branch[end].strip() == ");":
        end += 1
    announce = branch[start:end + 1]

    # The gate itself, from its comment to the close of the retry loop.
    begin = [i for i, line in enumerate(branch) if line.strip().startswith("// The login gate.")]
    if len(begin) != 1:
        sys.exit("the login gate block is not where the merge expects it")
    stop = [i for i, line in enumerate(branch)
            if i > begin[0] and "login] cancelled" in line]
    if not stop:
        sys.exit("the end of the login gate block was not found")
    close = stop[0]
    while branch[close].strip() != "}":
        close += 1
    gate = branch[begin[0]:close + 1]

    for line in lines:
        if "login::run(" in line:
            sys.exit("main already has the login gate")

    note = [
        "    // The login gate: the one block of this file that comes from a branch\n",
        "    // besides its `mod` and `use` lines. feat/login cannot work without it,\n",
        "    // and it only wraps the handoff to the shell, so the merge rule allows\n",
        "    // this single exception. Everything else here stays main's own code.\n",
    ]

    at = [i for i, line in enumerate(lines) if line.strip().startswith("// Hand the BSP to the scheduler")]
    if len(at) != 1:
        sys.exit("the handoff to the shell is not where the merge expects it")
    lines = lines[:at[0]] + note + gate + ["" if gate[-1].endswith("\n") else "\n"] + lines[at[0]:]

    after = [i for i, line in enumerate(lines) if line.startswith('    kprintln!("[users] accounts')]
    if len(after) != 1:
        sys.exit("the users line is not where the merge expects it")
    lines = lines[:after[0] + 1] + announce + lines[after[0] + 1:]

    text = "".join(lines)
    for probe in ("login::run(", "[login] gate", "[login] cancelled", "sched::start_shell()"):
        if text.count(probe) != 1:
            sys.exit("%r found %d time(s) in the result" % (probe, text.count(probe)))
    pathlib.Path(PATH).write_text(text, encoding="utf-8")
    print("main.rs: %d lines, the login gate is in" % len(text.splitlines()))


if __name__ == "__main__":
    main()
