//! ANGEL CLOCK — CMOS real-time clock and a monotonic wall clock.
//!
//! The firmware clock is read once, at boot. After that the kernel advances the
//! wall clock from the timer ticks that already drive the scheduler, so
//! `now()` costs one atomic load and one division and never touches the RTC
//! again. `date` prints that clock; `date rtc` is the one command that asks the
//! chip directly.
//!
//! The RTC is read over the classic CMOS port pair `0x70`/`0x71`. Register B
//! says whether the values are binary or BCD and whether the hour is in 12- or
//! 24-hour form; in 12-hour form bit 7 of the hour register is the afternoon
//! flag. A reading is taken twice around an update and a third time when the
//! first two disagree, so a tick cannot tear the fields of one reading.
//!
//! `set_rtc` writes the same six registers back with the format bits the
//! firmware already uses, and re-anchors the tick clock to the new value.
//!
//! Everything here is UTC. The local offset is applied by the formatter only;
//! the kernel never guesses a zone from the firmware. `/etc/settings.conf`
//! holds the offset and the `settings` module at the end of this file loads it.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering};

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
/// Status register B: the divider is stopped, so the fields can be written.
const STATUS_B_SET: u8 = 0x80;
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

/// Earliest UTC time accepted as a trusted wall clock for certificate checks.
/// 2020-01-01 00:00:00 UTC. A clock at the epoch, or in the past, is not sane.
pub const TRUSTED_FROM_UNIX: i64 = 1_577_836_800;
/// Latest UTC time accepted as a trusted wall clock. 2100-01-01 00:00:00 UTC.
pub const TRUSTED_UNTIL_UNIX: i64 = 4_102_444_800;

