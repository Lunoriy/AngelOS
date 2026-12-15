//! ANGEL CLOCK — CMOS real-time clock and a monotonic wall clock.
//!
//! The firmware clock is read once, at boot. After that the kernel advances the
//! wall clock from the timer ticks that already drive the scheduler, so
//! `now()` costs one atomic load and one division and never touches the RTC
//! again.
//!
//! The RTC is read over the classic CMOS port pair `0x70`/`0x71`. Register B
//! says whether the values are binary or BCD and whether the hour is in 12- or
//! 24-hour form; in 12-hour form bit 7 of the hour register is the afternoon
//! flag. A reading is taken twice around an update and a third time when the
//! first two disagree, so a tick cannot tear the fields of one reading.
//!
//! Everything here is UTC. A local offset starts at zero and is applied by the
//! formatter only; the kernel never guesses a zone from the firmware.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering};

/// CMOS index port: write the register number, read or write the data port.
pub const CMOS_INDEX: u16 = 0x70;
/// CMOS data port.
pub const CMOS_DATA: u16 = 0x71;

const REG_SECOND: u8 = 0x00;
const REG_MINUTE: u8 = 0x02;
const REG_HOUR: u8 = 0x04;
const REG_DAY: u8 = 0x07;
const REG_MONTH: u8 = 0x08;
const REG_YEAR: u8 = 0x09;
const REG_STATUS_A: u8 = 0x0A;
const REG_STATUS_B: u8 = 0x0B;

/// Status register A: update in progress.
const STATUS_A_UIP: u8 = 0x80;
/// Status register B: hour is in 24-hour form, not 12-hour form.
const STATUS_B_24H: u8 = 0x02;
/// Status register B: values are binary, not BCD.
const STATUS_B_BINARY: u8 = 0x04;

/// Bound on the update-in-progress wait. One status read is a few hundred
/// nanoseconds, so this covers several update cycles. A clock that keeps the
/// flag set is read anyway after this budget, once reported.
pub const UIP_POLL_LIMIT: u32 = 4096;

/// The six RTC registers, exactly as read. Fields are not decoded yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawFields {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    pub month: u8,
    pub year: u8,
}

/// A calendar time in UTC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Seconds since the UNIX epoch, UTC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp {
    pub unix: i64,
}

impl Timestamp {
    pub const ZERO: Timestamp = Timestamp { unix: 0 };

    pub const fn from_unix(unix: i64) -> Self {
        Self { unix }
    }

    pub const fn unix(self) -> i64 {
        self.unix
    }

    /// Add (or subtract) whole seconds without overflowing.
    pub fn add_seconds(self, seconds: i64) -> Self {
        Self {
            unix: self.unix.saturating_add(seconds),
        }
    }
}

impl Fields {
    /// True when the fields name a real calendar time.
    pub fn is_valid(&self) -> bool {
        self.month >= 1
            && self.month <= 12
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
            && self.hour < 24
            && self.minute < 60
            && self.second < 60
    }
}

/// Gregorian leap-year rule, proleptic.
pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Length of a month; 0 for an invalid month number.
pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Decode one BCD byte; plain hex digits are left as they are.
pub fn bcd_to_binary(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

fn decode_field(raw: u8, binary: bool) -> u8 {
    if binary {
        raw
    } else {
        bcd_to_binary(raw)
    }
}

/// Turn the hour register into a 0..=23 hour. In 12-hour form bit 7 is the
/// afternoon flag and hour 12 means 0 before noon and 12 after noon.
fn decode_hour(raw: u8, binary: bool, hour_24: bool) -> u8 {
    if hour_24 {
        let hour = decode_field(raw & 0x7F, binary);
        hour.min(23)
    } else {
        let afternoon = raw & 0x80 != 0;
        let mut hour = decode_field(raw & 0x7F, binary) % 12;
        if afternoon {
            hour += 12;
        }
        hour
    }
}

/// Decode the raw registers with the format bits of status register B.
pub fn decode(raw: RawFields, binary: bool, hour_24: bool) -> Fields {
    Fields {
        year: 2000 + decode_field(raw.year, binary) as i32,
        month: decode_field(raw.month, binary),
        day: decode_field(raw.day, binary),
        hour: decode_hour(raw.hour, binary, hour_24),
        minute: decode_field(raw.minute, binary),
        second: decode_field(raw.second, binary),
    }
}

/// Days since 1970-01-01 for a civil date. Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Civil date for days since 1970-01-01. Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day)
}

/// Convert calendar fields to UTC seconds. Out-of-range fields are clamped to
/// the nearest real time instead of producing a nonsense date.
pub fn fields_to_unix(fields: Fields) -> Timestamp {
    let year = fields.year.clamp(1, 9999) as i64;
    let month = fields.month.clamp(1, 12) as i64;
    let day = (fields.day.max(1) as i32).min(days_in_month(year as i32, month as u8) as i32) as i64;
    let hour = (fields.hour.min(23)) as i64;
    let minute = (fields.minute.min(59)) as i64;
    let second = (fields.second.min(59)) as i64;
    let days = days_from_civil(year, month, day);
    Timestamp {
        unix: days * 86400 + hour * 3600 + minute * 60 + second,
    }
}

