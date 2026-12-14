# Storage

Read from commit `e091c09`. Line numbers refer to that tree.

The storage stack has four layers: PCI discovery (`kernel/src/pci.rs`), two
drivers (`kernel/src/ahci.rs`, `kernel/src/nvme.rs`), one synchronous sector
front end (`kernel/src/block.rs`), and the GPT parser (`kernel/src/gpt.rs`).
`kernel/src/store.rs` sits on top of the GPT result and uses AHCI only.

Boot order in `kernel/src/main.rs`:

| Step | Call | Line |
| --- | --- | --- |
| PCI enumeration (read-only) | `pci::init()` | `kernel/src/main.rs:402` |
| AHCI bring-up | `ahci::init()` | `kernel/src/main.rs:421` |
| NVMe bring-up | `nvme::init()` | `kernel/src/main.rs:472` |
| GPT parse | `gpt::init()` | `kernel/src/main.rs:497` |
| Persistent store | `store::init()` | `kernel/src/main.rs:659` |

A missing disk is a log line, not a boot failure. Each `init` returns a report
struct and the caller prints it.

## 1. The block interface

`kernel/src/block.rs` is the only public sector API.

| Item | Value | Line |
| --- | --- | --- |
| Sector size | 512 bytes, `SECTOR_BYTES` | `kernel/src/block.rs:18` |
| Cache slots | 16, `CACHE_SLOTS` | `kernel/src/block.rs:19` |
| Software queue depth | 1, `SOFTWARE_QUEUE_DEPTH` | `kernel/src/block.rs:21` |
| Device set | `Ahci`, `Nvme` | `kernel/src/block.rs:24` |

`Device::index` maps AHCI to 0 and NVMe to 1 (`kernel/src/block.rs:30`); the
cache uses that byte as the device tag.

`Error` has six variants (`kernel/src/block.rs:39`):

| Variant | Text | Returned by |
| --- | --- | --- |
| `NoDevice` | device not found | `read`/`write`/`flush` when `sector_size == 0` |
| `NotReady` | device not ready | same, when a device exists but is not usable |
| `OutOfRange` | LBA outside the device | `read`/`write` after `DeviceInfo::check`; carries `lba`, `count` and `capacity` |
| `DmaUnavailable` | no free DMA page | declared only; drivers return `Io` instead |
| `Io` | device I/O failed | driver `read_sector`/`write_sector`/`flush_cache` returned `false` |
| `Busy` | request gate busy | declared only; nothing returns it |

`DmaUnavailable` and `Busy` are dead paths at this commit. The request gate is a
blocking `SpinLock`, so a second caller waits instead of failing
(`kernel/src/block.rs:186`).

### What a refused address looks like

`storage_range::check` in `kernel/src/storage_range.rs` is the only range rule.
It accepts a request only when `lba + count` fits inside `capacity`, and it
refuses `count == 0` and `capacity == 0`. A zero capacity is a refusal, not a
free pass: a device whose size nothing knows cannot prove any address good. The
rule is pure arithmetic; `tests/storage_range.rs` checks it on the host.

The error carries its three numbers, so a range violation no longer reads like a
controller failure:

| Layer | Error | Text |
| --- | --- | --- |
| block | `Error::OutOfRange { lba, count, capacity }` | `out of range (lba 4194304, 8 sectors, capacity 4096)` |
| AngelFS | `Error::OutOfRange { lba, count, capacity }` | the same wording through `Display` |
| mount | `fs_mount::Error::OutOfRange` | the same numbers, moved back into device sectors |
| VFS | `vfs::WriteError::Mount` | printed unchanged by the shell |

The shell line reads `write /mnt/logs/boot: out of range (lba 4194304, 8
sectors, capacity 4096)`. `Error::Io` keeps its own text, `device I/O failed`,
and stays reserved for a driver that started a command and did not finish it.

A refused request never reaches the driver. `block::read` and `block::write`
check before the command header is built, and AngelFS checks a whole 4096-byte
block before the first of its eight sectors is written, so a refused write
leaves no partial data behind. `kernel/src/fs_mount.rs` clamps the partition to
the capacity the block layer reports, which is what makes that pre-check exact.

