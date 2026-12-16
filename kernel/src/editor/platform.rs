//! ANGEL EDIT platform — the `edit <file>` loop on the console.
//!
//! `mod.rs` holds the buffer and the screen model and knows nothing about the
//! machine. This module is the thin part that does: it reads keys from the
//! input driver, paints the screen through the console, and reads and writes
//! the file through the VFS.
//!
//! The screen is drawn with the small ANSI subset both transports understand:
//! `ESC[2J` clears, `ESC[K` erases to the end of a row and `ESC[r;cH` places the
//! cursor. The serial terminal handles the sequences itself; the terminal
//! widget on the framebuffer applies them in `terminal/platform.rs`. Every key
//! repaints the whole screen, because a partial repaint would need far more of
//! the sequence set than the widget implements today.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{Editor, Key, Outcome};
use crate::{input, interrupts, serial, store, users, vfs};

/// Timer ticks a lone `ESC` waits for the rest of its sequence. A real arrow
/// key sends all three bytes at once, so this only costs time when the user
/// presses Escape alone.
const ESCAPE_WAIT_TICKS: u64 = 2;

/// Run the editor on `path` until the user quits. Returns after the screen has
/// been cleared, so the shell prompt starts on a clean terminal.
pub fn run(path: &str) {
    let creds = users::shell_credentials();
    let content = match vfs::read_file_as(path, creds) {
        Ok(content) => content,
        Err(error) => {
            crate::kprintln!("[edit] error     {}: {}", path, error.message);
            return;
        }
    };
    let readonly = !vfs::writable_as(path, creds);
    let (rows, columns) = screen_size();
    let mut editor = Editor::new(path, &content, rows, columns, readonly);
    let mut frame = Vec::new();
    let mut utf8 = crate::keymap::text::Utf8Decoder::new();

    draw(&mut editor, &mut frame);
    loop {
        let key = match read_key(&mut utf8) {
            Some(key) => key,
            None => continue,
        };
        match editor.key(key) {
            Outcome::Idle => draw(&mut editor, &mut frame),
            Outcome::Save => {
                save(&mut editor, path, creds);
                draw(&mut editor, &mut frame);
            }
            Outcome::Quit => break,
        }
    }
    // Leave a clean screen: the shell prints its prompt next.
    paint("\x1b[2J\x1b[H");
}

/// Rows and columns of the console. The terminal widget knows its grid; the
/// serial console has no size of its own, so 80x24 is the default there.
fn screen_size() -> (usize, usize) {
    match crate::terminal::platform::terminal() {
        Some(widget) => (widget.rows() as usize, widget.columns() as usize),
        None => (24, 80),
    }
}

/// Paint one frame: home, the text rows, the status row, the help row, then the
/// cursor at the editor's position.
fn draw(editor: &mut Editor, frame: &mut Vec<String>) {
    editor.render(frame);
    let mut out = String::new();
    out.push_str("\x1b[H");
    for (index, row) in frame.iter().enumerate() {
        out.push_str(row);
        out.push_str("\x1b[K");
        if index + 1 < frame.len() {
            out.push_str("\r\n");
        }
    }
    let (row, column) = editor.screen_cursor();
    out.push_str("\x1b[");
    out.push_str(&(row + 1).to_string());
    out.push(';');
    out.push_str(&(column + 1).to_string());
    out.push('H');
    paint(&out);
}

/// Write a frame to the console without adding it to the boot log. A repaint is
/// not a log line, and one frame per key would otherwise fill the ring.
fn paint(text: &str) {
    serial::emit_raw(text);
    let _ = crate::terminal::platform::flush();
}

/// Save through the VFS and report a disk that did not take the write, which
/// the VFS keeps in RAM.
fn save(editor: &mut Editor, path: &str, creds: crate::permissions::Credentials) {
    let saved = editor.save_with(|bytes| {
        vfs::write_file_as(path, bytes, creds)
            .map(|_| ())
            .map_err(|error| error.message)
    });
    if !saved {
        return;
    }
    let (ready, _, error) = store::file_status();
    if ready && error != "ok" {
        editor.set_message(&format!("saved in RAM, disk write failed: {}", error));
    }
}

/// Read one key. `None` means the byte was not a key the editor uses, for
/// example the tail of an unknown escape sequence or half of a UTF-8
/// character. Input is UTF-8 bytes; non-ASCII characters arrive as
/// [`Key::Unicode`] after the stream decoder finishes the sequence.
fn read_key(utf8: &mut crate::keymap::text::Utf8Decoder) -> Option<Key> {
    let byte = input::read_byte();
    if utf8.is_pending() || byte >= 0x80 {
        return utf8.feed(byte).map(Key::Unicode);
    }
    match byte {
        0x1B => read_escape(),
        b'\r' | b'\n' => Some(Key::Enter),
        0x7F | 0x08 => Some(Key::Backspace),
        0x09 => Some(Key::Tab),
        0x13 => Some(Key::Save),
        0x11 => Some(Key::Quit),
        0x20..=0x7E => Some(Key::Char(byte)),
        _ => None,
    }
}

/// Decode the bytes after `ESC`: the `ESC [ A` form of the PS/2 and USB
/// keyboards, and the `ESC [ 1 ~` and `ESC O H` forms a serial terminal sends.
fn read_escape() -> Option<Key> {
    let second = read_byte_wait()?;
    match second {
        b'[' => {
            let third = read_byte_wait()?;
            let key = match third {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                b'0'..=b'9' => {
                    let mut value = (third - b'0') as u32;
                    loop {
                        match read_byte_wait()? {
                            b'~' => break,
                            b';' => break,
                            digit @ b'0'..=b'9' => {
                                value = value
                                    .saturating_mul(10)
                                    .saturating_add((digit - b'0') as u32);
                            }
                            _ => return None,
                        }
                    }
                    match value {
                        1 | 7 => Key::Home,
                        4 | 8 => Key::End,
                        3 => Key::Delete,
                        5 => Key::PageUp,
                        6 => Key::PageDown,
                        _ => return None,
                    }
                }
                _ => return None,
            };
            Some(key)
        }
        b'O' => match read_byte_wait()? {
            b'H' => Some(Key::Home),
            b'F' => Some(Key::End),
            _ => None,
        },
        _ => None,
    }
}

/// One byte with a short deadline, so a lone Escape does not block the editor.
fn read_byte_wait() -> Option<u8> {
    let start = interrupts::ticks();
    loop {
        if let Some(byte) = input::try_read() {
            return Some(byte);
        }
        if interrupts::ticks().wrapping_sub(start) > ESCAPE_WAIT_TICKS {
            return None;
        }
        interrupts::idle();
    }
}
