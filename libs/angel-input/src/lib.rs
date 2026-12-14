//! ANGEL INPUT — one event model, one bounded queue, no allocation.
//!
//! Every input device in the kernel (PS/2 keyboard, PS/2 mouse, and later USB
//! HID) turns hardware bytes into [`Event`] values and pushes them into one
//! [`EventQueue`]. Consumers (the shell, the console, the compositor) pop
//! events and never touch a device register.
//!
//! This crate is deliberately free of port I/O, MMIO and interrupts so the pure
//! parts can be tested on the host: the scancode-set-1 translation, the PS/2
//! mouse packet decode, the event encoding and the queue overflow rule.
//!
//! Design rules:
//!
//! * no allocation anywhere in the event path,
//! * `push` is wait-free for the single producer it is used with and never
//!   blocks an interrupt handler for longer than a few atomic operations,
//! * a full queue drops the **oldest** event and counts the drop, so the newest
//!   input always survives and the loss is observable.

#![cfg_attr(not(test), no_std)]

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// High half of a scancode that came after the `0xE0` prefix.
pub const EXTENDED: u16 = 0xE000;

/// Default queue depth. 64 events is about a second of fast typing; a larger
/// depth only hides a consumer that is not draining.
pub const QUEUE_CAPACITY: usize = 64;

pub const BUTTON_LEFT: u8 = 0x01;
pub const BUTTON_RIGHT: u8 = 0x02;
pub const BUTTON_MIDDLE: u8 = 0x04;

/// One key transition. `character` exists only on press of a key that produces
/// a byte on a US layout; modifiers, function and navigation keys carry `None`,
/// and the consumer reads `scancode` for those.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    /// Scancode set 1 make code, with [`EXTENDED`] added for `0xE0` keys.
    pub scancode: u16,
    pub pressed: bool,
    pub character: Option<u8>,
}

/// One mouse report.
///
/// `dx` and `dy` are in pixels and already in screen orientation: `dx` grows to
/// the right, `dy` grows **down**. `buttons` is the button state after this
/// report, not a delta. `wheel` counts detents, positive away from the user.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mouse {
    pub dx: i16,
    pub dy: i16,
    pub buttons: u8,
    pub wheel: i8,
}

/// One button transition. A click without movement still has to be visible to
/// the consumer, so button changes travel as their own event in addition to the
/// absolute state carried by [`Mouse`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Button {
    /// One of [`BUTTON_LEFT`], [`BUTTON_RIGHT`], [`BUTTON_MIDDLE`].
    pub button: u8,
    pub pressed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Key(Key),
    Mouse(Mouse),
    Button(Button),
}

const TAG_KEY: u64 = 0;
const TAG_MOUSE: u64 = 1;
const TAG_BUTTON: u64 = 2;

impl Event {
    /// Pack an event into one word so the ring buffer needs no `MaybeUninit`.
    pub fn encode(self) -> u64 {
        match self {
            Event::Key(key) => {
                let character = match key.character {
                    Some(byte) => byte as u64 + 1,
                    None => 0,
                };
                TAG_KEY
                    | ((key.pressed as u64) << 2)
                    | ((key.scancode as u64) << 8)
                    | (character << 24)
            }
            Event::Mouse(mouse) => {
                TAG_MOUSE
                    | ((mouse.dx as u16 as u64) << 8)
                    | ((mouse.dy as u16 as u64) << 24)
                    | ((mouse.buttons as u64) << 40)
                    | ((mouse.wheel as u8 as u64) << 48)
            }
            Event::Button(button) => {
                TAG_BUTTON
                    | ((button.pressed as u64) << 2)
                    | ((button.button as u64) << 8)
            }
        }
    }

    pub fn decode(value: u64) -> Event {
        if value & 0x3 == TAG_BUTTON {
            Event::Button(Button {
                button: (value >> 8) as u8,
                pressed: value & 0b100 != 0,
            })
        } else if value & 0x3 == TAG_MOUSE {
            Event::Mouse(Mouse {
                dx: (value >> 8) as u16 as i16,
                dy: (value >> 24) as u16 as i16,
                buttons: (value >> 40) as u8,
                wheel: (value >> 48) as u8 as i8,
            })
        } else {
            let character = (value >> 24) as u8;
            Event::Key(Key {
                scancode: (value >> 8) as u16,
                pressed: value & 0b100 != 0,
                character: if character == 0 { None } else { Some(character - 1) },
            })
        }
    }
}

