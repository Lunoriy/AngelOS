//! Host tests for the USB mouse path: the three-byte HID boot report, the
//! pointer arithmetic that turns reports into movement, and the screen boundary
//! the compositor keeps the cursor inside.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the same sources into a host binary:
//!
//!   rustc --edition 2021 --test tests/xhci_mouse.rs -o build/xhci_mouse_test
//!   ./build/xhci_mouse_test
//!
//! It needs no crate, no target and no display. The compositor core is the same
//! source `tests/gfx.rs` compiles, so the boundary test below checks the clamp
//! that runs on real hardware and not a copy of it.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/keymap.rs"]
mod keymap;

#[path = "../kernel/src/xhci_core.rs"]
mod xhci_core;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;

use gfx::Compositor;
use xhci_core::{
    decode_mouse_report, MouseEvent, MouseQueue, Pointer, BUTTON_LEFT, BUTTON_MIDDLE,
    BUTTON_RIGHT, MOUSE_REPORT_BYTES,
};

const BACKGROUND: u32 = 0xFF10_1418;

/// One boot mouse report: buttons, dx, dy.
fn report(buttons: u8, dx: i8, dy: i8) -> [u8; MOUSE_REPORT_BYTES] {
    [buttons, dx as u8, dy as u8]
}

// ------------------------------- the report -------------------------------

#[test]
fn a_report_of_three_bytes_decodes_all_three_fields() {
    let event = decode_mouse_report(&report(0x01, 5, 3)).expect("a full report must decode");
    assert_eq!(event.buttons, BUTTON_LEFT);
    assert_eq!(event.dx, 5);
    assert_eq!(event.dy, 3);
    assert!(!event.idle());
}

#[test]
fn right_and_down_movement_stay_positive() {
    let event = decode_mouse_report(&report(0, 1, 1)).expect("a full report must decode");
    assert_eq!((event.dx, event.dy), (1, 1));
    let far = decode_mouse_report(&report(0, 127, 127)).expect("a full report must decode");
    assert_eq!((far.dx, far.dy), (127, 127), "0x7F is the largest step");
}

#[test]
fn left_and_up_movement_comes_out_negative() {
    // 0xFB is -5 and 0xFE is -2 as a two's complement byte. Read as plain
    // unsigned bytes these would be a jump of 251 pixels right and 254 down.
    let event = decode_mouse_report(&report(0, -5, -2)).expect("a full report must decode");
    assert_eq!(event.dx, -5);
    assert_eq!(event.dy, -2);
    let one = decode_mouse_report(&report(0, -1, -1)).expect("a full report must decode");
    assert_eq!((one.dx, one.dy), (-1, -1), "0xFF is one pixel left and up");
    let far = decode_mouse_report(&report(0, -128, -128)).expect("a full report must decode");
    assert_eq!((far.dx, far.dy), (-128, -128), "0x80 is the largest step back");
}

#[test]
fn the_three_button_bits_are_read_and_padding_is_ignored() {
    assert_eq!(decode_mouse_report(&report(0, 0, 0)).unwrap().buttons, 0);
    assert_eq!(
        decode_mouse_report(&report(0x01, 0, 0)).unwrap().buttons,
        BUTTON_LEFT
    );
    assert_eq!(
        decode_mouse_report(&report(0x02, 0, 0)).unwrap().buttons,
        BUTTON_RIGHT
    );
    assert_eq!(
        decode_mouse_report(&report(0x04, 0, 0)).unwrap().buttons,
        BUTTON_MIDDLE
    );
    assert_eq!(
        decode_mouse_report(&report(0x03, 0, 0)).unwrap().buttons,
        BUTTON_LEFT | BUTTON_RIGHT
    );
    // Bits 3 and up are padding, and bit 7 is not a button.
    assert_eq!(decode_mouse_report(&report(0xFF, 0, 0)).unwrap().buttons, 0x07);
}

