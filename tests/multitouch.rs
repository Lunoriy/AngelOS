//! Host tests for HID report descriptors and the three-finger swipe gesture.
//!
//!   rustc --edition 2021 --test tests/multitouch.rs -o build/multitouch_test
//!   ./build/multitouch_test
//!
//! The descriptors and reports are synthetic bytes written by the test; the
//! QEMU proof drives the same decoder with the real usb-tablet report
//! descriptor. No test claims a real multi-touch panel is attached.

#![allow(dead_code)]

#[path = "../kernel/src/hid_report.rs"]
mod hid_report;

#[path = "../kernel/src/multitouch.rs"]
mod multitouch;

use hid_report::{decode, parse, Decoded, Kind, ReportLayout, TouchContact, TouchFrame};
use multitouch::{Gesture, Swipe, GESTURE_COOLDOWN_MS};

/// The QEMU usb-tablet report descriptor (hw/usb/dev-hid.c).
const TABLET_DESCRIPTOR: [u8; 74] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
    0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xff,
    0x7f, 0x35, 0x00, 0x46, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x35, 0x00, 0x45, 0x00, 0x75, 0x08, 0x95, 0x01,
    0x81, 0x06, 0xc0, 0xc0,
];

/// Touch screen descriptor: three contacts per report, no report id, logical
/// coordinates 0..4095 in X and Y, contact id and contact count (max 5).
fn touch_descriptor() -> Vec<u8> {
    let mut d = Vec::new();
    // Usage Page (Digitizers), Usage (Touch Screen), Collection (Application)
    d.extend_from_slice(&[0x05, 0x0D, 0x09, 0x04, 0xA1, 0x01]);
    // Logical Minimum 0, Logical Maximum 4095
    d.extend_from_slice(&[0x15, 0x00, 0x26, 0xFF, 0x0F]);
    // Usage Page (Generic Desktop)
    d.extend_from_slice(&[0x05, 0x01]);
    for usage in [0x30u8, 0x31] {
        d.extend_from_slice(&[0x09, usage, 0x75, 0x0C, 0x95, 0x03, 0x81, 0x02]);
    }
    // Tip Switch, report count 3, size 1, then 5 bits padding
    d.extend_from_slice(&[0x05, 0x0D, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01,
        0x75, 0x01, 0x95, 0x03, 0x81, 0x02, 0x75, 0x05, 0x95, 0x01, 0x81, 0x01]);
    // Contact Identifier, count 3, size 8
    d.extend_from_slice(&[0x15, 0x00, 0x25, 0x0A, 0x09, 0x51, 0x75, 0x08, 0x95, 0x03, 0x81, 0x02]);
    // Contact Count, count 1, size 8, logical max 5
    d.extend_from_slice(&[0x09, 0x54, 0x15, 0x00, 0x25, 0x05, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0xC0]);
    d
}

/// Single-contact-per-report descriptor with report id 1 and a contact count
/// field that allows five fingers (the per-finger report style).
fn per_finger_descriptor() -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&[0x05, 0x0D, 0x09, 0x05, 0xA1, 0x01, 0x85, 0x01]);
    d.extend_from_slice(&[0x09, 0x54, 0x15, 0x00, 0x25, 0x05, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0x09, 0x51, 0x25, 0x0A, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0x05, 0x01, 0x09, 0x30, 0x15, 0x00, 0x26, 0xFF, 0x0F,
        0x75, 0x0C, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0x09, 0x31, 0x75, 0x0C, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0x05, 0x0D, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01,
        0x75, 0x01, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0xC0]);
    d
}

/// A plain single-touch digitizer: contact id exists but no contact count and
/// only one contact, so it must not promise a gesture.
fn single_touch_descriptor() -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&[0x05, 0x0D, 0x09, 0x04, 0xA1, 0x01]);
    d.extend_from_slice(&[0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x0F,
        0x75, 0x0C, 0x95, 0x02, 0x81, 0x02]);
    d.extend_from_slice(&[0x05, 0x0D, 0x09, 0x51, 0x15, 0x00, 0x25, 0x0A,
        0x75, 0x08, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02]);
    d.extend_from_slice(&[0xC0]);
    d
}

fn write_bits(out: &mut [u8], bit_offset: usize, size: usize, value: u32) {
    for index in 0..size {
        let bit = bit_offset + index;
        if value & (1 << index) != 0 {
            out[bit / 8] |= 1 << (bit % 8);
        }
    }
}

