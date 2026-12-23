//! Window apps of the desktop.
//!
//! An app owns its state and paints into one surface; the desktop owns the
//! window, the title strip, the glass background and the input routing. An app
//! never touches the compositor or another window: it answers every event with
//! a [`Reply`] and the desktop acts on it.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use crate::clock::{self, Fields};
use crate::gfx::wm::{AppKind, MinSize};
use crate::gfx::Surface;

mod browser;
mod calculator;
mod calendar;
mod editor;
mod files;
mod mines;
mod monitor;
mod paint;
mod puzzle;
mod settings;
mod snake;
mod viewer;
pub mod volume;

/// One decoded key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(u8),
    /// Ctrl plus a letter, lower case.
    Ctrl(u8),
    Enter, Tab, Backspace, Delete, Escape,
    Up, Down, Left, Right, Home, End, PageUp, PageDown,
    Function(u8),
}

/// What the desktop does after an event.
pub enum Reply {
    /// Nothing changed.
    Idle,
    /// Paint the window again.
    Redraw,
    Close,
    /// Open an app, with a file path when it takes one.
    Open(AppKind, Option<String>),
}

impl Reply {
    pub fn redraw(changed: bool) -> Reply {
        if changed { Reply::Redraw } else { Reply::Idle }
    }
}

/// One app window. Coordinates are relative to the content area.
pub trait WindowApp {
    fn title(&self) -> String;
    /// Paint the whole content. The glass background is already there.
    fn paint(&mut self, surface: &mut Surface, focused: bool);
    fn key(&mut self, _key: Key) -> Reply { Reply::Idle }
    fn press(&mut self, _x: i32, _y: i32, _double: bool) -> Reply { Reply::Idle }
    /// Right button.
    fn alternate(&mut self, _x: i32, _y: i32) -> Option<Reply> { None }
    fn drag(&mut self, _x: i32, _y: i32) -> Reply { Reply::Idle }
    fn release(&mut self) -> Reply { Reply::Idle }
    /// Pointer moved with no button held.
    fn hover(&mut self, _x: i32, _y: i32) -> Reply { Reply::Idle }
    /// Wheel notches; positive scrolls up.
    fn wheel(&mut self, _delta: i32) -> Reply { Reply::Idle }
    /// The wheel with the pointer position, for windows with several areas.
    fn wheel_at(&mut self, _x: i32, _y: i32, delta: i32) -> Reply { self.wheel(delta) }
    /// Called while the window is visible, a few dozen times a second.
    fn tick(&mut self, _now_ms: u64) -> Reply { Reply::Idle }
    /// Asked before the window closes; false keeps it open once.
    fn may_close(&mut self) -> bool { true }
}

/// Create the app behind a window. The terminal is not a [`WindowApp`]; it is
/// the kernel console and the desktop drives it directly.
pub fn create(kind: AppKind, path: Option<String>) -> Option<Box<dyn WindowApp>> {
    Some(match kind {
        AppKind::Terminal => return None,
        AppKind::Files => Box::new(files::Files::new(path)),
        AppKind::Browser => Box::new(browser::Browser::new(path)),
        AppKind::Editor => Box::new(editor::Editor::new(path)),
        AppKind::Viewer => Box::new(viewer::Viewer::new(path)),
        AppKind::Settings => Box::new(settings::SettingsApp::new()),
        AppKind::Monitor => Box::new(monitor::Monitor::new()),
        AppKind::Calculator => Box::new(calculator::Calculator::new()),
        AppKind::Calendar => Box::new(calendar::Calendar::new()),
        AppKind::Paint => Box::new(paint::Paint::new()),
        AppKind::Mines => Box::new(mines::Mines::new(seed())),
        AppKind::Puzzle => Box::new(puzzle::Puzzle::new(seed())),
        AppKind::Snake => Box::new(snake::Snake::new(seed())),
    })
}

/// Content size a floating window opens with; `None` opens tiled.
pub fn float_size(kind: AppKind) -> Option<(i32, i32)> {
    Some(match kind {
        AppKind::Terminal | AppKind::Files => return None,
        AppKind::Browser => (1240, 800),
        AppKind::Editor => (860, 620),
        AppKind::Viewer => (900, 640),
        AppKind::Settings => (880, 640),
        AppKind::Monitor => (820, 640),
        AppKind::Calculator => (340, 500),
        AppKind::Calendar => (640, 440),
        AppKind::Paint => (980, 680),
        AppKind::Mines => (500, 580),
        AppKind::Puzzle => (460, 580),
        AppKind::Snake => (640, 560),
    })
}

