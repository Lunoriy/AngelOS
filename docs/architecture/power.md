# Power off and restart

AngelOS halts a CPU when it is asked to stop. A halted CPU is not a machine that
is off: the fans keep running, the power LED stays lit, and the user reaches for
the power button. This page describes the path that leaves the machine properly
and the limits of that path.

Two requests exist. `power::shutdown()` asks firmware for S5, soft off.
`power::reboot()` asks for a reset. Both are in `kernel/src/power.rs` and both
end in the same place when firmware ignores them: one triple fault, documented
below, never a silent spin.

## Finding the tables

Firmware describes both requests in the FADT (`FACP`), and the FADT is reached
from the RSDP.

1. The UEFI loader captures the RSDP and seals its address into `BootInfo`
   (`rsdp`). The handoff is described in [boot](boot.md).
2. `power` reads the 36 bytes at that address and runs `decode_rsdp` over them.
   The 20-byte checksum is always verified. When the revision is 2 or higher the
   length field is checked against the buffer, the checksum over the whole table
   is verified too, and only then is the XSDT pointer used.
3. Without a handoff pointer the tables `acpi` already walked and verified are
   used instead. That is the path the legacy UEFI build takes, because it has no
   `BootInfo`.
4. The root table (XSDT when present, otherwise RSDT) is read, its own checksum
   is checked, and its entries are walked for the first `FACP` signature.

Nothing in the walk trusts a length before it checks it. A structure whose length
field is smaller than its 36-byte header is refused; a length larger than the
buffer is refused; a checksum that does not sum to zero is refused. The parser in
`decode_fadt` and `decode_rsdp` is pure: it takes bytes and returns numbers, so
`tests/power.rs` exercises it on the host with hand-written tables.

The pages that hold the structures are narrowed to read-only with
`paging::map_page` before a field is read. The identity map may use 2 MiB leaves
that the walk does not split; a page inside such a leaf stays readable through
the existing identity map, and the boot line says `read-only` or
`identity map (2 MiB leaf)` so the difference is visible, not assumed.

## What is written, and where

The decoded FADT supplies the PM1a control block, the optional PM1b control
block, the length of those blocks, the hardware-reduced flag (FLAGS bit 20) and
the ACPI 2.0 reset register (a GAS plus the value to write).

`shutdown()`, in order:

1. Hardware-reduced platform: there are no PM1 blocks, so the reset register is
   the only control the FADT describes. It is written and the machine is given a
   bounded wait.
2. Otherwise the S5 control word goes to PM1a_CNT and, when PM1b_CNT exists, to
   PM1b_CNT. Each block is read before it is written, so `SCI_EN` and every other
   control bit keep their state. `SLP_TYP` sits in bits 10..13, `SLP_EN` in bit
   13, which is `control_word()` and is checked on the host.
3. The wait is `wait_for_off(WAIT_BUDGET, ..)`: a counted loop of pause
   instructions, about a million iterations. Software cannot watch its own power
   drop, so the wait is a fixed bound and not a poll of the machine.

`reboot()`, in order:

1. The FADT reset register, when the table has one. An I/O-space register is
   written with `outb`/`outw`/`outl` at the width the GAS asks for; a memory-space
   register is mapped with `paging::map_mmio` first. A bit offset other than zero
   is refused rather than approximated.
2. The keyboard controller reset: wait for the input buffer to clear with a
   bounded number of polls, then write `0xFE` to port `0x64`. Every PC chipset
   has kept this path since the AT.
3. The same bounded wait after each attempt.

## What a machine that ignores it does

Firmware may advertise a reset register and ignore it, and firmware may map an
S5 `SLP_TYP` it does not know to suspend instead of off. Both are reported once
on the serial log, for example:

```
[ pm   ] power      S5 ignored after 1048576 polls; triple fault
[ pm   ] power      no reset took effect after 1048576 polls; triple fault
```

The fallback is a triple fault: `power` loads an IDTR with a zero limit and
raises `int3`. No descriptor can be delivered, so the fault escalates to a double
fault and then to a triple fault, which the CPU answers with a reset. The machine
restarts or stops; the kernel does not spin forever, and the log line says why.
This is the `no recovery` half of the fault policy in
[fault policy](../adr/0010-fault-policy.md).

## What a user sees

At boot, one line:

```
[ pm   ] power      S5 SLP_TYP 5 via PM1a 0x604 (PM1b none) | reset 0xcf9 space 1 width 8 | read-only
```

or, when the FADT could not be used:

```
[ pm   ] power      unavailable: root table carries no FADT
```

On a request, one line before the write (`S5 -> PM1a 0x604 (SLP_TYP 5, SLP_EN)`,
or `reset register ...` / `keyboard controller reset (0x64 <- 0xfe)`). A machine
that powers off never prints anything after it. A machine that ignores the
request prints the fallback line above and then resets.

## Limits

- The `SLP_TYP` value for S5 is a firmware value from the DSDT `_S5` object,
  which this kernel does not parse. `S5_SLEEP_TYPE` is the conventional 5. A
  board that uses another encoding (some older chipsets use 0) will ignore the
  write and reach the triple-fault fallback. Parsing the DSDT is the fix, and it
  is listed as deliberately left out in [HARDWARE](../HARDWARE.md).
- The reset register value and width are taken from the FADT; a platform that
  advertises a memory-space reset register has never been observed here.
- No physical board has run either request. The status words in the
  [support matrix](../hardware/support-matrix.md) say what has and has not been
  seen.
- Nothing calls these functions on its own. There is no automatic power-off and
  no idle shutdown in this tree.

## Where it is called

`power::init()` runs once from `kernel_main`, after the ACPI block, and prints the
one line above. `power::shutdown()` and `power::reboot()` are the public entry
points.

The shell still calls the older helpers: `reboot` reaches `interrupts::reboot()`
and `shutdown`/`halt`/`poweroff` reaches `acpi::power_off()` then
`interrupts::halt()`, both in `execute` in `kernel/src/shell.rs`. The two lines
belong to this module now; swapping them is a one-line change per command and was
kept out of this change on purpose.