fn touch_report(xs: [u16; 3], ys: [u16; 3], down: [bool; 3], ids: [u8; 3]) -> [u8; 14] {
    let mut report = [0u8; 14];
    let mut bit = 0usize;
    for x in xs { write_bits(&mut report, bit, 12, x as u32); bit += 12; }
    for y in ys { write_bits(&mut report, bit, 12, y as u32); bit += 12; }
    for tip in down { write_bits(&mut report, bit, 1, tip as u32); bit += 1; }
    bit += 5;
    for id in ids { write_bits(&mut report, bit, 8, id as u32); bit += 8; }
    let count = down.iter().filter(|tip| **tip).count() as u32;
    write_bits(&mut report, bit, 8, count);
    report
}

fn frame_of(contacts: &[TouchContact], count: u8) -> TouchFrame {
    let mut frame = TouchFrame::EMPTY;
    frame.count = count;
    frame.len = contacts.len().min(contacts.len());
    for (index, contact) in contacts.iter().enumerate() {
        frame.contacts[index] = *contact;
    }
    frame
}

fn three(x: u16, y: u16, down: bool) -> TouchFrame {
    frame_of(&[
        TouchContact { id: 0, down, x: x as i32, y: y as i32 },
        TouchContact { id: 1, down, x: x as i32 + 20, y: y as i32 + 10 },
        TouchContact { id: 2, down, x: x as i32 + 40, y: y as i32 + 20 },
    ], 3)
}

fn lifted() -> TouchFrame {
    frame_of(&[], 0)
}

// --------------------------------------------------------------------------
// Descriptor parsing and decoding
// --------------------------------------------------------------------------

#[test]
fn qemu_tablet_descriptor_decodes_as_absolute_pointer() {
    let layout = parse(&TABLET_DESCRIPTOR).expect("tablet descriptor");
    assert!(layout.valid);
    assert_eq!(layout.kind, Kind::Mouse { absolute: true });
    assert!(layout.has_x && layout.has_y);
    assert_eq!((layout.x_min, layout.x_max), (0, 0x7FFF));
    assert!(layout.max_input_bits <= 64 * 8);
    assert!(!layout.multi_touch, "a tablet must not promise multi-touch");

    // Byte 0 buttons, bytes 1..3 X little endian, bytes 3..5 Y, byte 5 wheel.
    let report = [0x05, 0x34, 0x12, 0x78, 0x56, 0x00];
    match decode(&layout, &report) {
        Some(Decoded::Mouse { buttons, x, y, wheel: _, absolute }) => {
            assert_eq!(buttons, 0x05);
            assert_eq!(x, 0x1234);
            assert_eq!(y, 0x5678);
            assert!(absolute);
        }
        other => panic!("tablet decoded as {:?}", other),
    }
    assert!(decode(&layout, &[0x01]).is_none(), "short report is rejected");
}

#[test]
fn touch_descriptor_declares_multitouch_and_decodes_three_contacts() {
    let layout = parse(&touch_descriptor()).expect("touch descriptor");
    assert_eq!(layout.kind, Kind::Touch);
    assert!(layout.multi_touch);
    assert_eq!(layout.max_contacts, 5);
    assert_eq!((layout.x_min, layout.x_max), (0, 4095));
    assert!(!layout.uses_ids);
    assert!(layout.max_input_bits <= 64 * 8);
    let report = touch_report([100, 200, 300], [400, 500, 600], [true, true, true], [7, 8, 9]);
    match decode(&layout, &report) {
        Some(Decoded::Touch(frame)) => {
            assert_eq!(frame.count, 3);
            assert_eq!(frame.len, 3);
            assert_eq!(frame.contacts[0], TouchContact { id: 7, down: true, x: 100, y: 400 });
            assert_eq!(frame.contacts[1], TouchContact { id: 8, down: true, x: 200, y: 500 });
            assert_eq!(frame.contacts[2], TouchContact { id: 9, down: true, x: 300, y: 600 });
        }
        other => panic!("touch decoded as {:?}", other),
    }
}

#[test]
fn per_finger_report_ids_merge_by_contact_id() {
    let layout = parse(&per_finger_descriptor()).expect("per-finger descriptor");
    assert_eq!(layout.kind, Kind::Touch);
    assert!(layout.uses_ids);
    assert!(layout.multi_touch, "contact count max 5 declares multi-touch");
    // Report id 1: count, id, X(12), Y(12), tip(1) = 46 bits -> 6 bytes.
    let mut report = [0u8; 8];
    report[0] = 1;
    write_bits(&mut report, 8, 8, 3); // contact count
    write_bits(&mut report, 16, 8, 4); // contact id
    write_bits(&mut report, 24, 12, 1200); // X
    write_bits(&mut report, 36, 12, 800); // Y
    write_bits(&mut report, 48, 1, 1); // tip
    match decode(&layout, &report[..7]) {
        Some(Decoded::Touch(frame)) => {
            assert_eq!(frame.count, 3);
            assert_eq!(frame.len, 1);
            assert_eq!(frame.contacts[0].id, 4);
            assert_eq!(frame.contacts[0].x, 1200);
            assert_eq!(frame.contacts[0].y, 800);
            assert!(frame.contacts[0].down);
        }
        other => panic!("per-finger decoded as {:?}", other),
    }
}

