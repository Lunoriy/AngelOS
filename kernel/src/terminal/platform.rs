//! ANGEL TERM platform — the live terminal widget on the compositor.
//!
//! `mod.rs` is the widget itself and has no kernel dependency. This module owns
//! the single instance, its surface and the calls that put it on screen.
//!
//! Status: wired. `kernel/src/main.rs` starts the widget right after the
//! compositor, and the shell drives it through these calls below. They are
//! also described in `docs/architecture/graphics.md`.
//!
//! ```text
//! terminal::platform::init()          once, after gfx::platform::init()
//! terminal::platform::push_key(byte)  from the keyboard path, one byte per key
//! terminal::platform::page_up()       Page Up, one screen back into history
//! terminal::platform::page_down()     Page Down, one screen towards the shell
//! terminal::platform::blink()         once per cursor blink period, about 1 Hz
//! ```
//!
//! `push_key` takes a raw byte, so the keyboard driver keeps its own scancode
//! translation and the shell keeps its own line editing. This module never
//! reads a scancode and never parses a command.

use super::*;

use crate::gfx;
use crate::gfx::Rect;

/// Position of the widget on screen, in pixels.
pub const WIDGET_X: i32 = 64;
/// Position of the widget on screen, in pixels.
pub const WIDGET_Y: i32 = 64;
/// Z-order: above the compositor's demo panel (10), below the cursor surface.
pub const WIDGET_Z: i32 = 20;

/// Grid of the live widget: 96 columns is the boot console geometry.
pub const COLUMNS: u16 = 96;
/// Grid of the live widget: 30 rows.
pub const ROWS: u16 = 30;

static mut TERMINAL: Option<Terminal> = None;
static mut SURFACE: Option<u32> = None;
static mut ERROR: &'static str = "not started";

fn state() -> &'static mut Option<Terminal> {
    // SAFETY: written once during boot and afterwards only by the shell thread,
    // the same single-writer rule the compositor follows. No interrupt handler
    // calls in here.
    unsafe { &mut *core::ptr::addr_of_mut!(TERMINAL) }
}

fn surface_id() -> &'static mut Option<u32> {
    // SAFETY: same single writer as `state`.
    unsafe { &mut *core::ptr::addr_of_mut!(SURFACE) }
}

fn set_error(message: &'static str) {
    // SAFETY: written during init or by the shell thread, read by the shell.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(ERROR);
        *slot = message;
    }
}

/// Why the widget is not on screen, in one line.
pub fn last_error() -> &'static str {
    // SAFETY: a `&'static str` copy, written by the single writer above.
    unsafe { *core::ptr::addr_of!(ERROR) }
}

/// The live widget, if it was created.
pub fn terminal() -> Option<&'static mut Terminal> {
    state().as_mut()
}

/// Create the widget and its surface on the compositor. Safe to call twice:
/// the second call does nothing and reports success.
pub fn init() -> bool {
    if terminal().is_some() {
        return true;
    }
    let Some(compositor) = gfx::platform::compositor() else {
        set_error("no compositor to draw on");
        return false;
    };
    let Some(mut widget) = Terminal::new(COLUMNS, ROWS, DEFAULT_SCROLLBACK_LINES, Style::DEFAULT)
    else {
        set_error("terminal grid allocation refused");
        return false;
    };
    widget.write_str(
        "angel terminal\n\
         grid 96x30 cells, 8x16 embedded font, 88 % background, 12 px corners\n\
         keyboard, prompt and cursor blink are wired; Page Up and Page Down read\n\
         the scrollback, the console is the fallback\n",
    );
    let Some(id) = compositor.add_surface(widget.width(), widget.height()) else {
        set_error("terminal surface refused by the compositor");
        return false;
    };
    if let Some(surface) = compositor.surface_mut(id) {
        surface.x = WIDGET_X;
        surface.y = WIDGET_Y;
        surface.z = WIDGET_Z;
        // The transparency lives in the background pixels, so the compositor's
        // whole-surface opacity stays neutral and the text is not dimmed twice.
        surface.opacity = gfx::OPAQUE;
        widget.redraw(surface);
    }
    *state() = Some(widget);
    *surface_id() = Some(id);
    set_error("ok");
    true
}

/// Paint the damaged area and present the frame. Returns false when nothing
/// changed, so an idle loop costs no bus traffic.
pub fn show() -> bool {
    let Some(compositor) = gfx::platform::compositor() else {
        return false;
    };
    let Some(id) = *surface_id() else {
        return false;
    };
    let Some(widget) = terminal() else {
        return false;
    };
    let damage = widget.take_damage();
    if damage.is_empty() {
        return false;
    }
    if let Some(surface) = compositor.surface_mut(id) {
        widget.paint(surface, damage);
    }
    compositor.frame() > 0
}

/// Push one byte into the live terminal and present what it changed.
///
/// This is the call site for the keyboard owner:
/// `terminal::platform::push_key(byte)`, where `byte` is 0x0A for Return, 0x0D
/// for Return as well if the driver sends CR, 0x08 for Backspace and the ASCII
/// code of the key for everything else. It returns false when the widget does
/// not exist or the byte changed nothing on screen.
pub fn push_key(byte: u8) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    widget.feed(byte);
    show()
}

/// Feed one byte from the output path and present the damage.
///
/// This is the text side of the same widget `push_key` drives: the shell prints
/// its prompt and rewrites its input line through here, so the terminal is what
/// the user sees. It returns false when the widget does not exist, which is the
/// signal for the caller to keep its console path.
pub fn write_byte(byte: u8) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    widget.feed(byte);
    show();
    true
}

/// Feed every byte of `text`. Returns false when the widget does not exist.
///
/// A newline is a carriage return and a line feed, because the console this text
/// comes from sends only the line feed and expects the terminal to start the next
/// line at the left edge.
pub fn write_str(text: &str) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    if text.is_empty() {
        return true;
    }
    for byte in text.bytes() {
        if byte == b'\n' {
            widget.feed(b'\r');
        }
        widget.feed(byte);
    }
    show();
    true
}

/// Blank from the cursor to the end of its row and put the cursor back. The
/// shell calls this before it rewrites its input line, instead of printing the
/// `\x1b[2K` the console needs.
pub fn clear_line_tail() -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    let columns = widget.columns();
    let (_, column) = widget.cursor();
    if column < columns {
        for _ in column..columns {
            widget.feed(b' ');
        }
        for _ in column..columns {
            widget.feed(0x08);
        }
        show();
    }
    true
}

/// Blank the whole grid and home the cursor, as the `clear` command does.
pub fn clear() -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    widget.clear();
    show();
    true
}

/// One cursor blink step: hide the cursor if it is shown, show it if it is
/// hidden, and present exactly the cell it covers.
pub fn blink() -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    widget.toggle_cursor();
    show()
}

/// One page back into the scrollback ring, as Page Up does. Returns false when
/// there is no widget or the view is already at the oldest kept line.
pub fn page_up() -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    if !widget.page_up() {
        return false;
    }
    show()
}

/// One page towards the live grid, as Page Down does. Returns false when there
/// is no widget or the view is already live.
pub fn page_down() -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    if !widget.page_down() {
        return false;
    }
    show()
}

/// Rows the live view is scrolled back from the bottom, `0` when live.
pub fn view() -> u16 {
    terminal().map(|widget| widget.view()).unwrap_or(0)
}

/// Damage the widget reports right now, in its own surface space. Used by a
/// caller that wants to present later instead of inside `show`.
pub fn damage() -> Rect {
    terminal().map(|widget| widget.damage()).unwrap_or(Rect::EMPTY)
}
