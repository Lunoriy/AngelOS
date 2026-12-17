# Drivers

Most device drivers are polled, share one kernel address space, and have only ever run under QEMU with OVMF. Storage is AHCI and NVMe behind PCIe ECAM and GPT; networking is Intel e1000/e1000e and Realtek r8169 behind a PCI NIC registry (see [Network](Network.md)); input is PS/2 and xHCI USB. There are no interrupts from PS/2, USB or the NICs in this tree; the timer and APIC carry the interrupt path.

## PS/2

The PS/2 keyboard path is in `kernel/src/input.rs`. It talks to the 8042 controller on ports `0x60` and `0x64`, initialises the keyboard, and polls for scancodes; no IRQ is registered. Scancodes use set 1 and are translated through `kernel/src/keymap.rs`. On `main` that map is US ASCII only, with Shift, Ctrl and Caps Lock, and maps arrow keys, Home, End, Page Up, Page Down, Delete, F2 and F5 to escape sequences that the editor and line editor understand.

The PS/2 mouse is enabled through the auxiliary port (`init_mouse` sends the 0xA8, 0xF6 and 0xF4 commands) and polled as three-byte packets for the Files window. The compositor cursor is moved by the USB HID mouse path described below, not by PS/2. Neither PS/2 path has been observed on physical hardware; the keyboard is used through QEMU where the firmware or the test drives it, and the PS/2 mouse has no recorded hardware run either. The German keyboard layout is on the `feat/keymap` branch (see [Shell](Shell.md)).

The serial console COM1 comes first and still works when there is no keyboard at all. A USB keyboard only outranks PS/2 after it has delivered a key.

## USB on main

`kernel/src/xhci.rs` and `kernel/src/xhci_core.rs` bring up an xHCI controller and serve one HID boot keyboard and one HID boot mouse (`MAX_DEVICES`). The driver resets the controller with a bounded wait, sets up the command and event rings and the device context array, scans root ports, resets and addresses a device, reads its descriptors, picks the HID boot interface for protocol 1 (keyboard) or protocol 2 (mouse), and keeps one interrupt IN endpoint armed. A further device is ignored. There are no hubs in the path; the controller's root ports are the only ports traversed.

Keyboard reports are decoded into key bytes and fed through the same `keymap.rs` as PS/2. The keyboard report decoder handles letters, Shift, Caps Lock, Ctrl, Enter, Backspace, Tab, arrow keys, rollover and held keys. Mouse reports are three-byte boot reports: button bits in byte 0, signed `dx` in byte 1 and signed `dy` in byte 2. Deltas are read as `i8`, so a one-pixel left move arrives as `0xFF` and becomes -1. The driver queues up to eight mouse reports, `input::pump_pointer` adds the deltas with saturation, and `gfx::platform::move_cursor` moves the compositor cursor. A press edge prints a line with the button mask and cursor position, such as `[mouse] click      buttons 0x01 at 640,400 | 12 report(s)`. There is no window focus yet: the click is reported at the cursor position by the shell reader and goes no further.

The driver has bounded waits everywhere so a missing controller cannot hang the boot. This part is proven on the host only: `tests/xhci_hid.rs` has 14 tests and `tests/xhci_mouse.rs` has 13. They cover the report decoders, queue behaviour and sign handling. No xHCI controller has been driven in a recorded boot. The [USB architecture page](../architecture/usb.md) says this plainly.

## USB storage and hot-plug on a branch

Storage sticks and port hot-plug are on the unmerged branch `origin/feat/hotplug` (with earlier work on `origin/feat/usb-storage-v2`). The branch splits the driver into `kernel/src/xhci/part*.rs` plus `usb_class.rs`, `usb_endpoints.rs`, `usb_hotplug.rs`, `usb_msc.rs`, `usb_block.rs`, `usb_storage.rs` and `usb_mount.rs`. None of this is in `main`.

What the branch adds:

