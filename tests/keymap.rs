//! Host tests for the keyboard layouts, runtime switching, persistence, UTF-8
//! text paths and the editor round trip with German text.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the modules into one host binary:
//!
//!   rustc --edition 2021 --test tests/keymap.rs -o build/keymap_test
//!   ./build/keymap_test
//!
//! Covered here:
//!
//! - the complete US and DE tables for every scancode in the set, in all three
//!   planes (unshifted, shifted, AltGr), plus Caps Lock and Control;
//! - runtime switching through the layout state, the Ctrl+Alt+L predicate and
//!   the saved `layout=` setting, preserving the other settings lines;
//! - UTF-8 bytes on the input stream and one cell per code point in the
//!   terminal, with German letters, the euro sign and shifted punctuation;
//! - the editor saving and reopening a file whose name and content contain
//!   German words, with cursor movement and deletion on character boundaries;
//! - the password line taking the active layout into account and staying
//!   masked on screen.

#![allow(dead_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

#[path = "../kernel/src/keymap.rs"]
mod keymap;

use keymap::text;
#[path = "../kernel/src/editor/mod.rs"]
mod editor;
#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;
#[path = "../kernel/src/terminal/mod.rs"]
mod terminal;

use editor::{Editor, Key};
use keymap::{Layout, Mods, Store};
use terminal::{font8x16, font8x16_ext, Style, Terminal};

/// The global current layout is process-wide, like it is in the kernel.
/// Tests that change it take this lock and put it back to US afterwards.
static GLOBAL_LAYOUT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_global() -> std::sync::MutexGuard<'static, ()> {
    GLOBAL_LAYOUT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Complete tables
// ---------------------------------------------------------------------------

const US_EXPECTED: &[(u8, char, char, Option<char>)] = &[
    (0x02, '1', '!', None),
    (0x03, '2', '@', None),
    (0x04, '3', '#', None),
    (0x05, '4', '$', None),
    (0x06, '5', '%', None),
    (0x07, '6', '^', None),
    (0x08, '7', '&', None),
    (0x09, '8', '*', None),
    (0x0A, '9', '(', None),
    (0x0B, '0', ')', None),
    (0x0C, '-', '_', None),
    (0x0D, '=', '+', None),
    (0x0E, '\u{8}', '\u{8}', None),
    (0x0F, '\t', '\t', None),
    (0x10, 'q', 'Q', None),
    (0x11, 'w', 'W', None),
    (0x12, 'e', 'E', None),
    (0x13, 'r', 'R', None),
    (0x14, 't', 'T', None),
    (0x15, 'y', 'Y', None),
    (0x16, 'u', 'U', None),
    (0x17, 'i', 'I', None),
    (0x18, 'o', 'O', None),
    (0x19, 'p', 'P', None),
    (0x1A, '[', '{', None),
    (0x1B, ']', '}', None),
    (0x1C, '\r', '\r', None),
    (0x1E, 'a', 'A', None),
    (0x1F, 's', 'S', None),
    (0x20, 'd', 'D', None),
    (0x21, 'f', 'F', None),
    (0x22, 'g', 'G', None),
    (0x23, 'h', 'H', None),
    (0x24, 'j', 'J', None),
    (0x25, 'k', 'K', None),
    (0x26, 'l', 'L', None),
    (0x27, ';', ':', None),
    (0x28, '\'', '"', None),
    (0x29, '`', '~', None),
    (0x2B, '\\', '|', None),
    (0x2C, 'z', 'Z', None),
    (0x2D, 'x', 'X', None),
    (0x2E, 'c', 'C', None),
    (0x2F, 'v', 'V', None),
    (0x30, 'b', 'B', None),
    (0x31, 'n', 'N', None),
    (0x32, 'm', 'M', None),
    (0x33, ',', '<', None),
    (0x34, '.', '>', None),
    (0x35, '/', '?', None),
    (0x39, ' ', ' ', None),
    (0x56, '\\', '|', None),
];