`DeviceInfo` carries `available`, `sector_size`, `sectors` and a static error
string (`kernel/src/block.rs:62`). `check` hands `sectors` to the range rule,
so a capacity of zero refuses every request instead of accepting any address
(`kernel/src/block.rs:66`). AHCI reports the sector count from the drive's
IDENTIFY DEVICE data; when the drive does not answer, the count stays zero and
the `info` text says so (`kernel/src/block.rs:86`). NVMe reports the namespace
size and is rejected unless the LBA size is 512 (`kernel/src/block.rs:110`).

`Stats` counts reads, writes, flushes, cache hits, misses, evictions,
invalidations and errors (`kernel/src/block.rs:129`). `queue_info` reports the
software depth and the NVMe I/O depth, and hard-codes `asynchronous: false`
(`kernel/src/block.rs:374`).

## 2. Request path

All three entry points take the same gate first, so an AHCI request and an NVMe
request never overlap either: `REQUEST` is one global lock, not one per device
(`kernel/src/block.rs:186`).

`read` (`kernel/src/block.rs:268`):

1. take `REQUEST`;
2. `cache_lookup` and return on a hit (`kernel/src/block.rs:196`);
3. `info`, then `NoDevice`/`NotReady`;
4. `contains`, then `OutOfRange`;
5. call the driver;
6. count the read, then `cache_store` (`kernel/src/block.rs:213`).

`write` (`kernel/src/block.rs:300`) does not look in the cache. It writes to the
device, and only after the driver accepts the write does it update the slot. A
failed write calls `invalidate(device)` so stale data cannot win
(`kernel/src/block.rs:319`).

`flush` (`kernel/src/block.rs:332`) issues the device cache-flush command and
then invalidates that device's slots, so the next read comes from the medium.

The cache is a 16-entry, device-tagged, round-robin table. There is no LRU: a
new sector overwrites `next % 16` and `next` advances; an overwrite of a valid
slot increments `cache_evictions`. `invalidate` clears every slot of one device
(`kernel/src/block.rs:239`); `invalidate_all` clears both (`kernel/src/block.rs:250`).

`read_sector` and `write_sector` (`kernel/src/block.rs:359`, `kernel/src/block.rs:363`)
are `bool` wrappers kept for `gpt.rs` and `store.rs`; new code should use the
typed calls.

`self_test` (`kernel/src/block.rs:385`) starts with the AHCI transfer test
(`kernel/src/block.rs:399`), which rewrites the sectors it just read with
identical bytes, so the medium keeps its content. Then it invalidates AHCI,
reads LBA 0 twice, requires equal payloads and a hit on the second read, then
requires a miss after invalidation, then, when an NVMe namespace is present,
asks for one LBA past the end and expects `OutOfRange`. If AHCI is absent it reports one failed check and stops.
It also adds the DMA self-test results. The transfer test counts its own
failures into this total but not its own checks, so its result line stays
separate (`scripts/test-storage.sh:136`).

## 3. DMA buffers

`kernel/src/dma.rs` owns the buffers both drivers use.

| Item | Value | Line |
| --- | --- | --- |
| Page size | 4096 bytes | `kernel/src/dma.rs:16` |
| Slots | 8, leased exclusively | `kernel/src/dma.rs:17` |
| Storage | static BSS, page-aligned | `kernel/src/dma.rs:20` |
| Address | CPU address == physical address | `kernel/src/dma.rs:62` |

The kernel identity-maps physical memory, so `Buffer::address` is used directly
as the device address. `acquire` sets one bit in an `AtomicU16` with a
compare-exchange loop (`kernel/src/dma.rs:41`); `Drop` clears it. There is no
per-device translation, no bounce buffer and no asynchronous ownership.

## 4. AHCI

`kernel/src/ahci.rs` drives SATA disks through one port in non-NCQ mode. The
lengths it programs come from `kernel/src/ahci_prdt.rs`, a module with no MMIO,
no `unsafe` and no kernel calls (`kernel/src/ahci.rs:26`), so the host unit test
`tests/ahci_prdt.rs` checks the same arithmetic the driver uses.

