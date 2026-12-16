//! Host-side unit test for the parts of the USB keyboard path that need no
//! controller: the HID boot-report decoder, the ring pointers and the bounded
//! wait helpers. The kernel is `no_std` and bare metal, so `cargo test` cannot
//! run its modules; this test compiles the same sources into a host binary:
//!
//!   rustc --edition 2021 --test tests/xhci_hid.rs -o build/xhci_hid_test
//!   ./build/xhci_hid_test
//!
//! The decoder test is also the proof that USB and PS/2 share one key table:
//! every expectation below is built from `keymap::byte_for_make`, the function
//! the PS/2 driver calls.

#![allow(dead_code)]

#[path = "../kernel/src/keymap.rs"]
mod keymap;

#[path = "../kernel/src/xhci_core.rs"]
mod xhci_core;

use keymap::byte_for_make;
use xhci_core::{Deadline, Decoder, Ring, Shortcut, SpinBudget, REPORT_BYTES};

/// Build the eight-byte boot report the decoder expects.
fn report(modifiers: u8, keys: [u8; 6]) -> [u8; REPORT_BYTES] {
    [
        modifiers, 0, keys[0], keys[1], keys[2], keys[3], keys[4], keys[5],
    ]
}

fn empty() -> [u8; REPORT_BYTES] {
    [0; REPORT_BYTES]
}

fn press(decoder: &mut Decoder, modifiers: u8, key: u8) -> Option<u8> {
    decoder.feed(&report(modifiers, [key, 0, 0, 0, 0, 0]));
    decoder.pop()
}

#[test]
fn letter_arrives_as_lower_case() {
    let mut decoder = Decoder::new();
    let byte = press(&mut decoder, 0, 0x04).expect("'a' must produce a byte");
    assert_eq!(byte, b'a');
    assert_eq!(byte, byte_for_make(0x1E, false, false, false).unwrap());
    assert_eq!(decoder.events(), 1);
}

#[test]
fn shift_produces_the_shifted_glyph() {
    let mut decoder = Decoder::new();
    assert_eq!(press(&mut decoder, 0x02, 0x04), Some(b'A'));
    assert!(decoder.shift());
    assert_eq!(press(&mut decoder, 0x02, 0x1E), Some(b'!'));
    // Releasing shift lowers the next letter again.
    decoder.feed(&empty());
    assert!(!decoder.shift());
    assert_eq!(press(&mut decoder, 0, 0x05), Some(b'b'));
}

#[test]
fn caps_lock_toggles_and_only_touches_letters() {
    let mut decoder = Decoder::new();
    assert_eq!(
        press(&mut decoder, 0, 0x39),
        None,
        "caps lock is not a byte"
    );
    assert!(decoder.caps());
    assert_eq!(press(&mut decoder, 0, 0x04), Some(b'A'));
    assert_eq!(press(&mut decoder, 0, 0x1E), Some(b'1'));
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x39), None);
    assert!(!decoder.caps());
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x04), Some(b'a'));
}

#[test]
fn control_produces_the_control_byte() {
    let mut decoder = Decoder::new();
    let byte = press(&mut decoder, 0x01, 0x06).expect("Ctrl+C must produce a byte");
    assert_eq!(byte, 0x03);
    assert_eq!(byte, byte_for_make(0x2E, false, false, true).unwrap());
    assert!(decoder.control());
    decoder.feed(&empty());
    assert!(!decoder.control());
    assert_eq!(
        press(&mut decoder, 0x10, 0x07),
        Some(0x04),
        "right Ctrl + d"
    );
}

#[test]
fn enter_backspace_tab_and_space_match_the_ps2_bytes() {
    let mut decoder = Decoder::new();
    assert_eq!(press(&mut decoder, 0, 0x28), Some(b'\r'));
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x2A), Some(0x08));
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x2B), Some(b'\t'));
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x2C), Some(b' '));
    // The three bytes are the ones the PS/2 driver produces for the same keys.
    assert_eq!(Some(b'\r'), byte_for_make(0x1C, false, false, false));
    assert_eq!(Some(0x08), byte_for_make(0x0E, false, false, false));
    assert_eq!(Some(b'\t'), byte_for_make(0x0F, false, false, false));
    assert_eq!(Some(b' '), byte_for_make(0x39, false, false, false));
}

