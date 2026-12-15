#!/bin/bash
# feat/usb-mouse and feat/files-2 both add a mouse to kernel/src/input.rs, and
# git cannot decide between them: it takes the branch's file and drops main's
# PS/2 mouse. scripts/prep/feat-usb-mouse.py puts the two halves together.

set -euo pipefail

python3 scripts/prep/feat-usb-mouse.py

# The file has to carry both halves, or the build is wrong.
grep -q "pub struct Mouse" kernel/src/input.rs
grep -q "pub fn pump_pointer" kernel/src/input.rs
