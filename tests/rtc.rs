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
    is_trusted_time,
    bcd_to_binary, binary_to_bcd, days_in_month, decode, encode, fields_to_unix, format,
    format_with_offset, format_with_zone, is_leap_year, last_sunday, may_set_clock,
    offset_minutes, parse_date_time, read_with, set_offset_minutes, unix_to_fields,
    zone_for_name, Clock, Fields, RawFields, RegisterSource, Timestamp, Zone, UIP_POLL_LIMIT,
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

// --- Europe/Berlin daylight saving time -------------------------------------

#[test]
fn berlin_switches_forward_on_the_last_sunday_of_march() {
    // 2024: last Sunday of March is the 31st. 01:00 UTC is 02:00 CET -> 03:00 CEST.
    assert_eq!(last_sunday(2024, 3), 31);
    let before = fields_to_unix(fields(2024, 3, 31, 0, 59, 59));
    let at_switch = fields_to_unix(fields(2024, 3, 31, 1, 0, 0));
    assert_eq!(
        &format_with_zone(before, Zone::EuropeBerlin, 60)[..],
        b"2024-03-31 01:59:59"
    );
    assert_eq!(
        &format_with_zone(at_switch, Zone::EuropeBerlin, 60)[..],
        b"2024-03-31 03:00:00"
    );
    assert_eq!(
        &format_with_zone(before.add_seconds(1), Zone::EuropeBerlin, 60)[..],
        b"2024-03-31 03:00:00"
    );
    assert_eq!(
        &format_with_zone(before, Zone::EuropeBerlin, 0)[..],
        b"2024-03-31 01:59:59"
    );
}

#[test]
fn berlin_switches_back_on_the_last_sunday_of_october() {
    // 2024: last Sunday of October is the 27th. 01:00 UTC is 03:00 CEST -> 02:00 CET.
    assert_eq!(last_sunday(2024, 10), 27);
    let before = fields_to_unix(fields(2024, 10, 27, 0, 59, 59));
    let at_switch = fields_to_unix(fields(2024, 10, 27, 1, 0, 0));
    assert_eq!(
        &format_with_zone(before, Zone::EuropeBerlin, 60)[..],
        b"2024-10-27 02:59:59"
    );
    assert_eq!(
        &format_with_zone(at_switch, Zone::EuropeBerlin, 60)[..],
        b"2024-10-27 02:00:00"
    );
    assert_eq!(
        &format_with_zone(at_switch.add_seconds(59), Zone::EuropeBerlin, 60)[..],
        b"2024-10-27 02:00:59"
    );
    assert_eq!(
        &format_with_zone(at_switch, Zone::EuropeBerlin, 0)[..],
        b"2024-10-27 02:00:00"
    );
}

#[test]
fn berlin_offsets_follow_the_rule_in_winter_and_summer() {
    let winter = fields_to_unix(fields(2026, 1, 15, 12, 0, 0));
    let summer = fields_to_unix(fields(2026, 7, 15, 12, 0, 0));
    assert_eq!(
        &format_with_zone(winter, Zone::EuropeBerlin, 60)[..],
        b"2026-01-15 13:00:00"
    );
    assert_eq!(
        &format_with_zone(summer, Zone::EuropeBerlin, 60)[..],
        b"2026-07-15 14:00:00"
    );
    // 2026 switch days: 29 March and 25 October.
    assert_eq!(last_sunday(2026, 3), 29);
    assert_eq!(last_sunday(2026, 10), 25);
    let just_before_spring = fields_to_unix(fields(2026, 3, 29, 0, 59, 59));
    let spring = fields_to_unix(fields(2026, 3, 29, 1, 0, 0));
    assert_eq!(
        &format_with_zone(just_before_spring, Zone::EuropeBerlin, 60)[..],
        b"2026-03-29 01:59:59"
    );
    assert_eq!(
        &format_with_zone(spring, Zone::EuropeBerlin, 60)[..],
        b"2026-03-29 03:00:00"
    );
    let just_before_autumn = fields_to_unix(fields(2026, 10, 25, 0, 59, 59));
    let autumn = fields_to_unix(fields(2026, 10, 25, 1, 0, 0));
    assert_eq!(
        &format_with_zone(just_before_autumn, Zone::EuropeBerlin, 60)[..],
        b"2026-10-25 02:59:59"
    );
    assert_eq!(
        &format_with_zone(autumn, Zone::EuropeBerlin, 60)[..],
        b"2026-10-25 02:00:00"
    );
}

