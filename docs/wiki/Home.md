# AngelOS wiki

AngelOS is a bare-metal operating system for x86-64, written in `no_std` Rust.
It has its own UEFI loader, a freestanding kernel in a separate ELF file, a
persistent metadata store on an `AngelData` partition, a bootable UEFI installer
and the `ush` user shell. There is no Linux underneath, no libc, no desktop and
no external crate in the kernel. Every result so far comes from QEMU with OVMF;
no physical machine has booted it yet.

The pages below are the entry points. The `docs/` directory in the repository
holds the long-form design documents and the ADRs.

## Pages

- [Building](Building) - toolchain, both Rust targets, make targets, artifacts
- [Booting on real hardware](Booting-on-real-hardware) - USB stick, installer, what is unproven
- [Architecture](Architecture) - boot to loader to kernel to `ush`, with file paths
- [AngelFS](AngelFS) - what the filesystem does today and what the design plans
- [ush shell](ush-Shell) - the user shell and the kernel shell
- [Roadmap](Roadmap) - milestones and their state
- [FAQ](FAQ) - short answers to the usual questions

## Where to start

Read [Building](Building) first if you want to run the system. Read
[Architecture](Architecture) first if you want to read the code. What works is
in the repository README; what is open is in [Roadmap](Roadmap). These pages are
older than the chapters in `docs/architecture/`, and the chapters win.
