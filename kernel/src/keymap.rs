//! ANGEL KEYMAP — one ASCII table for every keyboard that feeds the shell.
//!
//! The PS/2 driver reads set-1 scancodes; the USB HID driver reads boot-report
//! usage codes. Both are reduced to a set-1 make code before they reach this
//! table, so there is exactly one place that knows which byte a key produces.
//! Modifier state is passed in, not stored: the callers own their own shift,
//! caps and control flags because they update them from different sources.

/// Unshifted byte for a set-1 make code. `None` for keys this table does not
/// translate (Escape, function keys, modifier codes).
pub fn unshifted(code: u8) -> Option<u8> {
    Some(match code {
        0x02 => b'1',
        0x03 => b'2',
        0x04 => b'3',
        0x05 => b'4',
        0x06 => b'5',
        0x07 => b'6',
        0x08 => b'7',
        0x09 => b'8',
        0x0A => b'9',
        0x0B => b'0',
        0x0C => b'-',
        0x0D => b'=',
        0x0E => 0x08,
        0x0F => b'\t',
        0x10 => b'q',
        0x11 => b'w',
        0x12 => b'e',
        0x13 => b'r',
        0x14 => b't',
        0x15 => b'y',
        0x16 => b'u',
        0x17 => b'i',
        0x18 => b'o',
        0x19 => b'p',
        0x1A => b'[',
        0x1B => b']',
        0x1C => b'\r',
        0x1E => b'a',
        0x1F => b's',
        0x20 => b'd',
        0x21 => b'f',
        0x22 => b'g',
        0x23 => b'h',
        0x24 => b'j',
        0x25 => b'k',
        0x26 => b'l',
        0x27 => b';',
        0x28 => b'\'',
        0x29 => b'`',
        0x2B => b'\\',
        0x2C => b'z',
        0x2D => b'x',
        0x2E => b'c',
        0x2F => b'v',
        0x30 => b'b',
        0x31 => b'n',
        0x32 => b'm',
        0x33 => b',',
        0x34 => b'.',
        0x35 => b'/',
        0x39 => b' ',
        _ => return None,
    })
}

/// Shifted byte for a set-1 make code. Keys without a shifted form fall back
/// to the unshifted table, which is what a real keyboard reports too.
pub fn shifted(code: u8) -> Option<u8> {
    Some(match code {
        0x02 => b'!',
        0x03 => b'@',
        0x04 => b'#',
        0x05 => b'$',
        0x06 => b'%',
        0x07 => b'^',
        0x08 => b'&',
        0x09 => b'*',
        0x0A => b'(',
        0x0B => b')',
        0x0C => b'_',
        0x0D => b'+',
        0x1A => b'{',
        0x1B => b'}',
        0x27 => b':',
        0x28 => b'"',
        0x29 => b'~',
        0x2B => b'|',
        0x33 => b'<',
        0x34 => b'>',
        0x35 => b'?',
        _ => return unshifted(code),
    })
}

pub fn is_letter(code: u8) -> bool {
    matches!(code, 0x10..=0x19 | 0x1E..=0x26 | 0x2C..=0x32)
}

/// Control byte for a printable byte, as the shell expects from a terminal.
pub fn control(byte: u8) -> Option<u8> {
    let upper = byte.to_ascii_uppercase();
    if upper.is_ascii_alphabetic() {
        return Some(upper - b'A' + 1);
    }
    match byte {
        b'[' => Some(0x1B),
        b'\\' => Some(0x1C),
        b']' => Some(0x1D),
        b'^' => Some(0x1E),
        b'_' => Some(0x1F),
        _ => None,
    }
}

/// Byte produced by pressing a set-1 make code with the given modifier state.
/// Caps Lock only affects letters, and Control wins over the shifted glyph,
/// which is the same order the PS/2 path has always used.
pub fn byte_for_make(make: u8, shift: bool, caps: bool, control_key: bool) -> Option<u8> {
    let mut byte = if shift {
        shifted(make)
    } else {
        unshifted(make)
    }?;
    if is_letter(make) && shift != caps {
        byte = byte.to_ascii_uppercase();
    }
    if control_key {
        return control(byte);
    }
    Some(byte)
}

/// Terminal sequence for a key that has no ASCII byte. F2, F5 and Delete use
/// the same escape sequences a serial terminal sends, so the Files window sees
/// one encoding from serial, PS/2 and USB.
pub fn sequence_for_make(make: u8) -> Option<&'static [u8]> {
    match make {
        0x3C => Some(b"\x1b[12~"),
        0x3F => Some(b"\x1b[15~"),
        0x53 => Some(b"\x1b[3~"),
        _ => None,
    }
}
