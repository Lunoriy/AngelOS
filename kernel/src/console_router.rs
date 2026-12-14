//! One rule for where shell output goes when the live terminal may not exist.
//!
//! The shell prints its prompt and rewrites its input line. That text has two
//! possible destinations: the live terminal widget when it exists, and the
//! kernel console when it does not. This module owns that decision so the
//! fallback is one rule in one place instead of a branch in every print site.
//!
//! It is kernel-free on purpose: `tests/terminal.rs` drives both branches on the
//! host with a recording console, so the fallback is covered without a
//! framebuffer.

use crate::terminal::Terminal;

/// Whatever the caller writes to when there is no widget: the kernel console.
pub trait Console {
    /// Write one piece of text.
    fn write_str(&mut self, text: &str);
}

/// Write `text` to the widget when one exists, otherwise to `console`.
///
/// Returns true when the widget took the text. A false return means the caller
/// is on its console path, which is the normal state before `platform::init`
/// has run and after it has failed; the screen is never left black.
pub fn route(widget: Option<&mut Terminal>, console: &mut dyn Console, text: &str) -> bool {
    match widget {
        Some(widget) => {
            widget.write_str(text);
            true
        }
        None => {
            console.write_str(text);
            false
        }
    }
}
