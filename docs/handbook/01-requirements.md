# 01 Requirements

This page lists what a machine needs before AngelOS can start on it. It also
says which of these requirements has been observed and which has not.

The short version: the project has run only under QEMU with OVMF. No physical
machine has booted it. Every "works" below means "observed in the emulator".

## Firmware

| Requirement | Why | Status |
| --- | --- | --- |
| 64-bit UEFI firmware | the loader is a PE32+ EFI application | observed under OVMF |
| No CSM and no legacy BIOS boot | the tree has no 16-bit path, no E820 map and no VGA text mode | BIOS boot is impossible, not untested |
| Secure Boot off | no loader or kernel signature is installed | required |
| A GOP framebuffer | the loader paints a splash and the kernel prints to the screen | observed under OVMF |

The loader is started from the removable-media fallback path
`\EFI\BOOT\BOOTX64.EFI`. No NVRAM boot entry is created, so the firmware must
find that path on its own or you must pick the medium in the boot menu.

## Graphics

The kernel does not drive a GPU. It writes into the framebuffer that the
firmware hands over through the Graphics Output Protocol (GOP). That surface is
a flat, linear area of memory; the kernel knows where it starts, its width,
height and stride.

Three pixel formats are handled: 32-bit RGB, 32-bit BGR and bitmask modes
(`kernel/src/splash.rs`). A firmware that leaves the screen in a 24-bit or
palette mode gives no console on the display. A Blt-only GOP still boots,
according to `docs/wiki/Booting-on-real-hardware.md`, and the serial console
stays available in every case.

The mode is captured once at boot. There is no mode change and no hotplug
handling.

## CPU

The code targets x86-64 with the usual long-mode features. The kernel enables
SMEP and SMAP and reports the result as
`hardening    CR4.SMEP=yes | CR4.SMAP=yes`.

Every recorded run used `-cpu max`, which exposes SMEP, SMAP and an invariant
TSC. A CPU without these features takes a different path at boot, and that path
has not been measured. `docs/hardware/support-matrix.md` says so in its limits
section.

The CPU table holds up to 64 CPUs (`MAX_CPUS`, `kernel/src/acpi.rs`).

## Memory

| Setting | Value | Where |
| --- | --- | --- |
| guest RAM in the run and boot scripts | 512 MiB | `scripts/run.sh`, `scripts/test.sh` |
| guest RAM in the fault test | more than 1 GiB | `scripts/test-fault.sh` |
| minimum | not measured | no run below 512 MiB is recorded |

512 MiB is what the scripts use, not a measured minimum. The fault test boots
with more than 1 GiB on purpose: user address spaces live at 512 GiB, and an
older layout broke as soon as RAM reached 1 GiB (`docs/FAULTS.md`).

## Storage

AngelOS reads its own disk through the block layer: 512-byte sectors, one
request at a time.

| Requirement | Detail |
| --- | --- |
| Partition table | GPT with a protective MBR; the kernel parses it read-only |
| Sector size | 512 bytes; an NVMe namespace with another LBA size is refused with `block layer supports only 512-byte NVMe LBAs` |
| Controller | AHCI (SATA) or NVMe; PATA, USB mass storage and 4K-native disks have no driver |
| Persistent store | only on AHCI; an NVMe-only machine has no persistent store |
| Image size | 96 MiB by default, 69 MiB minimum, set with `ANGEL_IMAGE_MB` |

The image that `scripts/make-image.sh` writes holds a 64 MiB FAT32 EFI System
Partition from 1 MiB to 64 MiB and an `AngelData` partition from 64 MiB to 95 %
of the image.

## Input

| Device | Status |
| --- | --- |
| PS/2 keyboard, US layout | partial: polled, no interrupt, US layout only |
| COM1 serial terminal at 115200 8N1 | works in QEMU; first output of the kernel |
| USB keyboard | partial: xHCI bring-up and one HID boot keyboard in `kernel/src/xhci.rs`; no controller was available, so it is unverified |
| USB mouse | missing: the HID path accepts a boot keyboard only |

A machine with no COM1, no PS/2 port and a USB keyboard the xHCI path cannot
drive has no way to type a command, even if it boots.

## What is proven, and what is not

| Claim | Evidence |
| --- | --- |
| boots from a GPT disk image under OVMF | `scripts/test.sh`, `scripts/test-storage.sh` |
| the loader hands off to a separate `KERNEL.ELF` | `scripts/test.sh` asserts the loader lines |
| the shell answers commands | `scripts/test.sh` drives input and asserts output |
| the AHCI and NVMe drivers read and write | `scripts/test-storage.sh`, NVMe host readback in `scripts/test.sh` |
| the e1000 answers three ICMP echoes | `scripts/test-net.sh`, recorded in `docs/NETWORK.md` |
| boots on a physical machine | not proven; no run exists |
| works with 24-bit or palette framebuffer modes | not proven; the code rejects them |
| works without SMEP/SMAP | not proven; no measurement |
| works below 512 MiB of RAM | not proven; no measurement |
| boots from USB | not proven; no USB boot has been recorded |

## Versions

The repository records one toolchain version: `stable`, in
`rust-toolchain.toml`, together with the two targets `x86_64-unknown-none` and
`x86_64-unknown-uefi`. Nothing else is pinned. The build scripts test that a
tool exists, never which version it is (`docs/guides/build.md`).

## See also

- [Build](02-build.md): tools, commands and what each step produces.
- [Run in QEMU](03-run-in-qemu.md): the firmware and machine settings the
  scripts use.
- [Hardware support matrix](../hardware/support-matrix.md): one row per device
  class.
- [Hardware bring-up](../HARDWARE.md): what ran and what never ran.
