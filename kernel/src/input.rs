//! ANGEL INPUT — one event queue fed by the PS/2 keyboard and the PS/2 mouse.
//!
//! Before M7c the shell polled the 8042 controller itself and translated
//! scancodes in this module. Now the drivers own the hardware: IRQ1 and IRQ12
//! read the data port, turn bytes into [`Event`] values and push them into one
//! bounded queue. The shell pops bytes from that queue, exactly as it popped
//! bytes from the UART before, and the compositor can pop the mouse events that
//! used to be unreachable.
//!
//! Rules for the interrupt path:
//!
//! * no allocation, no logging, no lock that a thread can hold,
//! * the queue never blocks: a full queue drops the oldest event and counts it,
//! * only the event consumer (shell, compositor) pops.
//!
//! The pure parts — scancode translation, the mouse packet decode, the event
//! encoding and the overflow rule — live in the `angel-input` library so they
//! run under host tests. This module only connects them to ports and IRQs.

pub mod keyboard;
pub mod mouse;
pub mod usb;

use core::sync::atomic::{AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering};

use angel_input::{
    button_transitions, escape_sequence, Button, Event, EventQueue, Key, Mouse, QUEUE_CAPACITY,
};

use crate::{interrupts, serial, splash};

pub const STATUS: u16 = 0x64;
pub const DATA: u16 = 0x60;
pub const OUTPUT_FULL: u8 = 0x01;
pub const INPUT_FULL: u8 = 0x02;
pub const AUX_DATA: u8 = 0x20;

/// Number of recent events kept for the `input` command.
const HISTORY_LEN: usize = 8;

static QUEUE: EventQueue<QUEUE_CAPACITY> = EventQueue::new();
static EVENTS: AtomicU64 = AtomicU64::new(0);
static KEYS: AtomicU64 = AtomicU64::new(0);
static REPORTS: AtomicU64 = AtomicU64::new(0);
static HISTORY: [AtomicU64; HISTORY_LEN] = [const { AtomicU64::new(0) }; HISTORY_LEN];
static HISTORY_WRITE: AtomicUsize = AtomicUsize::new(0);
static KEYBOARD_IRQ: AtomicU8 = AtomicU8::new(0);
static MOUSE_IRQ: AtomicU8 = AtomicU8::new(0);
static CONTROLLER: AtomicU8 = AtomicU8::new(0);
static MOUSE_PACKET_LEN: AtomicU8 = AtomicU8::new(0);
static CURSOR_X: AtomicI32 = AtomicI32::new(0);
static CURSOR_Y: AtomicI32 = AtomicI32::new(0);
static CURSOR_BUTTONS: AtomicU8 = AtomicU8::new(0);
static SCREEN_WIDTH: AtomicI32 = AtomicI32::new(0);
static SCREEN_HEIGHT: AtomicI32 = AtomicI32::new(0);
static mut LAST_ERROR: &'static str = "ok";

/// Record the first failure of the bring-up. Written once, from `init`.
fn set_error(text: &'static str) {
    // SAFETY: only `init` writes this, before any other context reads it.
    unsafe { LAST_ERROR = text }
}

fn error_text() -> &'static str {
    // SAFETY: written once during boot; a `&'static str` copy is always valid.
    unsafe { LAST_ERROR }
}

#[derive(Clone, Copy)]
pub struct Status {
    pub controller: bool,
    /// Keyboard IRQ vector, 0 when the keyboard is polled instead.
    pub keyboard_irq: u8,
    /// Mouse IRQ vector, 0 when the mouse is polled instead.
    pub mouse_irq: u8,
    /// Packet size of the attached mouse: 0 none, 3 standard, 4 with wheel.
    pub mouse_packet_len: u8,
    pub queued: usize,
    pub events: u64,
    pub keys: u64,
    pub reports: u64,
    pub dropped: u64,
    pub error: &'static str,
}

impl Status {
    pub fn irq_driven(&self) -> bool {
        self.keyboard_irq != 0
    }
}