- The device table holds up to four devices (`MAX_DEVICES = 4`): a keyboard, a mouse and up to two mass-storage sticks. Each device has its own endpoint entry, so configuring one does not disturb the others.
- Mass storage uses bulk-only transport and 512-byte sectors. The SCSI command set is limited to INQUIRY, READ CAPACITY(10) and READ(10); writes are not issued. The stick appears as a block device and can carry a GPT and a read-only FAT32 volume.
- `usb` lists the sticks the controller found with port, slot, LUN, size and state. `usbdev` lists every tracked device with port, slot, class and state. `mount usb` reads the primary GPT header and entry table, validates both CRC32 values, takes the first entry that has a type GUID (it does not require an EFI system partition), parses FAT32, and mounts the volume read-only at `/usb`. Try `ls /usb` and `cat /usb/NAME.TXT`. `block info` lists `usb` with its state.
- Hot-plug is driven by root-port status change events. Connect (`CSC` and `CCS` set) resets that port, enables a slot, addresses the device, reads descriptors, configures the interface and logs `[ xhci ] hotplug   port 2 connected | slot 3 | storage`. Disconnect disables the slot, clears the endpoint state, marks a storage record `gone` and logs the disconnect. A second connect on an occupied port is refused with `connect refused | port already busy`; a connect with no free entry is refused with `more USB devices than this driver tracks`. A disconnected entry stays visible with slot 0 and state `gone`. A stick pulled and plugged back into a root port is found again with a new slot id. There is no unmount command: the mount stays until the next boot, and reads fail with `the stick was removed` while no stick is attached.
- A transfer event for a removed slot is dropped, a wait on a removed slot ends with `the device was removed`, and keyboard/mouse queues are cleared when a HID device leaves. Storage is never armed as a HID interrupt endpoint.

The branch has host tests `tests/usb_hotplug.rs` (12 cases, including busy refusal, single-device disconnect, dropped transfer for a removed slot, slot reuse and the class decision) and `tests/usb_storage.rs` (parser, SCSI, block layer, GPT/FAT mount, hot-plug and storage cases). The branch's own storage document says the code has not been booted with a USB image on a real machine or in a controller run. Treat the xHCI path as unverified until someone runs it with a stick.

## Other drivers and device support

| Area | Code | Status |
| --- | --- | --- |
| PCI/PCIe ECAM enumeration | `kernel/src/pci.rs` | Observed in QEMU; MCFG from ACPI with 0xCF8/0xCFC fallback |
| AHCI (SATA) | `kernel/src/ahci.rs`, `ahci_prdt.rs` | Reset, READ/WRITE DMA EXT, FLUSH CACHE EXT, 1 to 8 sectors per command, PRDT length checked; QEMU only |
| NVMe | `kernel/src/nvme.rs` | Reset, admin queue, one I/O queue, read/write/flush; refuses LBA sizes other than 512; QEMU only |
| GPT | `kernel/src/gpt.rs` | Header and entry CRC checked; read-only in the kernel, only the installer writes |
| Intel e1000 | `kernel/src/net/e1000.rs`, `e1000_ring.rs` | Polled, interrupts masked; 82540/82544/82545, QEMU only, see [Network](Network.md) |
| Intel e1000e | `kernel/src/net/e1000.rs`, `e1000_ring.rs` | Polled; 82574L observed in QEMU (`-device e1000e`), other 8257x/ICH/PCH/I217/I218/I219 IDs untested on hardware |
| Realtek r8169 | `kernel/src/net/r8169.rs`, `r8169_core.rs` | Polled; RTL8168/8111/810x/8125 IDs, host fake-bus tests only (no QEMU model, untested on hardware) |
| Bluetooth HCI | `kernel/src/bluetooth.rs` | H4 framing to a test double on COM2; no radio |
| ACPI | `kernel/src/acpi.rs`, `power.rs` | RSDP/MADT/MCFG/FADT/HPET discovery; S5 power off with a triple-fault fallback; no AML/DSDT parsing |

No PATA/IDE driver, no virtio-net, no MSI/MSI-X, no USB hub support and no 4K-native drive support exist. Physical hardware has never run any of these drivers. The [support matrix](../hardware/support-matrix.md) is the status table, though its USB, compositor and DHCP rows were written before some later code and the code wins where they differ.

## Limits

- PS/2 is polled, US-only on `main`, and has no IRQ.
- USB on `main`: one keyboard, one mouse, no hubs, no hot-plug, no storage. The xHCI code has host tests but no controller run.
- USB storage and hot-plug exist only on `feat/hotplug`, read-only, two sticks, no unmount, no writes.
- AHCI and NVMe need AHCI for the persistent store; an NVMe-only machine has no store.
- Everything labelled QEMU was observed in QEMU with OVMF. Nothing was observed on a real machine.
