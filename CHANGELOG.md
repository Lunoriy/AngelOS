# Changelog

All notable changes to AngelOS! are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-12

First tagged state of the tree. Built from the repository history between
2026-11-19 and 2026-12-12.

### Added

- UEFI loader (`boot/angel-boot`) that reads a separate `KERNEL.ELF` from the
  ESP, loads it at its fixed address and hands over `BootInfo` v2.
- Freestanding `x86_64-unknown-none` kernel with its own GDT, IDT, TSS and
  double-fault stack, plus a fatal fault path with register report.
- ACPI discovery (RSDP, MADT, MCFG, FADT, HPET), LAPIC/IOAPIC setup, LAPIC
  timer at 1000 Hz, one-shot clock events and an interrupt vector allocator.
- SMP bring-up of application processors, preemptive scheduler with per-CPU
  run queues, kernel thread work stealing and a scheduler benchmark.
- 4-level paging with NX/W^X, CR4.SMEP/SMAP hardening, frame allocator,
  kernel heap with `GlobalAlloc`, and a returning-frames self-test.
- PCI/PCIe ECAM probing, AHCI and NVMe drivers behind one block layer with a
  software queue, DMA leases, cache and host-side write readback.
- GPT parser and a raw GPT/FAT32 image builder for USB media.
- VFS with directories, files and access checks, backed by AngelFS on the
  `AngelData` partition with backup superblocks and an on-disk format version.
- Ring-3 user mode: private address spaces, ELF64 loader with W^X validation,
  syscall ABI, `argc`/`argv`/`envp` startup, user faults and process reaping.
- User manager with accounts, `su`, password-checked `fly`/`sudo`, `passwd -s/-l/-u`,
  `useradd` and `userdel`, persisted across reboots.
- `init` service supervisor with restart policy, heartbeats and `ps`.
- User programs in C11, C++17, `no_std` Rust and a native Python subset, plus
  the `ush` user shell.
- USB/bare-metal UEFI installer (`boot/angel-installer`) that writes GPT, a
  FAT32 ESP and the payload, then verifies the result by readback.
- GOP framebuffer console, boot splash renderer and 13x15 bitmap font.
- Bluetooth HCI transport over COM2 with a protocol test double.
- Build and test tooling in `scripts/`: `build.sh`, `build-user.sh`,
  `make-image.sh`, `make-installer.sh`, `run.sh`, `debug.sh`, `test.sh`,
  `test-installer.sh`, `test-persistence.sh`, `test-recovery.sh`, the font and
  splash generators, the HCI emulator and the root-less emulator bootstrap.
- Headless end-to-end test with 193 assertions over the real UEFI loader,
  kernel, user space, user manager, language runtimes and VFS.
- Documentation: architecture, design notes, ADRs 0001–0023, build guide,
  testing guide, hardware support, known limitations and status reports.

### Changed

- README rewritten as a minimal English version.
- Language and project badges added to the README.

[Unreleased]: https://github.com/Lunoriy/AngelOS/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Lunoriy/AngelOS/releases/tag/v0.1.0
