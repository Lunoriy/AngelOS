#!/usr/bin/env bash
# Resolve the feat/settings merge: keep main's split shell and UI, wire the
# settings window into the shell, terminal, wallpaper and lease, and keep the
# settings host tests.
set -euo pipefail
python3 - <<'PY'
import subprocess
BRANCH = 'feat/settings'
RECIPES = {
    'kernel/src/shell.rs': [
        ('E', 0, 27),
    ],
    'kernel/src/shell/part01.rs': [
        ('E', 0, 227),
        ('L', "                0x13 => {\n                    // Ctrl+S: the settings window, from the middle of a line.\n                    // The line is kept; the prompt is redrawn when the window\n                    // closes.\n                    command_settings();\n                    redraw(len);\n                }\n"),
        ('E', 227, 345),
    ],
    'kernel/src/shell/part02.rs': [
        ('E', 0, 68),
        ('L', "    CommandHelp { name: \"settings\", argument: None, description: \"settings window: appearance, display, network, account, about\" },\n"),
        ('E', 68, 160),
    ],
    'kernel/src/shell/part12.rs': [
        ('E', 0, 384),
        ('L', "/// `settings` and Ctrl+S: the settings window on the compositor.\nfn command_settings() {\n    match crate::settings::window::open() {\n        Ok(summary) => crate::kprintln!(\n            \"[settings] window    closed after {} action(s)\",\n            summary.actions\n        ),\n        Err(reason) => crate::kprintln!(\"[settings] unavailable: {}\", reason),\n    }\n}\n\n/// The password prompt the login work already has. The Account page of the\n/// settings window calls this, so there is one prompt, not two.\npub fn password_prompt() {\n    command_passwd(&[]);\n}\n\n"),
        ('E', 384, 496),
        ('L', "        \"settings\" => command_settings(),\n"),
        ('E', 496, 544),
    ],
    'scripts/test.sh': [
        ('E', 0, 682),
        ('B', 396, 420),
        ('E', 682, 985),
    ],
}

def git_show(rev, path):
    try:
        return subprocess.check_output(
            ["git", "show", f"{rev}:{path}"], text=True
        )
    except subprocess.CalledProcessError:
        return ""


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
rm -f scripts/prep/k-settings.sh
bash -n scripts/test.sh
echo "prep-settings: ok"
