# AngelOS!

A small x86_64 operating system kernel in Rust, with its own on-disk filesystem
(AngelFS), its own VFS, a ring-3 user runtime and its own shell.

AngelOS! boots as a UEFI application, takes the machine away from the firmware
and gives you a shell within a second. Paging, interrupts, the scheduler, block
drivers, the file store and the system calls are all code in this repository.
No Linux, no libc.

![AngelOS! boot banner](docs/images/banner.png)

[![build](https://img.shields.io/badge/build-cargo%20build%20%2B%20UEFI%20image-brightgreen)](Makefile)
[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![rust](https://img.shields.io/badge/rust-stable%201.100-orange)](rust-toolchain.toml)
[![release](https://img.shields.io/badge/release-v0.1.0-informational)](CHANGELOG.md)
[![boot test](https://img.shields.io/badge/boot%20smoke%20test-PASS-brightgreen)](scripts/smoke.sh)

## What works today

Everything below was observed on a booted machine. `make smoke` boots the
kernel and checks that the shell answers; the screenshots come from the same
headless QEMU session.

- **Boot** — UEFI loader hands a validated `BootInfo` to a separate kernel ELF.
- **CPU** — own GDT/TSS/IDT, 4-level paging, NX/W^X, SMEP/SMAP, 1000 Hz tick.
- **SMP** — application processors through a trampoline, per-CPU state, IPIs.
- **Interrupts** — APIC/IOAPIC routing, 159 vectors allocated and reused.
- **Memory** — frame allocator, slab heap with `Box`/`Vec`, map/unmap self-tests.
- **Scheduler** — kernel threads, per-CPU queues, work stealing, benchmarks.
- **Storage** — AHCI and NVMe drivers, GPT parsing, synchronous block layer.
- **Filesystem** — AngelFS: directories, files, permissions, inodes, backup
  superblocks, behind a real kernel VFS.
- **Users** — persistent accounts, passwords, `su`, `sudo`, home directories.
- **Ring 3** — ELF64 loader with W^X checks, per-process address spaces, syscalls.
- **Shells** — the kernel shell `angel` and the ring-3 shell `ush`.

## Quick start

Prerequisites: Rust stable with the `x86_64-unknown-none` and
`x86_64-unknown-uefi` targets, `gcc`/`g++`, `python3` with Pillow, and QEMU +
OVMF. Without root: `python3 scripts/fetch-emulator.py` installs both emulator
parts into `~/.angel-tools`.

```bash
make check     # cargo check --workspace
make build     # kernel ELF, UEFI loader, installer, ring-3 images
make run       # boot in QEMU + OVMF, console on the terminal
make smoke     # 30 second boot test, scripted input, assertions
make test      # full end-to-end run (needs parted, mtools, dosfstools)
make release   # dist/AngelOS-0.1.0-x86_64.img + sha256
```

At the prompt type `help`. `vfs test` runs forty filesystem checks, `heap test`
fifty allocator checks, `user run ush` starts the ring-3 shell. Write the
release image to a USB stick with `dd`; Secure Boot must be off.

A complete walkthrough from a fresh machine to a running prompt is in the
[handbook](docs/handbook/README.md).

## Try it

`ush`, the ring-3 shell, after `user run ush`:

![ush in ring 3](docs/images/screenshot-ush.png)

AngelFS through the VFS — format, write, read, list:

![AngelFS through the VFS](docs/images/screenshot-angelfs.png)

Kernel self-tests passing at the prompt:

![kernel self-tests](docs/images/screenshot-tests.png)

All three are captured from a live run by `scripts/screenshot.sh`, which boots
the kernel, types the commands and dumps the GOP framebuffer.

## Project layout

```
kernel/          the kernel: arch, apic, smp, sched, memmap, heap, paging,
                 ahci, nvme, block, gpt, vfs, store, process, syscall, user,
                 shell, users, splash
boot/            angel-boot (UEFI loader) and angel-installer
libs/            angel-bootinfo: the BootInfo structure both sides share
user/            ring-3 programs in C, C++ and Rust; runtime.c, ush.c
scripts/         build, run, test, smoke, screenshot, release, emulator helpers
docs/images/     README images and the architecture diagram
```

## Architecture

![AngelOS! architecture](docs/images/architecture.svg)

**Boot.** The firmware starts `BOOTX64.EFI` (the `angel-boot` crate). It finds
the graphics output protocol, paints the splash, reads `KERNEL.ELF` from the
EFI System Partition and fills a versioned `BootInfo` block: memory map,
framebuffer geometry, RSDP, ACPI tables, kernel range. Then it calls
`ExitBootServices` and jumps to the kernel, which validates the block and
disables what the firmware left behind.

**Kernel core.** `main.rs` brings the machine up in stages and prints one line
per stage: descriptors, CPU features, interrupts and timers first. The panic
handler and the double-fault handler share one fatal path, so a crash always
prints a stage and halts instead of triple-faulting.

**Scheduler and memory.** Frames come from the firmware memory map; the kernel
builds its own 4-level tables, switches to its own `CR3`, marks text RX and the
rest NX/W^X, and enables SMEP and SMAP. The heap is a slab allocator behind
`GlobalAlloc`, so `Box` and `Vec` work inside the kernel. `sched.rs` runs kernel
threads with per-CPU queues, a 1000 Hz tick and work stealing; `smp.rs` starts
APs through a trampoline at physical `0x8000` and reports one online only after
its Rust entry point ran.

**Storage.** `pci.rs` walks PCIe configuration space through ECAM. `ahci.rs`
and `nvme.rs` implement port reset, command lists, DMA buffers, read, write and
flush; `block.rs` turns both into one synchronous sector interface, and `gpt.rs`
checks the header and entry CRCs.

**VFS and AngelFS.** `vfs.rs` owns paths, the working directory, permissions and
inode numbers. `store.rs` is AngelFS: directory and file records, account
records, a superblock with a backup copy, and a write path that survives a
reboot on the `AngelData` partition. `vfs test` covers forty cases, including
permission denial.

**System calls and ring 3.** `syscall.rs` is the only door between privilege
levels. `user.rs` loads an ELF64 image into a fresh address space, rejects
writable+executable segments, builds the user stack and enters ring 3. `init`
supervises services with a restart policy; `ush` is a normal ring-3 program that
uses the same system calls as everything else.

**ush.** `user/ush.c` links against `user/runtime.c` and nothing else, which
shows the boundary is usable from plain freestanding C: no libc, no firmware
services, no kernel-private shortcuts.

## How the components connect

`main.rs` takes the machine over from the loader and runs the stages in order: its own page tables and heap, ACPI and interrupts, PCI and the storage drivers, the block layer, GPT, AngelFS and the VFS, then the first ring-3 process and the shell. Each box in the picture is one module or file group, and every arrow is a call or a data path that exists in the code today. The long version of the boot path is in [docs/architecture/boot.md](docs/architecture/boot.md).

![AngelOS wiring](docs/images/architecture-wiring.svg)

| From | To | What travels |
| --- | --- | --- |
| UEFI firmware | angel-boot | loads the EFI app |
| angel-boot | BootInfo v2 | fills the block |
| BootInfo v2 | main | adopt(handoff) |
| acpi | apic | MADT, MCFG |
| apic | irq | redirection entries |
| irq | interrupts | installs the gates |
| pci | ahci | BAR5 |
| pci | nvme | BAR0 |
| pci | net | e1000 BAR0 |
| pci | xhci | BAR0 |
| dma | ahci | command buffers |
| dma | nvme | queue pages |
| ahci | block | sectors |
| nvme | block | sectors |
| block | gpt | LBA reads |
| gpt | fs_mount | AngelData extent |
| gpt | store | AngelData extent |
| block | store | record sectors |
| log | fs_mount | /var/log/boot.log |
| store | vfs | records |
| vfs | users | home dirs |
| shell | vfs | paths, files |
| shell | sched | worker threads |
| ush (ring 3) | syscall | SYSCALL instruction |
| syscall | user | spawn |
| user | elf | load |
| syscall | process | pid, fds |
| input | keymap | make code |
| input | shell | key bytes |
| xhci | input | HID key bytes |
| shell | user | run, spawn |
| shell | interrupts | reboot, halt |

## Limitations

- **SMP is tested from the boot CPU.** The shell drives SMP bring-up, IPIs and
the per-CPU scheduler, but with `-smp 1` the SMP self-test reports `FAIL` on
purpose: there is no AP.
- **AngelFS is young.** Files are limited to 4096 bytes, there is no journal
and no `fsck`; recovery relies on the backup superblock.
- **No network stack.** `manager` lists network, Bluetooth, USB and display
boundaries, but only AHCI, NVMe, GOP and a serial HCI test double exist.
- **Bluetooth is a test double** speaking H4 over COM2 to a host emulator.
- **A ring-3 fault ends the session.** There is no per-process fault recovery.
- **x86_64 UEFI only**, Secure Boot off, no CI pipeline yet.

## Roadmap

- Kill a faulty user process instead of halting the kernel.
- Journal or copy-on-write for AngelFS, plus an `fsck`.
- Preemptive multi-process shells and pipelines on the `ush` side.
- A network stack (e1000 first) behind the existing `manager` boundaries.
- CI that builds the kernel and runs `make smoke` on every pull request.

## Contributing

Issues and patches are welcome. Everything in English. The kernel stays
`no_std`, new dependencies need a reason, and every new subsystem needs a
`PASS`/`FAIL` self-test plus a line in `scripts/smoke.sh` or `scripts/test.sh`.
Run `make check` and `make smoke` before a pull request.

## License

MIT. See [LICENSE](LICENSE).

## Credits

Built and maintained by [Lunoriy](https://github.com/Lunoriy). The boot image,
the font and the name are his. The design leans on the public documentation of
the platform: Intel and AMD manuals, the UEFI, ACPI and NVMe specifications.
