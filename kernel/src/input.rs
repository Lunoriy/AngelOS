//! ANGEL INPUT — serial first, PS/2 keyboard second, USB HID keyboard third.
//!
//! The shell has always been serial-first, which is ideal in QEMU and on
//! servers with a management UART. On a normal UEFI laptop or desktop there is
//! no serial console, so the same shell is also fed by the 8042/PS/2 keyboard
//! and, when the machine has an xHCI controller, by a USB HID boot keyboard
//! (`xhci.rs`). Both keyboards reduce their key to a set-1 make code and go
//! through the one ASCII table in `keymap.rs`.
//!
//! Every keyboard is polled from the shell thread; neither driver installs an
//! IRQ handler and therefore neither can race the scheduler or the timer.

use crate::keymap;
use crate::serial;

const STATUS: u16 = 0x64;
const DATA: u16 = 0x60;

static mut SHIFT: bool = false;
static mut CONTROL: bool = false;
static mut CAPS: bool = false;
static mut EXTENDED: bool = false;
// Four bytes, because the editor keys Home, End, PageUp, PageDown and Delete
// arrive as `ESC [ 3 ~` and friends.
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
                0x47 => pending(&[0x1B, b'[', b'H']),
                0x4F => pending(&[0x1B, b'[', b'F']),
                0x49 => pending(&[0x1B, b'[', b'5', b'~']),
                0x51 => pending(&[0x1B, b'[', b'6', b'~']),
                0x53 => pending(&[0x1B, b'[', b'3', b'~']),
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
        keymap::byte_for_make(make, SHIFT, CAPS, CONTROL)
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

/// Non-blocking read: UART first, then a keyboard.
///
/// A USB keyboard only wins over PS/2 after it has actually delivered a key
/// byte (`xhci::keyboard_live`). Until then PS/2 is asked first, which keeps a
/// machine whose USB controller has no keyboard attached exactly as it was, and
/// the USB path is still polled last so the first USB key can start it.
pub fn try_read() -> Option<u8> {
    if let Some(byte) = pop_pending() {
        return Some(byte);
    }
    if let Some(byte) = serial::try_read() {
        return Some(byte);
    }
    if crate::xhci::keyboard_live() {
        if let Some(byte) = crate::xhci::try_read() {
            return Some(byte);
        }
        return poll_keyboard();
    }
    if let Some(byte) = poll_keyboard() {
        return Some(byte);
    }
    crate::xhci::try_read()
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
