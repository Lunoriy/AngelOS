//! ANGEL xHCI CORE — the parts of the USB path that need no controller.
//!
//! Three pieces live here because they can be checked on a host:
//!
//! * ring pointer arithmetic, including the wrap that flips the cycle state and
//!   the Link TRB the producer has to write when it wraps;
//! * the bounded wait helpers, so no register poll can spin forever;
//! * the HID boot-report decoder, which turns eight report bytes into the same
//!   key bytes `input.rs` produces for PS/2.
//!
//! `kernel/src/xhci.rs` drives real hardware on top of these types, and
//! `tests/xhci_hid.rs` compiles this file into a host binary unchanged.

use crate::keymap;

// ---------------------------------------------------------------------------
// Bounded waits
// ---------------------------------------------------------------------------

/// A point in time, expressed on the TSC. A wait is a comparison against it,
/// never a loop over an open-ended condition.
#[derive(Clone, Copy)]
pub struct Deadline {
    start: u64,
    ticks: u64,
}

impl Deadline {
    /// Build a deadline `micros` in the future from `start`. A zero frequency
    /// (the TSC was not calibrated yet) makes one tick equal one microsecond,
    /// so the wait is still bounded; callers only use that fallback before
    /// `bench::calibrate_tsc` has run.
    pub fn after(start: u64, tsc_hz: u64, micros: u64) -> Self {
        let hz = if tsc_hz == 0 { 1_000_000 } else { tsc_hz };
        let ticks = (micros as u128 * hz as u128 / 1_000_000) as u64;
        Deadline {
            start,
            ticks: ticks.max(1),
        }
    }

    /// True once the bound has passed. Wrapping arithmetic keeps a counter
    /// wrap from turning into a missed timeout.
    pub fn reached(&self, now: u64) -> bool {
        now.wrapping_sub(self.start) >= self.ticks
    }

    pub fn ticks(&self) -> u64 {
        self.ticks
    }
}

/// A count of attempts for waits that have no clock (register reads on a
/// controller that may not answer at all).
#[derive(Clone, Copy)]
pub struct SpinBudget {
    left: u32,
}

impl SpinBudget {
    pub fn new(limit: u32) -> Self {
        SpinBudget { left: limit }
    }

    /// Consume one attempt. `false` means the budget is gone.
    pub fn take(&mut self) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        true
    }

    pub fn left(&self) -> u32 {
        self.left
    }
}