pub fn status() -> Status {
    Status {
        controller: CONTROLLER.load(Ordering::Relaxed) != 0,
        keyboard_irq: KEYBOARD_IRQ.load(Ordering::Relaxed),
        mouse_irq: MOUSE_IRQ.load(Ordering::Relaxed),
        mouse_packet_len: MOUSE_PACKET_LEN.load(Ordering::Relaxed),
        queued: QUEUE.len(),
        events: EVENTS.load(Ordering::Relaxed),
        keys: KEYS.load(Ordering::Relaxed),
        reports: REPORTS.load(Ordering::Relaxed),
        dropped: QUEUE.dropped(),
        error: error_text(),
    }
}

/// One cursor position in screen pixels. The compositor reads this instead of
/// tracking deltas itself; the position is clamped to the framebuffer.
#[derive(Clone, Copy)]
pub struct Cursor {
    pub x: i32,
    pub y: i32,
    pub buttons: u8,
}

pub fn cursor() -> Cursor {
    Cursor {
        x: CURSOR_X.load(Ordering::Relaxed),
        y: CURSOR_Y.load(Ordering::Relaxed),
        buttons: CURSOR_BUTTONS.load(Ordering::Relaxed),
    }
}

fn clamp(value: i32, max: i32) -> i32 {
    if max <= 0 {
        return value.max(0);
    }
    value.clamp(0, max - 1)
}

fn move_cursor(dx: i16, dy: i16, buttons: u8) {
    let width = SCREEN_WIDTH.load(Ordering::Relaxed);
    let height = SCREEN_HEIGHT.load(Ordering::Relaxed);
    let x = CURSOR_X.load(Ordering::Relaxed) + dx as i32;
    let y = CURSOR_Y.load(Ordering::Relaxed) + dy as i32;
    CURSOR_X.store(clamp(x, width), Ordering::Relaxed);
    CURSOR_Y.store(clamp(y, height), Ordering::Relaxed);
    CURSOR_BUTTONS.store(buttons, Ordering::Relaxed);
}

/// Push one event. Called from the interrupt handlers only.
pub fn push(event: Event) {
    match event {
        Event::Key(_) => {
            KEYS.fetch_add(1, Ordering::Relaxed);
        }
        Event::Mouse(mouse) => {
            REPORTS.fetch_add(1, Ordering::Relaxed);
            move_cursor(mouse.dx, mouse.dy, mouse.buttons);
        }
        Event::Button(_) => {
            REPORTS.fetch_add(1, Ordering::Relaxed);
        }
    }
    EVENTS.fetch_add(1, Ordering::Relaxed);
    let index = HISTORY_WRITE.fetch_add(1, Ordering::Relaxed) % HISTORY_LEN;
    HISTORY[index].store(event.encode(), Ordering::Relaxed);
    QUEUE.push(event);
}

pub fn next_event() -> Option<Event> {
    QUEUE.pop()
}

/// Drain the 8042 data port and route each byte to the driver that owns it.
///
/// Both IRQ handlers call this: the controller has one data port, and the
/// status bit 5 says whether the byte came from the keyboard or the auxiliary
/// (mouse) device. The loop is bounded so a stuck controller cannot hang an
/// interrupt handler.
pub fn drain_controller() {
    for _ in 0..32 {
        // SAFETY: port 0x64 is the 8042 status register and ring 0 owns it.
        let status = unsafe { serial::inb(STATUS) };
        if status & OUTPUT_FULL == 0 {
            break;
        }
        // SAFETY: port 0x60 holds one byte, valid because the output buffer is
        // full; reading it acknowledges the byte to the controller.
        let byte = unsafe { serial::inb(DATA) };
        if status & AUX_DATA != 0 {
            mouse::handle_byte(byte);
        } else {
            keyboard::handle_byte(byte);
        }
    }
}

