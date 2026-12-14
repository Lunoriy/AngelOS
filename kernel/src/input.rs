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
static mut PENDING: [u8; 3] = [0; 3];
static mut PENDING_INDEX: usize = 0;
static mut PENDING_LEN: usize = 0;
/// A byte a panel read but does not own. Returned before any device byte.
static mut UNREAD: i16 = -1;

/// Give one byte back to the reader. The Files window uses this when a key it
/// does not handle closes it, so the shell still receives that key.
pub fn unread(byte: u8) {
    // SAFETY: only the boot/shell thread calls the input driver.
    unsafe {
        UNREAD = byte as i16;
    }
}

fn pop_unread() -> Option<u8> {
    // SAFETY: only the boot/shell thread calls the input driver.
    unsafe {
        if UNREAD < 0 {
            return None;
        }
        let byte = UNREAD as u8;
        UNREAD = -1;
        Some(byte)
    }
}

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
        PENDING = [0; 3];
        for (index, byte) in sequence.iter().take(3).enumerate() {
            PENDING[index] = *byte;
        }
        PENDING_INDEX = 1;
        PENDING_LEN = sequence.len().min(3);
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

/// Non-blocking read: a returned byte first, then UART, then PS/2 keyboard.
pub fn try_read() -> Option<u8> {
    if let Some(byte) = pop_unread() {
        return Some(byte);
    }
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

/// Bit 5 of the status register marks a byte from the auxiliary device, which
/// on a PC is the PS/2 mouse.
const AUX_BYTE: u8 = 0x20;

/// Movement and button state of one polled mouse packet.
#[derive(Clone, Copy)]
pub struct Mouse {
    pub dx: i32,
    /// Positive is down the screen.
    pub dy: i32,
    /// Bit 0 left, bit 1 right, bit 2 middle.
    pub buttons: u8,
}

const MOUSE_LEFT: u8 = 0x01;

impl Mouse {
    pub fn left(&self) -> bool {
        self.buttons & MOUSE_LEFT != 0
    }
}

static mut MOUSE_READY: bool = false;
static mut MOUSE_PACKET: [u8; 3] = [0; 3];
static mut MOUSE_INDEX: usize = 0;

fn wait_write() -> bool {
    for _ in 0..100_000 {
        if status() & 0x02 == 0 {
            return true;
        }
    }
    false
}

fn wait_read() -> bool {
    for _ in 0..100_000 {
        if status() & 0x01 != 0 {
            return true;
        }
    }
    false
}

fn controller_command(byte: u8) -> bool {
    if !wait_write() {
        return false;
    }
    // SAFETY: port 0x64 is the 8042 command register.
    unsafe { serial::outb(STATUS, byte) };
    true
}

fn aux_write(byte: u8) -> bool {
    // 0xD4 routes the next data byte to the auxiliary device.
    if !controller_command(0xD4) || !wait_write() {
        return false;
    }
    // SAFETY: port 0x60 is the 8042 data register, now aimed at the mouse.
    unsafe { serial::outb(DATA, byte) };
    true
}

fn aux_ack() -> bool {
    if !wait_read() {
        return false;
    }
    // SAFETY: the controller signalled a byte in the data register.
    unsafe { serial::inb(DATA) == 0xFA }
}

/// Bring the auxiliary PS/2 port up and start data reporting. A machine with no
/// controller or no mouse returns false, and the panel then stays keyboard-only.
/// Nothing here installs an interrupt: packets are polled, like the keyboard.
pub fn init_mouse() -> bool {
    if status() == 0xFF {
        return false;
    }
    // Drop a byte firmware may have left behind.
    while status() & 0x01 != 0 {
        // SAFETY: draining the data register.
        unsafe { serial::inb(DATA) };
    }
    // 0xA8 enables the auxiliary port, 0xF6 resets the device to defaults and
    // 0xF4 turns data reporting on.
    if !controller_command(0xA8) {
        return false;
    }
    if !aux_write(0xF6) || !aux_ack() {
        return false;
    }
    if !aux_write(0xF4) || !aux_ack() {
        return false;
    }
    // SAFETY: only the boot/shell thread drives the mouse.
    unsafe {
        MOUSE_READY = true;
        MOUSE_INDEX = 0;
    }
    true
}

pub fn mouse_ready() -> bool {
    // SAFETY: written once by `init_mouse` on the boot/shell thread.
    unsafe { MOUSE_READY }
}

/// Read the mouse packets that arrived since the last call. Movement is summed;
/// the button state is the last packet's. A packet with an overflow bit is
/// dropped instead of moving the pointer to a wrong place.
pub fn poll_mouse() -> Option<Mouse> {
    if !mouse_ready() {
        return None;
    }
    let mut total = Mouse {
        dx: 0,
        dy: 0,
        buttons: 0,
    };
    let mut seen = false;
    for _ in 0..64 {
        let flags = status();
        if flags == 0xFF || flags & 0x01 == 0 || flags & AUX_BYTE == 0 {
            break;
        }
        // SAFETY: the controller signalled a byte in the data register.
        let byte = unsafe { serial::inb(DATA) };
        // SAFETY: only the boot/shell thread drives the mouse.
        unsafe {
            // The first byte of a packet always has bit 3 set; anything else is
            // a resynchronisation byte and is dropped.
            if MOUSE_INDEX == 0 && byte & 0x08 == 0 {
                continue;
            }
            MOUSE_PACKET[MOUSE_INDEX] = byte;
            MOUSE_INDEX += 1;
            if MOUSE_INDEX < 3 {
                continue;
            }
            MOUSE_INDEX = 0;
            let control = MOUSE_PACKET[0];
            if control & 0xC0 != 0 {
                continue;
            }
            let mut dx = MOUSE_PACKET[1] as i32;
            let mut dy = MOUSE_PACKET[2] as i32;
            if control & 0x10 != 0 {
                dx -= 256;
            }
            if control & 0x20 != 0 {
                dy -= 256;
            }
            total.dx += dx;
            // The device reports up as positive; the screen counts down.
            total.dy -= dy;
            total.buttons = control & 0x07;
            seen = true;
        }
    }
    if seen {
        Some(total)
    } else {
        None
    }
}