/// Convert UTC seconds back to calendar fields.
pub fn unix_to_fields(timestamp: Timestamp) -> Fields {
    let days = div_floor(timestamp.unix, 86400);
    let seconds = timestamp.unix - days * 86400;
    let (year, month, day) = civil_from_days(days);
    Fields {
        year: year as i32,
        month: month as u8,
        day: day as u8,
        hour: (seconds / 3600) as u8,
        minute: ((seconds % 3600) / 60) as u8,
        second: (seconds % 60) as u8,
    }
}

fn div_floor(value: i64, divisor: i64) -> i64 {
    let quotient = value / divisor;
    let remainder = value % divisor;
    if remainder < 0 {
        quotient - 1
    } else {
        quotient
    }
}

/// Local offset in minutes, applied by `format` only. Starts at zero.
static OFFSET_MINUTES: AtomicI32 = AtomicI32::new(0);

/// Set the local offset. One setter is enough for a later settings panel; the
/// value is clamped to one day either way.
pub fn set_offset_minutes(minutes: i32) {
    OFFSET_MINUTES.store(minutes.clamp(-24 * 60, 24 * 60), Ordering::Relaxed);
}

pub fn offset_minutes() -> i32 {
    OFFSET_MINUTES.load(Ordering::Relaxed)
}

/// `YYYY-MM-DD HH:MM:SS` in UTC plus `offset_minutes`, always 19 bytes.
pub fn format_with_offset(timestamp: Timestamp, offset_minutes: i32) -> [u8; 19] {
    let shift = offset_minutes as i64 * 60;
    let fields = unix_to_fields(Timestamp {
        unix: timestamp.unix.saturating_add(shift),
    });
    let mut text = [b'0'; 19];
    let year = fields.year.clamp(0, 9999) as u16;
    text[0] = b'0' + (year / 1000) as u8;
    text[1] = b'0' + ((year / 100) % 10) as u8;
    text[2] = b'0' + ((year / 10) % 10) as u8;
    text[3] = b'0' + (year % 10) as u8;
    text[4] = b'-';
    put_two(&mut text, 5, fields.month);
    text[7] = b'-';
    put_two(&mut text, 8, fields.day);
    text[10] = b' ';
    put_two(&mut text, 11, fields.hour);
    text[13] = b':';
    put_two(&mut text, 14, fields.minute);
    text[16] = b':';
    put_two(&mut text, 17, fields.second);
    text
}

/// `YYYY-MM-DD HH:MM:SS` in local time, always 19 bytes.
pub fn format(timestamp: Timestamp) -> [u8; 19] {
    format_with_offset(timestamp, offset_minutes())
}

fn put_two(text: &mut [u8; 19], at: usize, value: u8) {
    let value = value.min(99);
    text[at] = b'0' + value / 10;
    text[at + 1] = b'0' + value % 10;
}

/// A clock anchored to one RTC reading. The anchor and the tick counter are
/// plain values, so the arithmetic is the same on the host tests and in the
/// kernel.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    base: Timestamp,
    base_ticks: u64,
    hz: u32,
}

impl Clock {
    pub const fn anchored(base: Timestamp, base_ticks: u64, hz: u32) -> Self {
        Self {
            base,
            base_ticks,
            hz,
        }
    }

    /// Seconds since the epoch at `ticks`, where `ticks` is the same counter
    /// the timer interrupt increments. A counter that runs backwards yields the
    /// anchor instead of a jump into the past.
    pub fn now(&self, ticks: u64) -> Timestamp {
        let hz = self.hz.max(1) as u64;
        let elapsed = ticks.saturating_sub(self.base_ticks) / hz;
        Timestamp {
            unix: self.base.unix.saturating_add(elapsed as i64),
        }
    }
}

static BASE_UNIX: AtomicI64 = AtomicI64::new(0);
static BASE_TICKS: AtomicU64 = AtomicU64::new(0);
static BASE_HZ: AtomicU32 = AtomicU32::new(1);
static ANCHORED: AtomicBool = AtomicBool::new(false);
static UIP_REPORTED: AtomicBool = AtomicBool::new(false);

/// Take the one hardware reading and anchor the clock to the running tick
/// counter. Called once from the boot path; a failed read leaves the clock at
/// the epoch and still ticks forward.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn init() {
    let base = match read_fields() {
        Some(fields) => fields_to_unix(fields),
        None => Timestamp::ZERO,
    };
    let ticks = crate::interrupts::ticks();
    let hz = crate::interrupts::tick_hz().max(1);
    BASE_UNIX.store(base.unix, Ordering::Relaxed);
    BASE_TICKS.store(ticks, Ordering::Relaxed);
    BASE_HZ.store(hz, Ordering::Relaxed);
    ANCHORED.store(true, Ordering::Relaxed);

    let text = format_with_offset(base, 0);
    let text = core::str::from_utf8(&text).unwrap_or("?");
    if base.unix == 0 {
        crate::kprintln!(
            "[clock] rtc         unavailable; UTC starts at 1970-01-01 00:00:00 | {} Hz tick layer",
            hz
        );
    } else {
        crate::kprintln!(
            "[clock] rtc         {} UTC | {} Hz tick layer | offset {:+} min",
            text,
            hz,
            offset_minutes()
        );
    }
}

