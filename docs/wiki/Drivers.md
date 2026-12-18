# Drivers

Most device drivers are polled, share one kernel address space, and have only ever run under QEMU with OVMF. Storage is AHCI and NVMe behind PCIe ECAM and GPT; networking is Intel e1000/e1000e and Realtek r8169 behind a PCI NIC registry (see [Network](Network.md)); input is PS/2, xHCI USB and multi-touch; sound is Intel HDA. There are no interrupts from PS/2, USB or the NICs in this tree; the timer and APIC carry the interrupt path.

## PS/2

The PS/2 keyboard path is in `kernel/src/input.rs`. It talks to the 8042 controller on ports `0x60` and `0x64`, initialises the keyboard, and polls for scancodes; no IRQ is registered. Scancodes use set 1 and are translated through `kernel/src/keymap.rs`. The map holds US and German tables, including umlauts, `ß` and AltGr; Ctrl+Alt+L toggles the layout and `layout us|de` switches it. The choice is stored in `/etc/settings.conf` and restored at boot. See [Keyboard](../KEYBOARD.md).

The PS/2 mouse is enabled through the auxiliary port and polled for the Files window. The compositor cursor is moved by the USB HID mouse path described below, not by PS/2. Neither PS/2 path has been observed on physical hardware.

The serial console COM1 comes first and still works when there is no keyboard at all. A USB keyboard only outranks PS/2 after it has delivered a key.

## USB

`kernel/src/xhci.rs`, `xhci_core.rs` and `kernel/src/xhci/` bring up an xHCI controller and track up to four devices (`MAX_DEVICES`): a HID boot keyboard, a HID boot mouse and up to two mass-storage sticks. The driver resets the controller with a bounded wait, sets up the command and event rings and the device context array, scans root ports, addresses devices, reads their descriptors and configures the class-specific endpoints. HID devices are armed only after the port scan; storage sticks are never armed as interrupt endpoints.

Mass storage uses bulk-only transport and 512-byte sectors with the SCSI command set limited to INQUIRY, READ CAPACITY(10) and READ(10). Sticks are read-only. `usb` lists the sticks, `usbdev` lists every tracked device, and `mount usb` reads the first GPT entry and mounts a FAT32 volume read-only at `/usb`. Root-port status change events handle connect and disconnect without a reboot; a disconnected entry stays visible with state `gone`. There is no unmount command.

Keyboard and mouse reports are decoded in `xhci_core.rs`; mouse deltas move the compositor cursor. Keyboard reports go through the same `keymap.rs` as PS/2. The keyboard and mouse paths have host tests (`tests/xhci_hid.rs`, `tests/xhci_mouse.rs`) and QEMU xHCI boots. Storage and hot-plug have host tests (`tests/usb_storage.rs`, `tests/usb_hotplug.rs`); no stick has been run on a controller. The [USB architecture page](../architecture/usb.md) and [USB storage page](../architecture/usb-storage.md) give the details.

## Other drivers and device support

| Area | Code | Status |
| --- | --- | --- |
| PCI/PCIe ECAM enumeration | `kernel/src/pci.rs` | Observed in QEMU; MCFG from ACPI with 0xCF8/0xCFC fallback |
| AHCI (SATA) | `kernel/src/ahci.rs`, `ahci_prdt.rs` | Reset, READ/WRITE DMA EXT, FLUSH CACHE EXT, 1 to 8 sectors per command, PRDT length checked; QEMU only |
| NVMe | `kernel/src/nvme.rs` | Reset, admin queue, one I/O queue, read/write/flush; refuses LBA sizes other than 512; QEMU only |
| GPT | `kernel/src/gpt.rs` | Header and entry CRC checked; read-only in the kernel, only the installer writes |
| Intel e1000 | `kernel/src/net/e1000.rs`, `e1000_ring.rs` | Polled, interrupts masked; QEMU only, see [Network](Network.md) |
| Intel e1000e | `kernel/src/net/e1000.rs`, `e1000_ring.rs` | Polled; 82574L observed in QEMU, other IDs untested on hardware |
| Realtek r8169 | `kernel/src/net/r8169.rs`, `r8169_core.rs` | Polled; host fake-bus tests only, untested on hardware |
| Intel HDA audio | `kernel/src/audio/` | Polled output, one analog output converter, boot beep and `tone`; QEMU only |
| Bluetooth HCI | `kernel/src/bluetooth.rs` | H4 framing to a test double on COM2; no radio |
| ACPI | `kernel/src/acpi.rs`, `power.rs` | RSDP/MADT/MCFG/FADT/HPET discovery; S5 power off with a triple-fault fallback; no AML/DSDT parsing |
| Display and GPU | `kernel/src/gfx/` | Software compositor, VirGL/virtio-gpu scanout, bochs native outputs; QEMU only, see [Graphics](Graphics.md) |

No PATA/IDE driver, no virtio-net, no MSI/MSI-X, no USB hub support and no 4K-native drive support exist. Physical hardware has never run any of these drivers. The [support matrix](../hardware/support-matrix.md) is the status table.