#[test]
fn a_malformed_report_is_dropped() {
    assert_eq!(decode_mouse_report(&[]), None, "an empty report has no buttons");
    assert_eq!(decode_mouse_report(&[0x01]), None, "buttons alone are not a report");
    assert_eq!(
        decode_mouse_report(&[0x01, 0x02]),
        None,
        "a report without dy cannot be trusted"
    );
    // One byte short is still short, whatever the values are.
    let short = report(0x01, 4, 4);
    let short_slice = &short[..2];
    assert_eq!(decode_mouse_report(short_slice), None);
    // A longer buffer decodes its first three bytes; the rest is padding a
    // controller of another class may add.
    let padded = [0x01u8, 0xFE, 0x03, 0xAA, 0xAA];
    assert_eq!(
        decode_mouse_report(&padded),
        Some(MouseEvent {
            buttons: BUTTON_LEFT,
            dx: -2,
            dy: 3,
            wheel: 0
        })
    );
}

// ------------------------------- the pointer -------------------------------

#[test]
fn movement_accumulates_until_it_is_taken() {
    let mut pointer = Pointer::new();
    pointer.feed(decode_mouse_report(&report(0, 3, 4)).unwrap());
    pointer.feed(decode_mouse_report(&report(0, 2, -1)).unwrap());
    assert!(pointer.moved());
    assert_eq!(pointer.take_motion(), (5, 3), "the steps add up");
    assert!(!pointer.moved());
    assert_eq!(pointer.take_motion(), (0, 0), "taken motion is gone");
    assert_eq!(pointer.events(), 2);
}

#[test]
fn a_step_left_and_up_reduces_the_pending_movement() {
    let mut pointer = Pointer::new();
    pointer.feed(decode_mouse_report(&report(0, 10, 10)).unwrap());
    pointer.feed(decode_mouse_report(&report(0, -12, -4)).unwrap());
    assert_eq!(pointer.take_motion(), (-2, 6), "negative steps subtract");
}

#[test]
fn accumulated_movement_saturates_instead_of_wrapping() {
    // A stuck or lying device can hand out extreme steps. The sum must stop at
    // the end of the range instead of wrapping to the opposite direction.
    let mut pointer = Pointer::new();
    pointer.feed(MouseEvent {
        buttons: 0,
        dx: i32::MAX,
        dy: i32::MAX,
        wheel: 0,
    });
    pointer.feed(decode_mouse_report(&report(0, 1, 1)).unwrap());
    assert_eq!(pointer.take_motion(), (i32::MAX, i32::MAX));
    let mut back = Pointer::new();
    back.feed(MouseEvent {
        buttons: 0,
        dx: i32::MIN,
        dy: i32::MIN,
        wheel: 0,
    });
    back.feed(decode_mouse_report(&report(0, -1, -1)).unwrap());
    assert_eq!(back.take_motion(), (i32::MIN, i32::MIN));
    // A full step of 127 bytes still adds up the normal way.
    let mut steps = Pointer::new();
    let mut count = 0;
    while count < 40 {
        steps.feed(decode_mouse_report(&report(0, 127, 127)).unwrap());
        count += 1;
    }
    assert_eq!(steps.take_motion(), (40 * 127, 40 * 127));
}

#[test]
fn a_button_counts_one_press_and_one_release_while_it_is_held() {
    let mut pointer = Pointer::new();
    pointer.feed(decode_mouse_report(&report(0x01, 0, 0)).unwrap());
    assert!(pointer.left());
    assert_eq!((pointer.presses(), pointer.releases()), (1, 0));
    // The button is held: the next reports repeat it and must not count again.
    pointer.feed(decode_mouse_report(&report(0x01, 1, 0)).unwrap());
    pointer.feed(decode_mouse_report(&report(0x01, 1, 0)).unwrap());
    assert_eq!((pointer.presses(), pointer.releases()), (1, 0));
    pointer.feed(decode_mouse_report(&report(0x00, 0, 0)).unwrap());
    assert!(!pointer.left());
    assert_eq!((pointer.presses(), pointer.releases()), (1, 1));
    assert_eq!(pointer.buttons(), 0);
    // A second click is a second press, and the bits are independent.
    pointer.feed(decode_mouse_report(&report(0x02, 0, 0)).unwrap());
    assert!(pointer.right());
    assert!(!pointer.middle());
    assert_eq!((pointer.presses(), pointer.releases()), (2, 1));
}