#[test]
fn single_touch_and_non_hid_descriptors_do_not_promise_multitouch() {
    let single = parse(&single_touch_descriptor()).expect("single touch descriptor");
    assert_eq!(single.kind, Kind::Touch);
    assert!(!single.multi_touch);
    assert_eq!(single.max_contacts, 1);
    assert!(parse(&[0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0]).is_none(), "keyboard is not a pointer");
    assert!(parse(&[0x05, 0x01, 0x09, 0x02]).is_none(), "truncated descriptor is rejected");
    let gesture = Gesture::new();
    assert!(!gesture.available());
    let mut gesture = Gesture::new();
    assert!(!gesture.attach(&single, 1280, 800), "single touch must not arm the swipe");
    let mut gesture = Gesture::new();
    let tablet = parse(&TABLET_DESCRIPTOR).unwrap();
    assert!(!gesture.attach(&tablet, 1280, 800), "tablet must not arm the swipe");
    assert!(!gesture.available());
}

// --------------------------------------------------------------------------
// Gesture thresholds, latch and cooldown
// --------------------------------------------------------------------------

fn armed() -> (Gesture, ReportLayout) {
    let layout = parse(&touch_descriptor()).unwrap();
    let mut gesture = Gesture::new();
    assert!(gesture.attach(&layout, 4096, 4096));
    (gesture, layout)
}

#[test]
fn gesture_commits_at_80_px_even_when_slow_but_not_below_40_px() {
    let (mut gesture, _) = armed();
    assert_eq!(gesture.feed(&three(1000, 1000, true), 1_000), None);
    // 39 px over 4 s is very slow and below the minimum.
    assert_eq!(gesture.feed(&three(1039, 1000, true), 5_000), None);
    // 79 px is still below the distance threshold and too slow for velocity.
    assert_eq!(gesture.feed(&three(1079, 1000, true), 6_000), None);
    // 80 px commits to the previous workspace (fingers moved right).
    assert_eq!(gesture.feed(&three(1080, 1000, true), 7_000), Some(Swipe::Previous));
    assert_eq!(gesture.gestures(), 1);
    // Further motion does not emit a second workspace step.
    assert_eq!(gesture.feed(&three(1200, 1000, true), 7_100), None);
}

#[test]
fn gesture_commits_on_velocity_only_after_40_px_of_movement() {
    let (mut gesture, _) = armed();
    assert_eq!(gesture.feed(&three(2000, 1000, true), 1_000), None);
    // 30 px in 10 ms is 3 px/ms (above 0.5) but under the 40 px minimum.
    assert_eq!(gesture.feed(&three(1970, 1000, true), 1_010), None);
    // 45 px in 90 ms is exactly 0.5 px/ms and over the 40 px minimum.
    assert_eq!(gesture.feed(&three(1955, 1000, true), 1_090), Some(Swipe::Next));
    assert_eq!(gesture.gestures(), 1);
}

#[test]
fn lift_below_threshold_cancels_and_requires_cooldown() {
    let (mut gesture, _) = armed();
    assert_eq!(gesture.feed(&three(1000, 1000, true), 1_000), None);
    assert_eq!(gesture.feed(&three(1030, 1000, true), 1_020), None);
    assert_eq!(gesture.feed(&lifted(), 1_030), None, "lift under threshold cancels");
    assert_eq!(gesture.gestures(), 0);
    assert!(!gesture.tracking());
    // Inside the 200 ms cooldown (until 1230) a three-finger touch is ignored.
    assert_eq!(gesture.feed(&three(1000, 1000, true), 1_100), None);
    assert_eq!(gesture.feed(&three(1080, 1000, true), 1_200), None, "inside cooldown");
    // Once the cooldown elapsed a fresh gesture can start and commit.
    assert_eq!(gesture.feed(&three(1000, 1000, true), 1_240), None);
    assert_eq!(gesture.feed(&three(1080, 1000, true), 1_400), Some(Swipe::Previous));
    assert_eq!(gesture.gestures(), 1);
}

