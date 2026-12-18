# AngelOS documentation

Most pages were written against commit `e091c09`, and their `file:line`
references point at that tree. The pages for the boot log, USB, the compositor
and the network were written later. If a page and the code disagree, the code is
right and the page is a bug.

Start with the architecture chapter for the subsystem you are changing, then the
guide that builds or boots it. Decisions that look arbitrary are recorded in
`adr/`; the ones that are still debt say so.

## Where to start

| I want to | Read |
| --- | --- |
| know how the machine gets from firmware to a prompt | [Architecture: boot](architecture/boot.md) |
| build the tree and run it | [Build](guides/build.md), then [Boot](guides/boot.md) |
| understand why something is the way it is | [Decision records](adr/README.md) |
| know what works on real hardware | [Hardware support matrix](hardware/support-matrix.md) |
| change one subsystem | the chapter below, its `Limits`, then [Contribute](guides/contribute.md) |
| diagnose a failed boot | [Debug](guides/debug.md) |
| change a system setting without editing a file | [Settings](SETTINGS.md) |

## Architecture

One chapter per subsystem. Each has what it does, the data structures with file
and line, the control flow, the invariants and the known limits.

| Chapter | Covers |
| --- | --- |
| [Boot](architecture/boot.md) | UEFI loader, handoff, `BootInfo` byte by byte, kernel bring-up order |
| [Memory](architecture/memory.md) | frame allocator, buddy order, paging, W^X, slab heap, DMA pool |
| [Scheduler](architecture/scheduler.md) | thread states, run queues, stealing, tick, migration |
| [SMP](architecture/smp.md) | AP bring-up, trampoline, per-CPU data, IPIs, locking |
| [Interrupts](architecture/interrupts.md) | IDT, vectors, exception reporting, APIC/PIC, timer |
| [Power](architecture/power.md) | S5 soft off, the ACPI reset register, the keyboard reset, the triple fault |
| [Storage](architecture/storage.md) | block layer, AHCI, NVMe, PCI, GPT, cache |
| [AngelFS](architecture/angelfs.md) | on-disk tables, superblocks, commit order, recovery, limits |
| [VFS](architecture/vfs.md) | nodes, paths, permissions, the store behind it |
| [Packages](PACKAGES.md) | package archive, index, `pkg` commands, verification and limits |
| [System calls](architecture/syscalls.md) | the ABI: numbers, registers, returns, errors, limits |
| [Processes](architecture/process.md) | process table, address space, stack, exit, `wait`, faults |
| [Userland](architecture/userland.md) | the native userland, ring-3 images, `init`, the runtime |
| [USB](architecture/usb.md) | xHCI bring-up and one HID boot keyboard, proven and unproven |
| [Boot log](architecture/boot-log.md) | the ring, the marker, the size cap, reading a failed boot |
| [Testing](architecture/testing.md) | how the boot tests wait for the log instead of sleeping |
| [Network](architecture/net.md) | the e1000 driver, Ethernet/ARP/IPv4/ICMP/UDP, DNS, the Bluetooth test double |
| [Graphics](architecture/graphics.md) | framebuffer console, compositor, terminal widget, what is wired |
| [Editor](architecture/editor.md) | `edit <file>`: the buffer, the keys, the save path, what it cannot do yet |
| [Security](architecture/security.md) | W^X, NX, SMEP/SMAP, pointer checks, accounts |

Two pages sit outside that set because they follow one path through the system
rather than one subsystem: [the login](LOGIN.md) describes the prompt before the
shell, where the password hashes live, the lockout and what is still weak, and
[the accounts](USERS.md) describes `useradd`, `userdel`, `passwd` and `users`,
the home directory with its default files, and what account management still
lacks.

## Decisions

Eleven records for choices that are already in the code. Each states context,
decision, alternatives rejected and consequences.

| Record | Decision |
| --- | --- |
| [ADR index](adr/README.md) | the full table and the format |
| [ADR-0001](adr/0001-uefi-only.md) | UEFI only, no BIOS path |
| [ADR-0002](adr/0002-no-std-no-crates.md) | `no_std`, no external crates |
| [ADR-0003](adr/0003-own-loader-separate-kernel.md) | own loader, kernel ELF at `0x0400_0000` |
| [ADR-0004](adr/0004-framebuffer-console-first.md) | framebuffer console before a compositor |
| [ADR-0005](adr/0005-kernel-shell-owns-storage.md) | the shell owns the VFS and the accounts |
| [ADR-0006](adr/0006-syscall-abi.md) | `SYSCALL`, fifteen calls, `-1` errors |
| [ADR-0007](adr/0007-fixed-table-store.md) | fixed tables instead of a journaled filesystem |
| [ADR-0008](adr/0008-one-thread-per-process.md) | one thread per process, sixteen slots |
| [ADR-0009](adr/0009-branch-and-merge-policy.md) | `main` only, squash merges, the owner merges |
| [ADR-0010](adr/0010-fault-policy.md) | kernel faults halt, ring-3 faults kill the process |
| [ADR-0011](adr/0011-profiles-as-policy.md) | profiles as one policy object |

