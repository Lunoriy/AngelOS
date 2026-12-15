#!/bin/bash
# feat/editor adds an editor to the shell and moves the body of
# kernel/src/shell.rs into kernel/src/shell/part01.rs .. part12.rs. It also adds
# keys to kernel/src/input.rs. Both files changed on main since the branch base,
# so two steps run here, and then the gates.

set -euo pipefail

# 1. main's input.rs stays, with the keys of the branch in it.
python3 scripts/prep/feat-editor-input.py

# 2. shell.rs: the branch's four real changes on main's file, split at the same
#    boundaries the branch uses.
python3 scripts/prep-editor.py
test "$(ls kernel/src/shell/part*.rs | wc -l)" = "12"
