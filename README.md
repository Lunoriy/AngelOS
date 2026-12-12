# AngelOS!

[![Rust](https://img.shields.io/badge/Rust-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![C](https://img.shields.io/badge/C-A8B9CC?logo=c&logoColor=white)](https://en.wikipedia.org/wiki/C_(programming_language))
[![C++](https://img.shields.io/badge/C%2B%2B-00599C?logo=cplusplus&logoColor=white)](https://isocpp.org/)
[![Python](https://img.shields.io/badge/Python-3776AB?logo=python&logoColor=white)](https://www.python.org/)

A bare-metal x86-64 operating system in `no_std` Rust: its own UEFI loader, kernel, installer and shell. No Linux, no desktop.

## Features

- Own UEFI loader (`angel-boot`) loads a separate `x86_64-unknown-none` kernel ELF and hands over `BootInfo`
- SMP, preemptive scheduler, private address spaces, ring-3 processes, own ELF64 loader and syscalls
- VFS with directories, files and accounts persisted on an `AngelData` partition across reboots
- GOP framebuffer console, ACPI/APIC/PCI, AHCI and NVMe, 4-level paging with NX/W^X
- Bootable UEFI installer writes GPT, a FAT32 ESP and the payload, then verifies it by readback
- User programs in C11, C++17, `no_std` Rust and a native Python subset
- 193 assertions in `scripts/test.sh`

## Build

Requires a Rust toolchain (stable, with `x86_64-unknown-none` and `x86_64-unknown-uefi`), `python3`, QEMU and OVMF.

```bash
rustup target add x86_64-unknown-none x86_64-unknown-uefi
scripts/build.sh      # build/esp/EFI/BOOT/{BOOTX64.EFI,KERNEL.ELF}
scripts/run.sh        # boot in QEMU/OVMF
scripts/test.sh       # assertion suite
```

`ANGEL_PROFILE=dev scripts/build.sh` builds without optimisations; `ANGEL_CPUS` and `ANGEL_MEM` configure the QEMU run.

## Usage

The kernel boots into the `angelos` shell. `help` lists the built-in commands; `user test`, `users test`, `user security`, `sched`, `smp` and `apic drift` run the self-tests.

## Documentation

- [Kernel design](docs/KERNEL_DESIGN.md) · [Scheduler](docs/SCHEDULER_DESIGN.md) · [Syscall ABI](docs/SYSCALL_ABI.md)
- [Boot protocol](docs/BOOTINFO.md) · [Installer](docs/INSTALLER.md) · [Filesystem](docs/FILESYSTEM_DESIGN.md)
- [Build guide](docs/BUILD_GUIDE.md) · [Testing](docs/TESTING_GUIDE.md) · [Known limitations](docs/KNOWN_LIMITATIONS.md)

## Status

Verified in QEMU/OVMF only; no physical hardware tested. See [docs/PROJECT_STATUS.md](docs/PROJECT_STATUS.md).
