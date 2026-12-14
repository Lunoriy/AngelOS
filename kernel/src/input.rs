//! ANGEL INPUT — serial first, PS/2 keyboard second.
//!
//! The shell has always been serial-first, which is ideal in QEMU and on
//! servers with a management UART. On a normal UEFI laptop or desktop there is
//! no serial console, so the same shell is also fed by the 8042/PS/2 keyboard.
//! The driver is polled from the shell thread; it installs no IRQ handler and
//! therefore cannot race the scheduler or the timer.

use crate::serial;

const STATUS: u16 = 0x64;
const DATA: u16 = 0x60;

static mut SHIFT: bool = false;
static mut CONTROL: bool = false;
static mut CAPS: bool = false;
static mut EXTENDED: bool = false;
static mut PENDING: [u8; 4] = [0; 4];
static mut PENDING_INDEX: usize = 0;
static mut PENDING_LEN: usize = 0;

fn status() -> u8 {
    // SAFETY: port 0x64 is the standard 8042 status register.
    unsafe { serial::inb(STATUS) }
}

fn data() -> u8 {
    // SAFETY: port 0x60 is the standard 8042 data register.
    unsafe { serial::inb(DATA) }
}

fn poll_scancode() -> Option<u8> {
    let flags = status();
    if flags & 0x01 == 0 {
        return None;
    }
    // Bit 5 marks mouse bytes; the keyboard controller shares the data port.
    if flags & 0x20 != 0 {
        return None;
    }
    Some(data())
}

fn unshifted(code: u8) -> Option<u8> {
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

fn shifted(code: u8) -> Option<u8> {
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

fn is_letter(code: u8) -> bool {
    matches!(
        code,
        0x10..=0x19 | 0x1E..=0x26 | 0x2C..=0x32
    )
}

fn control(byte: u8) -> Option<u8> {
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

fn pending(sequence: &[u8]) -> Option<u8> {
    if sequence.is_empty() {
        return None;
    }
    // SAFETY: only the shell thread calls the input driver.
    unsafe {
        PENDING = [0; 4];
        for (index, byte) in sequence.iter().take(4).enumerate() {
            PENDING[index] = *byte;
        }
        PENDING_INDEX = 1;
        PENDING_LEN = sequence.len().min(4);
    }
    Some(sequence[0])
}

fn pop_pending() -> Option<u8> {
    // SAFETY: only the shell thread calls the input driver.
    unsafe {
        if PENDING_INDEX < PENDING_LEN {
            let byte = PENDING[PENDING_INDEX];
            PENDING_INDEX += 1;
            Some(byte)
        } else {
            PENDING_LEN = 0;
            PENDING_INDEX = 0;
            None
        }
    }
}

fn translate(code: u8) -> Option<u8> {
    if code == 0xE0 {
        // SAFETY: only the shell thread calls the input driver.
        unsafe {
            EXTENDED = true;
        }
        return None;
    }
    let released = code & 0x80 != 0;
    let make = code & 0x7F;

    // SAFETY: modifier state is only touched by the shell thread.
    unsafe {
        if EXTENDED {
            EXTENDED = false;
            if released {
                return None;
            }
            return match make {
                0x48 => pending(&[0x1B, b'[', b'A']),
                0x50 => pending(&[0x1B, b'[', b'B']),
                0x4B => pending(&[0x1B, b'[', b'D']),
                0x4D => pending(&[0x1B, b'[', b'C']),
                // Page Up and Page Down reach the shell as the same escape
                // sequence a serial terminal sends, so the scrollback has one
                // handler for both keyboards.
                0x49 => pending(&[0x1B, b'[', b'5', b'~']),
                0x51 => pending(&[0x1B, b'[', b'6', b'~']),
                0x1C => Some(b'\r'),
                0x35 => Some(b'/'),
                _ => None,
            };
        }
        match make {
            0x2A | 0x36 => {
                SHIFT = !released;
                return None;
            }
            0x1D => {
                CONTROL = !released;
                return None;
            }
            0x3A => {
                if !released {
                    CAPS = !CAPS;
                }
                return None;
            }
            _ => {}
        }
        if released {
            return None;
        }
        let mut byte = if SHIFT {
            shifted(make)
        } else {
            unshifted(make)
        }?;
        if is_letter(make) && SHIFT != CAPS {
            byte = byte.to_ascii_uppercase();
        }
        if CONTROL {
            return control(byte);
        }
        Some(byte)
    }
}

fn poll_keyboard() -> Option<u8> {
    // A controller can deliver a make and a release byte back to back; consume
    // both without blocking so the shell never loses the printable key.
    for _ in 0..8 {
        let code = poll_scancode()?;
        if let Some(byte) = translate(code) {
            return Some(byte);
        }
    }
    None
}

/// Non-blocking read: UART byte first, then PS/2 keyboard.
pub fn try_read() -> Option<u8> {
    if let Some(byte) = pop_pending() {
        return Some(byte);
    }
    if let Some(byte) = serial::try_read() {
        return Some(byte);
    }
    poll_keyboard()
}

/// Blocking read used by the shell. `hlt` keeps the machine idle between polls;
/// the timer interrupt wakes it even when no keyboard IRQ is installed.
pub fn read_byte() -> u8 {
    loop {
        if let Some(byte) = try_read() {
            return byte;
        }
        crate::interrupts::idle();
    }
}

/// True when the 8042 reports a keyboard controller. This is diagnostic only.
pub fn keyboard_present() -> bool {
    status() != 0xFF
}