/// True when `timestamp` is inside the range a real clock can reasonably be in.
/// Secure HTTPS refuses to run without such a time.
pub fn is_trusted_time(timestamp: Timestamp) -> bool {
    (TRUSTED_FROM_UNIX..TRUSTED_UNTIL_UNIX).contains(&timestamp.unix)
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

/// Encode one byte as BCD.
pub fn binary_to_bcd(value: u8) -> u8 {
    ((value / 10) << 4) | (value % 10)
}

fn decode_field(raw: u8, binary: bool) -> u8 {
    if binary {
        raw
    } else {
        bcd_to_binary(raw)
    }
}

/// Turn the hour register into a 0..=23 hour. In 12-hour form bit 7 is the
/// afternoon flag and hour 12 means 0 before noon and 12 after noon. A value
/// outside 0..=23 is left as it is, so `is_valid` rejects it instead of a
/// broken register turning into a plausible hour.
fn decode_hour(raw: u8, binary: bool, hour_24: bool) -> u8 {
    if hour_24 {
        decode_field(raw & 0x7F, binary)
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

/// Encode calendar fields into the raw registers, in the format the firmware
/// already uses. The year register holds two digits, so only 2000..=2099
/// survives a write.
pub fn encode(fields: Fields, binary: bool, hour_24: bool) -> RawFields {
    let put = |value: u8| if binary { value } else { binary_to_bcd(value) };
    let hour = if hour_24 {
        put(fields.hour.min(23))
    } else {
        let hour12 = match fields.hour % 12 {
            0 => 12,
            other => other,
        };
        let mut raw = put(hour12);
        if fields.hour >= 12 {
            raw |= 0x80;
        }
        raw
    };
    RawFields {
        second: put(fields.second.min(59)),
        minute: put(fields.minute.min(59)),
        hour,
        day: put(fields.day.clamp(1, 31)),
        month: put(fields.month.clamp(1, 12)),
        year: put(fields.year.rem_euclid(100) as u8),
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

/// A source of CMOS register values. The kernel reads the ports; the host tests
/// replay a recorded dump through the same code.
pub trait RegisterSource {
    fn read(&mut self, register: u8) -> u8;
}

/// One reading: the decoded fields, plus whether the update flag stayed set for
/// the whole wait budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub fields: Option<Fields>,
    pub uip_stuck: bool,
}

fn read_raw<R: RegisterSource>(registers: &mut R) -> RawFields {
    RawFields {
        second: registers.read(REG_SECOND),
        minute: registers.read(REG_MINUTE),
        hour: registers.read(REG_HOUR),
        day: registers.read(REG_DAY),
        month: registers.read(REG_MONTH),
        year: registers.read(REG_YEAR),
    }
}

/// Read the six fields through any register source.
///
/// The update flag is waited out first, with a fixed budget. The fields are
/// then read twice and a third time only when the first two differ, so no
/// single reading mixes fields from two ticks. A decoded value that is not a
/// real calendar time yields `fields: None`.
pub fn read_with<R: RegisterSource>(registers: &mut R) -> Reading {
    let mut polls = 0u32;
    let mut uip_stuck = false;
    while registers.read(REG_STATUS_A) & STATUS_A_UIP != 0 {
        polls += 1;
        if polls >= UIP_POLL_LIMIT {
            uip_stuck = true;
            break;
        }
    }
    let status_b = registers.read(REG_STATUS_B);
    let binary = status_b & STATUS_B_BINARY != 0;
    let hour_24 = status_b & STATUS_B_24H != 0;
    let first = read_raw(registers);
    let second = read_raw(registers);
    let raw = if first == second {
        first
    } else {
        read_raw(registers)
    };
    let fields = decode(raw, binary, hour_24);
    Reading {
        fields: if fields.is_valid() {
            Some(fields)
        } else {
            None
        },
        uip_stuck,
    }
}

/// Parse the two arguments of `date set`: `YYYY-MM-DD` and `HH:MM:SS`.
///
/// Only 2000..=2099 is accepted, because the RTC year register holds two
/// digits. Anything that is not a real calendar time returns `None`, so
/// `date set 2026-02-30 00:00:00` is refused instead of clamped.
pub fn parse_date_time(date: &str, time: &str) -> Option<Fields> {
    let date = date.as_bytes();
    let time = time.as_bytes();
    if date.len() != 10 || time.len() != 8 {
        return None;
    }
    if date[4] != b'-' || date[7] != b'-' || time[2] != b':' || time[5] != b':' {
        return None;
    }
    let year = digits(&date[0..4])? as i32;
    let month = digits(&date[5..7])? as u8;
    let day = digits(&date[8..10])? as u8;
    let hour = digits(&time[0..2])? as u8;
    let minute = digits(&time[3..5])? as u8;
    let second = digits(&time[6..8])? as u8;
    if !(2000..=2099).contains(&year) {
        return None;
    }
    let fields = Fields {
        year,
        month,
        day,
        hour,
        minute,
        second,
    };
    if fields.is_valid() {
        Some(fields)
    } else {
        None
    }
}

fn digits(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (byte - b'0') as u32;
    }
    Some(value)
}

/// Only the root account may move the system clock or its offset.
pub fn may_set_clock(uid: u32) -> bool {
    uid == 0
}

/// The time-zone rule the formatter applies. The settings file names the rule;
/// a fixed offset stays available for zones the build has no table for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zone {
    /// A fixed offset from `/etc/settings.conf`.
    Fixed,
    /// UTC, offset zero.
    Utc,
    /// Europe/Berlin: Central European Time (+60) with European summer time
    /// (+120) from the last Sunday of March to the last Sunday of October.
    EuropeBerlin,
}

impl Zone {
    /// The zone names this build knows. `None` means the caller uses the
    /// stored fixed offset.
    pub fn parse(name: &str) -> Option<Zone> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("Europe/Berlin") {
            Some(Zone::EuropeBerlin)
        } else if name.eq_ignore_ascii_case("UTC")
            || name.eq_ignore_ascii_case("Etc/UTC")
            || name.eq_ignore_ascii_case("GMT")
        {
            Some(Zone::Utc)
        } else {
            None
        }
    }
}

/// Resolve a configured zone label and fallback offset into a rule and a fixed
/// offset. Unknown labels keep working as a fixed offset.
pub fn zone_for_name(name: &str, fixed_minutes: i32) -> (Zone, i32) {
    let fixed = fixed_minutes.clamp(-24 * 60, 24 * 60);
    match Zone::parse(name) {
        Some(Zone::EuropeBerlin) => (Zone::EuropeBerlin, fixed),
        Some(Zone::Utc) => (Zone::Utc, 0),
        _ => (Zone::Fixed, fixed),
    }
}

/// Day of month of the last Sunday in `month`.
pub fn last_sunday(year: i32, month: u8) -> u8 {
    let last = days_in_month(year, month);
    let weekday = (days_from_civil(year as i64, month as i64, last as i64) + 4).rem_euclid(7);
    (last - weekday as u8).max(1)
}

/// UTC instant of the March and October switch for Europe/Berlin. European
/// summer time starts at 01:00 UTC on the last Sunday of March and ends at
/// 01:00 UTC on the last Sunday of October.
fn berlin_dst_bounds(year: i32) -> (Timestamp, Timestamp) {
    let start = fields_to_unix(Fields {
        year,
        month: 3,
        day: last_sunday(year, 3),
        hour: 1,
        minute: 0,
        second: 0,
    });
    let end = fields_to_unix(Fields {
        year,
        month: 10,
        day: last_sunday(year, 10),
        hour: 1,
        minute: 0,
        second: 0,
    });
    (start, end)
}

/// Offset in minutes east of UTC for Europe/Berlin at `timestamp`: +120 during
/// summer time and +60 otherwise.
pub fn europe_berlin_offset_minutes(timestamp: Timestamp) -> i32 {
    let year = unix_to_fields(timestamp).year;
    let (start, end) = berlin_dst_bounds(year);
    if timestamp.unix >= start.unix && timestamp.unix < end.unix {
        120
    } else {
        60
    }
}

/// Offset in minutes east of UTC for a zone rule at `timestamp`.
pub fn zone_offset_minutes(zone: Zone, fixed_minutes: i32, timestamp: Timestamp) -> i32 {
    match zone {
        Zone::Fixed => fixed_minutes.clamp(-24 * 60, 24 * 60),
        Zone::Utc => 0,
        Zone::EuropeBerlin => europe_berlin_offset_minutes(timestamp),
    }
}

/// Local offset in minutes, applied by `format` only. Starts at zero; the
/// settings file sets the zone rule and fallback after the VFS is up.
static OFFSET_MINUTES: AtomicI32 = AtomicI32::new(0);
static ZONE_RULE: AtomicU8 = AtomicU8::new(0);

fn zone_code(zone: Zone) -> u8 {
    match zone {
        Zone::Fixed => 0,
        Zone::Utc => 1,
        Zone::EuropeBerlin => 2,
    }
}

fn zone_from_code(code: u8) -> Zone {
    match code {
        1 => Zone::Utc,
        2 => Zone::EuropeBerlin,
        _ => Zone::Fixed,
    }
}

/// Set the zone rule and its fixed-offset fallback. The offset is clamped to
/// one day either way.
pub fn set_zone(zone: Zone, fixed_minutes: i32) {
    OFFSET_MINUTES.store(fixed_minutes.clamp(-24 * 60, 24 * 60), Ordering::Relaxed);
    ZONE_RULE.store(zone_code(zone), Ordering::Relaxed);
}

/// Set a fixed local offset in minutes. Used by the host tests and by a manual
/// `date offset` override; the value is clamped to one day either way.
pub fn set_offset_minutes(minutes: i32) {
    set_zone(Zone::Fixed, minutes);
}

pub fn zone() -> Zone {
    zone_from_code(ZONE_RULE.load(Ordering::Relaxed))
}

/// The stored fixed offset, in minutes.
pub fn offset_minutes() -> i32 {
    OFFSET_MINUTES.load(Ordering::Relaxed)
}

/// The local offset for `timestamp`, including daylight saving time when the
/// current zone rule has it.
pub fn offset_minutes_at(timestamp: Timestamp) -> i32 {
    zone_offset_minutes(zone(), OFFSET_MINUTES.load(Ordering::Relaxed), timestamp)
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

/// `YYYY-MM-DD HH:MM:SS` in local time for an explicit zone rule, always 19
/// bytes.
pub fn format_with_zone(timestamp: Timestamp, zone: Zone, fixed_minutes: i32) -> [u8; 19] {
    format_with_offset(
        timestamp,
        zone_offset_minutes(zone, fixed_minutes, timestamp),
    )
}

/// `YYYY-MM-DD HH:MM:SS` in local time, always 19 bytes.
pub fn format(timestamp: Timestamp) -> [u8; 19] {
    // The VFS is not up when the boot clock anchors, so the settings file is
    // loaded lazily on the first local time format. A failed load keeps the
    // fixed offset until /etc exists.
    #[cfg(any(target_os = "none", target_os = "uefi"))]
    settings::load();
    format_with_offset(timestamp, offset_minutes_at(timestamp))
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
static CLOCK_TRUSTED: AtomicBool = AtomicBool::new(false);
static UIP_REPORTED: AtomicBool = AtomicBool::new(false);

/// The CMOS ports as a register source.
#[cfg(any(target_os = "none", target_os = "uefi"))]
struct Cmos;

#[cfg(any(target_os = "none", target_os = "uefi"))]
impl RegisterSource for Cmos {
    fn read(&mut self, register: u8) -> u8 {
        // SAFETY: CPL0 port I/O on the fixed CMOS pair. Bit 7 of the index write
        // keeps NMI masked while the register is selected, which the firmware
        // expects from a reader that does not know the previous mask.
        unsafe {
            crate::serial::outb(CMOS_INDEX, 0x80 | register);
            crate::serial::inb(CMOS_DATA)
        }
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
fn cmos_write(register: u8, value: u8) {
    // SAFETY: same port pair and the same NMI masking as `Cmos::read`.
    unsafe {
        crate::serial::outb(CMOS_INDEX, 0x80 | register);
        crate::serial::outb(CMOS_DATA, value);
    }
}

/// Anchor the tick clock to one timestamp. Called at boot and again after the
/// RTC has been written.
#[cfg(any(target_os = "none", target_os = "uefi"))]
fn anchor(base: Timestamp) {
    let ticks = crate::interrupts::ticks();
    let hz = crate::interrupts::tick_hz().max(1);
    BASE_UNIX.store(base.unix, Ordering::Relaxed);
    BASE_TICKS.store(ticks, Ordering::Relaxed);
    BASE_HZ.store(hz, Ordering::Relaxed);
    CLOCK_TRUSTED.store(is_trusted_time(base), Ordering::Relaxed);
    ANCHORED.store(true, Ordering::Relaxed);
}

/// Take the one hardware reading and anchor the clock to the running tick
/// counter. Called once from the boot path; a failed read leaves the clock at
/// the epoch and still ticks forward.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn init() {
    let base = match read_fields() {
        Some(fields) => fields_to_unix(fields),
        None => Timestamp::ZERO,
    };
    anchor(base);

    let text = format_with_offset(base, 0);
    let text = core::str::from_utf8(&text).unwrap_or("?");
    if base.unix == 0 {
        crate::kprintln!(
            "[clock] rtc         unavailable; UTC starts at 1970-01-01 00:00:00 | HTTPS disabled: clock untrusted"
        );
    } else if !is_trusted_time(base) {
        crate::kprintln!(
            "[clock] rtc         {} UTC is outside 2020-2100; HTTPS disabled: clock untrusted",
            text
        );
    } else {
        crate::kprintln!(
            "[clock] rtc         {} UTC | {} Hz tick layer | local time from {}",
            text,
            crate::interrupts::tick_hz().max(1),
            settings::PATH
        );
    }
}

/// One fresh reading from the CMOS clock, for `date rtc`. No anchor and no log
/// line: the caller prints what it gets, and a failed read is reported as
/// `None` instead of a made-up time.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn read_rtc() -> Option<Timestamp> {
    read_fields().map(fields_to_unix)
}

/// Read the six fields from the CMOS ports.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn read_fields() -> Option<Fields> {
    let reading = read_with(&mut Cmos);
    if reading.uip_stuck && !UIP_REPORTED.swap(true, Ordering::Relaxed) {
        crate::kprintln!(
            "[clock] rtc         update flag did not clear in {} reads; reading anyway",
            UIP_POLL_LIMIT
        );
    }
    reading.fields
}

/// Write `fields` to the CMOS clock and re-anchor the tick clock to the value
/// just written. Returns the fields read back, or `None` when the write did not
/// take.
///
/// The divider is stopped with the SET bit while the six registers are written,
/// so the chip cannot update a half-written time. The format bits are the ones
/// the firmware already uses: a BCD clock stays BCD, a 12-hour clock stays
/// 12-hour.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn set_rtc(fields: Fields) -> Option<Fields> {
    let mut cmos = Cmos;
    let mut polls = 0u32;
    while cmos.read(REG_STATUS_A) & STATUS_A_UIP != 0 {
        polls += 1;
        if polls >= UIP_POLL_LIMIT {
            break;
        }
    }
    let status_b = cmos.read(REG_STATUS_B);
    let binary = status_b & STATUS_B_BINARY != 0;
    let hour_24 = status_b & STATUS_B_24H != 0;
    let raw = encode(fields, binary, hour_24);
    cmos_write(REG_STATUS_B, status_b | STATUS_B_SET);
    cmos_write(REG_SECOND, raw.second);
    cmos_write(REG_MINUTE, raw.minute);
    cmos_write(REG_HOUR, raw.hour);
    cmos_write(REG_DAY, raw.day);
    cmos_write(REG_MONTH, raw.month);
    cmos_write(REG_YEAR, raw.year);
    cmos_write(REG_STATUS_B, status_b & !STATUS_B_SET);
    anchor(fields_to_unix(fields));
    read_fields()
}

/// True when the clock has a reading to count from.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn anchored() -> bool {
    ANCHORED.load(Ordering::Relaxed)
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

/// The wall clock only when it came from a sane RTC reading (2020-2100) and is
/// still inside that range. `None` means the time cannot be trusted for
/// certificate expiry checks, and HTTPS must refuse.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub fn trusted_now() -> Option<Timestamp> {
    if !CLOCK_TRUSTED.load(Ordering::Relaxed) {
        return None;
    }
    let time = now();
    if is_trusted_time(time) {
        Some(time)
    } else {
        None
    }
}