#[test]
fn zone_labels_select_dst_or_a_fixed_offset() {
    assert_eq!(
        zone_for_name("Europe/Berlin", 60),
        (Zone::EuropeBerlin, 60)
    );
    assert_eq!(zone_for_name("UTC", 60), (Zone::Utc, 0));
    assert_eq!(zone_for_name("Manual", 90), (Zone::Fixed, 90));
    assert_eq!(zone_for_name("Mars/Olympus", 45), (Zone::Fixed, 45));
    assert_eq!(
        &format_with_zone(Timestamp::ZERO, Zone::EuropeBerlin, 60)[..],
        b"1970-01-01 01:00:00"
    );
    assert_eq!(
        &format_with_zone(Timestamp::ZERO, Zone::Fixed, 90)[..],
        b"1970-01-01 01:30:00"
    );
}

// --- CMOS register dumps ----------------------------------------------------
//
// A dump is the recorded value of each CMOS register plus a script of values
// for the next reads. The script is consumed in read order, so a test can put
// an update-in-progress window or a torn reading in front of the recorded
// fields without touching the reading code.

const REG_SECOND: u8 = 0x00;
const REG_MINUTE: u8 = 0x02;
const REG_HOUR: u8 = 0x04;
const REG_DAY: u8 = 0x07;
const REG_MONTH: u8 = 0x08;
const REG_YEAR: u8 = 0x09;
const REG_STATUS_A: u8 = 0x0A;
const REG_STATUS_B: u8 = 0x0B;

const STATUS_A_UIP: u8 = 0x80;
const STATUS_B_24H: u8 = 0x02;
const STATUS_B_BINARY: u8 = 0x04;

#[derive(Clone)]
struct Dump {
    table: [u8; 16],
    script: std::collections::VecDeque<(u8, u8)>,
    reads: usize,
}

impl Dump {
    fn new(pairs: &[(u8, u8)]) -> Self {
        let mut table = [0u8; 16];
        for &(register, value) in pairs {
            table[register as usize] = value;
        }
        Self {
            table,
            script: std::collections::VecDeque::new(),
            reads: 0,
        }
    }

    fn script(mut self, pairs: &[(u8, u8)]) -> Self {
        self.script = pairs.iter().copied().collect();
        self
    }
}

impl RegisterSource for Dump {
    fn read(&mut self, register: u8) -> u8 {
        self.reads += 1;
        if let Some((expected, value)) = self.script.front().copied() {
            if expected == register {
                self.script.pop_front();
                return value;
            }
        }
        self.table[register as usize]
    }
}

fn push_status(script: &mut Vec<(u8, u8)>, status_b: u8) {
    script.push((REG_STATUS_A, 0x00));
    script.push((REG_STATUS_B, status_b));
}

fn push_fields(script: &mut Vec<(u8, u8)>, raw: RawFields) {
    for (register, value) in [
        (REG_SECOND, raw.second),
        (REG_MINUTE, raw.minute),
        (REG_HOUR, raw.hour),
        (REG_DAY, raw.day),
        (REG_MONTH, raw.month),
        (REG_YEAR, raw.year),
    ] {
        script.push((register, value));
    }
}

#[test]
fn dump_bcd_24_hour() {
    let mut dump = Dump::new(&[
        (REG_SECOND, 0x56),
        (REG_MINUTE, 0x34),
        (REG_HOUR, 0x23),
        (REG_DAY, 0x15),
        (REG_MONTH, 0x12),
        (REG_YEAR, 0x26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_24H),
    ]);
    let reading = read_with(&mut dump);
    assert!(!reading.uip_stuck);
    assert_eq!(reading.fields, Some(fields(2026, 12, 15, 23, 34, 56)));
}

#[test]
fn dump_binary_24_hour() {
    let mut dump = Dump::new(&[
        (REG_SECOND, 56),
        (REG_MINUTE, 34),
        (REG_HOUR, 23),
        (REG_DAY, 15),
        (REG_MONTH, 12),
        (REG_YEAR, 26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_BINARY | STATUS_B_24H),
    ]);
    assert_eq!(
        read_with(&mut dump).fields,
        Some(fields(2026, 12, 15, 23, 34, 56))
    );
}