Discovery: class `0x01`, subclass `0x06`, prog-if `0x01`, BAR5 is memory and
non-zero (`kernel/src/ahci.rs:722`). `init` maps 8 KiB of the ABAR
(`kernel/src/ahci.rs:753`), sets the AHCI enable bit `GHC.AE`
(`kernel/src/ahci.rs:767`) and reads `CAP`, `PI` and `VS`. Port count is
`(CAP.NP + 1)`, clamped to 32 (`kernel/src/ahci.rs:763`). Port registers start
at `0x100` (`kernel/src/ahci.rs:33`) with a stride of `0x80` (`kernel/src/ahci.rs:34`).

Port selection: the first implemented port whose `SSTS.DET == 3` and whose
`SIG == 0x0000_0101` (ATA) (`kernel/src/ahci.rs:776`). One port only.

Port start (`kernel/src/ahci.rs:217`): stop `ST` and `FRE`, wait until both read
back clear, program `CLB`/`CLBU` and `FB`/`FBU`, mask `PX_IE`, clear `PX_IS` and
`PX_SERR`, set `FRE`, set `ST`. Every wait is a spin budget of 2,000,000
iterations (`kernel/src/ahci.rs:71`), not a time.

The boot read of LBA 0 writes `0xA5A5_A5A5` into the DMA page first, so an
untouched page proves the HBA did no DMA (`kernel/src/ahci.rs:484`); the report
compares it (`kernel/src/ahci.rs:827`). The sector must also carry the `0xAA55`
signature, or the report says so instead of failing the boot
(`kernel/src/ahci.rs:840`).

### The PRDT plan

`kernel/src/ahci_prdt.rs` turns a byte length into descriptor entries and into
the PRDTL field of the command header. PRDTL is an entry count, never a byte
count; PRDBC is the byte count the HBA reports back.

| Item | Value | Line |
| --- | --- | --- |
| Command table | 4096 bytes, PRDT at `0x80` | `kernel/src/ahci_prdt.rs:28`, `kernel/src/ahci_prdt.rs:30` |
| One PRD entry | 16 bytes | `kernel/src/ahci_prdt.rs:32` |
| Entries in one table | 248, `MAX_ENTRIES` | `kernel/src/ahci_prdt.rs:34` |
| One entry moves | 1..=4 MiB and never crosses a 4 MiB boundary | `kernel/src/ahci_prdt.rs:36`, `kernel/src/ahci_prdt.rs:38` |
| DMA page | 4096 bytes | `kernel/src/ahci_prdt.rs:40` |
| Sector count ceiling | 65,535 | `kernel/src/ahci_prdt.rs:43` |

`build` (`kernel/src/ahci_prdt.rs:179`) refuses, in this order: a zero length, a
length that is not a sector multiple, a length above the buffer the caller owns,
an address that is not sector aligned, a sector count that does not fit the FIS,
an address plus length that wraps, and a plan that needs more entries than the
table holds. `PlanError` has one variant per reason
(`kernel/src/ahci_prdt.rs:49`) and every refusal increments one counter, read by
`rejects` (`kernel/src/ahci_prdt.rs:256`). `check_prdtl`
(`kernel/src/ahci_prdt.rs:245`) then refuses any PRDTL that disagrees with the
plan, including the `512` byte count the older driver stored in DW1.

Because an entry is capped at one DMA page, a 4096-byte transfer plans one
entry, and the driver reserves room for two in case a plan is split at a 4 MiB
boundary (`kernel/src/ahci.rs:79`).

Command layout the driver writes, per request:

| Address | Content | Line |
| --- | --- | --- |
| `CMD_LIST + 0x00` | DW0: CFL 5, C set, W when writing, PMP zero | `kernel/src/ahci.rs:391` |
| `CMD_LIST + 0x04` | DW1 bits 15:0: PRDTL, the plan's entry count | `kernel/src/ahci.rs:392` |
| `CMD_LIST + 0x08` | command table physical address, 64-bit | `kernel/src/ahci.rs:393` |
| `TABLE + 0x00` | H2D register FIS, 20 bytes, command at byte 2 | `kernel/src/ahci.rs:407` |
| `TABLE + 0x03` | sector count, low byte; the high byte goes to `0x0B` and the count is repeated at `0x0C` | `kernel/src/ahci.rs:408`, `kernel/src/ahci.rs:417` |
| `TABLE + 0x80` | PRDT entry: data address, 64-bit | `kernel/src/ahci.rs:434` |
| `TABLE + 0x8C` | PRDT entry: zero-based byte count plus the interrupt bit | `kernel/src/ahci.rs:438` |

