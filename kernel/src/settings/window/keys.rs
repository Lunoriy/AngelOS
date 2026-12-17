//! Keyboard: arrows, Enter and Escape.

use crate::gfx;

/// Milliseconds the arrow-sequence reader waits for the next byte.
const ESCAPE_TIMEOUT_MS: u64 = 15;

/// One key the window understands.
pub enum Key {
    Up,
    Down,
    NextPage,
    PreviousPage,
    Enter,
    Backspace,
    Byte(u8),
    Close,
    Other,
}

/// The arrow keys arrive as `ESC [ A`..`ESC [ D`, Enter as CR, Escape as a lone
/// ESC. The reader waits a moment for the two bytes after an ESC; when they do
/// not come, the ESC was pressed alone and closes the window.
pub fn read_key() -> Key {
    match crate::input::read_byte() {
        b'\r' | b'\n' => Key::Enter,
        0x08 | 0x7F => Key::Backspace,
        0x03 => Key::Close,
        0x1B => match wait_byte() {
            None => Key::Close,
            Some(b'[') => match wait_byte() {
                Some(b'A') => Key::Up,
                Some(b'B') => Key::Down,
                Some(b'C') => Key::NextPage,
                Some(b'D') => Key::PreviousPage,
                _ => Key::Other,
            },
            Some(_) => Key::Other,
        },
        byte @ 0x20..=0xFF => Key::Byte(byte),
        _ => Key::Other,
    }
}

/// Next input byte inside the escape window, or `None` when the window ends.
fn wait_byte() -> Option<u8> {
    let hz = gfx::tsc_hz();
    let budget = if hz > 0 { hz / 1000 * ESCAPE_TIMEOUT_MS } else { 0 };
    let start = gfx::now_cycles();
    let mut spins = 0u32;
    loop {
        if let Some(byte) = crate::input::try_read() {
            return Some(byte);
        }
        if hz > 0 {
            if gfx::now_cycles().saturating_sub(start) > budget {
                return None;
            }
        } else {
            spins += 1;
            if spins > 2_000_000 {
                return None;
            }
        }
        core::hint::spin_loop();
    }
}