/// The clock settings file, `/etc/settings.conf`.
///
/// One key per line, `key=value`, `#` starts a comment. The clock reads two
/// keys: `timezone` selects the zone rule and is the label printed next to the
/// time, and `timezone_offset_minutes` is the fixed offset for a manual or
/// unknown zone. The file is read on the first command that needs the local
/// time, because the VFS is not mounted yet when the clock takes its boot
/// reading. A missing file is created with the defaults: Europe/Berlin, which
/// uses CET (+60) in winter and CEST (+120) from the last Sunday of March to
/// the last Sunday of October.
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
pub mod settings {
    use alloc::string::String;
    use core::sync::atomic::{AtomicBool, Ordering};

    use crate::vfs;

    pub const PATH: &str = "/etc/settings.conf";
    /// The zone the default settings name.
    pub const DEFAULT_ZONE: &str = "Europe/Berlin";
    /// Central European Time in minutes east of UTC.
    pub const DEFAULT_OFFSET_MINUTES: i32 = 60;
    /// Label stored by `date offset` for a manual fixed offset.
    pub const MANUAL_ZONE: &str = "Manual";

    static LOADED: AtomicBool = AtomicBool::new(false);

    struct Parsed {
        offset: Option<i32>,
        zone: Option<String>,
    }

    fn parse(text: &str) -> Parsed {
        let mut parsed = Parsed {
            offset: None,
            zone: None,
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "timezone_offset_minutes" => parsed.offset = value.parse::<i32>().ok(),
                "timezone" if !value.is_empty() => parsed.zone = Some(String::from(value)),
                _ => {}
            }
        }
        parsed
    }

    fn default_text() -> String {
        alloc::format!(
            "# AngelOS settings\ntimezone={}\ntimezone_offset_minutes={}\n",
            DEFAULT_ZONE,
            DEFAULT_OFFSET_MINUTES
        )
    }

    fn write_text(text: &str) -> Result<(), &'static str> {
        if vfs::stat(PATH).is_some() {
            vfs::write_file(PATH, text.as_bytes(), 0, 0).map(|_| ())
        } else {
            vfs::create_file(PATH, text.as_bytes(), 0, 0).map(|_| ())
        }
    }

    fn read_text() -> Option<String> {
        vfs::read_file(PATH, 0, 0)
            .ok()
            .map(|content| String::from_utf8_lossy(&content).into_owned())
    }

    /// Read the file once and apply the offset. Returns false when the VFS is
    /// not ready yet or the file could not be read; the defaults stay in force
    /// then.
    pub fn load() -> bool {
        if LOADED.load(Ordering::Relaxed) {
            return true;
        }
        if vfs::stat("/etc").is_none() {
            return false;
        }
        LOADED.store(true, Ordering::Relaxed);
        let Some(text) = read_text() else {
            let _ = write_text(&default_text());
            let (zone, fixed) = super::zone_for_name(DEFAULT_ZONE, DEFAULT_OFFSET_MINUTES);
            super::set_zone(zone, fixed);
            return false;
        };
        let parsed = parse(&text);
        let (zone, fixed) = super::zone_for_name(
            parsed.zone.as_deref().unwrap_or(DEFAULT_ZONE),
            parsed.offset.unwrap_or(DEFAULT_OFFSET_MINUTES),
        );
        super::set_zone(zone, fixed);
        true
    }

    /// The label printed next to the local time.
    pub fn zone_name() -> String {
        load();
        match read_text() {
            Some(text) => parse(&text)
                .zone
                .unwrap_or_else(|| String::from(DEFAULT_ZONE)),
            None => String::from(DEFAULT_ZONE),
        }
    }

    /// The offset the formatter applies at `timestamp`, in minutes east of
    /// UTC. Europe/Berlin follows its summer-time rule.
    pub fn offset_minutes_at(timestamp: super::Timestamp) -> i32 {
        load();
        super::offset_minutes_at(timestamp)
    }

    /// Store a manual fixed offset, write it back to the file and apply it now.
    /// The zone label becomes `Manual` so the daylight-saving rule stops
    /// overriding the value.
    pub fn set_offset_minutes(minutes: i32) -> Result<i32, &'static str> {
        let minutes = minutes.clamp(-24 * 60, 24 * 60);
        let text = alloc::format!(
            "# AngelOS settings\ntimezone={}\ntimezone_offset_minutes={}\n",
            MANUAL_ZONE,
            minutes
        );
        let merged = match read_text() {
            Some(existing) => crate::settings::merge_preserving(&existing,
                &["timezone", "timezone_offset_minutes"], &text),
            None => text,
        };
        write_text(&merged)?;
        super::set_zone(super::Zone::Fixed, minutes);
        LOADED.store(true, Ordering::Relaxed);
        Ok(minutes)
    }

    /// Save a named zone supported by the clock and apply its rule now.
    pub fn set_named_zone(name: &str) -> Result<(), &'static str> {
        let Some(zone) = super::Zone::parse(name) else {
            return Err("unsupported time zone");
        };
        let canonical = match zone {
            super::Zone::Utc => "UTC",
            super::Zone::EuropeBerlin => "Europe/Berlin",
            super::Zone::Fixed => return Err("unsupported time zone"),
        };
        let fallback = if zone == super::Zone::Utc { 0 } else { 60 };
        let replacement = alloc::format!(
            "timezone={}\ntimezone_offset_minutes={}\n", canonical, fallback
        );
        let merged = match read_text() {
            Some(existing) => crate::settings::merge_preserving(
                &existing, &["timezone", "timezone_offset_minutes"], &replacement),
            None => replacement,
        };
        write_text(&merged)?;
        super::set_zone(zone, fallback);
        LOADED.store(true, Ordering::Relaxed);
        Ok(())
    }
}