/// Run one wait against a deadline. `ready` is polled first, then `now` is
/// compared with the bound, so a controller that answers immediately still
/// succeeds and one that never answers stops at the deadline. Kept pure so the
/// host test can cover the timeout result without a machine.
pub fn wait_until<F, N>(deadline: Deadline, mut ready: F, mut now: N) -> bool
where
    F: FnMut() -> bool,
    N: FnMut() -> u64,
{
    loop {
        if ready() {
            return true;
        }
        if deadline.reached(now()) {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Root-port register block, relative to the operational register block.
pub const PORT_BASE: u64 = 0x400;
pub const PORT_STRIDE: u64 = 0x10;
/// Upper bound for the BAR0 register window this driver maps. The capability
/// block gives offsets relative to BAR0, never absolute physical addresses; a
/// broken controller must not make the page-table walker map a huge range.
pub const MAX_REGISTER_BYTES: u64 = 1 << 20;

/// Size in bytes of the BAR0 register window, rounded up to a 4 KiB page.
/// `rtsoff` and `dboff` are the offsets reported by the capability registers,
/// and the operational port block starts at `caplength + PORT_BASE`. Returns
/// `None` when an offset falls outside the bounded window.
pub fn register_window_bytes(
    caplength: u8,
    rtsoff: u32,
    dboff: u32,
    max_slots: u8,
    ports: u8,
) -> Option<u64> {
    let rt_end = (rtsoff as u64).checked_add(0x40)?;
    let db_end = (dboff as u64).checked_add((max_slots as u64 + 1) * 4)?;
    let port_end = (caplength as u64)
        .checked_add(PORT_BASE)?
        .checked_add(ports as u64 * PORT_STRIDE)?
        .checked_add(0x10)?;
    let needed = rt_end.max(db_end).max(port_end);
    if needed == 0 || needed > MAX_REGISTER_BYTES {
        return None;
    }
    Some((needed + 0xFFF) & !0xFFF)
}

// ---------------------------------------------------------------------------
// Command and event TRB helpers
// ---------------------------------------------------------------------------

/// Bit 0 of CRCR is the Ring Cycle State (RCS), which starts as one.
pub const COMMAND_RING_RCS: u64 = 1;
/// TRB cycle bit and type field in the control dword.
pub const TRB_CYCLE_BIT: u32 = 1;
pub const TRB_TYPE_SHIFT: u32 = 10;
pub const TRB_TYPE_MASK: u32 = 0x3F;
/// Command Completion Event type, from the xHCI event TRB types.
pub const EVENT_COMMAND_COMPLETION: u32 = 33;

/// Build the value written to CRCR: the command ring pointer in bits 63:4
/// (the low four bits are reserved) plus RCS=1.
pub fn command_ring_crcr(base: u64) -> u64 {
    (base & !0xF) | COMMAND_RING_RCS
}

/// Build the control dword of a command TRB: TRB type in bits 15:10, Slot ID
/// in bits 31:24, and no reserved flags. The producer adds the cycle bit.
pub fn command_trb_control(trb_type: u32, slot: u8) -> u32 {
    ((trb_type & TRB_TYPE_MASK) << TRB_TYPE_SHIFT) | ((slot as u32) << 24)
}

/// True when an event ring TRB belongs to the consumer's current cycle state.
pub fn event_trb_ready(control: u32, consumer_cycle: bool) -> bool {
    (control & TRB_CYCLE_BIT != 0) == consumer_cycle
}

/// Decode a Command Completion Event. `Some((code, slot))` only for an event
/// whose type is Command Completion; other event types return `None`.
pub fn command_completion(status: u32, control: u32) -> Option<(u32, u8)> {
    if ((control >> TRB_TYPE_SHIFT) & TRB_TYPE_MASK) != EVENT_COMMAND_COMPLETION {
        return None;
    }
    Some((status >> 24, (control >> 24) as u8))
}

// ---------------------------------------------------------------------------
// Ring pointers
// ---------------------------------------------------------------------------

/// Producer side of a transfer or command ring.
///
/// The last slot of the ring holds a Link TRB, so `usable` slots carry work.
/// When the producer steps past the last usable slot it wraps to zero, flips
/// the producer cycle state and reports the Link TRB it has to write with the
/// cycle bit of the pass that just ended.
#[derive(Clone, Copy)]
pub struct Ring {
    size: u16,
    usable: u16,
    index: u16,
    cycle: bool,
}

impl Ring {
    pub const fn new(size: u16) -> Self {
        let size = if size < 2 { 2 } else { size };
        Ring {
            size,
            usable: size - 1,
            index: 0,
            cycle: true,
        }
    }

    pub fn slot(&self) -> (u16, bool) {
        (self.index, self.cycle)
    }

    pub fn index(&self) -> u16 {
        self.index
    }

    pub fn cycle(&self) -> bool {
        self.cycle
    }

    pub fn size(&self) -> u16 {
        self.size
    }

    pub fn usable(&self) -> u16 {
        self.usable
    }

    /// Move to the next slot. `Some((index, cycle))` means the ring wrapped:
    /// the caller writes the Link TRB at that index with that cycle bit before
    /// it uses the new slot.
    pub fn advance(&mut self) -> Option<(u16, bool)> {
        let finished = self.cycle;
        self.index += 1;
        if self.index >= self.usable {
            self.index = 0;
            self.cycle = !self.cycle;
            return Some((self.usable, finished));
        }
        None
    }
}

/// Consumer side of the event ring. The event ring has no Link TRB: it is a
/// plain circular array of `size` TRBs, and its consumer cycle state flips on
/// every wrap.
#[derive(Clone, Copy)]
pub struct Consumer {
    size: u16,
    index: u16,
    cycle: bool,
}

impl Consumer {
    pub const fn new(size: u16) -> Self {
        Consumer {
            size: if size < 1 { 1 } else { size },
            index: 0,
            cycle: true,
        }
    }

    pub fn slot(&self) -> (u16, bool) {
        (self.index, self.cycle)
    }

    pub fn cycle(&self) -> bool {
        self.cycle
    }

    /// Step to the next event slot; `true` when the pointer wrapped.
    pub fn advance(&mut self) -> bool {
        self.index += 1;
        if self.index >= self.size {
            self.index = 0;
            self.cycle = !self.cycle;
            return true;
        }
        false
    }
}

// ---------------------------------------------------------------------------
// HID boot keyboard
// ---------------------------------------------------------------------------

pub const REPORT_BYTES: usize = 8;
/// USB HID usage IDs, keyboard page 0x07, that this driver names.
pub const USAGE_ROLLOVER: u8 = 0x01;
pub const USAGE_CAPS_LOCK: u8 = 0x39;
pub const USAGE_F2: u8 = 0x3B;
pub const USAGE_F5: u8 = 0x3E;
pub const USAGE_DELETE: u8 = 0x4C;
pub const USAGE_RIGHT: u8 = 0x4F;
pub const USAGE_LEFT: u8 = 0x50;
pub const USAGE_DOWN: u8 = 0x51;
pub const USAGE_UP: u8 = 0x52;

/// Translate a boot-keyboard usage ID into the set-1 make code that
/// `keymap.rs` understands. Keys without a set-1 equivalent return `None` and
/// produce no byte, exactly like an unmapped PS/2 scancode.
pub fn usage_to_make(usage: u8) -> Option<u8> {
    Some(match usage {
        0x04 => 0x1E, // a
        0x05 => 0x30, // b
        0x06 => 0x2E, // c
        0x07 => 0x20, // d
        0x08 => 0x12, // e
        0x09 => 0x21, // f
        0x0A => 0x22, // g
        0x0B => 0x23, // h
        0x0C => 0x17, // i
        0x0D => 0x24, // j
        0x0E => 0x25, // k
        0x0F => 0x26, // l
        0x10 => 0x32, // m
        0x11 => 0x31, // n
        0x12 => 0x18, // o
        0x13 => 0x19, // p
        0x14 => 0x10, // q
        0x15 => 0x13, // r
        0x16 => 0x1F, // s
        0x17 => 0x14, // t
        0x18 => 0x16, // u
        0x19 => 0x2F, // v
        0x1A => 0x11, // w
        0x1B => 0x2D, // x
        0x1C => 0x15, // y
        0x1D => 0x2C, // z
        0x1E => 0x02, // 1
        0x1F => 0x03, // 2
        0x20 => 0x04, // 3
        0x21 => 0x05, // 4
        0x22 => 0x06, // 5
        0x23 => 0x07, // 6
        0x24 => 0x08, // 7
        0x25 => 0x09, // 8
        0x26 => 0x0A, // 9
        0x27 => 0x0B, // 0
        0x28 => 0x1C, // Enter
        0x29 => 0x01, // Escape, present in the PS/2 table but not translated
        0x2A => 0x0E, // Backspace
        0x2B => 0x0F, // Tab
        0x2C => 0x39, // Space
        0x2D => 0x0C, // -
        0x2E => 0x0D, // =
        0x2F => 0x1A, // [
        0x30 => 0x1B, // ]
        0x31 => 0x2B, // backslash
        0x33 => 0x27, // ;
        0x34 => 0x28, // '
        0x35 => 0x29, // `
        0x36 => 0x33, // ,
        0x37 => 0x34, // .
        0x38 => 0x35, // /
        0x39 => 0x3A, // Caps Lock
        0x3B => 0x3C, // F2
        0x3E => 0x3F, // F5
        0x4C => 0x53, // Delete
        _ => return None,
    })
}

/// A key pressed together with Super, or Alt+Tab and Alt+F4: a shortcut of the
/// desktop, not text. `make` is the set-1 code, `extended` its E0 prefix; Super
/// tapped alone is the extended code 0x5B.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    pub make: u8,
    pub extended: bool,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

const CHORDS: usize = 8;

fn chord_make(usage: u8) -> Option<(u8, bool)> {
    Some(match usage {
        USAGE_UP => (0x48, true),
        USAGE_DOWN => (0x50, true),
        USAGE_LEFT => (0x4B, true),
        USAGE_RIGHT => (0x4D, true),
        0x4B => (0x49, true),
        0x4E => (0x51, true),
        0x3D => (0x3E, false),
        _ => (usage_to_make(usage)?, false),
    })
}

/// Keyboard state decoded from a stream of eight-byte boot reports.
///
/// The report is a snapshot of the keys held down, not a list of events, so a
/// byte is produced only for a key that was not in the previous report. That
/// also suppresses the typematic repeats a held key would otherwise generate.
#[derive(Clone, Copy)]
pub struct Decoder {
    shift: bool,
    control: bool,
    alt: bool,
    altgr: bool,
    caps: bool,
    previous: [u8; 6],
    super_down: bool,
    /// Super is held and no other key was pressed with it.
    super_alone: bool,
    chords: [Option<Chord>; CHORDS],
    queue: [(u8, bool, bool, bool); 32],
    head: u8,
    len: u8,
    rollovers: u32,
    events: u32,
}

impl Decoder {
    pub const fn new() -> Self {
        Decoder {
            shift: false,
            control: false,
            alt: false,
            altgr: false,
            caps: false,
            previous: [0; 6],
            super_down: false,
            super_alone: false,
            chords: [None; CHORDS],
            queue: [(0, false, false, false); 32],
            head: 0,
            len: 0,
            rollovers: 0,
            events: 0,
        }
    }

    pub fn shift(&self) -> bool {
        self.shift
    }

    pub fn control(&self) -> bool {
        self.control
    }

    pub fn altgr(&self) -> bool {
        self.altgr
    }

    pub fn caps(&self) -> bool {
        self.caps
    }

    pub fn rollovers(&self) -> u32 {
        self.rollovers
    }

    pub fn events(&self) -> u32 {
        self.events
    }

    fn push(&mut self, byte: u8) {
        let tail = (self.head as usize + self.len as usize) % self.queue.len();
        if self.len as usize == self.queue.len() {
            return;
        }
        self.queue[tail] = (byte, self.shift, self.control, self.alt);
        self.len += 1;
        self.events += 1;
    }

    fn push_all(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.push(*byte);
        }
    }

    /// Take one byte the decoder produced. `None` when nothing is pending.
    pub fn pop(&mut self) -> Option<u8> {
        self.pop_event().map(|e| e.0)
    }

    /// Byte and modifiers at key-down, even after the release report arrives.
    pub fn pop_event(&mut self) -> Option<(u8, bool, bool, bool)> {
        if self.len == 0 {
            return None;
        }
        let byte = self.queue[self.head as usize];
        self.head = (self.head + 1) % self.queue.len() as u8;
        self.len -= 1;
        Some(byte)
    }

    pub fn pending(&self) -> usize {
        self.len as usize
    }

    fn push_chord(&mut self, make: u8, extended: bool) {
        let chord = Chord { make, extended, shift: self.shift, control: self.control, alt: self.alt };
        if let Some(slot) = self.chords.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(chord);
        }
    }

    /// Take the oldest desktop shortcut.
    pub fn pop_chord(&mut self) -> Option<Chord> {
        let chord = self.chords[0].take();
        self.chords.rotate_left(1);
        chord
    }

    /// Decode one report. Returns how many bytes it queued. A rollover report
    /// queues nothing: the host cannot tell which keys were hit, and inventing
    /// one is worse than dropping the report.
    pub fn feed(&mut self, report: &[u8; REPORT_BYTES]) -> usize {
        let modifiers = report[0];
        self.shift = modifiers & 0x22 != 0;
        self.control = modifiers & 0x11 != 0;
        // HID modifier bit 2 is left Alt; bit 6 is right Alt (AltGr).
        self.alt = modifiers & 0x04 != 0;
        self.altgr = modifiers & 0x40 != 0;
        let super_down = modifiers & 0x88 != 0;
        if super_down && !self.super_down {
            self.super_alone = true;
        }
        if !super_down && self.super_down && self.super_alone {
            self.push_chord(0x5B, true);
        }
        self.super_down = super_down;

        let mut keys = [0u8; 6];
        keys.copy_from_slice(&report[2..8]);

        let mut rollover = false;
        for key in keys.iter() {
            if *key == USAGE_ROLLOVER {
                rollover = true;
            }
        }
        if rollover {
            self.rollovers += 1;
            self.previous = [0; 6];
            return 0;
        }

        let before = self.len;
        for key in keys.iter().copied() {
            if key == 0 || self.previous.contains(&key) {
                continue;
            }
            self.super_alone = false;
            // 0x2B is Tab, 0x3D is F4.
            if self.super_down || self.alt && matches!(key, 0x2B | 0x3D) {
                if let Some((make, extended)) = chord_make(key) {
                    self.push_chord(make, extended);
                }
                continue;
            }
            if key == USAGE_CAPS_LOCK {
                self.caps = !self.caps;
                continue;
            }
            match key {
                0x2B if self.control => self.push(b'\t'),
                USAGE_UP => {
                    self.push(0x1B);
                    self.push(b'[');
                    self.push(b'A');
                }
                USAGE_DOWN => {
                    self.push(0x1B);
                    self.push(b'[');
                    self.push(b'B');
                }
                USAGE_RIGHT => {
                    self.push(0x1B);
                    self.push(b'[');
                    self.push(b'C');
                }
                USAGE_LEFT => {
                    self.push(0x1B);
                    self.push(b'[');
                    self.push(b'D');
                }
                0x4A => self.push_all(b"\x1b[H"),
                0x4B => self.push_all(b"\x1b[5~"),
                0x4D => self.push_all(b"\x1b[F"),
                0x4E => self.push_all(b"\x1b[6~"),
                0x54 => self.push(b'/'),
                0x55 => self.push(b'*'),
                0x56 => self.push(b'-'),
                0x57 => self.push(b'+'),
                0x58 => self.push(b'\r'),
                0x59..=0x61 => self.push(b'1' + key - 0x59),
                0x62 => self.push(b'0'),
                0x63 => self.push(b'.'),
                _ => {
                    if let Some(make) = usage_to_make(key) {
                        if keymap::is_switch_combo(make, self.control, self.alt, self.altgr) {
                            keymap::toggle_and_save();
                            continue;
                        }
                        if let Some(sequence) = keymap::sequence_for_make(make) {
                            for byte in sequence {
                                self.push(*byte);
                            }
                        } else {
                            let mods = keymap::Mods {
                                shift: self.shift,
                                caps: self.caps,
                                control: self.control,
                                altgr: self.altgr,
                            };
                            let mut encoded = [0u8; 4];
                            let count = keymap::encode_key(keymap::current(), make, mods, &mut encoded);
                            for byte in &encoded[..count] {
                                self.push(*byte);
                            }
                        }
                    }
                }
            }
        }
        self.previous = keys;
        self.len as usize - before as usize
    }
}

// ---------------------------------------------------------------------------
// HID boot mouse
// ---------------------------------------------------------------------------

/// A boot mouse report is three bytes: buttons, then two signed deltas.
pub const MOUSE_REPORT_BYTES: usize = 3;
/// Button bits of the first report byte. Bit 0 is the left button.
pub const BUTTON_LEFT: u8 = 0x01;
pub const BUTTON_RIGHT: u8 = 0x02;
pub const BUTTON_MIDDLE: u8 = 0x04;
/// Bits a boot mouse may set: three buttons, the rest is padding.
pub const BUTTON_MASK: u8 = 0x07;

/// One decoded boot mouse report.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MouseEvent {
    /// Buttons held down in this report, bits 0..2.
    pub buttons: u8,
    /// Movement to the right, in pixels or mouse counts.
    pub dx: i32,
    /// Movement downwards. The screen counts down as positive, so this value
    /// reaches the compositor without a sign flip.
    pub dy: i32,
    /// Wheel movement in notches: positive scrolls up/back, negative down.
    pub wheel: i32,
}

