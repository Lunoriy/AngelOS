//! ANGEL MASK — the line editor shared by every password prompt.
//!
//! `su`, `sudo`, `fly`, `useradd`, `passwd` and the text login prompt ask for
//! a password through this editor. Each accepted code point echoes one `*` and
//! Backspace removes the last whole character and erases one `*`, so a UTF-8
//! password behaves like an ASCII one. The real characters stay in the line
//! buffer and never reach the screen.

use crate::keymap::text;

/// One mark written for each accepted password character.
pub const MASK: &str = "*";
/// The bytes that erase one mark on the console.
pub const ERASE: &str = "\x08 \x08";

/// What the reader should do after one input byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MaskResult {
    /// Ignore the byte: an incomplete UTF-8 sequence, a control key or a full
    /// line.
    None,
    /// Write [`MASK`] for the character just accepted.
    Mask,
    /// Write [`ERASE`] for the character just removed.
    Erase,
    /// The line is complete; the caller writes the newline.
    Submit,
    /// Ctrl+C cancelled the read; the caller writes `^C\n`.
    Cancel,
}

/// A fixed-size secret line with masked echo and UTF-8 aware editing.
pub struct MaskedEditor<const N: usize> {
    line: [u8; N],
    len: usize,
    decoder: text::Utf8Decoder,
}

impl<const N: usize> MaskedEditor<N> {
    pub const fn new() -> Self {
        Self {
            line: [0; N],
            len: 0,
            decoder: text::Utf8Decoder::new(),
        }
    }

    /// Drop the line and any half-decoded UTF-8 sequence.
    pub fn clear(&mut self) {
        self.line = [0; N];
        self.len = 0;
        self.decoder.reset();
    }

    /// The bytes of the line read so far.
    pub fn line(&self) -> &[u8] {
        &self.line[..self.len]
    }

    /// The line as text, or the empty string if it is not valid UTF-8.
    pub fn text(&self) -> &str {
        core::str::from_utf8(self.line()).unwrap_or("")
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Feed one stream byte. The caller writes [`MASK`] or [`ERASE`] and
    /// handles [`MaskResult::Submit`] and [`MaskResult::Cancel`].
    pub fn handle_byte(&mut self, byte: u8) -> MaskResult {
        if self.decoder.is_pending() || byte >= 0x80 {
            if let Some(ch) = self.decoder.feed(byte) {
                if !ch.is_control() && self.push_char(ch) {
                    return MaskResult::Mask;
                }
            }
            return MaskResult::None;
        }
        match byte {
            b'\r' | b'\n' => MaskResult::Submit,
            0x7F | 0x08 => {
                if self.pop_char() {
                    MaskResult::Erase
                } else {
                    MaskResult::None
                }
            }
            0x03 => {
                self.decoder.reset();
                MaskResult::Cancel
            }
            0x20..=0x7E => {
                if self.push_char(byte as char) {
                    MaskResult::Mask
                } else {
                    MaskResult::None
                }
            }
            _ => MaskResult::None,
        }
    }

    fn push_char(&mut self, ch: char) -> bool {
        text::append_char(&mut self.line, &mut self.len, ch) > 0
    }

    fn pop_char(&mut self) -> bool {
        text::pop_char(&mut self.line, &mut self.len).is_some()
    }
}

impl<const N: usize> Default for MaskedEditor<N> {
    fn default() -> Self {
        Self::new()
    }
}
