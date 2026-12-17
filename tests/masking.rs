//! Host tests for the shared password masking editor in `kernel/src/mask.rs`.
//!
//! Run directly:
//!   rustc --edition 2021 --test tests/masking.rs -o build/masking_test
//!   ./build/masking_test

#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/keymap.rs"]
mod keymap;
#[path = "../kernel/src/mask.rs"]
mod mask;

use mask::{MaskResult, MaskedEditor, ERASE, MASK};

fn type_bytes<const N: usize>(
    editor: &mut MaskedEditor<N>,
    output: &mut String,
    bytes: &[u8],
) -> MaskResult {
    let mut last = MaskResult::None;
    for byte in bytes {
        last = editor.handle_byte(*byte);
        match last {
            MaskResult::Mask => output.push_str(MASK),
            MaskResult::Erase => output.push_str(ERASE),
            _ => {}
        }
    }
    last
}

#[test]
fn one_mask_per_character_and_backspace_erases_one() {
    let mut editor = MaskedEditor::<32>::new();
    let mut output = String::new();
    let typed = b"pass";
    for byte in typed {
        assert_eq!(editor.handle_byte(*byte), MaskResult::Mask);
        output.push_str(MASK);
    }
    assert_eq!(editor.text(), "pass");
    assert_eq!(output, "****");

    assert_eq!(editor.handle_byte(0x7F), MaskResult::Erase);
    output.push_str(ERASE);
    assert_eq!(editor.text(), "pas");
    assert_eq!(editor.handle_byte(0x08), MaskResult::Erase);
    output.push_str(ERASE);
    assert_eq!(editor.text(), "pa");
    assert_eq!(editor.handle_byte(b's'), MaskResult::Mask);
    output.push_str(MASK);
    assert_eq!(output, "****\x08 \x08\x08 \x08*");
    assert_eq!(editor.text(), "pas");
}

#[test]
fn utf8_character_is_one_mask_and_backspace_removes_the_whole_character() {
    let mut editor = MaskedEditor::<32>::new();
    let mut output = String::new();
    // "ü" in UTF-8 is two bytes and one code point: still one `*`.
    assert_eq!(editor.handle_byte(0xC3), MaskResult::None);
    assert_eq!(editor.handle_byte(0xBC), MaskResult::Mask);
    output.push_str(MASK);
    assert_eq!(editor.handle_byte(b'a'), MaskResult::Mask);
    output.push_str(MASK);
    assert_eq!(editor.text(), "üa");
    assert_eq!(output, "**");

    assert_eq!(editor.handle_byte(0x7F), MaskResult::Erase);
    output.push_str(ERASE);
    assert_eq!(editor.text(), "ü");
    assert_eq!(editor.handle_byte(0x7F), MaskResult::Erase);
    output.push_str(ERASE);
    assert_eq!(editor.text(), "");
    assert_eq!(editor.handle_byte(0x7F), MaskResult::None);
    assert_eq!(output, "**\x08 \x08\x08 \x08");
}

#[test]
fn enter_submits_and_ctrl_c_cancels() {
    let mut editor = MaskedEditor::<32>::new();
    let mut output = String::new();
    assert_eq!(type_bytes(&mut editor, &mut output, b"ok"), MaskResult::Mask);
    assert_eq!(editor.handle_byte(b'\r'), MaskResult::Submit);
    assert_eq!(editor.text(), "ok");
    assert_eq!(output, "**");

    let mut cancelled = MaskedEditor::<32>::new();
    assert_eq!(cancelled.handle_byte(b'x'), MaskResult::Mask);
    assert_eq!(cancelled.handle_byte(0x03), MaskResult::Cancel);
}

#[test]
fn line_limit_drops_extra_characters_without_masking() {
    let mut editor = MaskedEditor::<4>::new();
    let mut output = String::new();
    assert_eq!(type_bytes(&mut editor, &mut output, b"ab"), MaskResult::Mask);
    // "ü" takes two bytes; "ab" + 2 = 4 fits exactly.
    assert_eq!(editor.handle_byte(0xC3), MaskResult::None);
    assert_eq!(editor.handle_byte(0xBC), MaskResult::Mask);
    output.push_str(MASK);
    assert_eq!(editor.len(), 4);
    assert_eq!(editor.text(), "abü");
    // The full line stays full: no mask and no byte is added.
    assert_eq!(editor.handle_byte(b'x'), MaskResult::None);
    assert_eq!(editor.len(), 4);
    assert_eq!(output, "***");
    assert_eq!(editor.handle_byte(0x7F), MaskResult::Erase);
    assert_eq!(editor.text(), "ab");
}

#[test]
fn incomplete_utf8_does_not_eat_the_next_key() {
    let mut editor = MaskedEditor::<32>::new();
    assert_eq!(editor.handle_byte(0xC3), MaskResult::None);
    // A broken sequence followed by ASCII: the ASCII byte is still accepted.
    assert_eq!(editor.handle_byte(b'a'), MaskResult::Mask);
    assert_eq!(editor.text(), "a");
}