impl MouseEvent {
    pub const NONE: MouseEvent = MouseEvent {
        buttons: 0,
        dx: 0,
        dy: 0,
        wheel: 0,
    };

    /// True when the report carries neither a button nor movement. A mouse
    /// sends such a report once when it goes idle; nothing has to be drawn.
    pub fn idle(&self) -> bool {
        self.buttons == 0 && self.dx == 0 && self.dy == 0 && self.wheel == 0
    }
}

/// Decode one boot mouse report. A report shorter than three bytes is
/// malformed: the button byte, `dx` and `dy` cannot be trusted on their own, so
/// nothing is returned and the caller drops the report.
///
/// `report[1]` and `report[2]` are two's complement bytes, and the cast through
/// `i8` is what makes a move to the left or up negative. Reading them as plain
/// `u8` would turn a 1-pixel move left (`0xFF`) into a jump of 255 pixels to the
/// right.
pub fn decode_mouse_report(report: &[u8]) -> Option<MouseEvent> {
    if report.len() < MOUSE_REPORT_BYTES {
        return None;
    }
    Some(MouseEvent {
        buttons: report[0] & BUTTON_MASK,
        dx: report[1] as i8 as i32,
        dy: report[2] as i8 as i32,
        wheel: 0,
    })
}

/// A short ring of decoded reports, so a burst of movement survives until the
/// next frame. A full ring drops the newest report and counts it; overwriting an
/// older one would reorder the movement.
#[derive(Clone, Copy)]
pub struct MouseQueue {
    events: [MouseEvent; 8],
    head: u8,
    len: u8,
    drops: u32,
}

