# Installer

**Status: the format is host-tested, the hardware path is not.** No machine has
run this installer. The kernel was not built for this change either, so treat
every statement about the AHCI path as a design that follows the existing
driver, not as an observed run.

The installer copies the boot loader and the kernel from the medium the machine
is running from onto one other disk. It is kernel code, not a separate UEFI
application. `installer::run()` is the entry point; the kernel shell does not
call it yet (see [Reaching it](#reaching-it)).

## Files

| File | Role | Runs on |
| --- | --- | --- |
| `kernel/src/installer_plan.rs` | pure decisions and bytes: disk list, picker, GPT, FAT32, CRC-32, range checks | host test and kernel |
| `kernel/src/installer.rs` | port enumeration, source read, target write, flush, readback | kernel only |
| `tests/installer.rs` | host test of the plan with a sector map in memory | host |

`installer.rs` includes the plan with `#[path = "installer_plan.rs"] mod plan;`
so the host test compiles the same source the kernel uses. `kernel/src/main.rs`
only gains one line, `mod installer;`.

## Disk list and identity

`ahci::ports()` walks the controller's implemented ports and keeps every port
whose `PxSSTS` reports an active ATA device. For each one it sends
`IDENTIFY DEVICE` (0xEC) through the same DMA path as `READ DMA EXT`, and takes:

* the model string from words 27..46;
* the capacity from words 100..103 (LBA48), or words 60..61 when the 48-bit
  field is zero.

The capacity is stored per port in the driver. `read_port`, `write_port` and
`write_gpt`/`format_esp` below it all check every range against that number.

The installer then reads the primary GPT of each port, finds the EFI System
Partition by type GUID `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`, parses the FAT32
BPB and looks for both `EFI/BOOT/BOOTX64.EFI` and `EFI/BOOT/KERNEL.ELF`. A disk
that has both is marked BOOT DISK and is refused as a target. This is an
identity check on content, not on a device letter or a list number: the disk a
machine booted from always carries those files, because the loader read them.
If the scan finds no such disk, `install` is refused, so a broken read can never
turn the boot disk into a target by accident. When two disks carry the
signature, both are refused and the installer writes to neither; a blank disk is
the only possible target.

The first disk with the signature is also the payload source. The copy is what
the machine really booted, not a file baked into the kernel.

## Guard

1. `pick()` refuses a boot disk, a port without a device and a disk below
   128 MiB.
2. `install` prints the model, the size in MiB and the exact byte count of the
   chosen disk.
3. It reads a line and accepts only the exact word `ERASE`. A keypress, a
   different case or trailing space is refused.
4. Nothing is written before that word.

There is no undo. The installer does not preserve partitions, does not wipe
sectors outside the new partitions and does not offer a rollback.

## What is written, in order

Target layout for a disk of `N` sectors:

| Range | Content |
| --- | --- |
| LBA 0 | protective MBR, one type `0xEE` entry covering LBA 1 to `N-1` |
| LBA 1 | primary GPT header, 128 entries of 128 bytes, both CRC-32 fields |
| LBA 2..33 | primary partition-entry table |
| LBA 2048..133119 | EFI System Partition, 64 MiB, type `C12A7328-...`, name `AngelOS!` |
| LBA 133120..N-34 | AngelData partition, type `0FC63DAF-...`, name `AngelData` |
| LBA N-33..N-2 | backup partition-entry table |
| LBA N-1 | backup GPT header |

Inside the ESP:

| LBA | Content |
| --- | --- |
| ESP+0 | FAT32 boot sector |
| ESP+1 | FSInfo |
| ESP+6, ESP+7 | backup boot sector and FSInfo |
| ESP+32, ESP+32+fat_sectors | the two FAT copies |
| cluster 2, 3, 4 | `/`, `/EFI`, `/EFI/BOOT` |
| cluster 5.. | `BOOTX64.EFI`, then `KERNEL.ELF` |

Write order: MBR, primary header, primary entries, backup entries, backup
header, boot sector and its backup, FSInfo and its backup, FAT 1, FAT 2, the
three directories, the loader clusters, the kernel clusters. Then
`FLUSH CACHE EXT` on the target port. The primary copy goes first and the backup
copy last: an interrupted run leaves at least one copy of the old table on the
medium, and the readback below refuses to report PASS.

After the flush the installer reads the target back: the GPT signature at LBA 1,
the BPB at the ESP start, both directory paths, and a CRC-32 over every cluster
of both files. A single wrong byte fails the install.

FAT32 parameters are fixed: 512-byte sectors, one sector per cluster, 32
reserved sectors, two FATs. The goal is a fresh, empty FAT32 with the two
location tables and two files, not a general FAT32 implementation. The host
test builds the same bytes in memory and parses them back.

## Bounds and failure modes

* Every write is checked twice: `installer.rs` calls `plan::check_range`, and
  `ahci::write_port` checks the same range against the port capacity again
  before it programs a DMA command. A port whose IDENTIFY failed has capacity
  zero and refuses all I/O.
* One DMA command carries at most 4 KiB, the size of the driver's page.
* Every loop is bounded by a plan number: 32 GPT sectors, `fat_sectors`, the
  cluster count or the file length.
* A failed write or flush reports FAIL and stops. The target stays partly
  written; it is not a bootable disk and the installer does not try again.
* Sectors outside the GPT, the ESP and AngelData are not touched. Old data can
  survive there.
* A disk smaller than 128 MiB is refused before any write. A FAT32 with fewer
  than 65,525 clusters is refused by the plan.
* Only 512-byte logical sectors and AHCI are supported. NVMe, USB storage and
  4K-native disks are not targets.
* The loader and kernel must fit the 64 MiB ESP. The plan refuses a larger
  payload instead of truncating it.
* The source ESP is read through the same bounded path. If it cannot be read,
  the installer has no payload and refuses to install.

## Reaching it

The shell command is not added in this branch, because `kernel/src/shell.rs` is
out of scope. The command belongs in `kernel/src/shell.rs`, in the command
dispatch next to the other arms, as one line:

```rust
"install" => installer::run(),
```

`installer::run()` reads commands and the confirmation from COM1. Until the
shell has one shared input path for the framebuffer console and the UART, a
machine without a serial terminal cannot type at the installer.

## What is not proven

- No hardware run and no QEMU run of this installer. The kernel build is
  UNGEPRÜFT because the toolchain is not available in this environment.
- `ports()` restarts each port it probes and points every port engine at the
  same command-list page. This follows the existing single-command driver and
  is serialized by the caller, but a machine with more than one active disk has
  not exercised it.
- The installer trusts `IDENTIFY` for capacity. A drive that misreports its
  size can still lose data; the guard is the reported number, and a drive with
  no reported capacity is refused.
- The FAT32 reader supports 8.3 names only. That is enough for the two boot
  files the loader uses, and nothing else.