/// Bounded single-consumer ring of encoded events.
///
/// The producer is a device interrupt handler. Interrupt delivery on one CPU is
/// serialized by `IF=0`, and the PS/2 lines are routed to one CPU, so there is
/// one producer at a time; the `publishing` flag still keeps a second producer
/// from corrupting a slot if a route ever moves. The consumer is the shell or
/// the console, never an interrupt handler.
pub struct EventQueue<const N: usize> {
    slots: [AtomicU64; N],
    head: AtomicUsize,
    tail: AtomicUsize,
    dropped: AtomicU64,
    publishing: AtomicBool,
}

impl<const N: usize> EventQueue<N> {
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; N],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            publishing: AtomicBool::new(false),
        }
    }

    /// Push an event. Returns `false` when the queue was full and the oldest
    /// event was discarded to make room; the drop is counted.
    pub fn push(&self, event: Event) -> bool {
        if self.publishing.swap(true, Ordering::Acquire) {
            // Another producer is mid-push. Refuse instead of corrupting a
            // slot; the caller counts this as a drop.
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let full = head.wrapping_sub(tail) >= N;
        if full {
            // Drop the oldest event: the consumer has fallen behind and the
            // freshest input is the useful one.
            self.tail.store(tail.wrapping_add(1), Ordering::Release);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        self.slots[head % N].store(event.encode(), Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        self.publishing.store(false, Ordering::Release);
        !full
    }

    /// Pop the oldest event. Only the consumer may call this.
    pub fn pop(&self) -> Option<Event> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let value = self.slots[tail % N].load(Ordering::Relaxed);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(Event::decode(value))
    }

    pub fn len(&self) -> usize {
        self.head
            .load(Ordering::Acquire)
            .wrapping_sub(self.tail.load(Ordering::Acquire))
            .min(N)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn reset(&self) {
        self.tail.store(self.head.load(Ordering::Acquire), Ordering::Release);
    }
}

impl<const N: usize> Default for EventQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Modifier and prefix state of one keyboard.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub caps_lock: bool,
    extended: bool,
}

/// Scancode-set-1 decoder for a US layout.
///
/// The controller is programmed with translation enabled, so a set-2 keyboard
/// still arrives as set 1. Break codes have bit 7 set, `0xE0` prefixes the
/// navigation block and the right-hand modifiers.
pub struct Keyboard {
    modifiers: Modifiers,
}

impl Keyboard {
    pub const fn new() -> Self {
        Self {
            modifiers: Modifiers {
                shift: false,
                control: false,
                alt: false,
                caps_lock: false,
                extended: false,
            },
        }
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    pub fn reset(&mut self) {
        self.modifiers = Modifiers::default();
    }

    /// Feed one byte from the 8042 data port.
    ///
    /// Returns `Some` for every key transition, including modifiers, so the
    /// event stream describes the keyboard completely. Returns `None` for the
    /// `0xE0` prefix, for the ignored `0xE1` (Pause) prefix and for bytes that
    /// are not key transitions.
    pub fn feed(&mut self, byte: u8) -> Option<Key> {
        if byte == 0xE0 {
            self.modifiers.extended = true;
            return None;
        }
        if byte == 0xE1 {
            // Pause/Break is a six-byte sequence that this decoder does not
            // model; dropping the prefix keeps the following bytes harmless.
            return None;
        }
        let extended = core::mem::take(&mut self.modifiers.extended);
        let pressed = byte & 0x80 == 0;
        let make = byte & 0x7F;
        let scancode = if extended {
            EXTENDED | make as u16
        } else {
            make as u16
        };

        match (extended, make) {
            (_, 0x2A) | (_, 0x36) => {
                self.modifiers.shift = pressed;
                return Some(Key { scancode, pressed, character: None });
            }
            (_, 0x1D) => {
                self.modifiers.control = pressed;
                return Some(Key { scancode, pressed, character: None });
            }
            (_, 0x38) => {
                self.modifiers.alt = pressed;
                return Some(Key { scancode, pressed, character: None });
            }
            (false, 0x3A) => {
                if pressed {
                    self.modifiers.caps_lock = !self.modifiers.caps_lock;
                }
                return Some(Key { scancode, pressed, character: None });
            }
            _ => {}
        }

        let character = if pressed {
            self.character(extended, make)
        } else {
            None
        };
        Some(Key { scancode, pressed, character })
    }

    fn character(&self, extended: bool, make: u8) -> Option<u8> {
        if extended {
            return match make {
                // Keypad Enter and keypad slash keep their printable meaning.
                0x1C => Some(b'\r'),
                0x35 => Some(b'/'),
                _ => None,
            };
        }
        let mut byte = if self.modifiers.shift {
            shifted(make)?
        } else {
            unshifted(make)?
        };
        if is_letter(make) && self.modifiers.shift != self.modifiers.caps_lock {
            byte = byte.to_ascii_uppercase();
        }
        if self.modifiers.control {
            return control(byte);
        }
        Some(byte)
    }
}

impl Default for Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

fn is_letter(make: u8) -> bool {
    matches!(make, 0x10..=0x19 | 0x1E..=0x26 | 0x2C..=0x32)
}

fn unshifted(make: u8) -> Option<u8> {
    Some(match make {
        0x01 => 0x1B, // Esc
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
        0x0E => 0x08, // Backspace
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
        0x37 => b'*',
        0x39 => b' ',
        // Keypad digits and operators. NumLock state is not tracked, so the
        // keypad always reports its digit meaning (`input.md`, limits).
        0x47 => b'7',
        0x48 => b'8',
        0x49 => b'9',
        0x4A => b'-',
        0x4B => b'4',
        0x4C => b'5',
        0x4D => b'6',
        0x4E => b'+',
        0x4F => b'1',
        0x50 => b'2',
        0x51 => b'3',
        0x52 => b'0',
        0x53 => b'.',
        0x56 => b'<',
        _ => return None,
    })
}

fn shifted(make: u8) -> Option<u8> {
    Some(match make {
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
        _ => return unshifted(make),
    })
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
        b'@' => Some(0x00),
        _ => None,
    }
}

/// Terminal byte sequence for a navigation key, so a line editor does not need
/// to know scancodes. `None` for keys without a terminal representation.
pub fn escape_sequence(scancode: u16) -> Option<&'static [u8]> {
    Some(match scancode {
        s if s == EXTENDED | 0x48 => b"\x1b[A", // up
        s if s == EXTENDED | 0x50 => b"\x1b[B", // down
        s if s == EXTENDED | 0x4D => b"\x1b[C", // right
        s if s == EXTENDED | 0x4B => b"\x1b[D", // left
        s if s == EXTENDED | 0x47 => b"\x1b[H", // home
        s if s == EXTENDED | 0x4F => b"\x1b[F", // end
        s if s == EXTENDED | 0x52 => b"\x1b[2~", // insert
        s if s == EXTENDED | 0x53 => b"\x1b[3~", // delete
        s if s == EXTENDED | 0x49 => b"\x1b[5~", // page up
        s if s == EXTENDED | 0x51 => b"\x1b[6~", // page down
        0x01 => b"\x1b",                        // Esc
        _ => return None,
    })
}