impl MouseQueue {
    pub const fn new() -> Self {
        MouseQueue {
            events: [MouseEvent::NONE; 8],
            head: 0,
            len: 0,
            drops: 0,
        }
    }

    /// Queue one report. `false` means the ring was full and the report is lost.
    pub fn push(&mut self, event: MouseEvent) -> bool {
        if self.len as usize == self.events.len() {
            self.drops += 1;
            return false;
        }
        let tail = (self.head as usize + self.len as usize) % self.events.len();
        self.events[tail] = event;
        self.len += 1;
        true
    }

    /// Take the oldest report, or `None` when the ring is empty.
    pub fn pop(&mut self) -> Option<MouseEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.events[self.head as usize];
        self.head = (self.head + 1) % self.events.len() as u8;
        self.len -= 1;
        Some(event)
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Reports dropped because the ring was full.
    pub fn drops(&self) -> u32 {
        self.drops
    }
}

/// What the shell keeps between frames: the movement that is not drawn yet and
/// the button state of the last report.
///
/// Deltas add up, so a frame that follows ten reports moves the pointer once by
/// the sum. The addition saturates: a stuck or lying device must not wrap the
/// sum around to the opposite direction. A button counts one press when it goes
/// down and one release when it comes up, not once per report it is held.
#[derive(Clone, Copy)]
pub struct Pointer {
    dx: i32,
    dy: i32,
    wheel: i32,
    buttons: u8,
    presses: u32,
    releases: u32,
    events: u32,
}