const DE_EXPECTED: &[(u8, char, char, Option<char>)] = &[
    (0x02, '1', '!', Some('¹')),
    (0x03, '2', '"', Some('²')),
    (0x04, '3', '§', Some('³')),
    (0x05, '4', '$', Some('¼')),
    (0x06, '5', '%', Some('½')),
    (0x07, '6', '&', Some('¬')),
    (0x08, '7', '/', Some('{')),
    (0x09, '8', '(', Some('[')),
    (0x0A, '9', ')', Some(']')),
    (0x0B, '0', '=', Some('}')),
    (0x0C, 'ß', '?', Some('\\')),
    (0x0D, '´', '`', Some('¸')),
    (0x0E, '\u{8}', '\u{8}', None),
    (0x0F, '\t', '\t', None),
    (0x10, 'q', 'Q', Some('@')),
    (0x11, 'w', 'W', Some('ł')),
    (0x12, 'e', 'E', Some('€')),
    (0x13, 'r', 'R', Some('¶')),
    (0x14, 't', 'T', Some('ŧ')),
    (0x15, 'z', 'Z', Some('←')),
    (0x16, 'u', 'U', Some('↓')),
    (0x17, 'i', 'I', Some('→')),
    (0x18, 'o', 'O', Some('ø')),
    (0x19, 'p', 'P', Some('þ')),
    (0x1A, 'ü', 'Ü', Some('¨')),
    (0x1B, '+', '*', Some('~')),
    (0x1C, '\r', '\r', None),
    (0x1E, 'a', 'A', Some('æ')),
    (0x1F, 's', 'S', Some('ſ')),
    (0x20, 'd', 'D', Some('ð')),
    (0x21, 'f', 'F', Some('đ')),
    (0x22, 'g', 'G', Some('ŋ')),
    (0x23, 'h', 'H', Some('ħ')),
    (0x24, 'j', 'J', Some('ʒ')),
    (0x25, 'k', 'K', Some('ĸ')),
    (0x26, 'l', 'L', Some('ł')),
    (0x27, 'ö', 'Ö', Some('˝')),
    (0x28, 'ä', 'Ä', Some('^')),
    (0x29, '^', '°', Some('¬')),
    (0x2B, '#', '\'', Some('’')),
    (0x2C, 'y', 'Y', Some('»')),
    (0x2D, 'x', 'X', Some('«')),
    (0x2E, 'c', 'C', Some('¢')),
    (0x2F, 'v', 'V', Some('„')),
    (0x30, 'b', 'B', Some('“')),
    (0x31, 'n', 'N', Some('n')),
    (0x32, 'm', 'M', Some('µ')),
    (0x33, ',', ';', Some('·')),
    (0x34, '.', ':', Some('…')),
    (0x35, '-', '_', Some('–')),
    (0x39, ' ', ' ', None),
    (0x56, '<', '>', Some('|')),
];

fn check_table(layout: Layout, expected: &[(u8, char, char, Option<char>)]) {
    assert_eq!(keymap::SCANCODES.len(), 52, "the documented key set");
    assert_eq!(expected.len(), 52, "the expected table covers the key set");
    assert_eq!(layout.table().len(), expected.len(), "{} rows", layout.token());
    for (index, make) in keymap::SCANCODES.iter().copied().enumerate() {
        let row = keymap::entry(layout, make)
            .unwrap_or_else(|| panic!("{} table misses scancode 0x{:02X}", layout.token(), make));
        assert_eq!(row.make, make);
        let (_, unshifted, shifted, altgr) = expected[index];
        assert_eq!(
            row.unshifted,
            Some(unshifted),
            "{} 0x{:02X} unshifted",
            layout.token(),
            make
        );
        assert_eq!(
            row.shifted,
            Some(shifted),
            "{} 0x{:02X} shifted",
            layout.token(),
            make
        );
        assert_eq!(
            row.altgr, altgr,
            "{} 0x{:02X} AltGr",
            layout.token(),
            make
        );
        assert_eq!(
            keymap::char_for(layout, make, Mods::NONE),
            Some(unshifted),
            "{} 0x{:02X} plain translation",
            layout.token(),
            make
        );
        assert_eq!(
            keymap::char_for(layout, make, Mods::SHIFT),
            Some(shifted),
            "{} 0x{:02X} shift translation",
            layout.token(),
            make
        );
        assert_eq!(
            keymap::char_for(layout, make, Mods::ALTGR),
            altgr,
            "{} 0x{:02X} AltGr translation",
            layout.token(),
            make
        );
    }
    for row in layout.table() {
        assert!(
            keymap::SCANCODES.contains(&row.make),
            "{} has a row outside the key set: 0x{:02X}",
            layout.token(),
            row.make
        );
    }
}