#[test]
fn dump_bcd_12_hour_with_afternoon_flag() {
    let base = [
        (REG_SECOND, 0x30),
        (REG_MINUTE, 0x05),
        (REG_DAY, 0x29),
        (REG_MONTH, 0x02),
        (REG_YEAR, 0x24),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, 0x00),
    ];
    for (hour, expected) in [(0x87, 19), (0x92, 12), (0x12, 0), (0x01, 1), (0x11, 11)] {
        let mut pairs = base.to_vec();
        pairs.push((REG_HOUR, hour));
        let mut dump = Dump::new(&pairs);
        assert_eq!(
            read_with(&mut dump).fields.map(|f| f.hour),
            Some(expected),
            "hour register {:#04x}",
            hour
        );
    }
}

#[test]
fn dump_binary_12_hour_with_afternoon_flag() {
    let base = [
        (REG_SECOND, 30),
        (REG_MINUTE, 5),
        (REG_DAY, 29),
        (REG_MONTH, 2),
        (REG_YEAR, 24),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_BINARY),
    ];
    for (hour, expected) in [(0x80 | 7, 19), (0x80 | 12, 12), (12, 0), (1, 1), (11, 11)] {
        let mut pairs = base.to_vec();
        pairs.push((REG_HOUR, hour));
        let mut dump = Dump::new(&pairs);
        assert_eq!(
            read_with(&mut dump).fields.map(|f| f.hour),
            Some(expected),
            "hour register {:#04x}",
            hour
        );
    }
}

#[test]
fn update_in_progress_is_waited_out() {
    let mut dump = Dump::new(&[
        (REG_SECOND, 0x56),
        (REG_MINUTE, 0x34),
        (REG_HOUR, 0x23),
        (REG_DAY, 0x15),
        (REG_MONTH, 0x12),
        (REG_YEAR, 0x26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_24H),
    ])
    .script(&[
        (REG_STATUS_A, STATUS_A_UIP),
        (REG_STATUS_A, STATUS_A_UIP),
        (REG_STATUS_A, STATUS_A_UIP),
        (REG_STATUS_A, 0x00),
    ]);
    let reading = read_with(&mut dump);
    assert!(!reading.uip_stuck);
    assert_eq!(reading.fields, Some(fields(2026, 12, 15, 23, 34, 56)));
    // Three status reads during the update, then one that showed it clear.
    assert!(dump.reads >= 4);
}

#[test]
fn update_flag_that_never_clears_is_reported_once_per_reading() {
    let mut script = Vec::new();
    for _ in 0..UIP_POLL_LIMIT {
        script.push((REG_STATUS_A, STATUS_A_UIP));
    }
    let mut dump = Dump::new(&[
        (REG_SECOND, 0x56),
        (REG_MINUTE, 0x34),
        (REG_HOUR, 0x23),
        (REG_DAY, 0x15),
        (REG_MONTH, 0x12),
        (REG_YEAR, 0x26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_24H),
    ])
    .script(&script);
    let reading = read_with(&mut dump);
    assert!(reading.uip_stuck);
    assert_eq!(reading.fields, Some(fields(2026, 12, 15, 23, 34, 56)));
}

#[test]
fn torn_reading_is_replaced_by_a_third_one() {
    let status_b = STATUS_B_24H;
    let first = RawFields {
        second: 0x59,
        minute: 0x59,
        hour: 0x23,
        day: 0x15,
        month: 0x12,
        year: 0x26,
    };
    let second = RawFields {
        second: 0x00,
        minute: 0x59,
        hour: 0x23,
        day: 0x15,
        month: 0x12,
        year: 0x26,
    };
    let third = RawFields {
        second: 0x00,
        minute: 0x00,
        hour: 0x00,
        day: 0x16,
        month: 0x12,
        year: 0x26,
    };
    let mut script = Vec::new();
    push_status(&mut script, status_b);
    push_fields(&mut script, first);
    push_fields(&mut script, second);
    push_fields(&mut script, third);
    let mut dump = Dump::new(&[]).script(&script);
    let reading = read_with(&mut dump);
    assert_eq!(reading.fields, Some(fields(2026, 12, 16, 0, 0, 0)));
    assert!(dump.script.is_empty(), "the third reading is the one used");
}

#[test]
fn two_equal_readings_skip_the_third() {
    let status_b = STATUS_B_24H;
    let raw = RawFields {
        second: 0x01,
        minute: 0x02,
        hour: 0x03,
        day: 0x04,
        month: 0x05,
        year: 0x26,
    };
    let mut script = Vec::new();
    push_status(&mut script, status_b);
    push_fields(&mut script, raw);
    push_fields(&mut script, raw);
    let mut dump = Dump::new(&[]).script(&script);
    assert_eq!(
        read_with(&mut dump).fields,
        Some(fields(2026, 5, 4, 3, 2, 1))
    );
    assert!(dump.script.is_empty());
}

