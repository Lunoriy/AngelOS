# USB storage

A stick in a root port is readable. This page says what the driver does, what it
deliberately does not do, and which part of it has actually run.

The short version: every device on the controller has its own endpoint state, a
stick in any root port is found, a stick plugged in or pulled after boot is
handled on its port without a reboot, reading is the only operation, GPT and
FAT32 is the only layout, and the first stick is mounted read-only at `/usb`.
No hubs, no SuperSpeed streams, no suspend, no writing.

| File | Role |
| --- | --- |
| `kernel/src/xhci.rs` | finds the mass-storage interface, configures its bulk endpoints, runs the transport, reads whole blocks, handles connect and disconnect events |
| `kernel/src/usb_endpoints.rs` | the per-device endpoint table: slot, kind, port, endpoint-0 ring, interrupt or bulk device context indices, attached flag |
| `kernel/src/usb_class.rs` | configuration descriptor walk and class decision per device |
| `kernel/src/usb_hotplug.rs` | port event parser, busy port refusal and slot reuse rules |
| `kernel/src/usb_msc.rs` | CBW and CSW layout, SCSI command bytes, reply parsers, what a reply means |
| `kernel/src/usb_block.rs` | the block layer over a `Transport`: INQUIRY, READ CAPACITY(10), whole-block reads |
| `kernel/src/usb_storage.rs` | the block sink: boot summary, geometry, state, 512-byte sector reads |
| `kernel/src/usb_mount.rs` | first GPT partition, FAT32 volume, the read-only window at `/usb` |
| `kernel/src/block.rs` | `Device::Usb`: reads reach the stick, writes and flushes are refused |
| `kernel/src/installer_plan.rs` | the GPT validator and the FAT32 reader the mount reuses (through `installer::plan`) |
| `kernel/src/vfs.rs` | `stat`, `list` and `read_file` ask the mount first |

## Endpoint state per device

The controller does not keep "the" stick. It keeps one entry per device index in
`usb_endpoints::Table`, and that index picks every page the device owns:

| Page | Owner |
| --- | --- |
| `DEV_CTX[device]` | device context page of the slot |
| `EP0_RING[device]` | endpoint-0 ring for control transfers |
| `EPIN_RING[device]`, `REPORTS[device]` | interrupt IN ring and report buffers of a HID device |
| `MSC_IN_RING[device]`, `MSC_OUT_RING[device]` | bulk IN and bulk OUT rings of a storage device |
| `MSC_PACKET[device]`, `MSC_DATA[device]` | the CBW/CSW page and the data page of a storage device |

`Controller` holds the matching arrays: `ep0`, `epin`, `msc_in`, `msc_out`,
`msc_ready`, `msc_tag` and `msc_lun`. The table holds what the hardware needs to
be addressed: slot id, port, kind (keyboard, mouse, storage), the interrupt or
bulk device context indices, the bulk endpoint addresses and interface, and
whether the device is still attached.

A Transfer Event names its slot id in bits 31:24 of the control dword and its
endpoint id in bits 20:16. Both have to match an entry before the driver acts on
the event, so a keyboard and a stick that both use endpoint 1 (device context
index 3) in different slots cannot take each other's events. A control transfer
on the stick's endpoint 0 uses the stick's ring and the stick's slot; a storage
command cannot move the keyboard's endpoint-0 producer state.

The table tracks `MAX_DEVICES` = 4 devices, which covers one keyboard, one mouse
and up to two sticks. A fifth device on a root port is logged and ignored. Two
sticks both enumerate and keep their own state; `block::Device::Usb` is one block
device and uses the first stick that is still ready.

## Boot order

`xhci::init` walks the root ports. For each port with a device it resets the
port, claims the next table entry, enables a slot, addresses the device and
reads the configuration descriptor. The interface class decides the path:

* HID boot keyboard (subclass 1, protocol 1) or HID boot mouse (protocol 2) —
  one interrupt IN endpoint, armed after the scan;
* class 8, subclass 6, protocol 0x50 — the mass-storage path with the bulk-only
  transport.

The keyboard and the mouse are armed only after every root port was probed. That
is the class change in this driver: a pending interrupt IN transfer would
otherwise complete while the transport is waiting for a bulk stage, and its
event would be consumed by the wrong caller. Storage devices are never armed:
they have no interrupt endpoint, and their bulk rings are only used while one
command is in flight.

A machine without a stick gets one line and nothing else:

    [ usb ] storage     no USB mass storage device found