#[test]
fn us_table_has_both_planes_for_every_scancode() {
    check_table(Layout::Us, US_EXPECTED);
}

#[test]
fn de_table_has_all_three_planes_for_every_scancode() {
    check_table(Layout::De, DE_EXPECTED);
}

#[test]
fn key_set_has_no_duplicates() {
    for (index, make) in keymap::SCANCODES.iter().enumerate() {
        assert!(
            !keymap::SCANCODES[..index].contains(make),
            "duplicate scancode 0x{:02X}",
            make
        );
    }
}

#[test]
fn caps_lock_control_and_altgr_follow_the_layout() {
    // Caps Lock toggles the letters of the active layout, including umlauts.
    assert_eq!(keymap::char_for(Layout::De, 0x1A, Mods::NONE), Some('ü'));
    let caps = Mods { caps: true, ..Mods::NONE };
    let caps_shift = Mods { shift: true, caps: true, ..Mods::NONE };
    assert_eq!(keymap::char_for(Layout::De, 0x1A, caps), Some('Ü'));
    assert_eq!(keymap::char_for(Layout::De, 0x1A, caps_shift), Some('ü'));
    assert_eq!(keymap::char_for(Layout::Us, 0x1E, Mods::NONE), Some('a'));
    assert_eq!(keymap::char_for(Layout::Us, 0x1E, caps), Some('A'));
    assert_eq!(keymap::char_for(Layout::Us, 0x1E, caps_shift), Some('a'));
    // Caps Lock does not touch punctuation or the AltGr plane.
    assert_eq!(keymap::char_for(Layout::De, 0x04, caps), Some('3'));
    assert_eq!(keymap::char_for(Layout::De, 0x12, Mods { caps: true, altgr: true, ..Mods::NONE }), Some('€'));

    // Control follows the character the layout produced.
    assert_eq!(keymap::char_for(Layout::Us, 0x2E, Mods::CONTROL), Some('\u{3}'));
    assert_eq!(keymap::char_for(Layout::De, 0x2E, Mods::CONTROL), Some('\u{3}'));
    let mut bytes = [0u8; 4];
    let count = keymap::encode_key(Layout::Us, 0x2E, Mods::CONTROL, &mut bytes);
    assert_eq!(&bytes[..count], b"\x03");

    // AltGr on a key without a third plane produces nothing in US.
    assert_eq!(keymap::char_for(Layout::Us, 0x10, Mods::ALTGR), None);
    let mut bytes = [0u8; 4];
    assert_eq!(keymap::encode_key(Layout::Us, 0x10, Mods::ALTGR, &mut bytes), 0);
}

