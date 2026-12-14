# ADR-0001: Boot through UEFI only

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

The kernel needs a memory map, a framebuffer and an ACPI root before it can do
anything. Firmware can give those three things in two ways: the legacy BIOS
interface (E820, VBE, the EBDA) or UEFI (the memory map, GOP, the configuration
table). Supporting both means two loaders, two memory-map parsers and two
display paths before the first line of kernel code runs.

## Decision

UEFI, x86-64, and nothing else.

- Both binaries are built for `x86_64-unknown-uefi` (`Cargo.toml:3`).
- The loader is a PE32+ application started from `\EFI\BOOT\BOOTX64.EFI`
  (`boot/angel-boot/src/main.rs`).
- The memory map is the UEFI descriptor array, not E820
  (`kernel/src/bootinfo.rs`).
- The display is GOP, not VGA text (`kernel/src/splash.rs:270`).
- The ACPI root comes from the configuration table, not from an EBDA scan
  (`kernel/src/acpi.rs`).

There is no 16-bit entry, no real-mode trampoline for boot, and no `int 0x13`
disk access anywhere in the tree.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| Multiboot2 or a GRUB module | needs a boot manager and a second configuration format; loses GOP and the memory map |
| A BIOS path as well | doubles the loader and the map parser for machines from before 2012 |
| A `bootloader` crate | an external crate and its own build pipeline; the kernel keeps zero dependencies |
| Coreboot or a firmware payload | a different project; out of scope for a kernel |

## Consequences

- The system does not boot on a BIOS-only machine. That is a documented
  limitation, not a bug (`docs/HARDWARE.md`).
- Secure Boot must be off, because the loader is unsigned. Nothing in the tree
  signs or enrols a key.
- The firmware must expose a linear framebuffer in a 32-bit direct-colour mode.
  A 24 bpp or palette-only display leaves the kernel on serial
  (`kernel/src/splash.rs:523`).
- The memory map is captured once, before `ExitBootServices`, so a firmware that
  changes the map afterwards is not handled.
- Real firmware is more varied than OVMF. Nothing here has run on a physical
  board.

## Limits

- This record does not cover 32-bit UEFI or ARM64. Neither is supported.
- It does not claim that every UEFI machine will boot. The fixed load address and
  the single `ExitBootServices` attempt are two concrete ways a real board can
  fail.

## See also

- [Architecture: boot](../architecture/boot.md)
- [Guides: boot](../guides/boot.md)
- [ADR-0003](0003-own-loader-separate-kernel.md)
- [Support matrix](../hardware/support-matrix.md)
- [Decision index](README.md)
