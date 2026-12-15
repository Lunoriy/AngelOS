#!/bin/bash
# feat/login adds the login gate to kernel/src/main.rs. The merge only takes the
# `mod crypto;` and `mod login;` lines, so the gate that asks for the password
# before the shell would be missing. scripts/prep/feat-login.py puts that one
# block, and the line that announces it, into main's file. It is the agreed
# exception: the gate wraps the handoff to the shell and the module cannot work
# without it.

set -euo pipefail

python3 scripts/prep/feat-login.py

# The gate has to be in front of the handoff to the shell, or the build is wrong.
grep -q "login::run(" kernel/src/main.rs
grep -q "\[login\] gate" kernel/src/main.rs
