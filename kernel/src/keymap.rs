//! ANGEL KEYMAP — US and German layout tables, switching and persistence.
//!
//! The PS/2 driver reads set-1 scancodes; the USB HID driver reads boot-report
//! usage codes and reduces them to the same set-1 make codes before they reach
//! this module. Every layout is a table with an unshifted, a shifted and an
//! AltGr plane. There is no per-layout branch in the translation path: the
//! active layout selects one table and the same lookup runs for all of them.
//!
//! AltGr is the right Alt key (`E0 38` on PS/2, HID modifier bit 6). Dead keys
//! are not implemented; the German table uses the spacing forms of the Linux
//! `de(nodeadkeys)` layout so every key produces one character immediately.
//!
//! The chosen layout lives in `/etc/settings.conf` as `layout=us` or
//! `layout=de`. All other lines of that file are kept byte for byte.

extern crate alloc;

#[path = "keymap/text.rs"]
pub mod text;

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};

/// Path of the settings file in the AngelData store.
pub const SETTINGS_PATH: &str = "/etc/settings.conf";

/// Settings key that stores the keyboard layout.
pub const LAYOUT_KEY: &str = "layout";

/// A layout the kernel can select.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    Us,
    De,
}

impl Layout {
    /// Settings value and command argument: `us` or `de`.
    pub const fn token(self) -> &'static str {
        match self {
            Layout::Us => "us",
            Layout::De => "de",
        }
    }

    /// Short sign shown in the prompt.
    pub const fn label(self) -> &'static str {
        match self {
            Layout::Us => "US",
            Layout::De => "DE",
        }
    }

    /// Parse `us` or `de`, ignoring ASCII case.
    pub fn parse(text: &str) -> Option<Layout> {
        if text.eq_ignore_ascii_case("us") {
            Some(Layout::Us)
        } else if text.eq_ignore_ascii_case("de") {
            Some(Layout::De)
        } else {
            None
        }
    }

    /// The other layout, used by the key combination.
    pub const fn other(self) -> Layout {
        match self {
            Layout::Us => Layout::De,
            Layout::De => Layout::Us,
        }
    }

    /// The table this layout translates through.
    pub const fn table(self) -> &'static [KeyEntry] {
        match self {
            Layout::Us => US,
            Layout::De => DE,
        }
    }
}

/// One row of a layout table: the three planes for one set-1 make code.
///
/// `None` means the key has no character in that plane. Control keys
/// (Backspace, Tab, Enter) are rows too so the table covers the complete key
/// set without a separate branch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyEntry {
    pub make: u8,
    pub unshifted: Option<char>,
    pub shifted: Option<char>,
    pub altgr: Option<char>,
}

/// Every set-1 make code the keyboard translation knows.
///
/// This is the complete printable key set plus Backspace, Tab, Enter and
/// Space, and the ISO 105-key key (`0x56`) between left Shift and Z/Y.
pub const SCANCODES: &[u8] = &[
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
    0x0E, 0x0F,
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B,
    0x1C,
    0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29,
    0x2B,
    0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35,
    0x39,
    0x56,
];

