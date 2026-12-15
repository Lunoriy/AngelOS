# FAQ

### Does AngelOS boot on a real machine?

Not verified. It builds a UEFI GPT image and the image boots in QEMU with OVMF,
including through a raw block device. No physical machine has run it. See
[Booting on real hardware](Booting-on-real-hardware).

### Does it use Linux, GRUB or any existing kernel?

No. AngelOS has its own UEFI loader, its own kernel and its own user-space
runtime. It does not use GRUB, systemd, libc or a Linux kernel. Firmware services
are used until `ExitBootServices`, then nothing.

### Which architectures and targets?

x86-64 only. Two Rust targets: `x86_64-unknown-none` for the kernel ELF and
`x86_64-unknown-uefi` for the loader and the installer. The user programs are
freestanding ELF64 images built by `gcc`, `g++` and `rustc`.

### Which hardware is supported?

- Disks: AHCI and NVMe, synchronous 512-byte reads and writes, one queue.
- Input: PS/2 keyboard and COM1 serial.
- Display: GOP framebuffer, bitmap font console.
- Discovery: ACPI, APIC, PCIe ECAM, read-only GPT.

There is no USB, no network, no GPU driver, no sound, no 4K-native disk and no
Secure Boot.

### Is AngelFS finished?

Not finished, but the core is implemented. The VFS accepts 1024 nodes, 620 files
and 256 KiB per file; the persistent format is AngelFS version 2 on the
`AngelData` partition (620 inodes, 32 chained directory blocks, 8 direct plus one
indirect block pointer per file, free-space bitmap, checksummed copy-on-write
commits, offline checker). The old fixed `ANGELFIL` table stays as a fallback
for files written outside a mount and still holds at most 16 files of 4096 bytes
each, with a warning when a file does not fit. Version 1 AngelFS images still
mount. See [AngelFS](AngelFS) and `docs/ANGELFS.md`.

### Can it run Linux or POSIX programs?

No. There is no POSIX layer, no libc, no dynamic loader and no ELF interpreter.
The kernel loads static ELF64 images that it already holds in memory. POSIX is
planned as a user-space library over the native ABI, not as a kernel interface.

### Which languages can user programs be written in?

C11, C++17 without libstdc++ and exceptions, `no_std` Rust, and a native Python 3
subset that is not CPython. All of them produce the same freestanding ELF64
image. See `docs/LANGUAGES.md`.

### What is `ush`?

A small ring-3 shell with four commands, started from the kernel shell with
`user run ush`. The interactive environment is the kernel shell, `angel`. See
[ush shell](ush-Shell).

### Why are there no crates?

The kernel has zero external dependencies by decision, recorded in
`docs/adr/0010-zero-dependencies.md`. A small own implementation is preferred
while it stays maintainable. The loader, installer and kernel depend only on
`libs/angel-bootinfo`.

### Is it safe to install on a disk I care about?

No. The installer replaces the partition table, the ESP and the `AngelData`
partition, offers no dual-boot and no rollback, and has never run on real
hardware. Use a spare disk or a stick.

### How do I build it?

See [Building](Building). Short form: `rustup target add x86_64-unknown-none
x86_64-unknown-uefi`, then `make build` and `make run`.

### How do I report a bug or propose a change?

Open an issue with the templates in the repository. Code is written and merged by
the owner only; see `CONTRIBUTING.md` and `docs/COMMUNITY.md`.

### Are the PASS results reproducible?

They come from `scripts/test.sh` and the related scripts, on the QEMU and OVMF
versions named in `docs/BUILD_GUIDE.md`. They are evidence for that emulator,
not for other hardware. The scripts print the log paths after a run.
