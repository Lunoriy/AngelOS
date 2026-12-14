# USB storage

A stick in a root port is readable. This page says what the driver does, what it
deliberately does not do, and which part of it has actually run.

The short version: one stick per machine, read only, GPT and FAT32 only, mounted
at `/usb`. No hubs, no hot-plug, no writing.

Note on this branch: it carries the transport module, the block sink, the mount
and their host tests, but not the wiring. The wiring travels as four numbered
patches in `patches/`, applied in this order:

    git am patches/0003-usb-storage.patch \
           patches/0004-usb-storage.patch \
           patches/0005-usb-storage.patch \
           patches/0006-usb-storage-tests.patch

The first patch adds the block device, the GPT helper, the VFS hooks and the
shell commands; the next two carry the xHCI bulk transport; the last adds the
installer tests and the test script and removes this note. Until they are
applied, nothing in the kernel calls these modules.

| File | Role |
| --- | --- |
| `kernel/src/xhci.rs` | finds the mass-storage interface, configures the two bulk endpoints, runs the transport, reads whole blocks |
| `kernel/src/usb_msc.rs` | CBW and CSW layout, SCSI command bytes, reply parsers, what a reply means |
| `kernel/src/usb_storage.rs` | the block sink: boot result, geometry, 512-byte sector reads |
| `kernel/src/usb_mount.rs` | first GPT partition, FAT32 volume, the read-only window at `/usb` |
| `kernel/src/block.rs` | `Device::Usb`: reads reach the stick, writes and flushes are refused |
| `kernel/src/installer_plan.rs` | the GPT validator and the FAT32 reader the mount reuses |
| `kernel/src/vfs.rs` | `stat`, `list` and `read_file` ask the mount first |

## Boot order

`xhci::init` walks the root ports. For each port with a device it resets the
port, addresses the device and reads the configuration descriptor. A HID boot
keyboard gets the keyboard path; a HID boot mouse is reported and left alone; an
interface with class 8, subclass 6, protocol 0x50 gets the mass-storage path.
Then `usb_storage::init` publishes the result. A machine without a stick gets one
line and nothing else:

    [ usb ] storage     no USB mass storage device found (not initialised)

A stick that answered looks like this:

    [ xhci ] port 2      connected | speed 3 | PLS 0 | power on
    [ xhci ] config      set to 1 | interface 0 | class 8/6/0x50 | bulk IN 0x81 | bulk OUT 0x02
    [ xhci ] storage     ANGEL USB STICK 2.0 | slot 2 | LUN 0 of 0 | 15663104 blocks x 512 bytes | 7648 MiB

The keyboard endpoint is armed only after every port was probed. A pending
interrupt IN transfer would otherwise mix its events with the transfer the
transport is waiting for.

## The transport

Bulk-only transport, in this order:

1. Bulk-Only Mass Storage Reset (class request 0xFF), then Clear Feature
   (ENDPOINT_HALT) on both bulk endpoints.
2. Get Max LUN (class request 0xFE). A device that refuses it has LUN 0, which is
   the only LUN this driver uses.
3. TEST UNIT READY. A failure is logged with the sense key, ASC and ASCQ from
   REQUEST SENSE, and the probe continues: some sticks answer "not ready" while
   the medium spins up.
4. INQUIRY, 36 bytes: vendor, product, revision, removable bit.
5. READ CAPACITY(10): last LBA and block length.
6. READ(10) for whole blocks, at most one 4096-byte page per command.

Every command is one CBW out, one optional data stage and one CSW in, with its
own deadline. `usb_msc::Exchange` builds the CBW, checks the data stage and
checks the CSW, so the kernel has one place where a reply becomes a result.

| Wait | Bound |
| --- | --- |
| port reset | 150 ms |
| controller reset and run | 100 ms |
| command ring completion | 200 ms |
| control transfer | 200 ms |
| one bulk stage | 1 s |

No loop waits without a deadline. A stick that stops answering costs the
command, not the boot and not the shell.

## Error paths

| Reply | Reported as | What happens |
| --- | --- | --- |
| completion code 6 on a bulk stage | stall | both halts are cleared, the transport is reset once, the command fails |
| no transfer event before the deadline | timeout | the command fails, the block read returns an error |
| CSW that does not start with `USBS` | signature | the command fails; the tag is not even read |
| CSW tag different from the CBW tag | tag | the command fails |
| CSW status 1 | failed command | the command fails |
| CSW status 2 | phase error | the command fails |
| CSW status above 2 | unknown status | the command fails |
| fewer bytes than asked, or a residue | short read | the command fails; a partial block never reaches the caller |