/// US layout: ANSI QWERTY, no AltGr plane.
pub const US: &[KeyEntry] = &[
    KeyEntry { make: 0x02, unshifted: Some('1'), shifted: Some('!'), altgr: None },
    KeyEntry { make: 0x03, unshifted: Some('2'), shifted: Some('@'), altgr: None },
    KeyEntry { make: 0x04, unshifted: Some('3'), shifted: Some('#'), altgr: None },
    KeyEntry { make: 0x05, unshifted: Some('4'), shifted: Some('$'), altgr: None },
    KeyEntry { make: 0x06, unshifted: Some('5'), shifted: Some('%'), altgr: None },
    KeyEntry { make: 0x07, unshifted: Some('6'), shifted: Some('^'), altgr: None },
    KeyEntry { make: 0x08, unshifted: Some('7'), shifted: Some('&'), altgr: None },
    KeyEntry { make: 0x09, unshifted: Some('8'), shifted: Some('*'), altgr: None },
    KeyEntry { make: 0x0A, unshifted: Some('9'), shifted: Some('('), altgr: None },
    KeyEntry { make: 0x0B, unshifted: Some('0'), shifted: Some(')'), altgr: None },
    KeyEntry { make: 0x0C, unshifted: Some('-'), shifted: Some('_'), altgr: None },
    KeyEntry { make: 0x0D, unshifted: Some('='), shifted: Some('+'), altgr: None },
    KeyEntry { make: 0x0E, unshifted: Some('\u{8}'), shifted: Some('\u{8}'), altgr: None },
    KeyEntry { make: 0x0F, unshifted: Some('\t'), shifted: Some('\t'), altgr: None },
    KeyEntry { make: 0x10, unshifted: Some('q'), shifted: Some('Q'), altgr: None },
    KeyEntry { make: 0x11, unshifted: Some('w'), shifted: Some('W'), altgr: None },
    KeyEntry { make: 0x12, unshifted: Some('e'), shifted: Some('E'), altgr: None },
    KeyEntry { make: 0x13, unshifted: Some('r'), shifted: Some('R'), altgr: None },
    KeyEntry { make: 0x14, unshifted: Some('t'), shifted: Some('T'), altgr: None },
    KeyEntry { make: 0x15, unshifted: Some('y'), shifted: Some('Y'), altgr: None },
    KeyEntry { make: 0x16, unshifted: Some('u'), shifted: Some('U'), altgr: None },
    KeyEntry { make: 0x17, unshifted: Some('i'), shifted: Some('I'), altgr: None },
    KeyEntry { make: 0x18, unshifted: Some('o'), shifted: Some('O'), altgr: None },
    KeyEntry { make: 0x19, unshifted: Some('p'), shifted: Some('P'), altgr: None },
    KeyEntry { make: 0x1A, unshifted: Some('['), shifted: Some('{'), altgr: None },
    KeyEntry { make: 0x1B, unshifted: Some(']'), shifted: Some('}'), altgr: None },
    KeyEntry { make: 0x1C, unshifted: Some('\r'), shifted: Some('\r'), altgr: None },
    KeyEntry { make: 0x1E, unshifted: Some('a'), shifted: Some('A'), altgr: None },
    KeyEntry { make: 0x1F, unshifted: Some('s'), shifted: Some('S'), altgr: None },
    KeyEntry { make: 0x20, unshifted: Some('d'), shifted: Some('D'), altgr: None },
    KeyEntry { make: 0x21, unshifted: Some('f'), shifted: Some('F'), altgr: None },
    KeyEntry { make: 0x22, unshifted: Some('g'), shifted: Some('G'), altgr: None },
    KeyEntry { make: 0x23, unshifted: Some('h'), shifted: Some('H'), altgr: None },
    KeyEntry { make: 0x24, unshifted: Some('j'), shifted: Some('J'), altgr: None },
    KeyEntry { make: 0x25, unshifted: Some('k'), shifted: Some('K'), altgr: None },
    KeyEntry { make: 0x26, unshifted: Some('l'), shifted: Some('L'), altgr: None },
    KeyEntry { make: 0x27, unshifted: Some(';'), shifted: Some(':'), altgr: None },
    KeyEntry { make: 0x28, unshifted: Some('\''), shifted: Some('"'), altgr: None },
    KeyEntry { make: 0x29, unshifted: Some('`'), shifted: Some('~'), altgr: None },
    KeyEntry { make: 0x2B, unshifted: Some('\\'), shifted: Some('|'), altgr: None },
    KeyEntry { make: 0x2C, unshifted: Some('z'), shifted: Some('Z'), altgr: None },
    KeyEntry { make: 0x2D, unshifted: Some('x'), shifted: Some('X'), altgr: None },
    KeyEntry { make: 0x2E, unshifted: Some('c'), shifted: Some('C'), altgr: None },
    KeyEntry { make: 0x2F, unshifted: Some('v'), shifted: Some('V'), altgr: None },
    KeyEntry { make: 0x30, unshifted: Some('b'), shifted: Some('B'), altgr: None },
    KeyEntry { make: 0x31, unshifted: Some('n'), shifted: Some('N'), altgr: None },
    KeyEntry { make: 0x32, unshifted: Some('m'), shifted: Some('M'), altgr: None },
    KeyEntry { make: 0x33, unshifted: Some(','), shifted: Some('<'), altgr: None },
    KeyEntry { make: 0x34, unshifted: Some('.'), shifted: Some('>'), altgr: None },
    KeyEntry { make: 0x35, unshifted: Some('/'), shifted: Some('?'), altgr: None },
    KeyEntry { make: 0x39, unshifted: Some(' '), shifted: Some(' '), altgr: None },
    KeyEntry { make: 0x56, unshifted: Some('\\'), shifted: Some('|'), altgr: None },
];