#[test]
fn one_gesture_needs_a_lift_and_200ms_cooldown_before_the_next() {
    let (mut gesture, _) = armed();
    assert_eq!(gesture.feed(&three(2000, 1500, true), 10_000), None);
    assert_eq!(gesture.feed(&three(1880, 1500, true), 10_100), Some(Swipe::Next));
    // Holding three fingers and moving again is still the same gesture.
    assert_eq!(gesture.feed(&three(1500, 1500, true), 10_300), None);
    assert_eq!(gesture.feed(&lifted(), 10_400), None);
    // Too early after the lift (cooldown runs to 10_600).
    assert_eq!(gesture.feed(&three(2000, 1500, true), 10_500), None);
    // Start at/after cooldown, then move: one more gesture.
    assert_eq!(gesture.feed(&three(2000, 1500, true), 10_600), None);
    assert_eq!(gesture.feed(&three(2180, 1500, true), 10_700), Some(Swipe::Previous));
    assert_eq!(gesture.gestures(), 2);
}

#[test]
fn cooldown_constant_is_200ms_and_only_three_fingers_qualify() {
    assert_eq!(GESTURE_COOLDOWN_MS, 200);
    let (mut gesture, _) = armed();
    let two = frame_of(&[
        TouchContact { id: 0, down: true, x: 1000, y: 1000 },
        TouchContact { id: 1, down: true, x: 1020, y: 1010 },
    ], 2);
    let four = frame_of(&[
        TouchContact { id: 0, down: true, x: 1000, y: 1000 },
        TouchContact { id: 1, down: true, x: 1020, y: 1010 },
        TouchContact { id: 2, down: true, x: 1040, y: 1020 },
        TouchContact { id: 3, down: true, x: 1060, y: 1030 },
    ], 4);
    assert_eq!(gesture.feed(&two, 100), None);
    assert_eq!(gesture.feed(&two, 200), None);
    assert_eq!(gesture.feed(&four, 300), None);
    assert_eq!(gesture.feed(&four, 400), None);
    // Vertical motion with three fingers never commits a horizontal swipe.
    assert_eq!(gesture.feed(&three(1000, 1000, true), 500), None);
    assert_eq!(gesture.feed(&three(1000, 1400, true), 600), None);
    assert_eq!(gesture.gestures(), 0);
}

#[test]
fn unplug_cancels_an_active_gesture_and_disarms_until_new_descriptor() {
    let (mut gesture, layout) = armed();
    assert_eq!(gesture.feed(&three(1000, 1000, true), 1_000), None);
    assert_eq!(gesture.feed(&three(1020, 1000, true), 1_100), None, "20 px over 100 ms is below threshold");
    gesture.detach();
    assert!(!gesture.available());
    assert!(!gesture.tracking());
    assert_eq!(gesture.feed(&three(1400, 1000, true), 1_500), None);
    assert_eq!(gesture.gestures(), 0);
    assert!(gesture.attach(&layout, 1280, 800));
    assert_eq!(gesture.feed(&three(1000, 1000, true), 2_000), None);
    assert_eq!(gesture.feed(&three(700, 1000, true), 2_100), Some(Swipe::Next));
}

#[test]
fn contacts_scale_to_the_surface_and_per_finger_frames_merge() {
    let layout = parse(&per_finger_descriptor()).unwrap();
    let mut gesture = Gesture::new();
    assert!(gesture.attach(&layout, 1280, 800));
    // Raw X max 4095 maps to 1279 px; raw Y max 4095 maps to 799 px.
    for (id, x, y) in [(0u8, 1000i32, 1000i32), (1, 2000, 1500), (2, 3000, 2000)] {
        let frame = frame_of(&[TouchContact { id, down: true, x, y }], 3);
        assert_eq!(gesture.feed(&frame, 100), None);
    }
    assert_eq!(gesture.contacts(), 3);
    // Move every finger left by 300 raw units (~94 px) in 180 ms.
    for (id, x, y) in [(0u8, 700i32, 1000i32), (1, 1700, 1500), (2, 2700, 2000)] {
        let frame = frame_of(&[TouchContact { id, down: true, x, y }], 3);
        let result = gesture.feed(&frame, 280);
        if id == 2 {
            assert_eq!(result, Some(Swipe::Next));
        } else {
            assert_eq!(result, None);
        }
    }
    // Lifting one finger cancels the tracking and starts no second gesture.
    let lift = frame_of(&[TouchContact { id: 2, down: false, x: 0, y: 0 }], 2);
    assert_eq!(gesture.feed(&lift, 300), None);
    assert_eq!(gesture.contacts(), 2);
    assert_eq!(gesture.gestures(), 1);
}
