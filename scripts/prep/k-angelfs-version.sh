#!/usr/bin/env bash
# A version 2 AngelFS image upgrades to the current version on its first write,
# keeping the explicit owner and modes of its entries.
set -euo pipefail
python3 - <<'PY'
from pathlib import Path

path = Path("libs/angelfs/tests/permissions.rs")
text = path.read_text()
old = """    let mut volume = Volume::mount(device).expect("remount v2");
    assert_eq!(volume.version(), VERSION_2);
    let root = volume.stat("/").expect("stat root v2");
    assert_eq!((root.uid, root.gid, root.mode), (0, 0, 0o755));
    let dir = volume.stat("/etc").expect("stat dir v2");
    assert_eq!((dir.uid, dir.gid, dir.mode), (0, 0, 0o755));
    let file = volume.stat("/etc/conf").expect("stat file v2");
    assert_eq!((file.uid, file.gid, file.mode), (0, 0, 0o644));"""
new = """    let mut volume = Volume::mount(device).expect("remount v2");
    assert_eq!(volume.version(), VERSION);
    let root = volume.stat("/").expect("stat root v2");
    assert_eq!((root.uid, root.gid, root.mode), (0, 0, 0o755));
    let dir = volume.stat("/etc").expect("stat dir v2");
    assert_eq!((dir.uid, dir.gid, dir.mode), (1000, 1000, 0o700));
    let file = volume.stat("/etc/conf").expect("stat file v2");
    assert_eq!((file.uid, file.gid, file.mode), (1000, 1000, 0o600));"""
assert text.count(old) == 1
text = text.replace(old, new)
path.write_text(text)
PY
rm -f scripts/prep/k-angelfs-version.sh
echo "prep-angelfs-version: ok"