/// German layout: QWERTZ from the Linux `de(nodeadkeys)` table.
///
/// Dead keys are replaced by their spacing forms so every key yields a
/// character immediately: `^` on the key left of `1`, `´` and `` ` `` on the
/// key right of `ß`, `¨` and `^` on `ü`/`ä`. The AltGr plane keeps the
/// documented German symbols (`@`, `€`, `{`, `[`, `]`, `}`, `\`, `~`, `|`,
/// `µ`, ...), including the inherited Latin letters from XKB's `latin(type4)`.
pub const DE: &[KeyEntry] = &[
    KeyEntry { make: 0x02, unshifted: Some('1'), shifted: Some('!'), altgr: Some('¹') },
    KeyEntry { make: 0x03, unshifted: Some('2'), shifted: Some('"'), altgr: Some('²') },
    KeyEntry { make: 0x04, unshifted: Some('3'), shifted: Some('§'), altgr: Some('³') },
    KeyEntry { make: 0x05, unshifted: Some('4'), shifted: Some('$'), altgr: Some('¼') },
    KeyEntry { make: 0x06, unshifted: Some('5'), shifted: Some('%'), altgr: Some('½') },
    KeyEntry { make: 0x07, unshifted: Some('6'), shifted: Some('&'), altgr: Some('¬') },
    KeyEntry { make: 0x08, unshifted: Some('7'), shifted: Some('/'), altgr: Some('{') },
    KeyEntry { make: 0x09, unshifted: Some('8'), shifted: Some('('), altgr: Some('[') },
    KeyEntry { make: 0x0A, unshifted: Some('9'), shifted: Some(')'), altgr: Some(']') },
    KeyEntry { make: 0x0B, unshifted: Some('0'), shifted: Some('='), altgr: Some('}') },
    KeyEntry { make: 0x0C, unshifted: Some('ß'), shifted: Some('?'), altgr: Some('\\') },
    KeyEntry { make: 0x0D, unshifted: Some('´'), shifted: Some('`'), altgr: Some('¸') },
    KeyEntry { make: 0x0E, unshifted: Some('\u{8}'), shifted: Some('\u{8}'), altgr: None },
    KeyEntry { make: 0x0F, unshifted: Some('\t'), shifted: Some('\t'), altgr: None },
    KeyEntry { make: 0x10, unshifted: Some('q'), shifted: Some('Q'), altgr: Some('@') },
    KeyEntry { make: 0x11, unshifted: Some('w'), shifted: Some('W'), altgr: Some('ł') },
    KeyEntry { make: 0x12, unshifted: Some('e'), shifted: Some('E'), altgr: Some('€') },
    KeyEntry { make: 0x13, unshifted: Some('r'), shifted: Some('R'), altgr: Some('¶') },
    KeyEntry { make: 0x14, unshifted: Some('t'), shifted: Some('T'), altgr: Some('ŧ') },
    KeyEntry { make: 0x15, unshifted: Some('z'), shifted: Some('Z'), altgr: Some('←') },
    KeyEntry { make: 0x16, unshifted: Some('u'), shifted: Some('U'), altgr: Some('↓') },
    KeyEntry { make: 0x17, unshifted: Some('i'), shifted: Some('I'), altgr: Some('→') },
    KeyEntry { make: 0x18, unshifted: Some('o'), shifted: Some('O'), altgr: Some('ø') },
    KeyEntry { make: 0x19, unshifted: Some('p'), shifted: Some('P'), altgr: Some('þ') },
    KeyEntry { make: 0x1A, unshifted: Some('ü'), shifted: Some('Ü'), altgr: Some('¨') },
    KeyEntry { make: 0x1B, unshifted: Some('+'), shifted: Some('*'), altgr: Some('~') },
    KeyEntry { make: 0x1C, unshifted: Some('\r'), shifted: Some('\r'), altgr: None },
    KeyEntry { make: 0x1E, unshifted: Some('a'), shifted: Some('A'), altgr: Some('æ') },
    KeyEntry { make: 0x1F, unshifted: Some('s'), shifted: Some('S'), altgr: Some('ſ') },
    KeyEntry { make: 0x20, unshifted: Some('d'), shifted: Some('D'), altgr: Some('ð') },
    KeyEntry { make: 0x21, unshifted: Some('f'), shifted: Some('F'), altgr: Some('đ') },
    KeyEntry { make: 0x22, unshifted: Some('g'), shifted: Some('G'), altgr: Some('ŋ') },
    KeyEntry { make: 0x23, unshifted: Some('h'), shifted: Some('H'), altgr: Some('ħ') },
    KeyEntry { make: 0x24, unshifted: Some('j'), shifted: Some('J'), altgr: Some('ʒ') },
    KeyEntry { make: 0x25, unshifted: Some('k'), shifted: Some('K'), altgr: Some('ĸ') },
    KeyEntry { make: 0x26, unshifted: Some('l'), shifted: Some('L'), altgr: Some('ł') },
    KeyEntry { make: 0x27, unshifted: Some('ö'), shifted: Some('Ö'), altgr: Some('˝') },
    KeyEntry { make: 0x28, unshifted: Some('ä'), shifted: Some('Ä'), altgr: Some('^') },
    KeyEntry { make: 0x29, unshifted: Some('^'), shifted: Some('°'), altgr: Some('¬') },
    KeyEntry { make: 0x2B, unshifted: Some('#'), shifted: Some('\''), altgr: Some('’') },
    KeyEntry { make: 0x2C, unshifted: Some('y'), shifted: Some('Y'), altgr: Some('»') },
    KeyEntry { make: 0x2D, unshifted: Some('x'), shifted: Some('X'), altgr: Some('«') },
    KeyEntry { make: 0x2E, unshifted: Some('c'), shifted: Some('C'), altgr: Some('¢') },
    KeyEntry { make: 0x2F, unshifted: Some('v'), shifted: Some('V'), altgr: Some('„') },
    KeyEntry { make: 0x30, unshifted: Some('b'), shifted: Some('B'), altgr: Some('“') },
    KeyEntry { make: 0x31, unshifted: Some('n'), shifted: Some('N'), altgr: Some('n') },
    KeyEntry { make: 0x32, unshifted: Some('m'), shifted: Some('M'), altgr: Some('µ') },
    KeyEntry { make: 0x33, unshifted: Some(','), shifted: Some(';'), altgr: Some('·') },
    KeyEntry { make: 0x34, unshifted: Some('.'), shifted: Some(':'), altgr: Some('…') },
    KeyEntry { make: 0x35, unshifted: Some('-'), shifted: Some('_'), altgr: Some('–') },
    KeyEntry { make: 0x39, unshifted: Some(' '), shifted: Some(' '), altgr: None },
    KeyEntry { make: 0x56, unshifted: Some('<'), shifted: Some('>'), altgr: Some('|') },
];