impl Pointer {
    pub const fn new() -> Self {
        Pointer {
            dx: 0,
            dy: 0,
            wheel: 0,
            buttons: 0,
            presses: 0,
            releases: 0,
            events: 0,
        }
    }

    /// Take one report into the pointer state.
    pub fn feed(&mut self, event: MouseEvent) {
        self.events += 1;
        self.dx = self.dx.saturating_add(event.dx);
        self.dy = self.dy.saturating_add(event.dy);
        self.wheel = self.wheel.saturating_add(event.wheel);
        let down = event.buttons & !self.buttons;
        if down != 0 {
            self.presses += 1;
        }
        let up = self.buttons & !event.buttons;
        if up != 0 {
            self.releases += 1;
        }
        self.buttons = event.buttons;
    }

    /// Remove the movement collected so far and return it as one step.
    pub fn take_motion(&mut self) -> (i32, i32) {
        let motion = (self.dx, self.dy);
        self.dx = 0;
        self.dy = 0;
        motion
    }

    /// True when a report has arrived that nobody has drawn yet.
    pub fn moved(&self) -> bool {
        self.dx != 0 || self.dy != 0 || self.wheel != 0
    }

    /// Remove the wheel steps collected so far and return them.
    pub fn take_wheel(&mut self) -> i32 {
        let wheel = self.wheel;
        self.wheel = 0;
        wheel
    }