/// Bring up both PS/2 devices and route IRQ1/IRQ12 through the IOAPIC.
///
/// A missing controller, a failed route or a device that does not answer is
/// reported, not fatal: the shell falls back to polling the 8042, which is what
/// it did before this slice.
pub fn init() -> Status {
    let screen = splash::info();
    SCREEN_WIDTH.store(screen.width as i32, Ordering::Relaxed);
    SCREEN_HEIGHT.store(screen.height as i32, Ordering::Relaxed);

    let present = keyboard::controller_present();
    CONTROLLER.store(present as u8, Ordering::Relaxed);
    if !present {
        set_error("no 8042 controller");
        return status();
    }

    let flags = interrupts::irq_save();
    if let Err(error) = keyboard::init() {
        set_error(error);
    }
    match mouse::init() {
        Ok(packet_len) => MOUSE_PACKET_LEN.store(packet_len as u8, Ordering::Relaxed),
        Err(error) => {
            if error_text() == "ok" {
                set_error(error);
            }
        }
    }
    interrupts::irq_restore(flags);

    if MOUSE_PACKET_LEN.load(Ordering::Relaxed) == 0 {
        set_error("mouse did not answer");
    }

    // The PS/2 lines stay on the legacy 8259: IRQ1 arrives on vector 0x21 and
    // IRQ12 on 0x2C, the same ExtINT delivery the PIT fallback already uses.
    // Routing them through the IOAPIC would take two vectors out of the device
    // window that the PCI devices and the `irq` diagnostics expect.
    interrupts::unmask_ps2_irqs();
    KEYBOARD_IRQ.store(interrupts::PS2_KEYBOARD_VECTOR, Ordering::Release);
    MOUSE_IRQ.store(interrupts::PS2_MOUSE_VECTOR, Ordering::Release);

    status()
}

/// Read one byte for a terminal consumer: pending escape bytes first, then the
/// UART, then the event queue and finally the polled controller when no keyboard
/// IRQ is installed.
pub fn try_read() -> Option<u8> {
    if let Some(byte) = pop_pending() {
        return Some(byte);
    }
    if let Some(byte) = serial::try_read() {
        return Some(byte);
    }
    let byte = queued_byte();
    if byte.is_some() {
        return byte;
    }
    if KEYBOARD_IRQ.load(Ordering::Relaxed) == 0 {
        // No route: poll the controller the way the shell used to. This is the
        // fallback for a machine where the IOAPIC route was refused.
        for _ in 0..8 {
            // SAFETY: port 0x64 status read, ring-0 port I/O.
            let status = unsafe { serial::inb(STATUS) };
            if status & OUTPUT_FULL == 0 {
                break;
            }
            if status & AUX_DATA != 0 {
                // SAFETY: aux data is not text; discard it so the keyboard
                // byte behind it is reachable.
                unsafe { serial::inb(DATA) };
                continue;
            }
            // SAFETY: see above, the byte belongs to the keyboard.
            let byte = unsafe { serial::inb(DATA) };
            keyboard::handle_byte(byte);
        }
        return queued_byte();
    }
    None
}

/// Blocking read used by the shell. `hlt` keeps the machine idle between
/// polls; a keyboard IRQ or the timer wakes it.
pub fn read_byte() -> u8 {
    loop {
        if let Some(byte) = try_read() {
            return byte;
        }
        interrupts::idle();
    }
}

const PENDING_LEN: usize = 8;

struct Pending {
    bytes: [u8; PENDING_LEN],
    index: usize,
    len: usize,
}

// SAFETY: the pending buffer belongs to the single console consumer (the shell
// thread). Interrupt handlers never touch it.
unsafe impl Sync for Pending {}

static mut PENDING: Pending = Pending {
    bytes: [0; PENDING_LEN],
    index: 0,
    len: 0,
};

fn pending_push(bytes: &[u8]) {
    // SAFETY: only the console consumer calls this; it owns the buffer.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(PENDING);
        slot.len = bytes.len().min(PENDING_LEN);
        slot.index = 1;
        slot.bytes = [0; PENDING_LEN];
        slot.bytes[..slot.len].copy_from_slice(&bytes[..slot.len]);
    }
}

fn pop_pending() -> Option<u8> {
    // SAFETY: see `pending_push`.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(PENDING);
        if slot.index < slot.len {
            let byte = slot.bytes[slot.index];
            slot.index += 1;
            Some(byte)
        } else {
            None
        }
    }
}

