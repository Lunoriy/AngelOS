//! ANGEL TEXT — UTF-8 bytes in, Unicode code points out.
//!
//! The keyboard driver and the serial console both deliver bytes, and the
//! terminal, shell, login and editor all need characters. This module is the
//! one place that knows how to turn a stream of UTF-8 bytes into a `char`, how
//! to measure and cut a UTF-8 line without splitting a character, and how the
//! terminal's two-byte cell maps a Unicode code point to a cell slot.
//!
//! Encoding decision: the input and output streams carry UTF-8 bytes. A cell
//! still stores one byte plus attributes, so code points outside ASCII use the
//! extended slots starting at [`SLOT_FIRST`]; [`slot_for_char`] and
//! [`char_for_slot`] are the only mapping between the two.

extern crate alloc;

use alloc::string::String;

/// First cell slot used for a code point outside printable ASCII.
pub const SLOT_FIRST: u8 = 0x80;

/// Code points outside printable ASCII that the terminal can hold in a cell.
///
/// The order is the slot order: index 0 is [`SLOT_FIRST`], index 1 the next
/// slot, and so on. The first block is the German layout's letters, currency
/// and shifted punctuation; the tail covers the remaining AltGr symbols of the
/// Linux `de` layout so that no key on either layout is dropped.
pub const EXTRA_CHARS: &[char] = &[
    // 0x80..  German letters and euro.
    'ä', 'ö', 'ü', 'Ä', 'Ö', 'Ü', 'ß', '€',
    // 0x88..  Shifted digits, punctuation and accents.
    '°', '§', '²', '³', '¹', '¼', '½', '¬', '´', '¸', 'µ', '¢', '·', '…', '–',
    '«', '»', '„', '“', '”', '’', '¶',
    // 0x9E..  Remaining AltGr symbols inherited from the German XKB layout.
    'ł', 'ŧ', '←', '↓', '→', 'ø', 'þ', '¨', 'æ', 'ſ', 'ð', 'đ', 'ŋ', 'ħ', 'ʒ',
    'ĸ', '˝',
    // 0xAF..  Capital sharp S from Caps Lock on ß.
    'ẞ',
];

/// Cell slot for a character, or `None` when the character has no cell slot.
///
/// Printable ASCII keeps its own byte so existing cells and tests stay
/// unchanged. Everything else uses an extended slot. Controls are not glyphs
/// and have no slot.
pub fn slot_for_char(ch: char) -> Option<u8> {
    let code = ch as u32;
    if (0x20..=0x7E).contains(&code) {
        return Some(code as u8);
    }
    EXTRA_CHARS
        .iter()
        .position(|entry| *entry == ch)
        .map(|index| SLOT_FIRST + index as u8)
}

/// Character stored in a cell slot. The inverse of [`slot_for_char`].
pub fn char_for_slot(slot: u8) -> Option<char> {
    if (0x20..=0x7E).contains(&slot) {
        return Some(slot as char);
    }
    if slot < SLOT_FIRST {
        return None;
    }
    EXTRA_CHARS.get((slot - SLOT_FIRST) as usize).copied()
}

/// True when the slot is one of the extended Unicode slots.
pub fn is_extended_slot(slot: u8) -> bool {
    slot >= SLOT_FIRST && ((slot - SLOT_FIRST) as usize) < EXTRA_CHARS.len()
}

/// Incremental UTF-8 decoder for a byte stream.
///
/// One instance belongs to one reader (shell line, editor key reader, login
/// console, terminal widget). ASCII bytes come back immediately; a multi-byte
/// sequence is collected over several `feed` calls and returned when complete.
#[derive(Clone, Copy)]
pub struct Utf8Decoder {
    buf: [u8; 4],
    len: u8,
    expected: u8,
}

impl Utf8Decoder {
    pub const fn new() -> Utf8Decoder {
        Utf8Decoder {
            buf: [0; 4],
            len: 0,
            expected: 0,
        }
    }

    /// Drop half of an unfinished sequence.
    pub fn reset(&mut self) {
        self.len = 0;
        self.expected = 0;
    }

    /// True while a multi-byte sequence is waiting for its tail.
    pub fn is_pending(&self) -> bool {
        self.len > 0
    }

    /// Feed one stream byte. Returns a character when a sequence completes.
    ///
    /// Invalid bytes are dropped. If an ASCII byte interrupts a broken
    /// sequence it is returned as itself, so one bad byte does not eat the key
    /// the user pressed next.
    pub fn feed(&mut self, byte: u8) -> Option<char> {
        if self.len == 0 {
            if byte < 0x80 {
                return Some(byte as char);
            }
            let expected = match byte {
                0xC2..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF4 => 4,
                _ => return None,
            };
            self.buf[0] = byte;
            self.len = 1;
            self.expected = expected;
            return None;
        }
        if byte & 0xC0 != 0x80 {
            self.reset();
            return if byte < 0x80 { Some(byte as char) } else { None };
        }
        self.buf[self.len as usize] = byte;
        self.len += 1;
        if self.len < self.expected {
            return None;
        }
        let slice = &self.buf[..self.len as usize];
        let ch = core::str::from_utf8(slice)
            .ok()
            .and_then(|text| text.chars().next());
        self.reset();
        ch
    }
}

impl Default for Utf8Decoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Encode one character into `out` and return the number of bytes written.
pub fn encode_char(ch: char, out: &mut [u8; 4]) -> usize {
    ch.encode_utf8(out).len()
}

/// Append one character as UTF-8 to a byte line.
///
/// Returns the number of bytes appended, or 0 when the character does not fit
/// in `line`. Never writes half of a character.
pub fn append_char(line: &mut [u8], len: &mut usize, ch: char) -> usize {
    let mut encoded = [0u8; 4];
    let count = encode_char(ch, &mut encoded);
    if *len + count > line.len() {
        return 0;
    }
    line[*len..*len + count].copy_from_slice(&encoded[..count]);
    *len += count;
    count
}

/// Start of the last character in `bytes[..end]`.
pub fn prev_char_boundary(bytes: &[u8], end: usize) -> usize {
    let end = end.min(bytes.len());
    if end == 0 {
        return 0;
    }
    let mut start = end - 1;
    while start > 0 && (bytes[start] & 0xC0) == 0x80 {
        start -= 1;
    }
    start
}

/// Remove the last character from a UTF-8 line and return it.
pub fn pop_char(line: &mut [u8], len: &mut usize) -> Option<char> {
    let end = (*len).min(line.len());
    if end == 0 {
        *len = 0;
        return None;
    }
    let start = prev_char_boundary(&line[..end], end);
    let ch = core::str::from_utf8(&line[start..end])
        .ok()
        .and_then(|text| text.chars().next())
        .unwrap_or('\u{FFFD}');
    *len = start;
    Some(ch)
}

/// Decode a complete UTF-8 byte slice, replacing anything invalid.
pub fn decode_lossy(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut decoder = Utf8Decoder::new();
    for byte in bytes {
        if let Some(ch) = decoder.feed(*byte) {
            if !ch.is_control() || ch == '\n' || ch == '\r' || ch == '\t' {
                out.push(ch);
            }
        }
    }
    out
}
