//! PS/2 mouse — 8042 auxiliary port, three-byte packets, IRQ12.
//!
//! This is the device that makes the cursor move on hardware without a USB
//! stack: the controller's auxiliary port, standard 3-byte packets with sign and
//! overflow bits, and the IntelliMouse extension when the mouse answers the
//! sample-rate handshake (4-byte packets, wheel in the fourth byte).
//!
//! The packet decode lives in `angel-input` and is host-tested, including
//! negative deltas and both overflow bits. This file owns the port protocol:
//! `0xD4` prefixes every auxiliary byte, and each command is acknowledged with
//! `0xFA` before the next one starts.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use angel_input::{button_transitions, Event, Mouse, MouseDecoder};

use crate::input::keyboard;
use crate::{input, serial};

pub const IRQ: u8 = 12;

const ACK: u8 = 0xFA;
const ENABLE_AUX: u8 = 0xA8;
const WRITE_AUX: u8 = 0xD4;
const SET_DEFAULTS: u8 = 0xF6;
const SET_SAMPLE_RATE: u8 = 0xF3;
const GET_ID: u8 = 0xF2;
const ENABLE_REPORTING: u8 = 0xE8;

static READY: AtomicBool = AtomicBool::new(false);
static PACKET_LEN: AtomicU8 = AtomicU8::new(0);
static BUTTONS: AtomicU8 = AtomicU8::new(0);

struct DecoderCell(UnsafeCell<MouseDecoder>);

// SAFETY: the decoder is touched only from `handle_byte`, which runs either in
// the IRQ12 handler (interrupts disabled) or in the polled fallback path of the
// same console thread. The two never run at the same time.
unsafe impl Sync for DecoderCell {}

static DECODER: DecoderCell = DecoderCell(UnsafeCell::new(MouseDecoder::new(3)));

fn decoder() -> &'static mut MouseDecoder {
    // SAFETY: see the `Sync` note above; there is one user at a time.
    unsafe { &mut *DECODER.0.get() }
}

fn status() -> u8 {
    // SAFETY: port 0x64 is the 8042 status register and ring 0 owns it.
    unsafe { serial::inb(input::STATUS) }
}

fn read_data() -> u8 {
    // SAFETY: port 0x60 is the 8042 data register; the caller saw the output
    // buffer full.
    unsafe { serial::inb(input::DATA) }
}

/// Send one byte to the auxiliary device. The `0xD4` prefix tells the
/// controller that the next data byte is meant for the mouse, not the keyboard.
fn aux_write(byte: u8) -> bool {
    keyboard::write_command(WRITE_AUX) && keyboard::write_data(byte)
}

/// Send a command and wait for its acknowledge.
fn aux_command(command: u8) -> Result<u8, &'static str> {
    if !aux_write(command) {
        return Err("mouse: command port timed out");
    }
    match keyboard::read_byte() {
        Some(ACK) => Ok(ACK),
        Some(0xFE) => Err("mouse: command resent"),
        Some(_) => Err("mouse: unexpected reply"),
        None => Err("mouse: no acknowledge"),
    }
}

/// Enable the auxiliary port, detect the packet format and start reporting.
///
/// Returns the packet length: 4 for a wheel mouse, 3 for a standard one.
pub fn init() -> Result<usize, &'static str> {
    keyboard::flush();
    if !keyboard::write_command(ENABLE_AUX) {
        return Err("mouse: enable aux timed out");
    }
    if !keyboard::write_command(0x20) {
        return Err("mouse: read config timed out");
    }
    let Some(mut config) = keyboard::read_byte() else {
        return Err("mouse: config byte missing");
    };
    config |= 0x02; // IRQ12 enabled
    config &= !0x20; // auxiliary clock enabled
    if !keyboard::write_command(0x60) || !keyboard::write_data(config) {
        return Err("mouse: write config failed");
    }
    keyboard::flush();

    aux_command(SET_DEFAULTS)?;
    // The IntelliMouse sample-rate handshake: 200, 100, 80 then read the id.
    for rate in [200u8, 100, 80] {
        aux_command(SET_SAMPLE_RATE)?;
        if !aux_write(rate) {
            return Err("mouse: sample rate timed out");
        }
        if keyboard::read_byte() != Some(ACK) {
            return Err("mouse: sample rate not acknowledged");
        }
    }
    aux_command(GET_ID)?;
    let id = keyboard::read_byte().unwrap_or(0);
    let packet_len = match id {
        3 | 4 => 4,
        _ => 3,
    };
    *decoder() = MouseDecoder::new(packet_len);
    PACKET_LEN.store(packet_len as u8, Ordering::Release);

    aux_command(ENABLE_REPORTING)?;
    // The acknowledge is the last byte of the bring-up; anything after it is a
    // report and belongs to `handle_byte`.
    keyboard::flush();
    READY.store(true, Ordering::Release);
    Ok(packet_len)
}

/// Decode one auxiliary byte into mouse events.
///
/// A packet that repeats the previous position and button state is dropped: an
/// idle mouse would otherwise fill the queue and push keystrokes out of it. A
/// button change produces the absolute report (so the cursor mask stays right)
/// and one explicit transition per button, which is what a click handler wants.
pub fn handle_byte(byte: u8) {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let Some(packet) = decoder().feed(byte) else {
        return;
    };
    let previous = BUTTONS.swap(packet.buttons, Ordering::Relaxed);
    let changed = previous != packet.buttons;
    if packet.dx == 0 && packet.dy == 0 && packet.wheel == 0 && !changed {
        return;
    }
    input::push(Event::Mouse(Mouse {
        dx: packet.dx,
        dy: packet.dy,
        buttons: packet.buttons,
        wheel: packet.wheel,
    }));
    for transition in button_transitions(previous, packet.buttons).into_iter().flatten() {
        input::push(Event::Button(transition));
    }
}

/// IRQ12 handler. Both PS/2 handlers drain the one shared data port.
pub fn irq_handler() {
    input::drain_controller();
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn packet_len() -> usize {
    PACKET_LEN.load(Ordering::Acquire) as usize
}