    /// Wheel steps collected but not yet taken.
    pub fn wheel(&self) -> i32 {
        self.wheel
    }

    pub fn buttons(&self) -> u8 {
        self.buttons
    }

    pub fn left(&self) -> bool {
        self.buttons & BUTTON_LEFT != 0
    }

    pub fn right(&self) -> bool {
        self.buttons & BUTTON_RIGHT != 0
    }

    pub fn middle(&self) -> bool {
        self.buttons & BUTTON_MIDDLE != 0
    }

    /// Number of times a button went down.
    pub fn presses(&self) -> u32 {
        self.presses
    }

    /// Number of times a button came up.
    pub fn releases(&self) -> u32 {
        self.releases
    }

    /// Number of reports this pointer has seen.
    pub fn events(&self) -> u32 {
        self.events
    }
}


// ---------------------------------------------------------------------------
// HID report protocol absolute pointer
// ---------------------------------------------------------------------------

/// One absolute pointer report: tablet coordinates in `x_min..=x_max` and
/// `y_min..=y_max`, plus the button bits. The desktop maps them onto the
/// active output without a relative delta guess.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AbsPointer {
    pub buttons: u8,
    pub x: i32,
    pub y: i32,
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
}

impl AbsPointer {
    pub const NONE: AbsPointer = AbsPointer {
        buttons: 0,
        x: 0,
        y: 0,
        x_min: 0,
        x_max: 0,
        y_min: 0,
        y_max: 0,
    };
}

/// Short ring of absolute pointer reports, matching `MouseQueue` so a burst
/// survives until the next input poll. A full ring drops the newest report.
#[derive(Clone, Copy)]
pub struct AbsQueue {
    events: [AbsPointer; 8],
    head: u8,
    len: u8,
    drops: u32,
}

impl AbsQueue {
    pub const fn new() -> AbsQueue {
        AbsQueue {
            events: [AbsPointer::NONE; 8],
            head: 0,
            len: 0,
            drops: 0,
        }
    }

    pub fn push(&mut self, event: AbsPointer) -> bool {
        if self.len as usize == self.events.len() {
            self.drops += 1;
            return false;
        }
        let tail = (self.head as usize + self.len as usize) % self.events.len();
        self.events[tail] = event;
        self.len += 1;
        true
    }

    pub fn pop(&mut self) -> Option<AbsPointer> {
        if self.len == 0 {
            return None;
        }
        let event = self.events[self.head as usize];
        self.head = (self.head + 1) % self.events.len() as u8;
        self.len -= 1;
        Some(event)
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    pub fn drops(&self) -> u32 {
        self.drops
    }
}