/// Turn queued key events into terminal bytes. Releases, modifiers and keys
/// without a terminal meaning are skipped here, but they stay in the queue for
/// other consumers.
fn queued_byte() -> Option<u8> {
    loop {
        match QUEUE.pop()? {
            Event::Key(key) => {
                if !key.pressed {
                    continue;
                }
                if let Some(byte) = key.character {
                    return Some(byte);
                }
                if let Some(sequence) = escape_sequence(key.scancode) {
                    pending_push(sequence);
                    if let Some(byte) = pop_pending() {
                        return Some(byte);
                    }
                }
            }
            // Mouse and button events are not text; they stay queued for the
            // compositor, which pops them with `next_event`.
            Event::Mouse(_) | Event::Button(_) => continue,
        }
    }
}

/// Write one event into `out` and return the used length. No allocation: the
/// caller provides the buffer, so the shell can print a history without the
/// heap. Text is truncated rather than panicking.
pub fn describe(event: Event, out: &mut [u8]) -> usize {
    struct Writer<'a> {
        buffer: &'a mut [u8],
        len: usize,
    }

    impl core::fmt::Write for Writer<'_> {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            for byte in text.bytes() {
                if self.len < self.buffer.len() {
                    self.buffer[self.len] = byte;
                    self.len += 1;
                }
            }
            Ok(())
        }
    }

    let mut writer = Writer { buffer: out, len: 0 };
    let _ = match event {
        Event::Key(key) => match key.character {
            Some(byte) if (0x20..=0x7E).contains(&byte) => core::fmt::write(
                &mut writer,
                format_args!(
                    "key scancode={:#06x} {} char='{}'",
                    key.scancode,
                    if key.pressed { "down" } else { "up  " },
                    byte as char
                ),
            ),
            Some(byte) => core::fmt::write(
                &mut writer,
                format_args!(
                    "key scancode={:#06x} {} char={:#04x}",
                    key.scancode,
                    if key.pressed { "down" } else { "up  " },
                    byte
                ),
            ),
            None => core::fmt::write(
                &mut writer,
                format_args!(
                    "key scancode={:#06x} {}",
                    key.scancode,
                    if key.pressed { "down" } else { "up  " }
                ),
            ),
        },
        Event::Mouse(mouse) => core::fmt::write(
            &mut writer,
            format_args!(
                "mouse dx={} dy={} buttons={:#04x} wheel={}",
                mouse.dx, mouse.dy, mouse.buttons, mouse.wheel
            ),
        ),
        Event::Button(button) => core::fmt::write(
            &mut writer,
            format_args!(
                "button {:#04x} {}",
                button.button,
                if button.pressed { "down" } else { "up" }
            ),
        ),
    };
    writer.len
}

/// Recent events, oldest first. Written by `push`, read by the shell.
pub fn history() -> impl Iterator<Item = Event> {
    let written = HISTORY_WRITE.load(Ordering::Relaxed).min(HISTORY_LEN);
    let next = HISTORY_WRITE.load(Ordering::Relaxed) % HISTORY_LEN;
    (0..written).map(move |index| {
        let slot = (next + HISTORY_LEN - written + index) % HISTORY_LEN;
        Event::decode(HISTORY[slot].load(Ordering::Relaxed))
    })
}

pub struct SelfTest {
    pub checks: usize,
    pub failures: usize,
}

impl SelfTest {
    pub fn ok(&self) -> bool {
        self.failures == 0
    }
}