A failed read reaches the block layer as `Error::Io`, which is what the GPT and
FAT32 readers already handle.

## Mount and paths

    angel> usb
    [usb] stick       ANGEL USB STICK 2.0 rev 1.00
    [usb] size        7648 MiB | 15663104 sectors x 512 bytes | slot 2 | LUN 0 of 0 | ok
    [usb] mount       not mounted; run 'mount usb' to read the first partition at /usb

    angel> mount usb
    [ mount ] usb       partition LBA 34..15663127 | Microsoft basic data | FAT32 at 2048 | ...
    [ mount ] usb       readable at /usb (read only): try 'ls /usb' and 'cat /usb/NAME.TXT'

`mount usb` reads the primary GPT header and entry table through the block
sink, validates both CRC32 values with the same code the installer uses, and
takes the first entry that carries a type GUID. It does not require an EFI
system partition, because a stick from another machine usually has none. Then it
parses the FAT32 boot sector, and publishes the volume.

`ls /usb` and `cat /usb/NAME.TXT` work because `vfs::stat`, `vfs::list` and
`vfs::read_file` ask `usb_mount` before they resolve a path in their own tree.
Everything below the mount point is answered from the stick; nothing below it is
a VFS node, so no mutation can reach the medium.

## What works

* One USB stick on a root port of the first xHCI controller.
* Class 8, subclass 6, protocol 0x50 interfaces with one bulk IN and one bulk
  OUT endpoint.
* Whole-block reads at the block length the device reported, as long as it is a
  whole number of 512-byte sectors.
* The first GPT partition, FAT32 only, up to 32 entries per directory listing.
* 8.3 names. Long file names are skipped in a listing and cannot be opened.

## What does not work

* **No hubs.** A stick behind a hub is not seen: the driver only looks at root
  ports. A machine whose only free ports are behind a hub needs a direct port.
* **No hot-plug.** The scan runs once at boot. A stick inserted after the shell
  starts is not noticed; plug it in before power-on. A stick removed while
  mounted makes every read fail, and there is no way to detach the mount.
* **No writing.** There is no write path in `usb_storage`, `usb_mount` or
  `usb_msc`, and `block::write` and `block::flush` return `Error::ReadOnly` for
  `Device::Usb`. Copying a file to a stick is not possible yet.
* **No NTFS, exFAT, ext4 or ISO 9660.** Only FAT32 is parsed.
* **One stick.** `block::Device::Usb` is one device; a second stick found on a
  later port is ignored.
* **No long file names, no directory writes, no `..`.** The mount refuses `.`
  and `..` segments instead of resolving them.

## What is proven, and what is not

Proven on a host, with no stick and no controller:

* `tests/usb_storage.rs`, 22 tests: the CBW field layout in little-endian, the
  CSW signature and tag checks, the INQUIRY, TEST UNIT READY, REQUEST SENSE,
  READ CAPACITY(10) and READ(10) bytes including the big-endian LBA and block
  count, the Get Max LUN, bulk-only reset, Clear Halt and SET_CONFIGURATION setup
  packets, the inquiry, capacity and sense parsers, and the five outcomes of one
  exchange: pass, stall, timeout, wrong signature and short read.
* `tests/installer.rs`, two more tests over the code the mount reuses: the first
  GPT entry without an ESP, an empty table, a damaged table, and a directory
  listing that walks root, `EFI` and `EFI/BOOT` on a freshly formatted volume.
* The kernel typechecks for `x86_64-unknown-none`
  (`cargo check -p angelos-kernel --target x86_64-unknown-none`), with only the
  pre-existing warning in `log.rs`.

Not proven: anything that needs a controller or a stick. The port reset, the
endpoint configuration, the bulk transfers, the CSW timing and the GPT and FAT32
readback over USB have never run. No image was linked and no machine was booted
with this code. Expect the first real boot to need fixes in the endpoint
contexts and the bulk ring handling, exactly as `usb.md` says for the keyboard.

## When a stick is not readable

`usb` with `no USB mass storage device found` means the driver never saw a
class 8/6/0x50 interface: no stick, a stick behind a hub, or a stick that only
exposes another class. `[ xhci ] storage` lines that stop early name the step
that failed. `mount usb` answering `the first partition is not a FAT32 volume
this reader understands` means the GPT is fine but the partition is not FAT32.
`cat` answering `the stick could not be read` means a bulk transfer failed after
the mount; the boot log of the serial console shows the reason from the
transport.
