# The clock

The kernel module `clock` (`kernel/src/rtc.rs`) is the one clock source for the
whole system. It reads the CMOS real-time clock once at boot, anchors a tick
counter to that reading, and from then on advances UTC from the timer ticks.

## Source of truth

At boot `clock::init()` runs after the APIC timer is up. It reads the CMOS
registers through ports `0x70`/`0x71`, converts the fields to a UNIX timestamp
and stores three numbers: the timestamp, the tick count at that moment and the
tick rate in hertz.

After that the clock has two faces:

- `clock::now()` is the steady clock. It returns
  `anchor + (ticks - anchor_ticks) / tick_hz` and never touches the RTC. The
  boot log, `date`, `time` and `sysinfo` print this value.
- `date rtc` takes one fresh hardware reading for comparison. It prints the
  CMOS time and the difference to the tick clock in seconds. Nothing else in
  the kernel reads the RTC after boot, so a slow chip read cannot stall the
  clock and a wrong read cannot move it.

The reader handles what the chip can present:

- status A bit 7 (update in progress) is waited out with a budget of 4096
  status reads; a clock that never clears the flag is read anyway and the log
  says so once;
- status B bit 2 selects binary or BCD fields, bit 1 selects 24- or 12-hour
  hours; in 12-hour form bit 7 of the hour register is the afternoon flag and
  hour 12 means 0 before noon;
- the six fields are read twice and a third time only when the first two
  differ, so no reading mixes two ticks;
- a decoded value that is not a real calendar time (month 13, hour 24, day 00,
  29 February in a common year) is rejected instead of clamped.

`date set <yyyy-mm-dd> <hh:mm:ss>` writes UTC back to the same six registers.
It waits out an update, sets status B bit 7 to stop the divider, writes the
fields in the format the firmware already uses, clears the bit, and anchors the
tick clock to the written value. The year register holds two digits, so the
command accepts 2000 to 2099 only. `date set` is root only.

## Drift

The clock does not accumulate error. Every read is computed from the anchor, so
the lag is always less than one tick period and is never carried into the next
second.

Measured on the host in `tests/rtc.rs`
(`tick_clock_holds_a_day_without_accumulating_drift`): over a simulated 24 hours
at 100 Hz, 250 Hz and 1000 Hz the reading is exact at the end of the day, 0 s
accumulated. The worst lag inside a second is one tick period: 10 ms at 100 Hz,
4 ms at 250 Hz, 1 ms at 1000 Hz.

Drift against real time depends on the timer calibration. The LAPIC timer is
measured against the PIT at boot, and the tick counter is driven by that timer,
so a 0.5 % calibration error would be about 7 minutes a day. That number has
not been measured: it needs a real machine. `date rtc` shows the difference
between the chip and the tick clock, so after a day of uptime it gives the
drift directly.

## Time zone

Stored time is always UTC: `clock::now()`, the RTC and every timestamp the
kernel keeps. `/etc/settings.conf` selects the local rule:

```
# AngelOS settings
timezone=Europe/Berlin
timezone_offset_minutes=60
```

- `timezone=Europe/Berlin` applies Central European Time (+60) in winter and
  Central European Summer Time (+120) from the last Sunday of March at 01:00
  UTC to the last Sunday of October at 01:00 UTC. The switch dates are
  computed from the calendar, so the clock changes twice a year on its own.
- `timezone=UTC` uses offset zero. Any other label, including `Manual`, keeps
  a fixed offset from `timezone_offset_minutes`, clamped to one day either way.
- The default is Europe/Berlin. The file is created with these values on the
  first command that needs the local time.
- `date offset <minutes>` (root only) stores a manual fixed offset, writes the
  file back and applies it at once. It changes the label to `Manual` so the
  daylight-saving rule does not override the fixed value.

`date` prints the local time, the zone label and the offset, then the same
timestamp in UTC. `sysinfo` prints the same pair on its `date` line. The boot
log prints the reading in UTC, because the VFS that holds the settings file is
not mounted when the clock is anchored.

## Commands

| Command | Who | What it does |
| --- | --- | --- |
| `date` | anyone | steady clock in local time and UTC |
| `time` | anyone | local clock time only |
| `date rtc` | anyone | fresh CMOS reading and its difference to the tick clock |
| `date set <yyyy-mm-dd> <hh:mm:ss>` | root | write UTC to the RTC, re-anchor the tick clock |
| `date offset <minutes>` | root | write a manual fixed offset to `/etc/settings.conf`, apply it now |

A non-root account gets `permission denied` for `date set` and `date offset`;
`fly date set ...` is the elevation path, like for the other root commands.

## File times

Neither AngelFS nor the VFS keeps a timestamp on a file. A node in
`kernel/src/vfs.rs` holds a name, owner, mode and content, and the AngelFS
on-disk record has no time field either. Nothing reads a file time today, so
there is nothing to derive from this clock yet. When a timestamp field is added,
it should be taken from `clock::now()` (UTC) and printed through
`clock::format`.

## What still needs a real machine

- Drift of the LAPIC/PIT tick counter against wall time over hours and days.
  Compare `date rtc` with the chip after a long uptime.
- `date set` on firmware that keeps the divider stopped or ignores the SET bit.
  The command reads the value back and reports a mismatch, but only hardware
  tells which chips behave that way.
- The update-in-progress wait on a chip that holds the flag longer than the
  4096-read budget.
- BCD and 12-hour firmware: covered by recorded register dumps in the host
  tests, not yet seen on a machine that actually boots in 12-hour mode.
- Whether firmware keeps the RTC in local time on a dual-boot machine. AngelOS
  assumes UTC, as the CMOS standard expects; `date rtc` will show the gap.

## Tests

`tests/rtc.rs` compiles `kernel/src/rtc.rs` on the host:

```
rustc --edition 2021 --test tests/rtc.rs -o build/rtc_test
./build/rtc_test
```

It covers the Europe/Berlin March and October switch dates, the recorded
register dumps (BCD and binary, 12- and 24-hour, afternoon flag,
update-in-progress wait and stuck flag, torn read, equal reads, invalid values),
the encode round trip, the calendar arithmetic and leap years, the offset
across month and year changes, `date set` parsing, the root check for `date
set`, and the 24-hour drift check.
