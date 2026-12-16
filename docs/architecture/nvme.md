# NVMe

The NVMe driver is in `kernel/src/storage/nvme/`; `kernel/src/nvme.rs` is a
small re-export shim so `main.rs` does not need a new module entry. AHCI stays
in `kernel/src/ahci.rs`; the block layer in `kernel/src/block.rs` exposes NVMe
as `block::Device::Nvme` and the AngelFS adapter uses `block::boot_device()`, so
an NVMe namespace is used like an AHCI disk on a machine without SATA. When
both controllers exist, AHCI remains the boot-device preference.

## Files

| File | Role |
| --- | --- |
| `kernel/src/storage/nvme/mod.rs` | PCI discovery, BAR mapping, controller bring-up, queues, I/O and shell report |
| `kernel/src/storage/nvme/protocol.rs` | Pure queue packing, completion decoding, status mapping and identify parsing |
| `tests/nvme_logic.rs` | Host unit tests compiled with `rustc --test` |

The host test compiles `protocol.rs` directly, so the packing and decoding
arithmetic it checks is the same code the kernel runs.

## Bring-up

1. PCI scan for class `0x01`, subclass `0x08`, prog-if `0x02`; map BAR0
   (16 KiB) through `paging::map_mmio`.
2. Read CAP and VS, reject a controller without the NVM command set or with a
   maximum queue depth below 4, mask interrupts with INTMS.
3. Disable CC.EN and wait for CSTS.RDY = 0 with a bounded spin loop.
4. Clear the admin SQ/CQ pages, write AQA (depth - 1 in both fields), ASQ and
   ACQ, then write `CC = EN | MPS(4 KiB) | IOSQES(64 B) | IOCQES(16 B)` and
   wait for CSTS.RDY = 1.
5. Identify Controller (CNS 1), then Identify Namespace (CNS 0, NSID 1). NSZE
   gives the block count; FLBAS selects the LBA format and LBADS gives the
   block size (`1 << LBADS`, accepted for 512..=4096 bytes).
6. Set Features Number of Queues for one queue pair, create I/O CQ 1 and
   I/O SQ 1, then read LBA 0 to prove the I/O path.

## I/O and errors

One admin queue pair and one I/O queue pair, each 4 entries deep, live in
page-aligned kernel BSS pages. Doorbell offsets follow `CAP.DSTRD`
(`0x1000 + 2 * qid * stride` for SQ and `0x1000 + (2 * qid + 1) * stride` for
CQ). Commands are synchronous: write a 64-byte SQE, ring the SQ tail, poll the
CQE DW3 phase tag with a bounded spin budget, advance the CQ head and ring its
doorbell. Read, Write and Flush move one logical block through a leased DMA
page; PRP lists are not used.

All command paths return `storage::nvme::Error`: `Timeout` when a poll loop
expires, `ControllerError { status }` for a non-zero completion status field,
`NamespaceMissing` when Identify reports an empty or invalid namespace, plus
`OutOfRange`, `DmaUnavailable`, `UnsupportedLbaFormat`, `ControllerFatal`,
`NotReady`, `NotFound` and `InvalidBuffer`. The block layer maps these into its
own `Timeout`, `ControllerError`, `NamespaceMissing`, `OutOfRange` and
`DmaUnavailable` variants. No wait loop is unbounded and no path panics.

## Proof

`nvme info` prints the controller model, namespace size and LBA size. `nvme
test` re-runs bring-up and the LBA-0 read, then reads LBA 0 through
`block::read(Device::Nvme, ...)`. `nvme write` writes `ANGEL-BLOCK-WRITE` plus a
byte pattern to scratch LBA 1, flushes, reads it back, counts mismatches and
verifies LBA 1 through the block layer. The host unit test covers queue entry
packing, phase-tag and status decoding, error mapping, doorbell offsets,
identify parsing and LBA bounds.

## Limits

- Polling only: interrupts are masked, there is no MSI-X or INTx completion
  path.
- One namespace, one controller, one I/O queue pair with depth 4.
- 512-byte logical blocks only through the block layer and AngelFS; the driver
  can identify up to 4096-byte blocks but `block.rs` rejects other sizes.
- No PRP lists for multi-page transfers, no retry, no timeout reset recovery
  and no hot-plug.
- Tested in QEMU with OVMF and an emulated NVMe namespace; no real SSD was
  tested.

See also: [Storage](storage.md).
