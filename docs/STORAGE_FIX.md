# Storage: the AHCI descriptor length fix

`docs/AUDIT.md` §7 lists "AHCI writes the PRDT length field as 512" as the
highest-risk defect in the tree. This page records the root cause, the fix and
the tests that guard it.

## Root cause

`kernel/src/ahci.rs` wrote `512` into command-header DW1:

```rust
ptr::write_volatile((header + 4) as *mut u32, 512);
```

DW1 bits 15:0 are `PRDTL`, the **number of physical region descriptor entries**
(AHCI 1.3.1 §4.2.2). DW1 bits 31:16 are `PRDBC`, the byte count the HBA reports
after the command. The driver built exactly one entry — 512 bytes, one sector —
but told the controller to walk 512 entries. `512` was the sector size, copied
into a field that counts entries.

Each entry is 16 bytes, so 512 entries mean 8192 bytes of descriptor reads. The
command table is one 4 KiB page: the FIS at 0x00, the PRDT at 0x80, and the last
entry ends at 0x1000. An HBA that prefetches descriptors therefore read 4096
bytes past the end of the table and took the data base addresses from unrelated
physical memory, then DMA'd to those addresses on a write. QEMU moves the one
entry that was built and stops, so the bug was invisible in every test.

The correct value is `1`: the number of entries that the driver actually built.

## Fix

`kernel/src/ahci_prdt.rs` is a new, pure module that turns a byte length into a
validated plan: sector count for the H2D Register FIS, PRDTL for the command
header, and one DBC per entry.

* One entry covers at most one 4 KiB DMA page and never crosses a 4 MiB
  boundary, so a descriptor can only describe memory the driver owns.
* A length above the caller's real buffer is refused with `Overlong` before
  anything reaches the controller.
* `check_prdtl` refuses a PRDTL that disagrees with the plan, which is the guard
  against this defect coming back: `512` for a one-entry plan is a hard error.
* Every refusal increments a counter in `prdt::rejects()`, and `ahci::refuse()`
  writes one serial line, so a refused command is visible instead of silent.

`ahci::transfer()` is now the only place that programs a DMA command. It fills
the command header, the FIS and the PRDT from that one plan, and after
completion it rejects a `PRDBC` larger than the programmed length.

Two smaller findings in the same DW0 field: the old code used bit 15 as an
"interrupt on completion" flag. Bit 15 is `PMP[3]`, the port multiplier port; a
port without a multiplier must program `PMP = 0` (AHCI 1.3.1 §4.2.2). The driver
now sets `CFL = 5`, `C` (bit 10) and `W` (bit 6) and leaves `PMP` zero.
Completion interrupts come from `PxIE` plus the `I` bit of the last PRD entry.
`FLUSH CACHE EXT` programs `PRDTL = 0`, the only command where that is correct.

## Tests

1. `tests/ahci_prdt.rs` — host unit test of the same planner source, run with
   `rustc --edition 2021 --test tests/ahci_prdt.rs`. It covers the smallest legal
   transfer (512 bytes), the largest (248 entries, the whole table), a transfer
   across a 4 MiB boundary (two entries), an over-long request (refused), and
   the old `PRDTL = 512` value (refused).
2. `scripts/test-storage.sh` — runs that host test, then boots the kernel in
   QEMU, types `block test` and asserts
   `[ahci] transfer 8 sectors | prdtl 1 | prdbc 4096 | readback ok`. The test
   reads one sector, reads a full DMA page of eight sectors, writes those same
   eight sectors back unchanged and reads them again, so the medium keeps its
   content while both DMA directions are exercised.

## What QEMU cannot prove

QEMU's AHCI model does not read past the PRDT and does not implement port
multipliers. It therefore cannot show that a wrong PRDTL corrupts memory, and it
cannot show that `PMP = 0` matters. Both facts come from the specification; the
guard that keeps them true is the planned-length check, which runs on every
command, not the emulator.