/// Three-byte PS/2 mouse packet decoder, with the optional four-byte
/// IntelliMouse extension that adds the wheel.
pub struct MouseDecoder {
    bytes: [u8; 4],
    len: usize,
    packet_len: usize,
}

impl MouseDecoder {
    /// `packet_len` is 3 for a standard mouse and 4 for an IntelliMouse.
    pub const fn new(packet_len: usize) -> Self {
        Self {
            bytes: [0; 4],
            len: 0,
            packet_len: if packet_len == 4 { 4 } else { 3 },
        }
    }

    pub fn packet_len(&self) -> usize {
        self.packet_len
    }

    pub fn resync(&mut self) {
        self.len = 0;
    }

    /// Feed one byte. Returns `Some` when a complete packet was decoded.
    ///
    /// A packet with an overflow bit set is discarded: the delta would be
    /// wrong, and a wrong jump is worse than a lost movement.
    pub fn feed(&mut self, byte: u8) -> Option<Mouse> {
        if self.len == 0 {
            // Bit 3 of the first byte is always one in a valid packet. Anything
            // else means the stream lost sync; wait for a fresh first byte.
            if byte & 0x08 == 0 {
                return None;
            }
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        if self.len < self.packet_len {
            return None;
        }
        self.len = 0;
        decode_packet(&self.bytes[..self.packet_len])
    }
}

/// Button transitions between two absolute masks, in the order left, right,
/// middle. `None` means the button did not change.
pub fn button_transitions(previous: u8, current: u8) -> [Option<Button>; 3] {
    let buttons = [BUTTON_LEFT, BUTTON_RIGHT, BUTTON_MIDDLE];
    let mut out = [None; 3];
    for (index, button) in buttons.iter().enumerate() {
        let before = previous & button != 0;
        let after = current & button != 0;
        if before != after {
            out[index] = Some(Button {
                button: *button,
                pressed: after,
            });
        }
    }
    out
}

fn decode_packet(bytes: &[u8]) -> Option<Mouse> {
    let flags = bytes[0];
    if flags & 0x40 != 0 || flags & 0x80 != 0 {
        return None;
    }
    let mut dx = bytes[1] as i16;
    let mut dy = bytes[2] as i16;
    if flags & 0x10 != 0 {
        dx -= 256;
    }
    if flags & 0x20 != 0 {
        dy -= 256;
    }
    let mut buttons = flags & 0x07;
    let mut wheel = 0i8;
    if bytes.len() == 4 {
        // The fourth byte carries the wheel in its low nibble (two's
        // complement) and buttons 4/5 in bits 4/5.
        let fourth = bytes[3];
        let nibble = (fourth & 0x0F) as i8;
        wheel = if nibble & 0x08 != 0 { nibble - 16 } else { nibble };
        buttons |= (fourth >> 4) & 0x03;
    }
    Some(Mouse {
        dx,
        // PS/2 reports positive Y upwards; the event model is screen-oriented.
        dy: -dy,
        buttons,
        wheel,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keyboard: &mut Keyboard, byte: u8) -> Key {
        keyboard.feed(byte).expect("key press must produce an event")
    }

    #[test]
    fn plain_letters_and_digits() {
        let mut keyboard = Keyboard::new();
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'a'));
        assert_eq!(press(&mut keyboard, 0x30).character, Some(b'b'));
        assert_eq!(press(&mut keyboard, 0x02).character, Some(b'1'));
        assert_eq!(press(&mut keyboard, 0x39).character, Some(b' '));
        assert_eq!(press(&mut keyboard, 0x1C).character, Some(b'\r'));
        assert_eq!(press(&mut keyboard, 0x0E).character, Some(0x08));
    }

