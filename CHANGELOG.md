# Changelog

All notable changes to AngelOS! are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Every change adds one line under `Unreleased`. A release moves those lines into
a new `## [<version>] - <date>` section.

## [Unreleased]

### Added

- Power off and restart through the firmware's own tables: `power::shutdown()`
  writes `SLP_TYP` for S5 into the FADT's PM1a/PM1b control blocks (or the reset
  register on a hardware-reduced platform) and `power::reboot()` uses the ACPI
  reset register before the keyboard controller, each with a bounded wait and a
  documented triple-fault fallback. The RSDP is re-verified (both checksums) and
  the FADT decoded by a checked parser in `kernel/src/power.rs`; `tests/power.rs`
  proves the decoders, the SLP_TYP bits and the bounded wait on the host.
- A compositor over the GOP framebuffer: a back buffer with the screen
  geometry, surfaces with z-order, opacity and a clip rectangle, straight-alpha
  blending in integer math with an opaque copy path, damage tracking that
  presents only changed rectangles, a cursor surface with a test hook, and a
  frame budget counter measured with the TSC. The kernel starts it at boot and
  prints one summary line. The `gfx` command that prints the counters is ready
  in `gfx::shell` but not yet registered in the shell. Blur is not part of this
  and stays planned.
- CI gates as GitHub Actions: `verify` (pinned toolchain, `cargo check
  --workspace`, `scripts/build.sh`, boot smoke test, serial log as an artifact),
  `docs` (relative links and a changelog section for the current version),
  `auto-merge` (squash merge only when the owner's pull request is green),
  `release` (draft release on a `v*` tag with a `SHA256SUMS` file) and
  `nightly` (full `scripts/test.sh` run with an artifact and a job summary).
- `scripts/check-docs.py`: checks every relative link in `README.md` and
  `docs/**`, and fails when the changelog has no section for the version in
  `Cargo.toml`.
- The README front page, the community files, the UEFI and hardware notes and
  the project audit are merged into `main`.
- A base network stack: `kernel/src/net/` brings the e1000 up and moves Ethernet,
  ARP, IPv4 and ICMP packets into an in-memory ring, with a config layer,
  `docs/NETWORK.md` and `scripts/test-net.sh`.
- AngelFS on disk: the `libs/angelfs` crate formats, allocates and checks an
  image, `kernel/src/fs_mount.rs` mounts it through the VFS, `angelfs test` runs
  the self-test inside the kernel and `scripts/test-angelfs.sh` runs the host
  suite and a real boot.
- `scripts/test-storage.sh`: the descriptor plan as a host unit test plus a real
  boot that reads, writes and reads back through AHCI.

### Changed

- The boot tests wait for the shell prompt with a timeout instead of sleeping
  a fixed time, so a slow emulator no longer turns a good boot red.
- `scripts/test-storage.sh` boots the raw GPT/FAT image with an NVMe namespace
  instead of a vvfat ESP, so its block self-test runs all sixteen checks rather
  than the nine the device set left it.

### Fixed

- `scripts/check-docs.py` accepts wiki-style links without a file extension, so
  the pages under `docs/wiki/` resolve.

### Removed

- `feat/smp-balance` is out of `main` again: `sched test` faults with a general
  protection fault, so the branch waits for a fix on its own branch.

## [0.1.0] - 2026-12-13

First public snapshot of the kernel. Everything listed here was run on a booted
machine before the release.

### Added

- UEFI-native boot: `angel-boot` loader, versioned `BootInfo` handoff and a
  separate kernel ELF loaded from the EFI System Partition.
- Kernel core with its own GDT, TSS, IDT, exception policy and panic path.
- 4-level paging with its own `CR3`, NX/W^X enforcement and SMEP/SMAP.
- Frame allocator, slab heap behind `GlobalAlloc`, and a map/unmap path with
  self-tests.
- ACPI discovery (RSDP, MADT, MCFG, FADT, HPET) and LAPIC/IOAPIC routing with
  vector allocation and reuse.
- SMP bring-up through a real-mode trampoline, per-CPU state and IPIs for
  reschedule, wake and TLB shootdown.
- Kernel thread scheduler with per-CPU queues, work stealing and benchmarks.
- Storage stack: PCIe ECAM enumeration, AHCI and NVMe drivers, GPT parsing and
  a synchronous block layer.
- AngelFS: directories, files, permissions, inode numbers, account records and
  a backup superblock, behind a real kernel VFS.
- Ring 3: ELF64 loader with W^X validation, per-process address spaces, a system
  call boundary and a freestanding C runtime.
- `init` service supervisor with a restart policy, and a persistent account
  database with `su`, `sudo`/`fly` and home directories.
- Two shells: the kernel shell `angel` and the ring-3 shell `ush`.
- GOP splash, framebuffer console and the `ANGEL ULTRA LOW LATENCY` profile.
- Test tooling: `scripts/test.sh`, `scripts/smoke.sh`, `scripts/screenshot.sh`
  and `scripts/fetch-emulator.py` (QEMU + OVMF without root).
- Packaging: a `Makefile` with `build`, `check`, `run`, `smoke`, `test`,
  `release`, `screenshot` and `clean`, and `scripts/release.sh` producing a
  versioned GPT disk image with a checksum.

### Changed

- The project documentation is one front page: the README covers what works, how
  to build and run it, the architecture and the limitations.
- Version metadata is `0.1.0` in every crate and in the kernel banner.
- `scripts/emulator-env.sh` also exports the merged-usr library directory, so
  QEMU installed by `scripts/fetch-emulator.py` starts on Debian-style hosts.

### Removed

- The separate status, blocker, queue and architecture documents that had drifted
  apart. Their content lives in the README now.

### Known limitations

- AngelFS files are limited to 4096 bytes; no journal, no `fsck`.
- A ring-3 fault ends the session; no per-process fault recovery yet.
- No network stack. Bluetooth is a protocol test double over COM2.
- x86_64 UEFI only, Secure Boot off.

[Unreleased]: https://github.com/Lunoriy/AngelOS/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Lunoriy/AngelOS/releases/tag/v0.1.0
