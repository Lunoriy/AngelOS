//! Host-side unit tests for the RTC and wall clock in `kernel/src/rtc.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same clock source into a host binary:
//!
//!   rustc --edition 2021 --test tests/rtc.rs -o build/rtc_test
//!   ./build/rtc_test
//!
//! The port I/O and the boot anchor exist only for the kernel targets. What is
//! tested here is the decoding, the calendar arithmetic, the tick layer and the
//! formatter.

#![allow(dead_code)]

#[path = "../kernel/src/rtc.rs"]
mod rtc;

use rtc::{
    bcd_to_binary, days_in_month, decode, fields_to_unix, format, format_with_offset, is_leap_year,
    offset_minutes, set_offset_minutes, unix_to_fields, Clock, Fields, RawFields, Timestamp,
};

fn fields(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Fields {
    Fields {
        year,
        month,
        day,
        hour,
        minute,
        second,
    }
}

#[test]
fn known_timestamp_round_trips() {
    let calendar = fields(2024, 2, 29, 12, 34, 56);
    let timestamp = fields_to_unix(calendar);
    assert_eq!(timestamp, Timestamp::from_unix(1_709_210_096));
    assert_eq!(unix_to_fields(timestamp), calendar);

    assert_eq!(fields_to_unix(fields(1970, 1, 1, 0, 0, 0)), Timestamp::ZERO);
    assert_eq!(unix_to_fields(Timestamp::ZERO), fields(1970, 1, 1, 0, 0, 0));
}

#[test]
fn leap_day_is_the_29th() {
    assert!(is_leap_year(2024));
    assert_eq!(days_in_month(2024, 2), 29);
    let last = fields_to_unix(fields(2024, 2, 29, 23, 59, 59));
    assert_eq!(
        unix_to_fields(last.add_seconds(1)),
        fields(2024, 3, 1, 0, 0, 0)
    );
}

#[test]
fn year_2100_is_not_a_leap_year() {
    assert!(!is_leap_year(2100));
    assert_eq!(days_in_month(2100, 2), 28);
    assert!(is_leap_year(2000));

    let march = fields_to_unix(fields(2100, 3, 1, 0, 0, 0));
    assert_eq!(
        unix_to_fields(march.add_seconds(-1)),
        fields(2100, 2, 28, 23, 59, 59)
    );
    // 29 February 2100 does not exist; the converter clamps it to the 28th.
    assert_eq!(
        fields_to_unix(fields(2100, 2, 29, 0, 0, 0)),
        fields_to_unix(fields(2100, 2, 28, 0, 0, 0))
    );
}

#[test]
fn twelve_hour_bcd_with_the_afternoon_bit() {
    let mut raw = RawFields {
        second: 0x30,
        minute: 0x05,
        hour: 0x87, // BCD 7 plus the afternoon bit: 19:05:30
        day: 0x29,
        month: 0x02,
        year: 0x24,
    };
    assert_eq!(decode(raw, false, false), fields(2024, 2, 29, 19, 5, 30));

    raw.hour = 0x12; // 12 before noon is hour 0
    assert_eq!(decode(raw, false, false).hour, 0);
    raw.hour = 0x92; // 12 after noon
    assert_eq!(decode(raw, false, false).hour, 12);
    raw.hour = 0x01; // 1 before noon
    assert_eq!(decode(raw, false, false).hour, 1);
    raw.hour = 0x11; // 11 before noon
    assert_eq!(decode(raw, false, false).hour, 11);
    raw.hour = 0x23; // 24-hour BCD, no afternoon bit
    assert_eq!(decode(raw, false, true).hour, 23);
    raw.second = 0x59;
    assert_eq!(bcd_to_binary(0x59), 59);
    assert_eq!(decode(raw, false, true).second, 59);
}

#[test]
fn midnight_and_the_month_end_roll_over() {
    let new_year = fields_to_unix(fields(2024, 1, 1, 0, 0, 0));
    assert_eq!(
        unix_to_fields(new_year.add_seconds(-1)),
        fields(2023, 12, 31, 23, 59, 59)
    );

    let january_end = fields_to_unix(fields(2024, 1, 31, 23, 59, 59));
    assert_eq!(
        unix_to_fields(january_end.add_seconds(1)),
        fields(2024, 2, 1, 0, 0, 0)
    );

    let december_end = fields_to_unix(fields(2023, 12, 31, 23, 59, 59));
    assert_eq!(
        unix_to_fields(december_end.add_seconds(1)),
        fields(2024, 1, 1, 0, 0, 0)
    );
}

#[test]
fn tick_layer_counts_across_the_second_boundary() {
    let base = Timestamp::from_unix(1_700_000_000);
    let clock = Clock::anchored(base, 7_000, 100);

    assert_eq!(clock.now(7_000), base);
    assert_eq!(clock.now(7_099), base);
    assert_eq!(clock.now(7_100), base.add_seconds(1));
    assert_eq!(clock.now(12_999), base.add_seconds(59));
    assert_eq!(clock.now(13_000), base.add_seconds(60));
    // A counter that went backwards keeps the anchor.
    assert_eq!(clock.now(6_000), base);
}

#[test]
fn formatter_is_nineteen_bytes_and_pads() {
    let text = format_with_offset(Timestamp::from_unix(1_704_164_645), 0);
    assert_eq!(text.len(), 19);
    assert_eq!(&text[..], b"2024-01-02 03:04:05");

    let epoch = format_with_offset(Timestamp::ZERO, 0);
    assert_eq!(epoch.len(), 19);
    assert_eq!(&epoch[..], b"1970-01-01 00:00:00");

    let early = format_with_offset(fields_to_unix(fields(1, 1, 1, 0, 0, 0)), 0);
    assert_eq!(&early[..], b"0001-01-01 00:00:00");
}

#[test]
fn offset_moves_the_formatted_time_only() {
    assert_eq!(
        &format_with_offset(Timestamp::ZERO, 90)[..],
        b"1970-01-01 01:30:00"
    );
    assert_eq!(
        &format_with_offset(Timestamp::ZERO, -60)[..],
        b"1969-12-31 23:00:00"
    );
    assert_eq!(
        &format_with_offset(Timestamp::ZERO, 0)[..],
        b"1970-01-01 00:00:00"
    );
}

#[test]
fn offset_setter_starts_at_zero_and_clamps() {
    assert_eq!(offset_minutes(), 0);
    set_offset_minutes(120);
    assert_eq!(offset_minutes(), 120);
    assert_eq!(&format(Timestamp::ZERO)[..], b"1970-01-01 02:00:00");
    set_offset_minutes(-24 * 60 - 5);
    assert_eq!(offset_minutes(), -24 * 60);
    set_offset_minutes(0);
    assert_eq!(offset_minutes(), 0);
}