    #[test]
    fn shift_selects_the_upper_symbol() {
        let mut keyboard = Keyboard::new();
        press(&mut keyboard, 0x2A); // left shift down
        assert_eq!(press(&mut keyboard, 0x02).character, Some(b'!'));
        assert_eq!(press(&mut keyboard, 0x0B).character, Some(b')'));
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'A'));
        let release = keyboard.feed(0x2A | 0x80).unwrap();
        assert!(!release.pressed);
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'a'));
    }

    #[test]
    fn caps_lock_toggles_on_press_and_flips_letters_only() {
        let mut keyboard = Keyboard::new();
        assert_eq!(press(&mut keyboard, 0x3A).character, None);
        assert!(keyboard.modifiers().caps_lock);
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'A'));
        assert_eq!(press(&mut keyboard, 0x03).character, Some(b'2'));
        // Shift inverts caps lock, as on a real keyboard.
        press(&mut keyboard, 0x2A);
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'a'));
        keyboard.feed(0x2A | 0x80);
        // A break code must not toggle caps lock a second time.
        keyboard.feed(0x3A | 0x80);
        assert!(keyboard.modifiers().caps_lock);
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'A'));
    }

    #[test]
    fn extended_keys_carry_the_prefix_and_no_character() {
        let mut keyboard = Keyboard::new();
        assert!(keyboard.feed(0xE0).is_none());
        let up = keyboard.feed(0x48).unwrap();
        assert_eq!(up.scancode, EXTENDED | 0x48);
        assert!(up.pressed);
        assert_eq!(up.character, None);
        assert_eq!(escape_sequence(up.scancode), Some(&b"\x1b[A"[..]));
        assert!(keyboard.feed(0xE0).is_none());
        let up_release = keyboard.feed(0x48 | 0x80).unwrap();
        assert_eq!(up_release.scancode, EXTENDED | 0x48);
        assert!(!up_release.pressed);
        // The prefix must not leak into the next plain key.
        assert_eq!(press(&mut keyboard, 0x4D).character, Some(b'6')); // keypad 6
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'a'));
    }

    #[test]
    fn right_ctrl_and_right_alt_are_extended_modifiers() {
        let mut keyboard = Keyboard::new();
        keyboard.feed(0xE0);
        let ctrl = keyboard.feed(0x1D).unwrap();
        assert_eq!(ctrl.scancode, EXTENDED | 0x1D);
        assert_eq!(press(&mut keyboard, 0x2E).character, Some(0x03)); // Ctrl-C
        keyboard.feed(0xE0);
        keyboard.feed(0x1D | 0x80);
        assert_eq!(press(&mut keyboard, 0x2E).character, Some(b'c'));
        keyboard.feed(0x38);
        assert!(keyboard.modifiers().alt);
        assert_eq!(press(&mut keyboard, 0x1E).character, Some(b'a'));
    }

    #[test]
    fn keypad_enter_keeps_its_body() {
        let mut keyboard = Keyboard::new();
        keyboard.feed(0xE0);
        assert_eq!(keyboard.feed(0x1C).unwrap().character, Some(b'\r'));
        assert_eq!(keyboard.feed(0x1C).unwrap().scancode, 0x1C);
    }

    #[test]
    fn mouse_packet_positive_and_buttons() {
        let mut mouse = MouseDecoder::new(3);
        assert!(mouse.feed(0x08).is_none());
        assert!(mouse.feed(0x05).is_none());
        let packet = mouse.feed(0x03).unwrap();
        assert_eq!(packet, Mouse { dx: 5, dy: -3, buttons: 0, wheel: 0 });
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x09);
        mouse.feed(0x00);
        assert_eq!(mouse.feed(0x00).unwrap().buttons, BUTTON_LEFT);
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x0A);
        mouse.feed(0x00);
        assert_eq!(mouse.feed(0x00).unwrap().buttons, BUTTON_RIGHT);
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x0C);
        mouse.feed(0x00);
        assert_eq!(mouse.feed(0x00).unwrap().buttons, BUTTON_MIDDLE);
    }

    #[test]
    fn mouse_packet_negative_deltas_use_the_sign_bits() {
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x08 | 0x10 | 0x20);
        mouse.feed(0xFF);
        let packet = mouse.feed(0xFE).unwrap();
        assert_eq!(packet.dx, -1);
        // Device -2 means two units downwards, so the screen delta is +2.
        assert_eq!(packet.dy, 2);
        // -256 is the most negative a nine-bit field can report.
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x08 | 0x10);
        mouse.feed(0x00);
        assert_eq!(mouse.feed(0x00).unwrap().dx, -256);
    }

    #[test]
    fn mouse_overflow_discards_the_packet() {
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x08 | 0x40);
        assert!(mouse.feed(0x10).is_none());
        assert!(mouse.feed(0x10).is_none());
        // The next well-formed packet decodes again.
        mouse.feed(0x08);
        mouse.feed(0x01);
        assert_eq!(mouse.feed(0x00).unwrap().dx, 1);
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x08 | 0x80);
        mouse.feed(0x00);
        assert!(mouse.feed(0x00).is_none());
    }

    #[test]
    fn mouse_resyncs_when_the_first_byte_is_invalid() {
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x00); // no bit 3: dropped
        mouse.feed(0x08);
        mouse.feed(0x02);
        assert_eq!(mouse.feed(0x00).unwrap().dx, 2);
    }

    #[test]
    fn intellimouse_wheel_and_extra_buttons() {
        let mut mouse = MouseDecoder::new(4);
        mouse.feed(0x08);
        mouse.feed(0x01);
        mouse.feed(0x00);
        let packet = mouse.feed(0x01).unwrap();
        assert_eq!(packet.wheel, 1);
        assert_eq!(packet.buttons, 0);
        mouse.feed(0x08);
        mouse.feed(0x00);
        mouse.feed(0x00);
        assert_eq!(mouse.feed(0x0F).unwrap().wheel, -1);
        mouse.feed(0x08);
        mouse.feed(0x00);
        mouse.feed(0x00);
        assert_eq!(mouse.feed(0x20).unwrap().buttons, BUTTON_RIGHT);
    }

    #[test]
    fn event_encoding_roundtrips() {
        let key = Event::Key(Key { scancode: EXTENDED | 0x48, pressed: false, character: None });
        assert_eq!(Event::decode(key.encode()), key);
        let key = Event::Key(Key { scancode: 0x1E, pressed: true, character: Some(b'a') });
        assert_eq!(Event::decode(key.encode()), key);
        let mouse = Event::Mouse(Mouse { dx: -300, dy: 129, buttons: 0x05, wheel: -2 });
        assert_eq!(Event::decode(mouse.encode()), mouse);
        let button = Event::Button(Button { button: BUTTON_MIDDLE, pressed: false });
        assert_eq!(Event::decode(button.encode()), button);
        let button = Event::Button(Button { button: BUTTON_RIGHT, pressed: true });
        assert_eq!(Event::decode(button.encode()), button);
    }

    #[test]
    fn buttons_are_reported_as_transitions() {
        // A press of the left button arrives as an absolute state on the mouse
        // report and as one explicit transition for consumers that only care
        // about clicks.
        let mut mouse = MouseDecoder::new(3);
        mouse.feed(0x09);
        mouse.feed(0x00);
        let packet = mouse.feed(0x00).unwrap();
        assert_eq!(packet.buttons, BUTTON_LEFT);
        let transitions = button_transitions(0, packet.buttons);
        assert_eq!(transitions[0], Some(Button { button: BUTTON_LEFT, pressed: true }));
        assert_eq!(transitions[1], None);
        let transitions = button_transitions(BUTTON_LEFT, packet.buttons);
        assert_eq!(transitions[0], None);
    }

    #[test]
    fn queue_keeps_order_and_counts_overflow() {
        let queue: EventQueue<4> = EventQueue::new();
        for value in 0..4u8 {
            assert!(queue.push(Event::Key(Key {
                scancode: value as u16,
                pressed: true,
                character: Some(b'a' + value),
            })));
        }
        assert_eq!(queue.len(), 4);
        assert_eq!(queue.dropped(), 0);
        // The fifth push drops the oldest event and says so.
        assert!(!queue.push(Event::Key(Key { scancode: 9, pressed: true, character: None })));
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.len(), 4);
        let first = queue.pop().unwrap();
        match first {
            Event::Key(key) => assert_eq!(key.scancode, 1),
            _ => panic!("expected a key event"),
        }
        let last = queue.pop().unwrap();
        match last {
            Event::Key(key) => assert_eq!(key.scancode, 2),
            _ => panic!("expected a key event"),
        }
        assert_eq!(queue.len(), 2);
    }

    #[test]
    fn queue_reports_empty_and_resets() {
        let queue: EventQueue<2> = EventQueue::new();
        assert!(queue.pop().is_none());
        queue.push(Event::Mouse(Mouse { dx: 1, dy: 1, buttons: 1, wheel: 0 }));
        queue.push(Event::Mouse(Mouse { dx: 2, dy: 2, buttons: 0, wheel: 0 }));
        assert_eq!(queue.len(), 2);
        queue.reset();
        assert!(queue.is_empty());
        assert_eq!(queue.dropped(), 0);
    }
}