A stick that answered looks like this:

    [ xhci ] port 2      connected | speed 3 | PLS 0 | power on
    [ xhci ] config      set to 1 | interface 0 | class 8/6/0x50 | bulk IN 0x81 | bulk OUT 0x02
    [ xhci ] storage     ANGEL USB STICK 2.0 | port 2 | slot 2 | LUN 0 of 0 | 15663104 blocks x 512 bytes | 7648 MiB

## The transport

Bulk-only transport, in this order:

1. Bulk-Only Mass Storage Reset (class request 0xFF), then Clear Feature
   (ENDPOINT_HALT) when a stall has to be cleared.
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
`usb_block` is the block layer on top: `probe` runs INQUIRY and READ CAPACITY and
`read` splits a request into page-sized READ(10) commands. Both talk to the
driver only through `usb_block::Transport`.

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
| completion code 6 on a bulk stage | stall | both halts are cleared, the transport is reset once, the command fails, the next command starts clean |
| no transfer event before the deadline | timeout | the command fails, the block read returns an error |
| CSW that does not start with `USBS` | signature | the command fails; the tag is not even read |
| CSW tag different from the CBW tag | tag | the command fails |
| CSW status 1 | failed command | the command fails |
| CSW status 2 | phase error | the command fails |
| CSW status above 2 | unknown status | the command fails |
| fewer bytes than asked, or a residue | short read | the command fails; a partial block never reaches the caller |
| the port reports no device, or the slot is gone | removed | the record is marked gone, the slot is dropped, the read fails at once |

A failed read reaches the block layer as `Error::Io`, which is what the GPT and
FAT32 readers already handle.

## Removal and hot plug

A port change after the boot scan is handled on that port alone:

* a connect event (`CSC` and `CCS` set) is refused when the port already has an
  attached device. On a free port it runs the reset, Enable Slot, Address Device,
  descriptor read and configuration for that port, then claims a table entry and
  configures either the HID interrupt endpoint or the two bulk rings of the
  stick. A stick is never armed as HID. A short log line names the port, slot and
  class;
* a disconnect event (`CSC` set and `CCS` clear) asks `Table::detach_port` for the
  device on that port, issues Disable Slot for its slot, clears the endpoint
  indices and addresses, marks a storage record `gone` and clears the storage
  error to `the device was removed`. Other devices keep their entries, slots and
  endpoints;
* a command finds the device gone between two stages of an exchange: the
  exchange returns `usb_msc::Error::Removed`, `storage_read` marks the record
  gone and the read returns `the stick was removed`. A removed device is not
  reset. A transfer event for the removed slot has no entry to match and is
  dropped.

`usbdev` lists every tracked device with port, slot, class and state; a removed
entry stays visible with slot 0 and state `gone`. Host tests for the parser, the
busy refusal, the single-device disconnect, the dropped transfer for a removed
slot, slot reuse and the class decision are in `tests/usb_hotplug.rs`, 12 cases.

The shell shows it. `usb` lists every stick the controller found with its state,
and `block info` lists `usb` as unavailable with the reason:

    angel> usb
    [usb] stick 0     ANGEL USB STICK 2.0 rev 1.00 | port 2 | slot 0 | state gone (the device was removed)

    angel> block info
    [block] device    usb | available no | sector 512 B | the device was removed

A stick pulled and plugged back in on a root port is found again without a
reboot; the old entry is reused and a new slot id is assigned. There is no unmount
command either; the mount stays until the next boot and its reads fail while no
stick is attached.

## Mount and paths

    angel> usb
    [usb] stick 0     ANGEL USB STICK 2.0 rev 1.00 | port 2 | slot 2 | state ready (ok)
    [usb] size  0     7648 MiB | 15663104 sectors x 512 bytes | LUN 0 of 0 | device 0
    [usb] mount       not mounted (run 'mount usb' for the first partition at /usb)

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

* A stick on any root port of the first xHCI controller, alongside a keyboard and
  a mouse on other ports.
* Class 8, subclass 6, protocol 0x50 interfaces with one bulk IN and one bulk
  OUT endpoint.
* Whole-block reads at the block length the device reported, as long as it is a
  whole number of 512-byte sectors.
* Removal of a stick while mounted: every read fails, the record says gone.
* The first GPT partition, FAT32 only, up to 32 entries per directory listing.
* 8.3 names. Long file names are skipped in a listing and cannot be opened.

## What does not work

* **No hubs.** A stick behind a hub is not seen: the driver only looks at root
  ports. A machine whose only free ports are behind a hub needs a direct port.
