# Power off and restart

AngelOS leaves the machine through firmware tables instead of spinning on a
halted CPU. `kernel/src/acpi.rs` discovers the ACPI tables once; `kernel/src/power.rs`
owns the FADT decoder, the DSDT `_S5` reader, and the shutdown and reset paths.

## Tables

The ACPI walk validates the RSDP, XSDT/RSDT and every table checksum. `decode_fadt`
is the single FADT decoder, used by the kernel walk and by `tests/power.rs`. It
reads the PM1a and optional PM1b control blocks, the PM timer block and width,
the hardware-reduced flag, the DSDT address (X_DSDT first, then DSDT), and the
ACPI 2.0 reset register GAS and value. A short table does not expose fields past
its declared length; a broken checksum refuses the table.

`decode_s5_aml` looks in the DSDT for `Name (_S5, Package (...))` and reads the
first two integer constants. `select_s5` keeps PM1a, includes PM1b only when its
control block exists and is a valid 16-bit port, and refuses values wider than
the three-bit `SLP_TYP` field or a hardware-reduced FADT. Missing, broken or
unusable tables leave `power` with no register to write.

The DSDT pages are narrowed to read-only with `paging::map_page`; when the map
uses a 2 MiB leaf the log says `identity map (2 MiB leaf)` instead of claiming
read-only.

## Shutdown

`power::shutdown()` logs each step:

1. Every other CPU is put into wait-for-SIPI with an INIT IPI (`smp::stop_others`).
2. The mounted AngelFS volume is flushed (`fs_mount::flush`) when present.
3. Interrupts are disabled.
4. `SLP_TYP` for S5 and `SLP_EN` are written to PM1b when present, then PM1a,
   preserving the other PM1_CNT bits.
5. The PM timer (or the TSC when the timer is missing) gives S5 two seconds.
   If the machine stays on, the log names the timeout and the kernel enters a
   controlled `cli; hlt` loop with a message asking for the power button.

Without a usable FADT, DSDT `_S5` or PM1a block, shutdown performs the same
best-effort CPU stop and filesystem flush, logs the reason, and halts instead of
writing any register. It never falls back to a triple fault on shutdown.

## Reboot

`power::reboot()` logs each step and tries, in order:

1. The reset register decoded from the FADT: I/O or memory space, at the width
   in the GAS, with the reset value from the table. An absent register is
   skipped; a malformed one is refused and logged.
2. The keyboard controller reset: bounded input-buffer wait, then `0xFE` to
   port `0x64`.
3. A triple fault as the last resort: load an empty IDT and raise `int3`.

Each of the first two steps gets a bounded wait before the next is tried.

## Shell

The existing `shutdown`, `poweroff` and `halt` commands share the power-off
path; `reboot` is the reset path. `poweroff` and `reboot` ask `[y/N]` unless
given `-y`. The older `now` spelling stays accepted for scripts. All commands
remain root-only.

## Tests and limits

Host tests in `tests/power.rs` cover FADT extraction (PM1a, absent PM1b, absent
reset register, bad checksum), `_S5` decoding and selection, control-word bits
and bounded waits. QEMU proofs cover `poweroff -y` exiting the emulator and
`reboot -y` restarting through the reset register.

Limits: `_S5` is read from the DSDT only, with constant integer elements; SSDTs
and arbitrary AML execution are not implemented. Only xAPIC INIT delivery is
used to stop APs. The memory-space reset register has not been exercised on
hardware. No physical machine has run these paths yet; a board whose firmware
maps S5 differently or ignores the reset register has only the logged halt or
keyboard/triple-fault fallback.