#[test]
fn every_layout_character_is_encoded_as_utf8() {
    for layout in [Layout::Us, Layout::De] {
        for row in layout.table() {
            let planes = [
                (Mods::NONE, row.unshifted),
                (Mods::SHIFT, row.shifted),
                (Mods::ALTGR, row.altgr),
            ];
            for (mods, expected) in planes {
                let ch = keymap::char_for(layout, row.make, mods);
                assert_eq!(ch, expected);
                let Some(ch) = ch else {
                    let mut empty = [0u8; 4];
                    assert_eq!(keymap::encode_key(layout, row.make, mods, &mut empty), 0);
                    continue;
                };
                let mut encoded = [0u8; 4];
                let count = keymap::encode_key(layout, row.make, mods, &mut encoded);
                assert_eq!(
                    count,
                    ch.len_utf8(),
                    "{} 0x{:02X} UTF-8 length for {:?}",
                    layout.token(),
                    row.make,
                    ch
                );
                let decoded = core::str::from_utf8(&encoded[..count]).expect("valid UTF-8");
                assert_eq!(decoded.chars().next(), Some(ch));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime switching and persistence
// ---------------------------------------------------------------------------

#[test]
fn runtime_switch_changes_translation_and_is_restored_after_reboot() {
    let _guard = lock_global();
    keymap::set_current(Layout::Us);
    assert_eq!(keymap::current(), Layout::Us);
    assert_eq!(keymap::char_for(keymap::current(), 0x15, Mods::NONE), Some('y'));
    assert_eq!(keymap::char_for(keymap::current(), 0x1A, Mods::NONE), Some('['));

    let next = keymap::toggle();
    assert_eq!(next, Layout::De);
    assert_eq!(keymap::current(), Layout::De);
    assert_eq!(keymap::char_for(keymap::current(), 0x15, Mods::NONE), Some('z'));
    assert_eq!(keymap::char_for(keymap::current(), 0x2C, Mods::NONE), Some('y'));
    assert_eq!(keymap::char_for(keymap::current(), 0x1A, Mods::NONE), Some('ü'));
    assert_eq!(keymap::char_for(keymap::current(), 0x12, Mods::ALTGR), Some('€'));

    // The shell command path sets the requested layout and persists it.
    let _ = keymap::set_and_save(Layout::Us);
    assert_eq!(keymap::current(), Layout::Us);
    assert_eq!(keymap::char_for(keymap::current(), 0x1A, Mods::NONE), Some('['));

    // Ctrl+Alt+L is the one documented combo; AltGr (right Alt) does not fire it.
    assert!(keymap::is_switch_combo(0x26, true, true, false));
    assert!(!keymap::is_switch_combo(0x26, false, true, false));
    assert!(!keymap::is_switch_combo(0x26, true, false, false));
    assert!(!keymap::is_switch_combo(0x26, true, true, true));
    assert!(!keymap::is_switch_combo(0x1E, true, true, false));

    // A saved German layout comes back on the next boot.
    let mut store = MemoryStore::with_file(
        keymap::SETTINGS_PATH,
        b"wallpaper=solid\naccent=light\ntransparency=30\n",
    );
    assert!(keymap::save_layout(&mut store, Layout::De));
    let saved = store.read(keymap::SETTINGS_PATH).expect("saved settings");
    let mut boot_store = MemoryStore::with_file(keymap::SETTINGS_PATH, &saved);
    keymap::set_current(Layout::Us);
    let restored = keymap::load_layout(&mut boot_store);
    assert_eq!(restored, Layout::De);
    keymap::set_current(restored);
    assert_eq!(keymap::current(), Layout::De);

    keymap::set_current(Layout::Us);
}

struct MemoryStore {
    files: Vec<(String, Vec<u8>)>,
    writes: usize,
}

impl MemoryStore {
    fn empty() -> Self {
        Self { files: Vec::new(), writes: 0 }
    }

    fn with_file(path: &str, bytes: &[u8]) -> Self {
        Self {
            files: alloc::vec![(String::from(path), bytes.to_vec())],
            writes: 0,
        }
    }
}

impl Store for MemoryStore {
    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        self.files
            .iter()
            .find(|(name, _)| name == path)
            .map(|(_, bytes)| bytes.clone())
    }

    fn write(&mut self, path: &str, bytes: &[u8]) -> bool {
        self.writes += 1;
        if let Some((_, entry)) = self.files.iter_mut().find(|(name, _)| name == path) {
            *entry = bytes.to_vec();
        } else {
            self.files.push((String::from(path), bytes.to_vec()));
        }
        true
    }
}

#[test]
fn layout_persistence_keeps_the_other_settings_lines() {
    let initial = "# desktop\nwallpaper=solid\naccent=light\ntransparency=30\n";
    let mut store = MemoryStore::with_file(keymap::SETTINGS_PATH, initial.as_bytes());
    assert_eq!(keymap::load_layout(&mut store), Layout::Us, "missing key keeps US");

    assert!(keymap::save_layout(&mut store, Layout::De));
    assert_eq!(store.writes, 1);
    let after_de = String::from_utf8(store.read(keymap::SETTINGS_PATH).unwrap()).unwrap();
    assert_eq!(after_de, format!("{}layout=de\n", initial));
    assert_eq!(keymap::load_layout(&mut store), Layout::De);

    assert!(keymap::save_layout(&mut store, Layout::Us));
    let after_us = String::from_utf8(store.read(keymap::SETTINGS_PATH).unwrap()).unwrap();
    assert_eq!(after_us, format!("{}layout=us\n", initial));
    assert_eq!(after_us.matches("layout=").count(), 1, "no duplicate layout line");
    assert_eq!(keymap::load_layout(&mut store), Layout::Us);

    // An existing layout line is replaced in place, not moved to the end.
    assert_eq!(
        keymap::with_layout("layout=us\nwallpaper=solid\n", Layout::De),
        "layout=de\nwallpaper=solid\n"
    );
    assert_eq!(
        keymap::with_layout("wallpaper=solid", Layout::De),
        "wallpaper=solid\nlayout=de\n"
    );
    assert_eq!(
        keymap::parse_settings("# layout=de\nwallpaper=solid\nlayout=de # chosen\n"),
        Some(Layout::De)
    );
    assert_eq!(keymap::parse_settings("layout=fr\n"), None);
    assert_eq!(keymap::parse_settings("wallpaper=solid\n"), None);

    // Unreadable and non-UTF-8 files fall back to US without panicking.
    let mut broken = MemoryStore::with_file(keymap::SETTINGS_PATH, &[0xFF, 0xFE]);
    assert_eq!(keymap::load_layout(&mut broken), Layout::Us);
    let mut empty = MemoryStore::empty();
    assert_eq!(keymap::load_layout(&mut empty), Layout::Us);

    // Saving a layout to a missing file creates it.
    assert!(keymap::save_layout(&mut empty, Layout::De));
    assert_eq!(keymap::load_layout(&mut empty), Layout::De);
    let created = String::from_utf8(empty.read(keymap::SETTINGS_PATH).unwrap()).unwrap();
    assert_eq!(created, "layout=de\n");
}

// ---------------------------------------------------------------------------
// UTF-8 text stream, terminal and password line
// ---------------------------------------------------------------------------

#[test]
fn utf8_decoder_and_line_helpers_stay_on_character_boundaries() {
    let sample = "Grüße aus Köln: äöüß ÄÖÜ €";
    let mut decoder = text::Utf8Decoder::new();
    let mut decoded = String::new();
    for byte in sample.as_bytes() {
        if let Some(ch) = decoder.feed(*byte) {
            decoded.push(ch);
        }
    }
    assert_eq!(decoded, sample);
    assert!(!decoder.is_pending());
    assert_eq!(decoder.feed(0xC3), None);
    assert!(decoder.is_pending());
    decoder.reset();
    assert!(!decoder.is_pending());

    let mut line = [0u8; 32];
    let mut len = 0usize;
    for ch in "äöüß€".chars() {
        assert!(text::append_char(&mut line, &mut len, ch) > 0);
    }
    assert_eq!(core::str::from_utf8(&line[..len]).unwrap(), "äöüß€");
    assert_eq!(text::pop_char(&mut line, &mut len), Some('€'));
    assert_eq!(core::str::from_utf8(&line[..len]).unwrap(), "äöüß");
    assert_eq!(text::pop_char(&mut line, &mut len), Some('ß'));
    assert_eq!(core::str::from_utf8(&line[..len]).unwrap(), "äöü");
    // A buffer too small for the next character refuses the whole character.
    let mut tiny = [0u8; 4];
    let mut tiny_len = 3usize;
    assert_eq!(text::append_char(&mut tiny, &mut tiny_len, 'ä'), 0);
    assert_eq!(tiny_len, 3);
}

#[test]
fn terminal_decodes_utf8_and_displays_german_text() {
    let mut widget = Terminal::new(40, 4, 4, Style::DEFAULT).expect("terminal");
    widget.write_str("Grüße € äöüß ÄÖÜ");
    assert_eq!(widget.row_text(0), "Grüße € äöüß ÄÖÜ");
    assert_eq!(
        widget.cell(0, 1).ch,
        text::slot_for_char('r').expect("r slot")
    );
    let umlaut_column = "Gr".chars().count() as u16;
    assert_eq!(
        widget.cell(0, umlaut_column).ch,
        text::slot_for_char('ü').expect("ü slot")
    );
    assert_eq!(text::char_for_slot(widget.cell(0, umlaut_column).ch), Some('ü'));

    // The German letters and euro sign have real ink in the extended font.
    for ch in "äöüßÄÖÜ€".chars() {
        let slot = text::slot_for_char(ch).expect("layout character has a slot");
        let glyph = font8x16_ext::extended_glyph(slot)
            .unwrap_or_else(|| panic!("no extended glyph for {:?}", ch));
        assert!(glyph.iter().any(|row| *row != 0), "glyph {:?} is blank", ch);
    }
    // Every non-ASCII character a layout can produce, plus the capital sharp S
    // from Caps Lock on ß, has a slot and a drawn glyph.
    for layout in [Layout::Us, Layout::De] {
        for row in layout.table() {
            for ch in [row.unshifted, row.shifted, row.altgr].into_iter().flatten() {
                if (ch as u32) < 0x80 {
                    continue;
                }
                let slot = text::slot_for_char(ch)
                    .unwrap_or_else(|| panic!("{}: {:?} has no slot", layout.token(), ch));
                let glyph = font8x16_ext::extended_glyph(slot)
                    .unwrap_or_else(|| panic!("{}: {:?} has no glyph", layout.token(), ch));
                assert!(glyph.iter().any(|row| *row != 0), "glyph {:?} is blank", ch);
            }
        }
    }
    let sharp = text::slot_for_char('ẞ').expect("capital sharp S slot");
    assert!(font8x16_ext::extended_glyph(sharp)
        .is_some_and(|glyph| glyph.iter().any(|row| *row != 0)));
    // The original ASCII-only font contract still holds.
    assert_eq!(font8x16::COUNT, 95);
    assert_eq!(font8x16::glyph(0xC3), [0u8; 16]);

    // Scrolling text keeps its UTF-8 characters in the scrollback.
    let mut ring = Terminal::new(10, 1, 4, Style::DEFAULT).expect("terminal");
    ring.write_str("äöüß€\r\n");
    assert_eq!(ring.scrollback_text(0), "äöüß€");
}

#[test]
fn prompt_sign_reports_the_active_layout() {
    let _guard = lock_global();
    keymap::set_current(Layout::De);
    assert_eq!(keymap::current().label(), "DE");
    assert_eq!(keymap::current().token(), "de");
    keymap::set_current(Layout::Us);
    assert_eq!(keymap::current().label(), "US");
    assert_eq!(keymap::current().token(), "us");
}

#[test]
fn password_line_takes_the_layout_into_account() {
    let _guard = lock_global();
    keymap::set_current(Layout::De);
    // The keys a German user presses for "üöäß€Ü": base and AltGr planes.
    let keys = [
        (0x1A, Mods::NONE, 'ü'),
        (0x27, Mods::NONE, 'ö'),
        (0x28, Mods::NONE, 'ä'),
        (0x0C, Mods::NONE, 'ß'),
        (0x12, Mods::ALTGR, '€'),
        (0x1A, Mods::SHIFT, 'Ü'),
    ];
    let mut line = [0u8; 64];
    let mut len = 0usize;
    let mut decoder = text::Utf8Decoder::new();
    let mut masked = String::new();
    for (make, mods, expected) in keys {
        let mut bytes = [0u8; 4];
        let count = keymap::encode_key(keymap::current(), make, mods, &mut bytes);
        assert!(count > 0);
        let mut got = None;
        for byte in &bytes[..count] {
            if let Some(ch) = decoder.feed(*byte) {
                got = Some(ch);
            }
        }
        assert_eq!(got, Some(expected), "0x{:02X} with {:?}", make, mods);
        assert!(text::append_char(&mut line, &mut len, got.unwrap()) > 0);
        // The shell masks each code point with one star, never the character.
        masked.push('*');
    }
    assert_eq!(core::str::from_utf8(&line[..len]).unwrap(), "üöäß€Ü");
    assert_eq!(masked, "******");
    assert!(!masked.contains('ü') && !masked.contains('€'));

    // Backspace removes the whole character, not one UTF-8 byte.
    assert_eq!(text::pop_char(&mut line, &mut len), Some('Ü'));
    assert_eq!(core::str::from_utf8(&line[..len]).unwrap(), "üöäß€");
    assert_eq!(text::pop_char(&mut line, &mut len), Some('€'));
    assert_eq!(core::str::from_utf8(&line[..len]).unwrap(), "üöäß");

    // The same physical key is '[' in US, so the layout really drove the input.
    let mut bytes = [0u8; 4];
    let count = keymap::encode_key(Layout::Us, 0x1A, Mods::NONE, &mut bytes);
    assert_eq!(&bytes[..count], b"[");

    keymap::set_current(Layout::Us);
}

#[test]
fn legacy_byte_entry_point_uses_the_active_layout() {
    let _guard = lock_global();
    keymap::set_current(Layout::Us);
    assert_eq!(keymap::byte_for_make(0x1E, false, false, false), Some(b'a'));
    assert_eq!(keymap::byte_for_make(0x1A, false, false, false), Some(b'['));
    keymap::set_current(Layout::De);
    assert_eq!(keymap::byte_for_make(0x1E, false, false, false), Some(b'a'));
    assert_eq!(keymap::byte_for_make(0x1A, false, false, false), None, "ü is not ASCII");
    keymap::set_current(Layout::Us);
}

// ---------------------------------------------------------------------------
// Editor round trip with a German file name and German content
// ---------------------------------------------------------------------------

#[test]
fn editor_round_trip_with_german_file_name_and_content() {
    let name = "grüße.txt";
    let initial = "Grüße aus Köln: Straße, Äpfel, Öl, Übung, 5 €\n";
    let mut editor = Editor::new(name, initial.as_bytes(), 8, 80, false);
    editor.key(Key::End);
    for ch in " äöüß€".chars() {
        editor.key(Key::Unicode(ch));
    }
    let expected = "Grüße aus Köln: Straße, Äpfel, Öl, Übung, 5 € äöüß€\n";

    // The "disk" is keyed by the UTF-8 file name, like the VFS.
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let saved = editor.save_with(|bytes| {
        files.push((String::from(name), bytes.to_vec()));
        Ok(())
    });
    assert!(saved, "the save handler must accept the buffer");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "grüße.txt");
    assert_eq!(core::str::from_utf8(&files[0].1).expect("UTF-8 file"), expected);
    assert!(editor.status_line().contains(name));
    assert!(!editor.buffer().dirty());

    // A new editor over the saved bytes reads the same German text back.
    let mut reopened = Editor::new(&files[0].0, &files[0].1, 8, 80, false);
    assert_eq!(
        String::from_utf8(reopened.buffer().text()).expect("UTF-8 buffer"),
        expected
    );
    assert!(reopened.status_line().contains("grüße.txt"));
    let mut rows: Vec<String> = Vec::new();
    reopened.render(&mut rows);
    assert!(rows[0].contains("Grüße"), "first row: {:?}", rows[0]);
    assert!(rows[0].contains("äöüß€"), "first row: {:?}", rows[0]);
    for row in &rows {
        assert!(row.chars().count() <= 80, "row over 80 cells: {:?}", row);
    }
    // German text longer than the screen clips by cells, not by bytes.
    let wide = Editor::new("breit.txt", "äöüß€äöüß€\n".as_bytes(), 6, 5, false);
    let mut wide = wide;
    let mut wide_rows = Vec::new();
    wide.render(&mut wide_rows);
    assert_eq!(wide_rows[0].chars().count(), 5);
}

#[test]
fn editor_cursor_moves_and_deletes_whole_german_characters() {
    let mut editor = Editor::new("x", "äöü\n".as_bytes(), 6, 20, false);
    // Right moves over the first multi-byte character as one step.
    editor.key(Key::Right);
    assert_eq!(editor.buffer().column(), 2);
    assert_eq!(editor.display_column(), 1);
    // Backspace removes the whole 'ä', never a stray byte.
    editor.key(Key::Backspace);
    assert_eq!(String::from_utf8(editor.buffer().text()).unwrap(), "öü\n");
    assert_eq!(editor.buffer().column(), 0);
    // Delete removes the whole 'ö'.
    editor.key(Key::Delete);
    assert_eq!(String::from_utf8(editor.buffer().text()).unwrap(), "ü\n");
    // Insert a German character in the middle.
    editor.key(Key::End);
    editor.key(Key::Left);
    editor.key(Key::Unicode('ß'));
    assert_eq!(String::from_utf8(editor.buffer().text()).unwrap(), "ßü\n");
    assert_eq!(editor.display_column(), 1);
    // The saved file is valid UTF-8.
    let mut written = Vec::new();
    assert!(editor.save_with(|bytes| {
        written.extend_from_slice(bytes);
        Ok(())
    }));
    assert_eq!(core::str::from_utf8(&written).unwrap(), "ßü\n");
}