Commands used:

| Command | Opcode | Path |
| --- | --- | --- |
| READ DMA EXT | `0x25` | `read_sectors` (`kernel/src/ahci.rs:517`) |
| WRITE DMA EXT | `0x35` | `write_sectors` (`kernel/src/ahci.rs:537`) |
| FLUSH CACHE EXT | `0xEA` | `flush_cache` (`kernel/src/ahci.rs:673`) |

One command moves one to eight sectors. The public entry points refuse an empty
buffer and a length above one DMA page (`kernel/src/ahci.rs:522`,
`kernel/src/ahci.rs:542`), and `block.rs` still asks for one 512-byte sector at
a time. `flush_cache` is the one command with PRDTL 0 and no PRD entry, because
it carries no data (`kernel/src/ahci.rs:697`). LBA must fit 48 bits
(`kernel/src/ahci.rs:76`).

Completion is polled: the driver sets `PX_CI` bit 0 (`kernel/src/ahci.rs:444`),
spins until it reads 0, takes PRDBC from DW1 bits 31:16
(`kernel/src/ahci.rs:452`), and fails on `PX_IS.TFES`, `PX_TFD.ERR`
(`kernel/src/ahci.rs:456`) or a PRDBC above the programmed length
(`kernel/src/ahci.rs:462`). A refused command is counted and printed once, with
the running total (`kernel/src/ahci.rs:323`).

`transfer_test` (`kernel/src/ahci.rs:576`) reads one sector, then a full DMA
page of eight sectors, requires PRDTL 1 and PRDBC 4096
(`kernel/src/ahci.rs:616`, `kernel/src/ahci.rs:619`), writes those same bytes
back and compares the readback (`kernel/src/ahci.rs:624`), so the medium keeps
its content. `scripts/test-storage.sh` runs the host unit test first and then
this QEMU check, and expects the line `[ahci] transfer    8 sectors | prdtl 1 |
prdbc 4096 | readback ok | refused 0 | plan rejects 0`
(`scripts/test-storage.sh:135`).

There is a real INTx path, used only by `interrupt_test`
(`kernel/src/ahci.rs:920`): route the controller pin through
`irq::route_pci_on` (`kernel/src/irq.rs:818`), set `GHC.IE`, set
`PX_IE = DHRS | DPS | TFES`, issue one read with IOC, wait up to `tsc_hz / 10`
for a delivery, check that the handler ran on the requested CPU, then mask the
source and call `irq::unroute` (`kernel/src/irq.rs:939`). Normal I/O never uses
it. The handler clears `PX_IS` itself, before the generic dispatcher sends the
LAPIC EOI (`kernel/src/ahci.rs:900`).

## 5. NVMe

`kernel/src/nvme.rs` brings up the first controller, one namespace, one admin
pair and one I/O pair. All completions are polled; all interrupt sources are
masked with `INTMS = 0xFFFF_FFFF` (`kernel/src/nvme.rs:228`).

| Item | Value | Line |
| --- | --- | --- |
| Class match | `0x01`/`0x08`/`0x02`, BAR0 | `kernel/src/nvme.rs:180` |
| BAR mapping | 16 KiB | `kernel/src/nvme.rs:653` |
| Queue depth | 4 entries | `kernel/src/nvme.rs:38` |
| Doorbell stride | `4 << CAP.DSTRD` | `kernel/src/nvme.rs:217` |
| SQ0 doorbell | `0x1000` | `kernel/src/nvme.rs:21` |
| CQ0 doorbell | `0x1004` | `kernel/src/nvme.rs:22` |

