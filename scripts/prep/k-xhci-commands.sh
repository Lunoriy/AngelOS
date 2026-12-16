#!/usr/bin/env bash
# Resolve the fix/xhci-commands merge: keep main's split driver, port the
# command/event ring fixes and HID enumeration into the xhci parts.
set -euo pipefail
python3 - <<'PY'
import subprocess
BRANCH = 'fix/xhci-commands'
RECIPES = {
    'kernel/src/xhci.rs': [
        ('E', 0, 38),
    ],
    'kernel/src/xhci_core.rs': [
        ('E', 0, 128),
        ('B', 128, 167),
        ('E', 128, 693),
    ],
    'kernel/src/xhci/part01.rs': [
        ('E', 0, 32),
        ('S', 31, 33),
        ('E', 33, 54),
        ('S', 53, 59),
        ('E', 58, 159),
        ('S', 150, 154),
        ('E', 159, 235),
        ('S', 230, 241),
        ('E', 235, 418),
    ],
    'kernel/src/xhci/part02.rs': [
        ('E', 0, 17),
        ('S', 371, 372),
        ('E', 17, 70),
        ('S', 416, 420),
        ('E', 70, 106),
        ('S', 452, 455),
        ('E', 106, 181),
        ('S', 530, 531),
        ('E', 183, 187),
        ('S', 535, 538),
        ('E', 187, 235),
        ("L", "        let command_ring = page_address(ptr::addr_of_mut!(CMD_RING));\n        let (trb_index, _) = self.cmd.slot();\n        let trb_address = command_ring + trb_index as u64 * 16;\n        let kind = trb_type(&trb);\n        push_trb(command_ring, &mut self.cmd, trb);\n        // Doorbell 0 targets the host controller command ring.\n"),
        ('E', 240, 245),
        ('S', 596, 599),
        ('E', 245, 263),
        ('S', 614, 636),
        ('E', 263, 266),
        ('S', 639, 660),
        ('E', 266, 889),
    ],
    'kernel/src/xhci/part03.rs': [
        ('E', 0, 84),
        ('S', 904, 918),
        ('E', 88, 216),
        ('S', 1116, 1125),
        ('E', 216, 227),
        ('S', 1136, 1137),
        ('E', 228, 298),
        ('S', 1207, 1208),
        ('E', 299, 319),
        ("L", "    zero_page(device_slot(ptr::addr_of_mut!(EP0_RING), index));\n"),
        ('E', 319, 348),
        ('S', 1261, 1262),
        ('E', 349, 370),
        ('S', 1283, 1284),
        ('E', 371, 591),
        ('S', 1327, 1328),
        ('E', 592, 692),
        ('S', 1327, 1328),
        ('E', 693, 867),
    ],
    'kernel/src/xhci/part04.rs': [
        ('E', 0, 429),
        ('S', 1690, 1691),
        ('E', 430, 437),
        ('S', 1698, 1701),
        ('E', 438, 440),
        ('S', 1703, 1709),
        ('E', 440, 579),
        ("L", "                        if !ctl.mouse_live {\n                            kprintln!(\n                                \"[ xhci ] mouse       report received | dx {} dy {} buttons {:#x}\",\n                                mouse.dx, mouse.dy, mouse.buttons\n                            );\n                        }\n"),
        ('E', 579, 619),
        ('S', 1895, 1903),
        ('E', 623, 624),
        ('E', 628, 695),
    ],
}

def git_show(rev, path):
    try:
        return subprocess.check_output(["git", "show", f"{rev}:{path}"], text=True)
    except subprocess.CalledProcessError:
        return ""

BRANCH_XHCI = git_show("origin/fix/xhci-commands", "kernel/src/xhci.rs").splitlines(keepends=True)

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
rm -f scripts/prep/k-xhci-commands.sh
bash -n scripts/test.sh
echo "prep-xhci-commands: ok"