/// One fresh reading from the CMOS clock, for the `date` and `time` commands.
/// No anchor and no log line: the caller prints what it gets, and a failed read
/// is reported as `None` instead of a made-up time.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn read_rtc() -> Option<Timestamp> {
    read_fields().map(fields_to_unix)
}

/// Seconds since the epoch, advanced from the timer ticks. Never reads the RTC.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn now() -> Timestamp {
    if !ANCHORED.load(Ordering::Relaxed) {
        return Timestamp::ZERO;
    }
    let clock = Clock::anchored(
        Timestamp {
            unix: BASE_UNIX.load(Ordering::Relaxed),
        },
        BASE_TICKS.load(Ordering::Relaxed),
        BASE_HZ.load(Ordering::Relaxed),
    );
    clock.now(crate::interrupts::ticks())
}

/// Wall clock as `(seconds, nanoseconds)` for clock_gettime(CLOCK_REALTIME).
/// Seconds come from the anchored RTC value; the fraction comes from the timer
/// ticks since that anchor.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn realtime_timespec() -> (i64, i64) {
    if !ANCHORED.load(Ordering::Relaxed) {
        return (0, 0);
    }
    let hz = BASE_HZ.load(Ordering::Relaxed).max(1) as u64;
    let ticks = crate::interrupts::ticks();
    let elapsed = ticks.saturating_sub(BASE_TICKS.load(Ordering::Relaxed));
    let seconds = BASE_UNIX.load(Ordering::Relaxed).saturating_add((elapsed / hz) as i64);
    let fraction = (elapsed % hz) as u128 * 1_000_000_000u128 / hz as u128;
    (seconds, fraction as i64)
}

/// Monotonic clock since boot as `(seconds, nanoseconds)` for
/// clock_gettime(CLOCK_MONOTONIC). It uses the same timer tick counter as the
/// scheduler and never reads the RTC.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn monotonic_timespec() -> (i64, i64) {
    let hz = crate::interrupts::tick_hz().max(1) as u64;
    let ticks = crate::interrupts::ticks();
    let fraction = (ticks % hz) as u128 * 1_000_000_000u128 / hz as u128;
    ((ticks / hz) as i64, fraction as i64)
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
fn cmos_read(register: u8) -> u8 {
    // SAFETY: CPL0 port I/O on the fixed CMOS pair. Bit 7 of the index write
    // keeps NMI masked while the register is selected, which the firmware
    // expects from a reader that does not know the previous mask.
    unsafe {
        crate::serial::outb(CMOS_INDEX, 0x80 | register);
        crate::serial::inb(CMOS_DATA)
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
fn status_b() -> (bool, bool) {
    let value = cmos_read(REG_STATUS_B);
    (value & STATUS_B_BINARY != 0, value & STATUS_B_24H != 0)
}

/// Wait for the update-in-progress flag with a fixed budget. If the flag never
/// clears, the caller reads the fields anyway and one warning is printed.
#[cfg(any(target_os = "none", target_os = "uefi"))]
fn wait_for_update_window() {
    let mut polls = 0;
    while cmos_read(REG_STATUS_A) & STATUS_A_UIP != 0 {
        polls += 1;
        if polls >= UIP_POLL_LIMIT {
            if !UIP_REPORTED.swap(true, Ordering::Relaxed) {
                crate::kprintln!(
                    "[clock] rtc         update flag did not clear in {} reads; reading anyway",
                    UIP_POLL_LIMIT
                );
            }
            return;
        }
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
fn read_raw() -> RawFields {
    RawFields {
        second: cmos_read(REG_SECOND),
        minute: cmos_read(REG_MINUTE),
        hour: cmos_read(REG_HOUR),
        day: cmos_read(REG_DAY),
        month: cmos_read(REG_MONTH),
        year: cmos_read(REG_YEAR),
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
fn read_once() -> (RawFields, bool, bool) {
    wait_for_update_window();
    let (binary, hour_24) = status_b();
    (read_raw(), binary, hour_24)
}

/// Read the six fields twice and a third time only when the first two differ.
/// Returns `None` when the decoded fields are not a real calendar time.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn read_fields() -> Option<Fields> {
    let (first, binary, hour_24) = read_once();
    let (second, _, _) = read_once();
    let raw = if first == second {
        first
    } else {
        read_once().0
    };
    let fields = decode(raw, binary, hour_24);
    if fields.is_valid() {
        Some(fields)
    } else {
        None
    }
}
