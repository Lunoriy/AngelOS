//! ANGEL INPUT — serial first, PS/2 keyboard second, USB HID keyboard third.
//!
//! The shell has always been serial-first, which is ideal in QEMU and on
//! servers with a management UART. On a normal UEFI laptop or desktop there is
//! no serial console, so the same shell is also fed by the 8042/PS/2 keyboard
//! and, when the machine has an xHCI controller, by a USB HID boot keyboard
//! (`xhci.rs`). Both keyboards reduce their key to a set-1 make code and go
//! through the one layout table in `keymap.rs`.
//!
//! Every keyboard is polled from the shell thread; neither driver installs an
//! IRQ handler and therefore neither can race the scheduler or the timer.

use crate::keymap;
use crate::multitouch::{Gesture, Swipe};
use crate::serial;
use crate::xhci::PointerReport;
use crate::xhci_core::{AbsPointer, MouseEvent, Pointer};

const STATUS: u16 = 0x64;
const DATA: u16 = 0x60;

static mut SHIFT: bool = false;
static mut CONTROL: bool = false;
static mut ALT: bool = false;
static mut SUPER: bool = false;
static mut CAPS: bool = false;
/// Left Alt (make 0x38). Ctrl+Alt+L uses it; it is not AltGr.
static mut LEFT_ALT: bool = false;
/// Right Alt, the AltGr of the German layout (`E0 38`).
static mut ALTGR: bool = false;
/// Set while L is held, so a typematic repeat switches only once.
static mut L_DOWN: bool = false;
static mut EXTENDED: bool = false;
static mut PENDING: [u8; 6] = [0; 6];
static mut PENDING_INDEX: usize = 0;
static mut PENDING_LEN: usize = 0;
/// A byte a panel read but does not own. Returned before any device byte.
static mut UNREAD: i16 = -1;
/// Bytes read from the console while a foreground job was running. They were
/// not control characters, so they wait here for the program's next read.
const STASH_CAP: usize = 128;
static mut STASH: [(u8, bool, bool, bool, bool); STASH_CAP] =
    [(0, false, false, false, false); STASH_CAP];
static mut STASH_HEAD: usize = 0;
static mut STASH_LEN: usize = 0;
/// True when the byte returned by `try_read` came from the serial UART. The
/// desktop still delivers serial bytes to the shell when the active output has
/// no focused window; a keyboard byte stays with the visible app.
static mut FROM_SERIAL: bool = false;

pub fn from_serial() -> bool {
    // SAFETY: only the shell thread reads and writes this flag.
    unsafe { FROM_SERIAL }
}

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

/// Movement and button state of the USB mouse between two frames.
static mut POINTER: Pointer = Pointer::new();
/// Presses already reported, so a held button is one click and not one per
/// report.
static mut CLICKS: u32 = 0;
/// Last right-button state of the polled pointer, for one context click.
static mut RIGHT_DOWN: bool = false;

/// The one pointer state. Only the shell thread touches it.
fn pointer() -> &'static mut Pointer {
    // SAFETY: single writer, the shell thread, as with the keyboard state
    // above. No interrupt handler calls into this module.
    unsafe { &mut *core::ptr::addr_of_mut!(POINTER) }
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