## Hardware

| Page | Covers |
| --- | --- |
| [Support matrix](hardware/support-matrix.md) | one row per device class with `works`, `partial`, `untested` or `missing` |

## Guides

| Guide | Covers |
| --- | --- |
| [Build](guides/build.md) | toolchain, targets, artifacts, generated files, troubleshooting |
| [Boot](guides/boot.md) | QEMU with a directory or a disk image, a USB stick, the installer |
| [Test](guides/test.md) | `smoke`, the full suite, the extra suites, the CI gates |
| [Debug](guides/debug.md) | serial log, GDB with QEMU, reading a fault |
| [Contribute](guides/contribute.md) | branches, commit style, the check chain, what merges |
| [Release](guides/release.md) | version, image, checksum, tagging |

## Performance

| Page | Covers |
| --- | --- |
| [Baseline](performance/baseline.md) | how a measurement is taken, what numbers exist, a table of recorded values |

## Release signing

Release artifacts use the Ed25519 minisign key `528903C2D3F6CC92`.

| Page | Covers |
| --- | --- |
| [SIGNING.md](SIGNING.md) | the project key, how an ISO release is built, signed and verified, and what a signature does not prove |
| [keys/README.md](keys/README.md) | key policy, private-key rules and key rotation |

## Design

| Page | Covers |
| --- | --- |
| [Desktop glass and tiling specification](design/desktop-glass-spec.md) | the interface brief for the desktop, browser, login, shell and ORBITAL; partly implemented. |
| [Visual direction](design/visual-direction.md) | historical interface brief, superseded for desktop targets. |

## Older pages in this directory

These pages are outside the set above. They are kept because they hold run
logs, audit notes and release text that is not repeated elsewhere. Where they
disagree with the code, the chapters above are the correction.

| Page | What it still holds |
| --- | --- |
| [HARDWARE.md](HARDWARE.md) | the bring-up log: what ran in QEMU, what never ran |
| [UEFI_BOOT.md](UEFI_BOOT.md) | the loader narrative and one captured boot log |
| [COMMUNITY.md](COMMUNITY.md) | who merges, how to propose a change |
| [RELEASENOTES_v0.1.0.md](RELEASENOTES_v0.1.0.md) | the 0.1.0 release text |
| [AUDIT.md](AUDIT.md) | the read-only project audit, with its `IMPLEMENTED` / `BUILT` / `TESTED IN QEMU` labels |
| [FAULTS.md](FAULTS.md) | what the kernel guarantees on a fault: five stacks per CPU, report and halt |
| [STORAGE_FIX.md](STORAGE_FIX.md) | the AHCI PRDT length defect: root cause, fix and the tests that guard it |
| [wiki/Building.md](wiki/Building.md) | a second build walkthrough |
| [wiki/Booting-on-real-hardware.md](wiki/Booting-on-real-hardware.md) | the installer and USB route |
| [wiki/ush-Shell.md](wiki/ush-Shell.md) | the ring-3 shell commands |
| [wiki/Roadmap.md](wiki/Roadmap.md) | milestones |

## Wiki

The wiki pages under `wiki/` are a shorter tour of the same tree: [Home](wiki/Home.md), [Build and Run](wiki/Build-and-Run.md), [Boot](wiki/Boot.md), [Architecture](wiki/Architecture.md), [Kernel](wiki/Kernel.md), [Files](wiki/Files.md), [Shell](wiki/Shell.md), [Users and Login](wiki/Users-and-Login.md), [Packages](wiki/Packages.md), [Drivers](wiki/Drivers.md), [Graphics](wiki/Graphics.md), [Network](wiki/Network.md), [Testing](wiki/Testing.md), [AngelFS](wiki/AngelFS.md) and [FAQ](wiki/FAQ.md).

## How these pages are written

| Rule | Why |
| --- | --- |
| `kernel/src/main.rs:536` style for every reference | a reader can open the line and check the claim |
| no claim without code behind it | this is a kernel, not a product page |
| tables and short paragraphs | a paragraph that hides three facts is worse than a table |
| `Limits` last on every page | the open ends are the useful part |
| `See also` last on every page | relative links only, checked by `scripts/check-docs.py` |

The documentation gate is `python3 scripts/check-docs.py`: it resolves every
relative link in `README.md` and `docs/**/*.md` and requires a `CHANGELOG.md`
section for the crate version.

## Limits

- No page here was checked by a build. Every statement comes from reading the
  tree; the documentation does not type-check it.
- Line numbers are a snapshot. Code added after `e091c09` moved some of them,
  and a reference that no longer lands on the right line is a bug in the page.
- Nothing here is validated on physical hardware. The hardware matrix says so on
  every positive row.
- Where the code has no comment for a decision, the ADR marks the context as
  inferred.
- These pages are English only, like the code (`CONTRIBUTING.md`).

## See also

- [Repository README](../README.md) — the front page and the feature list.
- [CHANGELOG](../CHANGELOG.md) — what changed in each version.
- [Contributing](../CONTRIBUTING.md) — how a change reaches `main`.