* **No USB 3 SuperSpeed streams.** A SuperSpeed stick uses the normal endpoint
  contexts; stream IDs and secondary rings are not implemented.
* **No suspend or resume.** A port is reset on connect and a device is addressed
  again; link power management and selective suspend are not implemented.
* **No writing.** There is no write path in `usb_storage`, `usb_block`,
  `usb_mount` or `usb_msc`, and `block::write` and `block::flush` return
  `Error::ReadOnly` for `Device::Usb`. Copying a file to a stick is not possible
  yet.
* **No NTFS, exFAT, ext4 or ISO 9660.** Only FAT32 is parsed.
* **One block device.** Two sticks are both enumerated and keep separate
  endpoint state, but `block::Device::Usb` uses the first stick that is ready.
* **No long file names, no directory writes, no `..`.** The mount refuses `.`
  and `..` segments instead of resolving them.

## What is proven, and what is not

Proven on a host, with no stick and no controller:

* `tests/usb_hotplug.rs`, 12 tests: the port event parser, a connect on a busy
  port refused, a full table refused, one disconnect that leaves the other
  device's slot and endpoints intact, a transfer for a removed slot dropped, the
  freed entry and slot id reused, and the class decision per descriptor.
* `tests/usb_storage.rs`, 42 tests:
  * 22 for the wire format in `usb_msc.rs`: the CBW field layout in
    little-endian, the CSW signature and tag checks, the INQUIRY, TEST UNIT
    READY, REQUEST SENSE, READ CAPACITY(10) and READ(10) bytes including the
    big-endian LBA and block count, the Get Max LUN, bulk-only reset, Clear Halt
    and SET_CONFIGURATION setup packets, the inquiry, capacity and sense parsers,
    and the outcomes of one exchange: pass, stall, timeout, wrong signature,
    wrong tag, failed, phase error and short read;
  * 13 for the block layer in `usb_block.rs` over a fake transport: INQUIRY
    followed by READ CAPACITY(10), a refused short inquiry, a block length the
    block layer cannot address, a 512-byte read of one sector, a nine-block read
    split into 8 + 1 page-sized READ(10) commands, refused ranges, a short data
    stage, a short first block that stops the read before the second command, a
    stall that resets the transport once and then reads, a stall during the
    probe, removal during a read that sends nothing more to the stick, a removed
    stick that refuses the next command without waiting, and a device error that
    passes through without a reset;
  * 7 for the endpoint table in `usb_endpoints.rs`: every claimed device gets
    its own entry and endpoint indices, an event matches only when slot and
    endpoint both match, a second stick does not touch the first one's state,
    detaching a port marks only that device gone, only HID devices are on the
    arm list and the list stays empty until the scan assigns kinds (the class
    change), releasing an entry frees it, and the table is full after
    `MAX_DEVICES` claims.
* `tests/installer.rs`, 14 tests, two of them over the code the mount reuses:
  the first GPT entry without an ESP, an empty table and a damaged table; and a
  directory listing that walks root, `EFI` and `EFI/BOOT` on a freshly formatted
  volume.
* `tests/xhci_hid.rs` (14 tests) and `tests/xhci_mouse.rs` (13 tests) still pass;
  neither is changed by this work.
* The kernel typechecks for `x86_64-unknown-none`
  (`cargo check -p angelos-kernel --target x86_64-unknown-none`), with only the
  three pre-existing warnings in `log.rs` and `browser/crypto.rs`.

No part of this ran against real hardware. No stick was attached and no xHCI
controller was driven: the port reset, Enable Slot, Address Device, the bulk
endpoint contexts, the CBW and CSW timing, the INQUIRY and READ CAPACITY replies
over the wire, the readback of a GPT and a FAT32 directory through USB, and the
delivery of a port status event when a stick is pulled have never run. No image
was linked and no machine was booted with this code. Expect the first real boot
to need fixes in the endpoint contexts and the bulk ring handling, exactly as
`usb.md` says for the keyboard.

## When a stick is not readable

`usb` with `no USB mass storage device found` means the driver never saw a
class 8/6/0x50 interface: no stick, a stick behind a hub, or a stick that only
exposes another class. `[ xhci ] storage` lines that stop early name the step
that failed. `usb` showing `state gone (the device was removed)` means the port
reported the stick gone after enumeration. `mount usb` answering `the first
partition is not a FAT32 volume this reader understands` means the GPT is fine
but the partition is not FAT32. `cat` answering `the stick could not be read`
means a bulk transfer failed after the mount; the boot log of the serial console
shows the reason from the transport.
