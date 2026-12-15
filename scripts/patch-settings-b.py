#!/usr/bin/env python3
"""Wire the settings window into the files it already belongs to.

The terminal opacity, the wallpaper choice and the lease age all live in files
this change does not own from top to bottom. Each edit below is one exact
replacement with an anchor that must appear exactly once; a missing or repeated
anchor stops the script instead of writing a half patch.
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


TERM_STYLE = '''    // The accent from this module drives the cursor and the selection, so the
    // widget and the chrome cannot drift apart. The opacity is the stored
    // transparency, the same value the settings window writes.
    let mut style = Style { accent: ACCENT, ..Style::DEFAULT };
    let stored = crate::settings::load(&mut crate::settings::FileStore);
    style.opacity = stored.terminal_opacity();'''
TERM_APPLY = '''pub fn flush() -> bool {
    show()
}

/// Put the stored transparency, in percent, into the live widget.
///
/// The value lives in the background pixels of the grid, so the whole surface is
/// painted again. Returns false when the terminal window does not exist; the
/// caller has already saved the value for the next start.
pub fn apply_transparency(percent: u8) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    let percent = percent
        .clamp(crate::settings::MIN_TRANSPARENCY, crate::settings::MAX_TRANSPARENCY)
        as u32;
    let opacity = (255 - percent * 255 / 100) as u8;
    let mut style = widget.style();
    if style.opacity == opacity {
        return true;
    }
    style.opacity = opacity;
    widget.set_style(style);
    repaint();
    true
}

/// Paint the whole window again: the chrome, then the grid. Used after the
/// wallpaper wrote a full frame over the screen below the window.
pub fn repaint() -> bool {
    let Some(compositor) = gfx::platform::compositor() else {
        return false;
    };
    let Some(frame) = *frame_id() else {
        return false;
    };
    let Some(id) = *surface_id() else {
        return false;
    };
    let Some(widget) = terminal() else {
        return false;
    };
    if let Some(surface) = compositor.surface_mut(frame) {
        paint_chrome(surface);
    }
    if let Some(surface) = compositor.surface_mut(id) {
        widget.redraw(surface);
    }
    widget.take_damage();
    compositor.frame() > 0
}'''
WALL_HEAD = '''use crate::installer::plan::{self, SectorReader};
use crate::settings::Wallpaper;'''
WALL_STATE = '''/// The one desktop surface. It is created the first time a desktop is installed
/// and then reused, so switching the wallpaper never adds a surface.
static mut DESKTOP: Option<u32> = None;

fn desktop_id() -> Option<u32> {
    // SAFETY: written once when the desktop is installed, read afterwards on
    // the same shell thread.
    unsafe { *core::ptr::addr_of!(DESKTOP) }
}

fn set_desktop(id: u32) {
    // SAFETY: single writer, the shell thread that owns the compositor.
    unsafe {
        *core::ptr::addr_of_mut!(DESKTOP) = Some(id);
    }
}

/// Sector reader over the AHCI disk, the same read-only path the GPT parser
/// uses. It never writes.'''
WALL_SURFACE = '''    let id = match desktop_id() {
        Some(id) => id,
        None => {
            let Some(id) = compositor.add_surface(screen_width, screen_height) else {
                report.note = "desktop surface refused";
                return report;
            };
            set_desktop(id);
            id
        }
    };'''
WALL_APPLY = '''    report.loaded = true;
    report.note = "ok";
    report
}

/// Apply the wallpaper the settings window chose.
///
/// `BootImage` reads `WALL.BMP` again, so a wallpaper that failed at boot has a
/// second chance; `Solid` fills the desktop layer with the compositor
/// background and presents it, so the change is visible at once.
pub fn apply(choice: Wallpaper) -> &'static str {
    match choice {
        Wallpaper::BootImage => {
            let report = load();
            if report.loaded {
                "wallpaper: WALL.BMP"
            } else {
                report.note
            }
        }
        Wallpaper::Solid => solid(),
    }
}

/// Flat desktop: one opaque surface in the compositor background colour.
fn solid() -> &'static str {
    let Some(compositor) = gfx::platform::compositor() else {
        return "no compositor";
    };
    let (width, height) = (compositor.width(), compositor.height());
    let id = match desktop_id() {
        Some(id) => id,
        None => {
            let Some(id) = compositor.add_surface(width, height) else {
                return "desktop surface refused";
            };
            set_desktop(id);
            id
        }
    };
    let Some(surface) = compositor.surface_mut(id) else {
        return "desktop surface missing";
    };
    if surface.pixels.len() != (width as usize).saturating_mul(height as usize) {
        return "desktop surface has the wrong size";
    }
    surface.pixels.fill(gfx::BACKGROUND);
    surface.x = 0;
    surface.y = 0;
    surface.z = DESKTOP_Z;
    surface.opacity = OPAQUE;
    surface.invalidate_all();
    compositor.invalidate_all();
    compositor.frame();
    "solid background"
}'''
DHCP_STATE = '''static INVALID_CHECKSUM: AtomicU64 = AtomicU64::new(0);

/// When the last lease was adopted, in the same milliseconds-from-boot unit as
/// [`super::now_ms`]. A zero age with `ADOPTED` false means no lease this boot.
static ADOPTED_MS: AtomicU64 = AtomicU64::new(0);
static ADOPTED: AtomicBool = AtomicBool::new(false);'''
DHCP_AGE = '''    // Record when the lease was taken before the flag turns it visible, so a
    // reader never sees an age counted from an older lease.
    ADOPTED_MS.store(super::now_ms(), Ordering::Relaxed);
    ADOPTED.store(true, Ordering::Relaxed);
    super::adopt(config)
}

/// Age of the lease this boot adopted, in milliseconds, or `None` when no lease
/// was taken since the last boot.
pub fn lease_age_ms() -> Option<u64> {
    if !ADOPTED.load(Ordering::Relaxed) {
        return None;
    }
    Some(super::now_ms().saturating_sub(ADOPTED_MS.load(Ordering::Relaxed)))
}'''
patch("kernel/src/terminal/platform.rs", [
    ("    let style = Style { accent: ACCENT, ..Style::DEFAULT };", TERM_STYLE),
    ("pub fn flush() -> bool {\n    show()\n}", TERM_APPLY),
])

patch("kernel/src/wallpaper/boot.rs", [
    ("use crate::installer::plan::{self, SectorReader};", WALL_HEAD),
    ("/// Sector reader over the AHCI disk, the same read-only path the GPT parser\n/// uses. It never writes.", WALL_STATE),
    ("    let Some(id) = compositor.add_surface(screen_width, screen_height) else {\n        report.note = \"desktop surface refused\";\n        return report;\n    };", WALL_SURFACE),
    ('    report.loaded = true;\n    report.note = "ok";\n    report\n}', WALL_APPLY),
])

patch("kernel/src/net/dhcp.rs", [
    ("use core::sync::atomic::{AtomicU64, Ordering};", "use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};"),
    ("static INVALID_CHECKSUM: AtomicU64 = AtomicU64::new(0);", DHCP_STATE),
    ("    super::adopt(config)\n}", DHCP_AGE),
])
print("[patch] b: all edits applied")
