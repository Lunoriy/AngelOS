#!/usr/bin/env bash
# Resolve the feat/keymap merge: keep main's UI, palette, Alt window shortcuts
# and host tests, add US/DE layouts, AltGr, UTF-8, extended glyphs and the
# layout command.
set -euo pipefail
python3 - <<'PY'
import subprocess
BRANCH = 'feat/keymap'
RECIPES = {
    'kernel/src/input.rs': [
        ('E', 0, 7),
        ('B', 7, 8),
        ('E', 8, 23),
        ('B', 22, 28),
        ('E', 23, 133),
        ('B', 138, 139),
        ('L', "                ALT = false;\n"),
        ('E', 134, 153),
        ('B', 158, 161),
        ('L', "            ALT = LEFT_ALT;\n"),
        ('B', 48, 49),
        ('E', 153, 174),
        ('B', 179, 193),
        ('E', 174, 201),
        ('B', 200, 213),
        ('E', 202, 260),
        ('E', 261, 489),
    ],
    'kernel/src/shell/part01.rs': [
        ('E', 0, 153),
        ('B', 150, 154),
        ('E', 153, 155),
        ('B', 156, 157),
        ('E', 155, 157),
        ('B', 159, 167),
        ('E', 157, 163),
        ('B', 173, 174),
        ('E', 165, 173),
        ('B', 182, 183),
        ('E', 176, 186),
        ('B', 156, 157),
        ('E', 186, 190),
        ('B', 198, 206),
        ('E', 190, 196),
        ('B', 173, 174),
        ('E', 198, 211),
        ('B', 226, 227),
        ('E', 211, 222),
        ('B', 182, 183),
        ('E', 225, 260),
        ('B', 274, 296),
        ('E', 260, 282),
        ('L', "        name: account.name(),\n        path: cwd_text,\n        root: account.is_root(),\n        layout: crate::keymap::current().label(),\n        ush,\n"),
        ('E', 283, 297),
        ('B', 345, 349),
        ('E', 297, 298),
    ],
    'kernel/src/shell/part12.rs': [
        ('E', 0, 493),
        ('B', 232, 233),
        ('E', 493, 526),
        ('B', 263, 264),
        ('E', 526, 542),
    ],
    'kernel/src/terminal/mod.rs': [
        ('E', 0, 30),
        ('B', 30, 33),
        ('E', 30, 31),
        ('B', 34, 35),
        ('E', 31, 309),
        ('B', 311, 313),
        ('E', 309, 347),
        ('B', 350, 351),
        ('E', 347, 461),
        ('B', 465, 466),
        ('E', 462, 476),
        ('B', 480, 481),
        ('E', 477, 484),
        ('B', 488, 489),
        ('E', 485, 497),
        ('B', 501, 504),
        ('E', 499, 501),
        ('B', 506, 521),
        ('E', 501, 519),
        ('E', 520, 529),
        ('B', 548, 555),
        ('E', 530, 535),
        ('B', 560, 561),
        ('E', 536, 540),
        ('L', "        self.cells[index] = Cell::new(slot, self.ink);\n"),
        ('E', 541, 627),
        ('B', 652, 653),
        ('E', 627, 818),
        ('B', 846, 847),
        ('E', 819, 821),
        ('B', 849, 858),
        ('E', 822, 895),
    ],
    'scripts/test.sh': [
        ('E', 0, 665),
        ('B', 412, 429),
        ('E', 665, 968),
    ],
}

def git_show(rev, path):
    return subprocess.check_output(
        ["git", "show", f"{rev}:{path}"], text=True
    )


for path, ops in RECIPES.items():
    main = git_show("origin/main", path).splitlines(keepends=True)
    branch = git_show(f"origin/{BRANCH}", path).splitlines(keepends=True)
    pieces = []
    for op in ops:
        if op[0] == "E":
            pieces.extend(main[op[1] : op[2]])
        elif op[0] == "B":
            pieces.extend(branch[op[1] : op[2]])
        else:
            pieces.append(op[1])
    text = "".join(pieces)
    if "<<<<<<<" in text or ">>>>>>>" in text:
        raise SystemExit("conflict markers remain in " + path)
    open(path, "w", encoding="utf-8").write(text)
PY
rm -f scripts/prep/k-keymap.sh
bash -n scripts/test.sh
echo "prep-keymap: ok"
