#!/usr/bin/env bash
# Resolve the fix/xhci-boot merge: keep main's split driver, port the boot fix
# into part01/part02/part04, and keep the bounded register window and wait.
set -euo pipefail
python3 - <<'PY'
import subprocess
BRANCH = 'fix/xhci-boot'
RECIPES = {
    'kernel/src/xhci.rs': [
        ('E', 0, 38),
    ],
    'kernel/src/xhci/part01.rs': [
        ('E', 0, 32),
        ('S', 31, 33),
        ('E', 33, 52),
        ('E', 54, 419),
    ],
    'kernel/src/xhci/part02.rs': [
        ('E', 0, 9),
        ('S', 345, 360),
        ('E', 9, 49),
        ('S', 391, 393),
        ('E', 49, 84),
        ('S', 424, 425),
        ('E', 84, 135),
        ('S', 476, 485),
        ('E', 143, 870),
    ],
    'kernel/src/xhci/part04.rs': [
        ('E', 0, 29),
        ('S', 1283, 1284),
        ('E', 32, 37),
        ('S', 1289, 1294),
        ('E', 40, 47),
        ('S', 1301, 1303),
        ('E', 48, 50),
        ('S', 1305, 1309),
        ('E', 52, 57),
        ("L", "    // `rtsoff` and `dboff` are offsets from BAR0, not addresses. Keep the\n    // calculation in BAR-relative bytes and reject an offset block outside\n    // the bounded window.\n    let needed = match register_window_bytes(caplength as u8, rtsoff_raw, dboff_raw, max_slots, ports) {\n        Some(needed) => needed,\n        None => {\n            return disable(\n                ctl,\n                \"bad register window\",\n                \"xHCI capability block reports offsets outside the bounded MMIO window\",\n            )\n        }\n    };\n"),
        ('E', 62, 65),
        ('S', 1331, 1336),
        ('E', 68, 99),
        ('S', 1367, 1368),
        ('E', 104, 121),
        ('S', 1385, 1386),
        ('E', 124, 135),
        ('S', 1397, 1398),
        ('E', 140, 151),
        ('S', 1409, 1418),
        ('E', 152, 153),
        ('S', 1419, 1422),
        ('E', 153, 175),
        ('S', 1509, 1510),
        ('E', 176, 226),
        ('S', 1541, 1553),
        ('E', 226, 589),
        ('S', 1773, 1777),
        ('E', 589, 614),
        ("L", "    if !ctl.ready {\n        return None;\n    }\n    ensure_enumerated(ctl);\n"),
        ('E', 614, 661),
    ],
}

def git_show(rev, path):
    try:
        return subprocess.check_output(["git", "show", f"{rev}:{path}"], text=True)
    except subprocess.CalledProcessError:
        return ""

BRANCH_XHCI = git_show("origin/fix/xhci-boot", "kernel/src/xhci.rs").splitlines(keepends=True)

for path, ops in RECIPES.items():
    main = git_show("origin/main", path).splitlines(keepends=True)
    branch = git_show(f"origin/{BRANCH}", path).splitlines(keepends=True)
    pieces = []
    for op in ops:
        if op[0] == "E":
            pieces.extend(main[op[1]:op[2]])
        elif op[0] == "B":
            pieces.extend(branch[op[1]:op[2]])
        elif op[0] == "S":
            pieces.extend(BRANCH_XHCI[op[1]:op[2]])
        else:
            pieces.append(op[1])
    text = "".join(pieces)
    if "<<<<<<<" in text or ">>>>>>>" in text:
        raise SystemExit("conflict markers remain in " + path)
    open(path, "w", encoding="utf-8").write(text)
PY
rm -f scripts/prep/k-xhci-boot.sh
bash -n scripts/test.sh
echo "prep-xhci-boot: ok"