#[test]
fn unknown_keycode_produces_nothing() {
    let mut decoder = Decoder::new();
    // Usage 0x64 is F13 in the boot keyboard page: real, but not translated.
    assert_eq!(press(&mut decoder, 0, 0x64), None);
    assert_eq!(decoder.pending(), 0);
    assert_eq!(decoder.events(), 0);
    // The report itself is still remembered, so a release is silent too.
    decoder.feed(&empty());
    assert_eq!(decoder.pop(), None);
}

#[test]
fn rollover_report_drops_the_whole_report() {
    let mut decoder = Decoder::new();
    let queued = decoder.feed(&report(0, [0x01, 0x01, 0x01, 0x01, 0x01, 0x01]));
    assert_eq!(queued, 0);
    assert_eq!(decoder.rollovers(), 1);
    assert_eq!(decoder.pending(), 0);
    // A keyboard that recovers must still deliver keys afterwards.
    assert_eq!(press(&mut decoder, 0, 0x16), Some(b's'));
}

#[test]
fn rollover_keeps_held_modifiers_and_does_not_repress_a_key() {
    let mut decoder = Decoder::new();
    assert_eq!(press(&mut decoder, 0x04, 0x04), Some(b'a'));
    decoder.feed(&report(0, [1; 6]));
    assert_eq!(decoder.modifiers(), 0x04);
    assert_eq!(decoder.pop_shortcut(), None);
    decoder.feed(&report(0x04, [0x04, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop(), None);
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x04), Some(b'a'));
}