/// Look up one row by set-1 make code in the active table.
pub fn entry(layout: Layout, make: u8) -> Option<&'static KeyEntry> {
    layout.table().iter().find(|entry| entry.make == make)
}

/// Modifier state for one key press. The caller owns the latches because PS/2
/// and USB track them in different ways.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mods {
    pub shift: bool,
    pub caps: bool,
    pub control: bool,
    pub altgr: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        shift: false,
        caps: false,
        control: false,
        altgr: false,
    };

    pub const SHIFT: Mods = Mods {
        shift: true,
        caps: false,
        control: false,
        altgr: false,
    };

    pub const ALTGR: Mods = Mods {
        shift: false,
        caps: false,
        control: false,
        altgr: true,
    };

    pub const CONTROL: Mods = Mods {
        shift: false,
        caps: false,
        control: true,
        altgr: false,
    };
}

/// Swap the case of a letter the two layouts can produce.
fn swap_case(ch: char) -> char {
    match ch {
        'a'..='z' => ch.to_ascii_uppercase(),
        'A'..='Z' => ch.to_ascii_lowercase(),
        'ä' => 'Ä',
        'Ä' => 'ä',
        'ö' => 'Ö',
        'Ö' => 'ö',
        'ü' => 'Ü',
        'Ü' => 'ü',
        'ß' => 'ẞ',
        'ẞ' => 'ß',
        other => other,
    }
}