#[test]
fn invalid_register_values_are_rejected() {
    // Month 13 in BCD.
    let bad_month = Dump::new(&[
        (REG_SECOND, 0x00),
        (REG_MINUTE, 0x00),
        (REG_HOUR, 0x12),
        (REG_DAY, 0x15),
        (REG_MONTH, 0x13),
        (REG_YEAR, 0x26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_24H),
    ]);
    assert_eq!(read_with(&mut bad_month.clone()).fields, None);

    // Hour 24 in binary 24-hour form.
    let bad_hour = Dump::new(&[
        (REG_SECOND, 0),
        (REG_MINUTE, 0),
        (REG_HOUR, 24),
        (REG_DAY, 15),
        (REG_MONTH, 12),
        (REG_YEAR, 26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_BINARY | STATUS_B_24H),
    ]);
    assert_eq!(read_with(&mut bad_hour.clone()).fields, None);

    // Day 00 and minute 60.
    let bad_day = Dump::new(&[
        (REG_SECOND, 0x00),
        (REG_MINUTE, 0x60),
        (REG_HOUR, 0x12),
        (REG_DAY, 0x00),
        (REG_MONTH, 0x12),
        (REG_YEAR, 0x26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_24H),
    ]);
    assert_eq!(read_with(&mut bad_day.clone()).fields, None);

    // 29 February in a year that is not a leap year.
    let bad_leap = Dump::new(&[
        (REG_SECOND, 0x00),
        (REG_MINUTE, 0x00),
        (REG_HOUR, 0x12),
        (REG_DAY, 0x29),
        (REG_MONTH, 0x02),
        (REG_YEAR, 0x26),
        (REG_STATUS_A, 0x26),
        (REG_STATUS_B, STATUS_B_24H),
    ]);
    assert_eq!(read_with(&mut bad_leap.clone()).fields, None);
}

#[test]
fn encode_round_trips_in_every_format() {
    let samples = [
        fields(2026, 12, 15, 0, 0, 0),
        fields(2026, 12, 15, 23, 59, 59),
        fields(2026, 12, 15, 12, 0, 0),
        fields(2024, 2, 29, 13, 45, 7),
        fields(2000, 1, 1, 1, 2, 3),
    ];
    for sample in samples {
        for (binary, hour_24) in [(false, true), (true, true), (false, false), (true, false)] {
            let raw = encode(sample, binary, hour_24);
            assert_eq!(
                decode(raw, binary, hour_24),
                sample,
                "binary={} hour_24={}",
                binary,
                hour_24
            );
        }
    }
    assert_eq!(binary_to_bcd(59), 0x59);
    assert_eq!(
        encode(fields(2026, 12, 15, 19, 5, 30), false, false).hour,
        0x87
    );
}

// --- offset across calendar boundaries --------------------------------------

#[test]
fn offset_crosses_a_month_boundary() {
    let january_end = fields_to_unix(fields(2024, 1, 31, 23, 30, 0));
    assert_eq!(
        &format_with_offset(january_end, 60)[..],
        b"2024-02-01 00:30:00"
    );
    let february_end = fields_to_unix(fields(2024, 2, 29, 23, 30, 0));
    assert_eq!(
        &format_with_offset(february_end, 60)[..],
        b"2024-03-01 00:30:00"
    );
    let month_start = fields_to_unix(fields(2024, 3, 1, 0, 30, 0));
    assert_eq!(
        &format_with_offset(month_start, -60)[..],
        b"2024-02-29 23:30:00"
    );
}

#[test]
fn offset_crosses_a_year_boundary() {
    let december_end = fields_to_unix(fields(2024, 12, 31, 23, 30, 0));
    assert_eq!(
        &format_with_offset(december_end, 60)[..],
        b"2025-01-01 00:30:00"
    );
    assert_eq!(
        &format_with_offset(december_end, 120)[..],
        b"2025-01-01 01:30:00"
    );
    let january_start = fields_to_unix(fields(2025, 1, 1, 0, 30, 0));
    assert_eq!(
        &format_with_offset(january_start, -60)[..],
        b"2024-12-31 23:30:00"
    );
    // A leap year to a common year and a common year to a leap year.
    let before_leap = fields_to_unix(fields(2023, 12, 31, 23, 59, 59));
    assert_eq!(
        &format_with_offset(before_leap, 60)[..],
        b"2024-01-01 00:59:59"
    );
    let before_common = fields_to_unix(fields(2024, 12, 31, 23, 59, 59));
    assert_eq!(
        &format_with_offset(before_common, 60)[..],
        b"2025-01-01 00:59:59"
    );
}