Bring-up (`kernel/src/nvme.rs:211`): read `CAP`/`VS`, reject a controller with
no NVM command set (`CAP.CSS`, bits 37..43), reject a maximum queue smaller than
4 (`kernel/src/nvme.rs:222`), disable `CC.EN` if set and wait for `CSTS.RDY` to
clear, program `AQA` with depth-1 in both fields (`kernel/src/nvme.rs:242`), set
`ASQ`/`ACQ`, then write `CC = EN | IOSQES 6 | IOCQES 4` (`kernel/src/nvme.rs:245`)
and wait for `CSTS.RDY`. A controller fatal status aborts the wait
(`kernel/src/nvme.rs:197`).

Admin path (`kernel/src/nvme.rs:269`): a 64-byte entry with opcode and command id
in DW0, NSID in DW4, PRP1 at offset 24, CDW10 at 40, CDW11 at 44. Completion is
polled on the phase bit of DW3; status is DW3 bits 17..31.

Commands issued, in order:

| Command | Opcode | Purpose |
| --- | --- | --- |
| Set Features | `0x09`, FID `0x07` | ask for one I/O queue pair (`kernel/src/nvme.rs:310`) |
| Create I/O CQ | `0x05`, QID 1 | depth 4, interrupts enabled in CDW11 but masked globally |
| Create I/O SQ | `0x01`, QID 1 | PC 1, CQID 1 |
| Identify | `0x06` CNS 1 | controller: serial at 4, model at 24 (`kernel/src/nvme.rs:356`) |
| Identify | `0x06` CNS 0 | namespace: NSZE at 0, FLBAS at 26, format at 128 + 4*FLBAS |
| Read / Write / Flush | `0x02` / `0x01` / `0x00` | I/O queue 1 |

LBA size is decoded from `LBADS` (format bits 16..23); a value outside 9..=12 is
rejected, which leaves 512 to 4096 bytes (`kernel/src/nvme.rs:389`), but the
block layer only exposes a device whose LBA size is 512
(`kernel/src/block.rs:110`).

The I/O entry sets NSID 1, PRP1, LBA low at 40, LBA high at 44 and NLB 0 (one
block) at 48 (`kernel/src/nvme.rs:404`). A command whose queue entry or whose
`lba_size` would leave the DMA page is counted and refused before submission
(`kernel/src/nvme.rs:411`). The doorbell offset for queue 1 is
`0x1000 + 2 * stride` (`kernel/src/nvme.rs:437`).

`write_test` writes a pattern to LBA 1, flushes, reads back and counts
mismatches (`kernel/src/nvme.rs:566`). It is destructive and only reachable from
the shell command `nvme write`. It bypasses `block.rs`, so the shell calls
`block::invalidate(Device::Nvme)` before and after (`kernel/src/shell.rs:1938`).

## 6. PCI enumeration

`kernel/src/pci.rs` fills a fixed table of 128 functions (`kernel/src/pci.rs:18`).

ECAM path: the ACPI MCFG parser stores base, segment and bus range
(`kernel/src/acpi.rs:585`). The address formula is
`base + bus*1MiB + device*32KiB + function*4KiB` (`kernel/src/pci.rs:188`), and
the driver maps one 4 KiB page per function (`kernel/src/pci.rs:195`). Device 0
is probed first; if its header type has bit 7 set, eight functions are scanned
(`kernel/src/pci.rs:356`).

Legacy path: without MCFG the same walk runs through `0xCF8`/`0xCFC`
(`kernel/src/pci.rs:202`) over all 256 buses (`kernel/src/pci.rs:376`).

Recorded per function: bus/device/function, vendor, device id, class, subclass,
prog-if, header type, subsystem ids, six BARs with an IO flag, MSI, MSI-X and
PCIe capability presence, interrupt line and pin (`kernel/src/pci.rs:292`).
64-bit BARs consume the next slot and keep the upper half (`kernel/src/pci.rs:244`).

Configuration space is never written: there is no write function, no BAR is
sized or programmed, no device is enabled and no interrupt is programmed by the
enumeration. The only port writes are the address dword for a legacy read.

## 7. GPT

`kernel/src/gpt.rs` parses the table read-only through AHCI.

| Constant | Value | Line |
| --- | --- | --- |
| Signature | `EFI PART` | `kernel/src/gpt.rs:10` |
| MBR signature | `0xAA55` at 510 | `kernel/src/gpt.rs:11` |
| Entry size | 128 bytes | `kernel/src/gpt.rs:13` |
| Entries accepted | 128 | `kernel/src/gpt.rs:14` |
| Partitions kept | 16 | `kernel/src/gpt.rs:16` |