/// True when Caps Lock applies to this character in this layout.
fn is_alpha(ch: char) -> bool {
    ch.is_alphabetic()
}

/// Control byte for a character, as the shell expects from a terminal.
pub fn control(ch: char) -> Option<u8> {
    if ch.is_ascii_alphabetic() {
        return Some(ch.to_ascii_uppercase() as u8 - b'A' + 1);
    }
    match ch {
        '[' => Some(0x1B),
        '\\' => Some(0x1C),
        ']' => Some(0x1D),
        '^' => Some(0x1E),
        '_' => Some(0x1F),
        _ => None,
    }
}

/// Character produced by one make code on `layout` with `mods`.
///
/// The layout table is the only source of characters. Caps Lock only toggles
/// alphabetic keys; Control wins over the glyph; AltGr selects the third
/// plane and returns `None` when that key has no AltGr character.
pub fn char_for(layout: Layout, make: u8, mods: Mods) -> Option<char> {
    let row = entry(layout, make)?;
    if mods.altgr {
        return row.altgr;
    }
    let mut ch = if mods.shift { row.shifted } else { row.unshifted }?;
    if mods.caps && is_alpha(ch) {
        ch = swap_case(ch);
    }
    if mods.control {
        return control(ch).map(|byte| byte as char);
    }
    Some(ch)
}

/// UTF-8 bytes produced by one make code, written into `out`.
///
/// Returns the number of bytes, or 0 when the key has no character or the
/// modifier combination produces a control byte (which is returned in `out[0]`
/// by [`byte_for_make`] for the old callers).
pub fn encode_key(layout: Layout, make: u8, mods: Mods, out: &mut [u8; 4]) -> usize {
    let Some(ch) = char_for(layout, make, mods) else {
        return 0;
    };
    if mods.control {
        if let Some(byte) = control(ch) {
            out[0] = byte;
            return 1;
        }
    }
    ch.encode_utf8(out).len()
}

/// Old single-byte entry point kept for the existing callers and tests.
///
/// Returns the ASCII byte of the key when the current layout produces one.
/// Multi-byte characters return `None`; new code uses [`encode_key`] so it
/// receives all UTF-8 bytes.
pub fn byte_for_make(make: u8, shift: bool, caps: bool, control_key: bool) -> Option<u8> {
    let mods = Mods {
        shift,
        caps,
        control: control_key,
        altgr: false,
    };
    let ch = char_for(current(), make, mods)?;
    let code = ch as u32;
    if code <= 0x7F {
        Some(code as u8)
    } else {
        None
    }
}