#[test]
fn the_report_queue_keeps_the_order_and_drops_what_does_not_fit() {
    let mut queue = MouseQueue::new();
    assert!(queue.is_empty());
    assert_eq!(queue.pop(), None);
    assert!(queue.push(decode_mouse_report(&report(0, 1, 0)).unwrap()));
    assert!(queue.push(decode_mouse_report(&report(0, 2, 0)).unwrap()));
    assert_eq!(queue.len(), 2);
    assert_eq!(queue.pop().unwrap().dx, 1, "oldest report first");
    assert_eq!(queue.pop().unwrap().dx, 2);
    assert!(queue.pop().is_none());

    // Fill the ring and push one more: the newest report is the one lost.
    let mut full = MouseQueue::new();
    let mut pushed = 0;
    while full.push(decode_mouse_report(&report(0, pushed as i8 + 1, 0)).unwrap()) {
        pushed += 1;
        assert!(pushed <= 8, "the ring must not accept a ninth report");
    }
    assert_eq!(pushed, 8);
    assert_eq!(full.drops(), 1);
    assert_eq!(full.len(), 8);
    assert_eq!(full.pop().unwrap().dx, 1);
}

// ---------------------------- the screen boundary ---------------------------

/// A screen that is too small for the cursor still has a valid top-left corner.
#[test]
fn the_cursor_stops_at_the_far_edges_of_the_screen() {
    let mut compositor = Compositor::new(96, 64, BACKGROUND).expect("96x64 must be accepted");
    assert!(compositor.add_cursor(20, 20).is_some());
    assert_eq!(compositor.cursor(), (20, 20));

    // A step far past the right and the bottom edge lands on the last legal
    // position instead of leaving the screen.
    assert!(compositor.move_cursor(10_000, 10_000));
    let (x, y) = compositor.cursor();
    assert!(x < 96 && y < 64, "the cursor left the screen at {},{}", x, y);
    assert!(compositor.bounds().contains_rect(&compositor.cursor_damage()));

    // Already at the edge: another step changes nothing.
    assert!(compositor.move_cursor(1, 1));
    assert_eq!(compositor.cursor(), (x, y), "the cursor must stay put at the edge");

    // And back to the top-left corner, where another step back changes nothing.
    assert!(compositor.move_cursor(-10_000, -10_000));
    assert_eq!(compositor.cursor(), (0, 0));
    assert!(compositor.move_cursor(-1, -1));
    assert_eq!(compositor.cursor(), (0, 0));
    assert!(compositor.bounds().contains_rect(&compositor.cursor_damage()));
}

#[test]
fn a_small_negative_step_moves_the_cursor_back() {
    let mut compositor = Compositor::new(200, 120, BACKGROUND).expect("200x120 must be accepted");
    assert!(compositor.add_cursor(40, 30).is_some());
    assert!(compositor.move_cursor(-5, -3));
    assert_eq!(compositor.cursor(), (35, 27));
    assert!(compositor.move_cursor(0, 0), "a report with no movement is not an error");
    assert_eq!(compositor.cursor(), (35, 27));
}

/// The damage of a move at the edge stays inside the frame: a rectangle that
/// runs past the screen would make the presenter copy outside the buffer.
#[test]
fn edge_damage_stays_inside_the_framebuffer() {
    let mut compositor = Compositor::new(96, 64, BACKGROUND).expect("96x64 must be accepted");
    assert!(compositor.add_cursor(0, 0).is_some());
    assert!(compositor.move_cursor(10_000, 0));
    let damage = compositor.cursor_damage();
    assert!(compositor.bounds().contains_rect(&damage));
    assert!(damage.width > 0 && damage.height > 0, "the move must damage something");
}
