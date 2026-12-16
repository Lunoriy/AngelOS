#!/usr/bin/env bash
# Resolve the fs-permissions merge: keep main's timestamps, Linux layer,
# init and editor work, add permissions with the VFS, AngelFS, syscall,
# process, shell and build-user changes merged.
set -euo pipefail
python3 scripts/prep/fs-permissions_1.py
python3 scripts/prep/fs-permissions_2.py
python3 scripts/prep/fs-permissions_3.py
python3 scripts/prep/fs-permissions_4.py
bash -n scripts/test.sh
bash -n scripts/build-user.sh
echo "prep-fs-permissions: ok"