Validation order in `init` (`kernel/src/gpt.rs:193`): sector 0 readable, MBR
signature, a type `0xEE` entry in the first four MBR slots, LBA 1 readable,
`EFI PART`, header size in 92..=512, header CRC32 over `header_size` bytes with
bytes 16..20 zeroed, entry geometry, entry table size within 16 KiB, entry CRC32.
Each failure stores a message and returns `valid = false` (`kernel/src/gpt.rs:185`).

Header fields used: revision at 8, size at 12, CRC at 16, current and backup LBA
at 24 and 32, first and last usable LBA at 40 and 48, entry LBA at 72, count at
80, entry size at 84, entries CRC at 88.

Entry fields used: type GUID 0..16, unique GUID 16..32, first LBA 32, last LBA
40, attributes 48, name at 56 as UTF-16LE (`kernel/src/gpt.rs:287`).
Non-printable units become `.` (`kernel/src/gpt.rs:291`). Only the primary
header is read; the backup at the last LBA is not consulted.

`type_name` recognises EFI system, Microsoft basic data and Linux filesystem,
and returns `other` for the rest (`kernel/src/gpt.rs:136`). `find_name`
(`kernel/src/gpt.rs:173`) compares the requested ASCII string against the stored
low bytes, which is how `store.rs` finds `AngelData`.

## Invariants

- One request in flight, globally: `REQUEST` is a single lock for both devices
  (`kernel/src/block.rs:186`).
- One request in flight for both devices together, one to eight sectors per
  AHCI command, and PRDTL is always the plan's entry count
  (`kernel/src/ahci.rs:392`).
- DMA buffers come from an 8-slot pool, are page-aligned, identity-mapped, and
  stay leased until command completion.
- The block cache is only authoritative for data read or written through
  `block.rs`. Any driver call that bypasses it needs `invalidate`.
- Every block request is checked against the device capacity before a register
  is programmed; the AHCI driver adds only the reject for LBAs above 48 bits.
- GPT parsing never writes, and a bad CRC is a normal negative result.

## Limits

- No PATA/IDE driver exists in this tree. The only ATA path is AHCI over SATA.
- No NCQ, no command queueing, no port multiplier, no hotplug.
- No retry and no reset recovery. A failed command becomes `Error::Io`; the
  AHCI port is not reset and the NVMe queue is not recreated.
- Timeouts are spin budgets (2,000,000 AHCI iterations, 10,000,000 NVMe
  iterations), not measured times. A slow device can fail there.
- AHCI capacity comes from IDENTIFY DEVICE. A drive that does not answer leaves
  the block layer with zero capacity, and every request is then refused with
  `OutOfRange` rather than accepted unchecked.
- NVMe has one namespace, one I/O pair, no PRP lists for multi-page transfers
  and no MSI-X.
- `block::self_test` rewrites the AHCI sectors with the bytes it just read, so
  the medium keeps its content; the destructive NVMe test lives in the driver
  and is only reachable from the shell.
- One AHCI command describes at most one DMA page, eight sectors. Nothing in the
  tree splits a longer read into several commands.
- The PRDT plan is unit tested on the host, but the driver path itself needs a
  real controller: `scripts/test-storage.sh` is the only test that proves both
  agree, and it needs QEMU with an attached disk.
- The GPT parser keeps 16 partitions out of 128 entries and ignores the backup
  header.
- Only AHCI carries a filesystem today: `store.rs` and `gpt.rs` name
  `Device::Ahci` directly (`kernel/src/store.rs:217`, `kernel/src/gpt.rs:199`).
  An NVMe-only machine reaches the shell with no persistent store.
- `Error::DmaUnavailable` and `Error::Busy` are never returned.

## See also

- [Boot](boot.md)
- [Memory](memory.md)
- [Interrupts](interrupts.md)
- [SMP](smp.md)
- [AngelFS](angelfs.md)
- [VFS](vfs.md)
- [Support matrix](../hardware/support-matrix.md)
- [Build guide](../guides/build.md)
- [Test guide](../guides/test.md)
- [Documentation index](../README.md)