#[test]
fn usb_alt_tab_and_shift_alt_tab_are_edges() {
    let mut decoder = Decoder::new();
    decoder.feed(&report(0x04, [0x2B, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop_shortcut(), Some(Shortcut::AltTab(false)));
    assert_eq!(decoder.pop(), None);
    decoder.feed(&report(0x04, [0x2B, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop_shortcut(), None);
    decoder.feed(&empty());
    decoder.feed(&report(0x26, [0x2B, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop_shortcut(), Some(Shortcut::AltTab(true)));
}

#[test]
fn two_keyboards_share_modifiers_and_disconnect_clears_only_one() {
    let mut first = Decoder::new();
    let mut second = Decoder::new();
    first.feed(&report(0x04, [0; 6]));
    second.feed_with_modifiers(&report(0, [0x2B, 0, 0, 0, 0, 0]), first.modifiers());
    assert_eq!(second.pop_shortcut(), Some(Shortcut::AltTab(false)));
    first = Decoder::new(); // disconnected mid-press
    second.feed_with_modifiers(&empty(), first.modifiers());
    second.feed_with_modifiers(&report(0, [0x04, 0, 0, 0, 0, 0]), first.modifiers());
    assert_eq!(second.pop(), Some(b'a'));
    assert_eq!(second.pop_shortcut(), None);
    assert_eq!(first.modifiers(), 0);
}

#[test]
fn control_shift_and_super_modifiers_survive_plain_reports() {
    let mut decoder = Decoder::new();
    decoder.feed(&report(0x8B, [0; 6]));
    assert_eq!(decoder.modifiers(), 0x8B);
    decoder.feed(&report(0x8B, [0x06, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop(), Some(0x03));
    decoder.feed(&empty());
    assert_eq!(decoder.modifiers(), 0);
}

#[test]
fn ps2_alt_can_modify_a_usb_tab_press() {
    let mut usb = Decoder::new();
    usb.feed_with_modifiers(&report(0, [0x2B, 0, 0, 0, 0, 0]), 0x04);
    assert_eq!(usb.pop_shortcut(), Some(Shortcut::AltTab(false)));
    assert_eq!(usb.modifiers(), 0, "PS/2 state is not stored on the USB device");
}

#[test]
fn a_held_key_is_not_repeated() {
    let mut decoder = Decoder::new();
    assert_eq!(press(&mut decoder, 0, 0x04), Some(b'a'));
    decoder.feed(&report(0, [0x04, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop(), None, "same report again must not repeat");
    decoder.feed(&empty());
    assert_eq!(press(&mut decoder, 0, 0x04), Some(b'a'));
    assert_eq!(decoder.events(), 2);
}

#[test]
fn arrow_keys_produce_the_same_escape_sequences_as_ps2() {
    let mut decoder = Decoder::new();
    decoder.feed(&report(0, [0x4F, 0, 0, 0, 0, 0]));
    assert_eq!(decoder.pop(), Some(0x1B));
    assert_eq!(decoder.pop(), Some(b'['));
    assert_eq!(decoder.pop(), Some(b'C'));
    assert_eq!(decoder.pending(), 0);
    decoder.feed(&empty());
    decoder.feed(&report(0, [0x52, 0, 0, 0, 0, 0]));
    let mut up = [0u8; 3];
    for byte in up.iter_mut() {
        *byte = decoder.pop().expect("up arrow is three bytes");
    }
    assert_eq!(up, [0x1B, b'[', b'A']);
}

#[test]
fn several_keys_in_one_report_are_decoded_in_order() {
    let mut decoder = Decoder::new();
    decoder.feed(&report(0x02, [0x04, 0x06, 0, 0, 0, 0]));
    assert_eq!(decoder.pop(), Some(b'A'));
    assert_eq!(decoder.pop(), Some(b'C'));
    assert_eq!(decoder.pop(), None);
    assert_eq!(decoder.events(), 2);
}

#[test]
fn enqueue_pointer_wraps_and_reports_its_link_trb() {
    let mut ring = Ring::new(4);
    assert_eq!(ring.usable(), 3);
    assert_eq!(ring.slot(), (0, true));
    assert_eq!(ring.advance(), None);
    assert_eq!(ring.slot(), (1, true));
    assert_eq!(ring.advance(), None);
    assert_eq!(ring.slot(), (2, true));
    // The step after the last usable slot wraps, flips the producer cycle and
    // names the Link TRB the caller has to write with the finished cycle.
    assert_eq!(ring.advance(), Some((3, true)));
    assert_eq!(ring.slot(), (0, false));
    assert!(!ring.cycle());
    assert_eq!(ring.advance(), None);
    assert_eq!(ring.slot(), (1, false));
    assert_eq!(ring.advance(), None);
    assert_eq!(ring.advance(), Some((3, false)));
    assert_eq!(ring.slot(), (0, true));
    assert_eq!(ring.size(), 4);
}

#[test]
fn dequeue_pointer_wraps_and_flips_the_consumer_cycle() {
    let mut consumer = xhci_core::Consumer::new(4);
    assert_eq!(consumer.slot(), (0, true));
    assert!(!consumer.advance());
    assert!(!consumer.advance());
    assert!(!consumer.advance());
    assert!(consumer.advance(), "the fourth event wraps the ring");
    assert_eq!(consumer.slot(), (0, false));
    assert!(!consumer.cycle());
    assert!(!consumer.advance());
    assert_eq!(consumer.slot(), (1, false));
    assert!(!consumer.advance());
    assert!(!consumer.advance());
    assert!(consumer.advance());
    assert_eq!(consumer.slot(), (0, true));
}

#[test]
fn deadline_returns_after_the_bound() {
    let deadline = Deadline::after(1_000, 1_000_000, 500);
    assert_eq!(deadline.ticks(), 500);
    assert!(!deadline.reached(1_000));
    assert!(!deadline.reached(1_499));
    assert!(deadline.reached(1_500));
    assert!(deadline.reached(9_000));

    // A TSC that is not calibrated yet still yields a bounded wait.
    let uncalibrated = Deadline::after(0, 0, 250);
    assert_eq!(uncalibrated.ticks(), 250);

    // A counter that wraps must not turn into a wait without an end.
    let wrapped = Deadline::after(u64::MAX - 5, 1_000_000, 10);
    assert!(!wrapped.reached(u64::MAX - 5));
    assert!(wrapped.reached(4));
}

#[test]
fn spin_budget_stops_at_the_limit() {
    let mut budget = SpinBudget::new(3);
    let mut spins = 0u32;
    while budget.take() {
        spins += 1;
        assert!(spins <= 3, "the budget must never allow a fourth spin");
    }
    assert_eq!(spins, 3);
    assert_eq!(budget.left(), 0);
    assert!(!budget.take());

    let mut empty_budget = SpinBudget::new(0);
    assert!(!empty_budget.take());
    assert_eq!(empty_budget.left(), 0);
}