/// Terminal sequence for a key that has no character. F2, F5 and Delete use
/// the same escape sequences a serial terminal sends, so the Files window sees
/// one encoding from serial, PS/2 and USB.
pub fn sequence_for_make(make: u8) -> Option<&'static [u8]> {
    match make {
        0x3C => Some(b"\x1b[12~"),
        0x3F => Some(b"\x1b[15~"),
        0x53 => Some(b"\x1b[3~"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Current layout and runtime switching
// ---------------------------------------------------------------------------

/// 0 = US, 1 = DE. Default is US.
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The layout every input path translates through right now.
pub fn current() -> Layout {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Layout::De,
        _ => Layout::Us,
    }
}

/// Select a layout without touching the settings store.
pub fn set_current(layout: Layout) {
    let value = match layout {
        Layout::Us => 0,
        Layout::De => 1,
    };
    CURRENT.store(value, Ordering::Relaxed);
}

/// Switch to the other layout and return the new one.
pub fn toggle() -> Layout {
    let next = current().other();
    set_current(next);
    next
}

/// The key combination that switches layouts: Ctrl+Alt+L (left Alt).
///
/// Kept as a pure predicate so the host tests can check it and the PS/2 and
/// USB paths use the same rule.
pub fn is_switch_combo(make: u8, control: bool, left_alt: bool, altgr: bool) -> bool {
    make == 0x26 && control && left_alt && !altgr
}

// ---------------------------------------------------------------------------
// Persistence in /etc/settings.conf
// ---------------------------------------------------------------------------

/// The little bit of storage the layout needs. The kernel passes a VFS-backed
/// store, the host tests pass a `Vec`. The method set matches the settings
/// module's store so one implementation can serve both.
pub trait Store {
    fn read(&mut self, path: &str) -> Option<Vec<u8>>;
    fn write(&mut self, path: &str, bytes: &[u8]) -> bool;
}

/// Read the layout from a settings file. `None` means the file has no usable
/// `layout` line and the default (US) stays.
pub fn parse_settings(text: &str) -> Option<Layout> {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == LAYOUT_KEY {
            return Layout::parse(value.trim());
        }
    }
    None
}

/// Return `text` with `layout=<token>` set, preserving every other line.
///
/// The existing layout line is replaced in place; when the file has none, a
/// new line is appended after it. Comments and unrelated settings are never
/// rewritten.
pub fn with_layout(text: &str, layout: Layout) -> String {
    let mut out = String::new();
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let is_layout = body
            .split('#')
            .next()
            .unwrap_or("")
            .split_once('=')
            .map(|(key, _)| key.trim() == LAYOUT_KEY)
            .unwrap_or(false);
        if is_layout && !replaced {
            out.push_str(LAYOUT_KEY);
            out.push('=');
            out.push_str(layout.token());
            out.push('\n');
            replaced = true;
        } else {
            out.push_str(line);
        }
    }
    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(LAYOUT_KEY);
        out.push('=');
        out.push_str(layout.token());
        out.push('\n');
    }
    out
}

/// Load the layout through a store. A missing or unreadable file keeps US.
pub fn load_layout(store: &mut dyn Store) -> Layout {
    let Some(bytes) = store.read(SETTINGS_PATH) else {
        return Layout::Us;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return Layout::Us;
    };
    parse_settings(text).unwrap_or(Layout::Us)
}

/// Save the layout through a store, keeping the other settings in the file.
pub fn save_layout(store: &mut dyn Store, layout: Layout) -> bool {
    let text = store
        .read(SETTINGS_PATH)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    let updated = with_layout(&text, layout);
    store.write(SETTINGS_PATH, updated.as_bytes())
}

/// VFS-backed settings store for the kernel.
#[cfg(any(target_os = "none", target_os = "uefi"))]
struct FileStore;

#[cfg(any(target_os = "none", target_os = "uefi"))]
impl Store for FileStore {
    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        crate::vfs::read_file(path, 0, 0).ok()
    }

    fn write(&mut self, path: &str, bytes: &[u8]) -> bool {
        crate::vfs::write_file(path, bytes, 0, 0).is_ok()
    }
}

/// Load the saved layout at boot and make it current.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn restore() -> Layout {
    let mut store = FileStore;
    let layout = load_layout(&mut store);
    set_current(layout);
    layout
}

/// Persist the current layout to the settings file.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn persist() -> bool {
    let mut store = FileStore;
    save_layout(&mut store, current())
}

/// Host builds have no VFS, so switching stays in memory and the persistence
/// functions are tested through [`save_layout`] and [`load_layout`].
#[cfg(not(any(target_os = "none", target_os = "uefi")))]
pub fn restore() -> Layout {
    current()
}

#[cfg(not(any(target_os = "none", target_os = "uefi")))]
pub fn persist() -> bool {
    false
}

/// Switch layout and persist it. The store write is best effort: the layout
/// changes in memory even when the disk is read-only.
pub fn set_and_save(layout: Layout) -> bool {
    set_current(layout);
    persist()
}

/// Runtime key combination: toggle, persist, and return the new layout.
pub fn toggle_and_save() -> Layout {
    let next = toggle();
    persist();
    next
}
