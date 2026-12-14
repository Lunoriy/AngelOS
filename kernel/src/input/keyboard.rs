//! PS/2 keyboard — 8042 controller, scancode set 1, IRQ1.
//!
//! The controller translates the device's native set 2 into set 1 (config bit
//! 6), which is the set this driver decodes. The decoder itself lives in the
//! `angel-input` library so the translation table, caps lock and the `0xE0`
//! prefix are covered by host tests; this file only moves bytes.
//!
//! The keyboard byte is delivered by [`crate::input::drain_controller`], which
//! both PS/2 handlers call: the controller has one data port and status bit 5
//! says whether the byte came from the keyboard or the auxiliary port.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use angel_input::{Event, Keyboard as Decoder};

use crate::{input, serial};

pub const IRQ: u8 = 1;

const ACK: u8 = 0xFA;
const TIMEOUT: usize = 100_000;

const ENABLE_KEYBOARD: u8 = 0xAE;
const READ_CONFIG: u8 = 0x20;
const WRITE_CONFIG: u8 = 0x60;

static READY: AtomicBool = AtomicBool::new(false);

struct DecoderCell(UnsafeCell<Decoder>);

// SAFETY: the decoder is touched only from `handle_byte`, which runs either in
// the IRQ1 handler (interrupts disabled) or in the polled fallback path of the
// same console thread. The two never run at the same time.
unsafe impl Sync for DecoderCell {}

static DECODER: DecoderCell = DecoderCell(UnsafeCell::new(Decoder::new()));

fn decoder() -> &'static mut Decoder {
    // SAFETY: see the `Sync` note above; there is one user at a time.
    unsafe { &mut *DECODER.0.get() }
}

fn status() -> u8 {
    // SAFETY: port 0x64 is the 8042 status register and ring 0 owns it.
    unsafe { serial::inb(input::STATUS) }
}

fn read_data() -> u8 {
    // SAFETY: port 0x60 is the 8042 data register; the caller checked that the
    // output buffer is full.
    unsafe { serial::inb(input::DATA) }
}

fn io_wait() {
    // SAFETY: port 0x80 is the diagnostic port used as a short I/O delay.
    unsafe { serial::outb(0x80, 0) }
}

fn wait_input() -> bool {
    for _ in 0..TIMEOUT {
        if status() & input::INPUT_FULL == 0 {
            return true;
        }
    }
    false
}

fn wait_output() -> bool {
    for _ in 0..TIMEOUT {
        if status() & input::OUTPUT_FULL != 0 {
            return true;
        }
        io_wait();
    }
    false
}

pub fn write_command(command: u8) -> bool {
    if !wait_input() {
        return false;
    }
    // SAFETY: controller command byte written with the input buffer empty.
    unsafe { serial::outb(input::STATUS, command) };
    true
}

pub fn write_data(byte: u8) -> bool {
    if !wait_input() {
        return false;
    }
    // SAFETY: data byte written with the input buffer empty.
    unsafe { serial::outb(input::DATA, byte) };
    true
}

pub fn read_byte() -> Option<u8> {
    if wait_output() {
        Some(read_data())
    } else {
        None
    }
}

/// Throw away bytes the firmware left in the output buffer.
pub fn flush() {
    for _ in 0..32 {
        if status() & input::OUTPUT_FULL == 0 {
            return;
        }
        read_data();
    }
}

/// True when an 8042 responds at all. A missing controller reads back 0xFF.
pub fn controller_present() -> bool {
    status() != 0xFF
}

/// Enable the keyboard interface, IRQ1 and controller translation.
pub fn init() -> Result<(), &'static str> {
    flush();
    if !write_command(ENABLE_KEYBOARD) {
        return Err("keyboard: enable command timed out");
    }
    if !write_command(READ_CONFIG) {
        return Err("keyboard: read config timed out");
    }
    let Some(mut config) = read_byte() else {
        return Err("keyboard: config byte missing");
    };
    config |= 0x01; // IRQ1 enabled
    config |= 0x40; // translate to scancode set 1
    config &= !0x10; // keyboard clock enabled
    if !write_command(WRITE_CONFIG) || !write_data(config) {
        return Err("keyboard: write config failed");
    }
    flush();

    // The device stays in its native set 2 and the controller translates to set
    // 1. Asking the device for set 1 as well would feed set-1 bytes into the
    // translation table and produce wrong characters.
    flush();
    READY.store(true, Ordering::Release);
    Ok(())
}

/// Decode one keyboard byte. Called from the IRQ drain and the polled fallback.
pub fn handle_byte(byte: u8) {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    if let Some(key) = decoder().feed(byte) {
        input::push(Event::Key(key));
    }
}

/// IRQ1 handler. The controller may have queued several bytes.
pub fn irq_handler() {
    input::drain_controller();
}

/// True when the keyboard interface answered during bring-up.
pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

/// True when the last scancode byte was an acknowledge, useful for diagnostics.
pub fn is_ack(byte: u8) -> bool {
    byte == ACK
}