fn pending(sequence: &[u8]) -> Option<u8> {
    if sequence.is_empty() {
        return None;
    }
    // SAFETY: only the shell thread calls the input driver.
    unsafe {
        PENDING = [0; 6];
        for (index, byte) in sequence.iter().take(6).enumerate() {
            PENDING[index] = *byte;
        }
        PENDING_INDEX = 1;
        PENDING_LEN = sequence.len().min(6);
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

fn translate(code: u8, browser: bool) -> Option<u8> {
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
            if make == 0x5B || make == 0x5C {
                SUPER = !released;
                return None;
            }
            if make == 0x38 {
                ALTGR = !released;
                ALT = false;
                return None;
            }
            if released {
                return None;
            }
            if SUPER {
                if !released {
                    match make {
                        0x49 => {
                            if SHIFT { crate::gfx::desktop::cycle_output(false); }
                            else { crate::gfx::desktop::workspace_step(false); }
                            return None;
                        }
                        0x51 => {
                            if SHIFT { crate::gfx::desktop::cycle_output(true); }
                            else { crate::gfx::desktop::workspace_step(true); }
                            return None;
                        }
                        _ => {}
                    }
                }
                let direction = match make {
                    0x4B => Some(crate::gfx::wm::Direction::Left),
                    0x4D => Some(crate::gfx::wm::Direction::Right),
                    0x48 => Some(crate::gfx::wm::Direction::Up),
                    0x50 => Some(crate::gfx::wm::Direction::Down),
                    _ => None,
                };
                if let Some(direction) = direction {
                    crate::gfx::desktop::arrow(direction, CONTROL, SHIFT);
                    return None;
                }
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
        if make == 0x38 {
            LEFT_ALT = !released;
            ALT = LEFT_ALT;
            return None;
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
            0x38 => {
                ALT = !released;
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
        if make == 0x26 {
            if released {
                L_DOWN = false;
            } else {
                let was_down = L_DOWN;
                L_DOWN = true;
                if !was_down
                    && keymap::is_switch_combo(make, CONTROL, LEFT_ALT, ALTGR)
                {
                    keymap::toggle_and_save();
                    return None;
                }
            }
        }
        if released {
            return None;
        }
        if SUPER {
            match make {
                0x02..=0x0A => {
                    crate::gfx::desktop::workspace(make - 0x01, SHIFT);
                    return None;
                }
                0x10 => { crate::gfx::desktop::close_focused(); return None; }
                0x12 => { crate::gfx::desktop::open_files(); return None; }
                0x1F => { crate::gfx::desktop::toggle_axis(); return None; }
                0x2F => { crate::gfx::desktop::toggle_float(); return None; }
                _ => {}
            }
        }
        // Window-layer keys. The layer is told about the event here, from the
        // keyboard driver that owns the scancodes; it never polls the keyboard
        // itself. A consumed chord is not passed on to the console reader.
        if browser && CONTROL && make == 0x0F {
            return Some(b'\t');
        }
        if ALT && !browser {
            match make {
                0x0F => {
                    if !crate::gfx::desktop::alt_tab(SHIFT) {
                        crate::gfx::platform::window_alt_tab(SHIFT);
                    }
                    return None;
                }
                0x3E => {
                    if !crate::gfx::desktop::close_focused() {
                        crate::gfx::platform::window_close_active();
                    }
                    return None;
                }
                0x02 | 0x03 | 0x04 => {
                    crate::gfx::platform::open_demo_window((make - 0x02) as u32 + 1);
                    return None;
                }
                _ => {}
            }
        }
        if let Some(sequence) = keymap::sequence_for_make(make) {
            return pending(sequence);
        }
        let mods = keymap::Mods {
            shift: SHIFT,
            caps: CAPS,
            control: CONTROL,
            altgr: ALTGR,
        };
        let mut encoded = [0u8; 4];
        let count = keymap::encode_key(keymap::current(), make, mods, &mut encoded);
        match count {
            0 => None,
            1 => Some(encoded[0]),
            _ => pending(&encoded[..count]),
        }
    }
}

fn poll_keyboard(browser: bool) -> Option<u8> {
    // A controller can deliver a make and a release byte back to back; consume
    // both without blocking so the shell never loses the printable key.
    for _ in 0..8 {
        let code = poll_scancode()?;
        if let Some(byte) = translate(code, browser) {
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
    read_event(false).map(|e| e.0)
}

fn stash_event(byte: u8, shift: bool, ctrl: bool, alt: bool, serial: bool) {
    // SAFETY: only the boot/shell thread calls the input driver.
    unsafe {
        if STASH_LEN < STASH_CAP {
            let tail = (STASH_HEAD + STASH_LEN) % STASH_CAP;
            STASH[tail] = (byte, shift, ctrl, alt, serial);
            STASH_LEN += 1;
        }
    }
}

fn pop_stashed_event() -> Option<(u8, bool, bool, bool, bool)> {
    // SAFETY: only the boot/shell thread calls the input driver.
    unsafe {
        if STASH_LEN == 0 {
            return None;
        }
        let entry = STASH[STASH_HEAD];
        STASH_HEAD = (STASH_HEAD + 1) % STASH_CAP;
        STASH_LEN -= 1;
        Some(entry)
    }
}

/// One unfiltered console event from any source.
fn read_raw_event(browser: bool) -> Option<(u8, bool, bool, bool)> {
    crate::browser::worker::reap_detached();
    // SAFETY: only the shell thread writes this flag.
    unsafe { FROM_SERIAL = false; }
    // SAFETY: the input thread owns the PS/2 decoder and pending bytes.
    let ps2 = |byte| unsafe { (byte, SHIFT, CONTROL, LEFT_ALT) };
    if let Some(byte) = pop_unread() {
        return Some((byte, false, false, false));
    }
    if let Some(byte) = pop_pending() {
        return Some(ps2(byte));
    }
    if let Some(byte) = serial::try_read() {
        // SAFETY: only the shell thread writes this flag.
        unsafe { FROM_SERIAL = true; }
        return Some((byte, false, false, false));
    }
    crate::net::background_tick();
    if crate::xhci::keyboard_live() {
        crate::xhci::try_event().or_else(|| poll_keyboard(browser).map(ps2))
    } else {
        poll_keyboard(browser).map(ps2).or_else(crate::xhci::try_event)
    }
}

/// Non-blocking read. Terminal control characters go to the foreground process
/// group as signals and are not returned.
pub fn read_event(browser: bool) -> Option<(u8, bool, bool, bool)> {
    if let Some((byte, shift, ctrl, alt, serial)) = pop_stashed_event() {
        // SAFETY: only the shell thread writes this flag.
        unsafe { FROM_SERIAL = serial; }
        return Some((byte, shift, ctrl, alt));
    }
    let (byte, shift, ctrl, alt) = read_raw_event(browser)?;
    match crate::jobctl::filter_byte(byte) {
        Some(byte) => Some((byte, shift, ctrl, alt)),
        None => None,
    }
}

/// Called by the shell while it waits for a foreground job. Control characters
/// become signals for the foreground group; ordinary bytes are kept for the
/// program's next read so no typed input is lost.
pub fn pump_terminal() {
    loop {
        let Some((byte, shift, ctrl, alt)) = read_raw_event(false) else {
            return;
        };
        // SAFETY: only the shell thread writes this flag.
        let serial = unsafe { FROM_SERIAL };
        match crate::jobctl::filter_byte(byte) {
            Some(byte) => stash_event(byte, shift, ctrl, alt, serial),
            None => return,
        }
    }
}

/// Blocking read used by the shell. `hlt` keeps the machine idle between polls;
/// the timer interrupt wakes it even when no keyboard IRQ is installed.
///
/// The pointer is polled in this loop because this is where the shell waits
/// between keys. A mouse that moves on its own therefore needs no key press: the
/// move is composed and presented before the machine goes back to sleep.
pub fn read_byte() -> u8 {
    read_byte_with_idle(|| {})
}

pub(crate) fn read_byte_with_idle(mut idle_work: impl FnMut()) -> u8 {
    loop {
        crate::wallpaper::runtime::poll();
        pump_pointer();
        crate::gfx::desktop::poll_outputs();
        crate::gfx::desktop::tick();
        if crate::gfx::desktop::logout_pending() { return 0x03; }
        idle_work();
        if let Some(byte) = try_read() {
            if let Some(owner_byte) = crate::gfx::desktop::route_key(byte) {
                return owner_byte;
            }
        }
        crate::interrupts::idle();
    }
}

/// True when the 8042 reports a keyboard controller. This is diagnostic only.
pub fn keyboard_present() -> bool {
    status() != 0xFF
}

/// One mouse report, in arrival order. `None` when the mouse has sent nothing.
pub fn try_mouse() -> Option<MouseEvent> {
    crate::xhci::try_mouse()
}

/// State of the three-finger horizontal swipe tracker and the geometry it was
/// last armed with. Only the shell thread touches it.
static mut GESTURE: Gesture = Gesture::new();
static mut TOUCH_ARMED: bool = false;
static mut TOUCH_KEY: (i32, i32, i32, i32, i32, i32) = (0, 0, 0, 0, 0, 0);
/// Last left-button state of an absolute pointer, for one click per press.
static mut ABS_BUTTONS: u8 = 0;

fn handle_absolute(abs: AbsPointer) {
    let Some((width, height)) = crate::gfx::platform::screen_bounds() else {
        return;
    };
    let map = |value: i32, min: i32, max: i32, extent: i32| -> i32 {
        if max <= min || extent <= 1 {
            return 0;
        }
        let clamped = value.clamp(min, max) as i64 - min as i64;
        ((clamped * (extent as i64 - 1)) / (max as i64 - min as i64)) as i32
    };
    let x = map(abs.x, abs.x_min, abs.x_max, width);
    let y = map(abs.y, abs.y_min, abs.y_max, height);
    let _ = crate::gfx::platform::place_cursor(x, y);
    let buttons = abs.buttons & 0x07;
    // SAFETY: only the shell thread reads and writes this button state.
    let previous = unsafe { ABS_BUTTONS };
    unsafe { ABS_BUTTONS = buttons; }
    if buttons & MOUSE_LEFT != 0 && previous & MOUSE_LEFT == 0 {
        let (cx, cy) = crate::gfx::platform::cursor().unwrap_or((x, y));
        if !crate::gfx::desktop::pointer_click(cx, cy) {
            crate::gfx::platform::window_pointer_click(cx, cy);
        }
        crate::kprintln!(
            "[mouse] click      buttons 0x{:02x} at {},{} | absolute pointer",
            buttons, cx, cy
        );
    }
    if buttons & MOUSE_RIGHT != 0 && previous & MOUSE_RIGHT == 0 {
        let (cx, cy) = crate::gfx::platform::cursor().unwrap_or((x, y));
        crate::gfx::desktop::context_click(cx, cy);
        crate::kprintln!(
            "[mouse] context    buttons 0x{:02x} at {},{} | absolute pointer",
            buttons, cx, cy
        );
    }
}

/// Pair the attached digitizer's declared geometry with the gesture tracker.
/// The tracker arms only for a multi-touch descriptor and is detached on
/// unplug or a geometry change, cancelling any gesture in progress.
fn pump_touch() {
    let now = crate::interrupts::ticks();
    let geometry = crate::xhci::touch_geometry();
    let screen = crate::gfx::platform::screen_bounds().unwrap_or((1280, 800));
    // SAFETY: only the shell thread touches the gesture state.
    let gesture = unsafe { &mut *core::ptr::addr_of_mut!(GESTURE) };
    match geometry {
        Some(shape) => {
            let key = (shape.x_min, shape.x_max, shape.y_min, shape.y_max, screen.0, screen.1);
            if unsafe { key != TOUCH_KEY } {
                let armed = gesture.attach_geometry(&shape, screen.0, screen.1);
                unsafe {
                    TOUCH_KEY = key;
                    TOUCH_ARMED = armed;
                }
            }
            while let Some(frame) = crate::xhci::try_touch_frame() {
                if let Some(swipe) = gesture.feed(&frame, now) {
                    let forward = swipe == Swipe::Next;
                    let _ = crate::gfx::desktop::workspace_step(forward);
                    let workspace = crate::gfx::desktop::active_workspace().unwrap_or(0);
                    crate::kprintln!(
                        "[touch] gesture    three-finger swipe {} -> workspace {}",
                        if forward { "left (next)" } else { "right (previous)" },
                        workspace
                    );
                }
            }
        }
        None => {
            if unsafe { TOUCH_ARMED } {
                gesture.detach();
                unsafe {
                    TOUCH_ARMED = false;
                    TOUCH_KEY = (0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

/// Take every mouse report that has arrived, move the cursor by their sum and
/// report a button press.
///
/// The sum goes through `Pointer`, so a burst of reports becomes one cursor move
/// and one damaged rectangle instead of one per report. The compositor clamps
/// the result to the screen, so a large delta stops at the edge.
pub fn pump_pointer() {
    let mut received = false;
    while let Some(report) = crate::xhci::try_pointer_report() {
        match report {
            PointerReport::Relative(event) => {
                pointer().feed(event);
                received = true;
            }
            PointerReport::Absolute(abs) => {
                handle_absolute(abs);
            }
        }
    }
    // The PS/2 mouse is polled here too when it exists: the window layer needs
    // clicks and movement even on a machine with no USB mouse.
    if mouse_ready() {
        while let Some(mouse) = poll_mouse() {
            pointer().feed(MouseEvent {
                buttons: mouse.buttons,
                dx: mouse.dx,
                dy: mouse.dy,
            });
            received = true;
        }
    }
    pump_touch();
    if !received {
        return;
    }
    let (dx, dy) = pointer().take_motion();
    if dx != 0 || dy != 0 {
        crate::gfx::platform::move_cursor(dx, dy);
    }
    let presses = pointer().presses();
    // SAFETY: only the shell thread reads and writes this counter.
    let reported = unsafe { CLICKS };
    if presses == reported {
        return;
    }
    unsafe {
        CLICKS = presses;
    }
    let (x, y) = crate::gfx::platform::cursor().unwrap_or((0, 0));
    if presses > reported && pointer().buttons() & MOUSE_LEFT != 0 {
        if !crate::gfx::desktop::pointer_click(x, y) {
            crate::gfx::platform::window_pointer_click(x, y);
        }
    }
    let right = pointer().buttons() & MOUSE_RIGHT != 0;
    // SAFETY: only the shell thread reads and writes this edge detector.
    let right_down = unsafe { RIGHT_DOWN };
    if right && !right_down {
        crate::gfx::desktop::context_click(x, y);
        crate::kprintln!(
            "[mouse] context    buttons 0x{:02x} at {},{} | polled pointer",
            pointer().buttons(),
            x,
            y
        );
    }
    // SAFETY: only the shell thread reads and writes this edge detector.
    unsafe { RIGHT_DOWN = right; }
    crate::kprintln!(
        "[mouse] click      buttons 0x{:02x} at {},{} | {} report(s)",
        pointer().buttons(),
        x,
        y,
        pointer().events()
    );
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
const MOUSE_RIGHT: u8 = 0x02;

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
    unsafe { serial::outb(STATUS, byte) }
    true
}

fn aux_write(byte: u8) -> bool {
    // 0xD4 routes the next data byte to the auxiliary device.
    if !controller_command(0xD4) || !wait_write() {
        return false;
    }
    // SAFETY: port 0x60 is the 8042 data register, now aimed at the mouse.
    unsafe { serial::outb(DATA, byte) }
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
