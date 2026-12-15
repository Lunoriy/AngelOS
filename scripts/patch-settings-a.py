#!/usr/bin/env python3
"""Wire the settings window into the shell side of the tree.

This is a one-shot patch: the workflow that runs it deletes it in the same
commit. Each edit is one exact replacement with an anchor that must appear
exactly once; a missing or repeated anchor stops the script.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def patch(relative: str, replacements: list[tuple[str, str]]) -> None:
    path = ROOT / relative
    text = path.read_text(encoding="utf-8")
    for old, new in replacements:
        count = text.count(old)
        if count != 1:
            print(f"[patch] {relative}: anchor appears {count} times: {old.splitlines()[0]!r}")
            sys.exit(1)
        text = text.replace(old, new, 1)
    path.write_text(text, encoding="utf-8")
    print(f"[patch] {relative}: {len(replacements)} edit(s)")


BUILD_DATE = '''pub const CODENAME: &str = "AngelOS!";
/// Date this kernel was built, in `YYYY-MM-DD`.
///
/// `scripts/build.sh` sets `ANGEL_BUILD_DATE` from the date of the build. A
/// plain `cargo build` and the host tests do not set it, and the About page
/// then says so rather than inventing a date.
pub const BUILD_DATE: &str = match option_env!("ANGEL_BUILD_DATE") {
    Some(date) => date,
    None => "not recorded (build without ANGEL_BUILD_DATE)",
};'''

COMMAND_HELP = '''    CommandHelp { name: "settings", argument: None, description: "settings window: appearance, display, network, account, about" },
    CommandHelp { name: "uptime", argument: None, description: "time since boot" },'''

HOTKEY = '''                0x13 => {
                    // Ctrl+S: the settings window, from the middle of a line.
                    // The line is kept; the prompt is redrawn when the window
                    // closes.
                    command_settings();
                    redraw(len);
                }
                0x15 => {'''

SHELL_COMMAND = '''/// `settings` and Ctrl+S: the settings window on the compositor.
fn command_settings() {
    match crate::settings::window::open() {
        Ok(summary) => crate::kprintln!(
            "[settings] window    closed after {} action(s)",
            summary.actions
        ),
        Err(reason) => crate::kprintln!("[settings] unavailable: {}", reason),
    }
}

/// The password prompt the login work already has. The Account page of the
/// settings window calls this, so there is one prompt, not two.
pub fn password_prompt() {
    command_passwd(&[]);
}

fn execute(text: &str) {'''

NET_LINK = '''pub fn ready() -> bool {
    e1000::is_ready()
}

/// Physical link state from the NIC driver, as the last bring-up found it.
/// False when no controller is ready.
pub fn link() -> bool {
    e1000::stats().link
}'''

TEST_SH = '''# Host test for the settings model: the page list and its order, every control
# and the setting or action behind it, the transparency range, the persistence
# round trip, and what the About, Display and Network pages report for a known
# state. It compiles the model alone, so a control that only looks real fails
# here and not only in the emulator.
SETTINGS_HOST_LOG="$ROOT/build/settings-host.log"
echo "[test] settings host test"
if "$RUSTC" --edition 2021 --test "$ROOT/tests/settings.rs" -o "$ROOT/build/settings_test" \\
    >"$SETTINGS_HOST_LOG" 2>&1 && "$ROOT/build/settings_test" >>"$SETTINGS_HOST_LOG" 2>&1; then
    if ! host_result "settings host test" "$SETTINGS_HOST_LOG" "$ROOT/tests/settings.rs"; then
        FAILED_HOST=1
    fi
else
    echo "  FAIL  settings host test did not build or run, see build/settings-host.log"
    FAILED_HOST=1
fi

# Independent host-side proof that the guest's NVMe Write/Flush reached the'''

BUILD_SH = '''export PATH="$HOME/.cargo/bin:$PATH"

# Date the About page reports. A build without it says "not recorded" there.
export ANGEL_BUILD_DATE="${ANGEL_BUILD_DATE:-$(date -u +%Y-%m-%d)}"'''

DOCS_ROW = '''| diagnose a failed boot | [Debug](guides/debug.md) |
| change a system setting without editing a file | [Settings](SETTINGS.md) |'''

patch("kernel/src/main.rs", [
    ("mod serial;\nmod shell;", "mod serial;\nmod settings;\nmod shell;"),
    ('pub const CODENAME: &str = "AngelOS!";', BUILD_DATE),
])

patch("kernel/src/shell.rs", [
    ('    CommandHelp { name: "uptime", argument: None, description: "time since boot" },', COMMAND_HELP),
    ('        "uptime" => print_uptime(),', '        "settings" => command_settings(),\n        "uptime" => print_uptime(),'),
    ("                0x15 => {", HOTKEY),
    ("fn execute(text: &str) {", SHELL_COMMAND),
])

patch("kernel/src/net/mod.rs", [
    ("pub fn ready() -> bool {\n    e1000::is_ready()\n}", NET_LINK),
])

patch("scripts/test.sh", [
    ("# Independent host-side proof that the guest's NVMe Write/Flush reached the", TEST_SH),
])

patch("scripts/build.sh", [
    ('export PATH="$HOME/.cargo/bin:$PATH"', BUILD_SH),
])

patch("docs/README.md", [
    ("| diagnose a failed boot | [Debug](guides/debug.md) |", DOCS_ROW),
])

print("[patch] a: all edits applied")
