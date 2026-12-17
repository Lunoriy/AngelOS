# The wall clock

The kernel keeps one UTC wall clock in `kernel/src/rtc.rs`. The module is
registered as `clock`, so the callers use `clock::now()`,
`clock::format(timestamp)` and `clock::set_offset_minutes(minutes)`.

## Reading the firmware clock

The RTC is behind the CMOS index/data pair `0x70`/`0x71`. The reader selects a
register on `0x70` and reads it from `0x71`, with bit 7 set in the index byte so
NMI stays masked while the register is selected.

| Register | Field |
| --- | --- |
| `0x00` | seconds |
| `0x02` | minutes |
| `0x04` | hours |
| `0x07` | day of month |
| `0x08` | month |
| `0x09` | year, two digits |
| `0x0A` | status A, bit 7 = update in progress |
| `0x0B` | status B |

Status register B decides how the fields are stored:

- bit 2 set: binary values; clear: BCD. BCD is decoded as `(high nibble * 10) +
  low nibble`.
- bit 1 set: 24-hour hours; clear: 12-hour hours. In 12-hour form bit 7 of the
  hour register is the afternoon flag, and hour 12 means 0 before noon and 12
  after noon.

The year register carries two digits, so the reader assumes 2000 to 2099. The
converter and the formatter accept any year from 1 to 9999.

An update can change the registers between two reads, which would mix fields
from two different seconds. The reader waits for status A bit 7 to clear, reads
all six fields, reads them again, and reads a third time only when the first two
differ. A third differing reading is used as it is; the point is that no single
reading contains fields from two ticks.

The wait for the update flag has a fixed budget of 4096 status reads. If the
flag never clears, the firmware clock is broken; the reader takes the reading
anyway and prints one warning for the whole boot. It does not spin forever.

A decoded reading is rejected when it is not a real calendar time (for example
month 13 or hour 24). `clock::init` then anchors at the epoch and prints that the
RTC was unavailable.

## The conversion

`fields_to_unix` and `unix_to_fields` are pure functions. They use the proleptic
Gregorian calendar with the usual leap rule: a year is a leap year when it is
divisible by 4 and not by 100, unless it is divisible by 400. So 2024 and 2000
are leap years and 2100 is not. Both directions use Howard Hinnant's civil-day
algorithm, which needs no table and stays correct for every timestamp the kernel
can hold.

Out-of-range input is clamped, never wrapped: a day beyond the end of the month
becomes the last day of that month. Conversion back always yields valid fields.

## The monotonic part

`clock::init` reads the RTC once, after the timer interrupt and its final tick
rate are running. It stores three numbers: the UNIX timestamp of the reading, the
tick counter at the reading, and the tick rate in hertz.

After that, `clock::now()` computes

    base_timestamp + (current_ticks - base_ticks) / tick_hz

and never reads the hardware again. The timer interrupt already increments the
counter, so the clock costs one atomic load and one division. A counter that runs
backwards yields the anchor instead of a jump into the past.

The tick rate is the one measured at boot. If a later settings command changes
the rate, the kernel must call `clock::init` again to take a new anchor;
otherwise the seconds advance at the old rate.

## The offset

The stored clock and `clock::now()` are always UTC. `/etc/settings.conf` selects
the zone rule, and only the formatter applies the offset. The default is
`Europe/Berlin`: +60 minutes in winter and +120 minutes from the last Sunday of
March at 01:00 UTC to the last Sunday of October at 01:00 UTC. A manual or
unknown zone label keeps a fixed `timezone_offset_minutes` value.

    clock::set_offset_minutes(60);                  // fixed UTC+1 for tests
    let text = clock::format(clock::now());         // YYYY-MM-DD HH:MM:SS

`clock::format_with_zone` takes an explicit `Zone` rule and is what the host
tests use for the March and October switch dates. The settings loader applies
the saved rule with `clock::set_zone`.

`clock::format` returns exactly 19 bytes, `YYYY-MM-DD HH:MM:SS`, with two digits
for every field except the four-digit year. It has no separator and no zone
suffix, so a caller that prints it can append the zone name it already knows.
The setter clamps the offset to one day either way. The kernel never reads a time
zone from the firmware, because firmware settings are not a reliable source.

## When the firmware clock is wrong

The RTC is a battery-backed clock, not a time service. It can be wrong by
minutes, by a time zone, or by years after a dead battery. AngelOS does not
correct it:

- The boot line `[clock] rtc ...` shows exactly what the firmware reported. A
  date in the past is the clock, not a conversion bug.
- The offset is not a fix for a wrong RTC; it only shifts the printed local
  time. Log timestamps and stored timestamps stay UTC.
- There is no network time sync. Once the machine boots, the clock drifts only
  with the timer, which is calibrated against the PIT.
- The clock is monotonic even with a wrong or missing RTC: it starts from the
  reading (or the epoch) and moves forward with the tick counter.

`date set` corrects the wall clock: it writes the RTC and anchors the tick clock
to the written value. `date rtc` prints the chip next to the tick clock. The
offset, the commands and the drift measurement are in `docs/CLOCK.md`.

## Trusted time for HTTPS

The clock is also the source for certificate validity checks. `clock::init` and
`clock::set_rtc` set a trust flag based on the new anchor, and
`clock::trusted_now()` returns `Some(timestamp)` only when that flag is set. The
accepted range is 2020-01-01 00:00:00 UTC through the end of 2099
(`TRUSTED_FROM_UNIX..TRUSTED_UNTIL_UNIX`). An epoch fallback, a dead RTC, or a
firmware date outside that range yields `None`.

The browser and package fetcher call `clock::trusted_now()` before starting a
TLS handshake. If it is `None`, HTTPS is refused with `ClockUntrusted` before a
ClientHello is sent. Correcting the RTC with `date set` re-anchors the clock and
recomputes the trust flag.

## Testing

`tests/rtc.rs` compiles this module on the host with `rustc --test` and covers
the known timestamp, the leap rules of 2024 and 2100, 12-hour BCD with the
afternoon bit, midnight and month-end rollover, the tick layer across a second
boundary, the 19-byte formatter and the offset. The kernel build itself needs the
kernel toolchain.