/// Smallest window an app still works in.
pub fn minimum(kind: AppKind) -> MinSize {
    match kind {
        AppKind::Terminal | AppKind::Files => MinSize::new(320, 240),
        AppKind::Calculator => MinSize::new(320, 420),
        AppKind::Browser | AppKind::Editor | AppKind::Viewer => MinSize::new(420, 320),
        AppKind::Mines | AppKind::Puzzle | AppKind::Snake => MinSize::new(420, 440),
        _ => MinSize::new(560, 420),
    }
}

/// Local date and time, or `None` while the clock has no trusted time.
pub fn local_time() -> Option<Fields> {
    if !clock::anchored() { return None; }
    // `format` loads the stored time zone; the fields use the same offset.
    let now = clock::now();
    let _ = clock::format(now);
    Some(fields_at(now.unix))
}

/// Local calendar fields of a UNIX time.
pub fn fields_at(unix: i64) -> Fields {
    let offset = clock::offset_minutes_at(clock::Timestamp { unix }) as i64 * 60;
    clock::unix_to_fields(clock::Timestamp { unix: unix + offset })
}

/// Day of the week, Monday is 0.
pub fn weekday(year: i32, month: u8, day: u8) -> usize {
    let midnight = Fields { year, month, day, hour: 0, minute: 0, second: 0 };
    // 1 January 1970 was a Thursday.
    (clock::fields_to_unix(midnight).unix.div_euclid(86_400) + 3).rem_euclid(7) as usize
}

pub fn weekday_name(time: &Fields) -> &'static str {
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][weekday(time.year, time.month, time.day)]
}

pub fn month_name(month: u8) -> &'static str {
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        [(month.clamp(1, 12) - 1) as usize]
}

/// A byte count as people read it: `812 B`, `4.2 KB`, `1.5 GB`.
pub fn size_text(bytes: u64) -> String {
    let units = [("GB", 1u64 << 30), ("MB", 1 << 20), ("KB", 1 << 10)];
    for (unit, scale) in units {
        if bytes >= scale {
            let tenths = bytes / (scale / 10).max(1);
            return if tenths >= 1000 { format!("{} {}", bytes / scale, unit) }
                else { format!("{}.{} {}", tenths / 10, tenths % 10, unit) };
        }
    }
    format!("{} B", bytes)
}

/// A small xorshift generator for the games; not for anything secret.
#[derive(Clone, Copy)]
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self { Random(seed | 1) }

    /// A number below `limit`.
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % limit.max(1) as u64) as usize
    }
}

fn seed() -> u64 {
    crate::gfx::now_cycles().wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// Spins allowed while waiting for the rest of an escape sequence.
const SEQUENCE_SPINS: u32 = 200_000;

fn next_byte() -> Option<u8> {
    for _ in 0..SEQUENCE_SPINS {
        if let Some(byte) = crate::input::try_read() { return Some(byte); }
        core::hint::spin_loop();
    }
    None
}

/// Turn the first byte of a key press into a [`Key`], reading the rest of an
/// escape sequence from the input driver.
pub fn decode_key(byte: u8) -> Option<Key> {
    Some(match byte {
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x08 | 0x7F => Key::Backspace,
        0x1B => return decode_escape(),
        1..=26 => Key::Ctrl(b'a' + byte - 1),
        0 | 28..=31 => return None,
        byte => Key::Char(byte),
    })
}

fn decode_escape() -> Option<Key> {
    match next_byte() {
        None => Some(Key::Escape),
        Some(b'[') => {
            let mut number = 0u32;
            loop {
                match next_byte()? {
                    digit @ b'0'..=b'9' => number = (number * 10 + (digit - b'0') as u32).min(999),
                    b';' => number = 0,
                    b'A' => return Some(Key::Up),
                    b'B' => return Some(Key::Down),
                    b'C' => return Some(Key::Right),
                    b'D' => return Some(Key::Left),
                    b'H' => return Some(Key::Home),
                    b'F' => return Some(Key::End),
                    b'~' => return match number {
                        1 | 7 => Some(Key::Home),
                        3 => Some(Key::Delete),
                        4 | 8 => Some(Key::End),
                        5 => Some(Key::PageUp),
                        6 => Some(Key::PageDown),
                        11..=15 => Some(Key::Function(number as u8 - 10)),
                        17..=21 => Some(Key::Function(number as u8 - 11)),
                        23 | 24 => Some(Key::Function(number as u8 - 12)),
                        _ => None,
                    },
                    _ => return None,
                }
            }
        }
        Some(b'O') => match next_byte()? {
            key @ b'P'..=b'S' => Some(Key::Function(key - b'P' + 1)),
            b'H' => Some(Key::Home),
            b'F' => Some(Key::End),
            _ => None,
        },
        Some(_) => Some(Key::Escape),
    }
}