/// In-kernel check of the decode path and the queue contract. The same cases
/// run as host tests in `libs/angel-input`; this one proves the code that is
/// actually linked into the kernel image behaves the same way.
pub fn self_test() -> SelfTest {
    let mut checks = 0usize;
    let mut failures = 0usize;
    let mut check = |condition: bool| {
        checks += 1;
        if !condition {
            failures += 1;
        }
    };

    let mut keyboard = angel_input::Keyboard::new();
    check(keyboard.feed(0x1E).map(|k| k.character) == Some(Some(b'a')));
    keyboard.feed(0x2A);
    check(keyboard.feed(0x1E).map(|k| k.character) == Some(Some(b'A')));
    keyboard.feed(0x2A | 0x80);
    check(keyboard.feed(0x03).map(|k| k.character) == Some(Some(b'2')));
    keyboard.feed(0x3A);
    check(keyboard.feed(0x1E).map(|k| k.character) == Some(Some(b'A')));
    keyboard.feed(0x3A);
    keyboard.feed(0xE0);
    let up = keyboard.feed(0x48);
    check(up.map(|k| k.scancode) == Some(angel_input::EXTENDED | 0x48));
    check(up.and_then(|k| escape_sequence(k.scancode)) == Some(&b"\x1b[A"[..]));
    keyboard.feed(0xE0);
    check(keyboard.feed(0x1D).map(|k| k.pressed) == Some(true));
    check(keyboard.feed(0x2E).map(|k| k.character) == Some(Some(0x03)));
    keyboard.feed(0xE0);
    keyboard.feed(0x1D | 0x80);

    // Sign bit set and a 0xFF delta: one pixel to the left.
    let mut decoder = angel_input::MouseDecoder::new(3);
    decoder.feed(0x08 | 0x10);
    decoder.feed(0xFF);
    check(
        decoder.feed(0x00)
            == Some(Mouse { dx: -1, dy: 0, buttons: 0, wheel: 0 }),
    );
    let mut decoder = angel_input::MouseDecoder::new(3);
    decoder.feed(0x08 | 0x40);
    decoder.feed(0x00);
    check(decoder.feed(0x00).is_none());
    let mut decoder = angel_input::MouseDecoder::new(4);
    decoder.feed(0x08);
    decoder.feed(0x00);
    decoder.feed(0x00);
    check(decoder.feed(0x01).map(|m| m.wheel) == Some(1));
    check(
        button_transitions(0, angel_input::BUTTON_LEFT)[0]
            == Some(Button { button: angel_input::BUTTON_LEFT, pressed: true }),
    );
    check(button_transitions(angel_input::BUTTON_LEFT, 0)[0]
        == Some(Button { button: angel_input::BUTTON_LEFT, pressed: false }));
    let button_event = Event::Button(Button { button: angel_input::BUTTON_RIGHT, pressed: true });
    check(Event::decode(button_event.encode()) == button_event);

    let cursor_before = cursor();
    move_cursor(4, -3, angel_input::BUTTON_LEFT);
    let moved = cursor();
    check(moved.x == clamp(cursor_before.x + 4, SCREEN_WIDTH.load(Ordering::Relaxed)));
    check(moved.y == clamp(cursor_before.y - 3, SCREEN_HEIGHT.load(Ordering::Relaxed)));
    check(moved.buttons == angel_input::BUTTON_LEFT);
    // Clamping: a huge delta must not leave the screen.
    move_cursor(i16::MAX, i16::MAX, 0);
    let corner = cursor();
    check(
        (SCREEN_WIDTH.load(Ordering::Relaxed) <= 0 || corner.x <= SCREEN_WIDTH.load(Ordering::Relaxed) - 1)
            && (SCREEN_HEIGHT.load(Ordering::Relaxed) <= 0
                || corner.y <= SCREEN_HEIGHT.load(Ordering::Relaxed) - 1),
    );

    let queue: EventQueue<4> = EventQueue::new();
    for index in 1..=4u16 {
        check(queue.push(Event::Key(Key {
            scancode: index,
            pressed: true,
            character: None,
        })));
    }
    check(!queue.push(Event::Mouse(Mouse { dx: 1, dy: 1, buttons: 0, wheel: 0 })));
    check(queue.dropped() == 1);
    check(queue.len() == 4);
    // The oldest event (scancode 1) was the one dropped.
    check(matches!(queue.pop(), Some(Event::Key(Key { scancode: 2, .. }))));

    let event = Event::Mouse(Mouse { dx: -300, dy: 129, buttons: 0x05, wheel: -2 });
    check(Event::decode(event.encode()) == event);

    SelfTest { checks, failures }
}