// --- date set ---------------------------------------------------------------

#[test]
fn date_set_accepts_a_real_calendar_time() {
    assert_eq!(
        parse_date_time("2026-12-15", "02:38:40"),
        Some(fields(2026, 12, 15, 2, 38, 40))
    );
    assert_eq!(
        parse_date_time("2024-02-29", "23:59:59"),
        Some(fields(2024, 2, 29, 23, 59, 59))
    );
    assert_eq!(
        parse_date_time("2000-01-01", "00:00:00"),
        Some(fields(2000, 1, 1, 0, 0, 0))
    );
}

#[test]
fn date_set_rejects_what_is_not_a_real_time() {
    // Not a calendar date.
    assert_eq!(parse_date_time("2023-02-29", "00:00:00"), None);
    assert_eq!(parse_date_time("2026-13-01", "00:00:00"), None);
    assert_eq!(parse_date_time("2026-00-10", "00:00:00"), None);
    assert_eq!(parse_date_time("2026-04-31", "00:00:00"), None);
    assert_eq!(parse_date_time("2026-12-00", "00:00:00"), None);
    // Not a clock time.
    assert_eq!(parse_date_time("2026-12-15", "24:00:00"), None);
    assert_eq!(parse_date_time("2026-12-15", "12:60:00"), None);
    assert_eq!(parse_date_time("2026-12-15", "12:00:60"), None);
    // Not the shape the command takes.
    assert_eq!(parse_date_time("2026-12-15", "2:38:40"), None);
    assert_eq!(parse_date_time("2026/12/15", "02:38:40"), None);
    assert_eq!(parse_date_time("2026-12-15", "02-38-40"), None);
    assert_eq!(parse_date_time("2026-12-1a", "02:38:40"), None);
    assert_eq!(parse_date_time("", ""), None);
    assert_eq!(parse_date_time("2026-12-15", "02:38:40:00"), None);
    // The RTC year register holds two digits: only 2000..2099 is writable.
    assert_eq!(parse_date_time("1999-12-31", "23:59:59"), None);
    assert_eq!(parse_date_time("2100-01-01", "00:00:00"), None);
}

#[test]
fn date_set_is_root_only() {
    assert!(may_set_clock(0));
    assert!(!may_set_clock(1));
    assert!(!may_set_clock(1000));
    assert!(!may_set_clock(65534));
    assert!(!may_set_clock(u32::MAX));
}

// --- drift ------------------------------------------------------------------

#[test]
fn tick_clock_holds_a_day_without_accumulating_drift() {
    let base = Timestamp::from_unix(1_735_689_600); // 2025-01-01 00:00:00 UTC
    for hz in [100u32, 250, 1000] {
        let clock = Clock::anchored(base, 1_000, hz);
        let mut worst_lag_ticks = 0u64;
        for second in 0..86_400u64 {
            let first_tick = 1_000 + second * hz as u64;
            // The first tick of the second already shows the new second.
            assert_eq!(clock.now(first_tick), base.add_seconds(second as i64));
            // The last tick of the second still shows it, so the reading lags
            // the true time by less than one tick period.
            let last_tick = first_tick + hz as u64 - 1;
            assert_eq!(clock.now(last_tick), base.add_seconds(second as i64));
            worst_lag_ticks = worst_lag_ticks.max(hz as u64 - 1);
        }
        // One day later the reading is exact: the lag is never carried over.
        assert_eq!(
            clock.now(1_000 + 86_400 * hz as u64),
            base.add_seconds(86_400)
        );
        assert!(worst_lag_ticks < hz as u64);
    }
}

#[test]
fn trusted_time_range_rejects_epoch_and_far_future() {
    assert!(!is_trusted_time(Timestamp::ZERO));
    assert!(!is_trusted_time(Timestamp::from_unix(1_577_836_799)));
    assert!(is_trusted_time(Timestamp::from_unix(1_577_836_800)));
    assert!(is_trusted_time(Timestamp::from_unix(1_800_000_000)));
    assert!(is_trusted_time(Timestamp::from_unix(4_102_444_799)));
    assert!(!is_trusted_time(Timestamp::from_unix(4_102_444_800)));
}
