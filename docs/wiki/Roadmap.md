# Roadmap

A milestone counts as done only when its acceptance criteria are met and the
evidence is written down in `docs/STATUS.md`. For most milestones the evidence
is QEMU/OVMF, and that is named as such.

This is the summary. `docs/ROADMAP.md` has the criteria, the deliverables and
what is still open for each milestone.

| Milestone | Subject | State |
| --- | --- | --- |
| M0 | UEFI boot, shell, test setup | done for QEMU/OVMF |
| M1 | Paging, heap, ACPI, APIC, loader split | mostly done; hardware boot baseline open |
| M2 | SMP, preemptive scheduler, IPIs | accepted for QEMU/OVMF |
| M3 | Ring 3, address spaces, syscalls, ELF loader | accepted for QEMU/OVMF |
| M3.5 | Kernel performance work | started |
| M4 | Storage and filesystem | partial |
| M5 | User environment | partial (M5.1) |
| M6 | Network | not started |
| M7 | Graphics and terminal | partial precursor |
| M8 | Performance, hardware matrix, benchmarks | not started |

## M0 - done

Own kernel boots through UEFI, takes the machine over, reaches a shell. Own GDT,
IDT and TSS, PIC and PIT bootstrap, TSC calibration, the shell, the benchmark
command, the build and test scripts. A raw GPT image boots through an OVMF block
device. Physical hardware is unverified.

## M1 - mostly done

Buddy allocator, 4-level paging with NX and W^X, slab heap behind `GlobalAlloc`,
ACPI discovery, LAPIC and IOAPIC with a calibrated LAPIC timer and PIT fallback,
and the loader/kernel split with `BootInfo` v2.

Open: a reproducible boot-time baseline on hardware, MSI/MSI-X, interrupt
routing behind PCI bridges, tickless idle.

## M2 - accepted

AP bring-up, kernel threads, context switch, per-CPU run queues, preemption,
IPIs for reschedule, wake and TLB, spinlocks. Verified on QEMU/OVMF with 2 and 4
vCPUs.

Limits: user-thread migration between CPUs is not implemented; work stealing
exists for kernel pool threads.

## M3 - accepted

Ring 3, private address spaces per process, the ELF64 loader, 15 syscalls, user
runtime in C, C++17 and `no_std` Rust, a native Python subset, and the security
tests for pointer validation, W^X and ring separation.

Limits: no ASLR, one thread per process, no signature check.

## M4 - partial

Done and tested in QEMU/OVMF: GPT parser, AHCI and NVMe 512-byte read, write and
flush, DMA pool, write-through cache, backup superblock recovery, the persistent
`ANGELDIR`, `ANGELFIL` and `ANGELUSR` stores, and the UEFI installer with the
readback check.

Open: AngelFS itself, process-wide file descriptors, mount and unmount,
transactional crash consistency, user-space file I/O. The current store has fixed
sizes; see [AngelFS](AngelFS).

## M5 - partial

M5.1 is in: `init` at PID 1 supervises a test service through failure, restart
and clean exit, `ps` uses syscall 14, and blocking `SLEEP` keeps the shell
responsive.

Open: user-space coreutils, pipes, redirection, scripting, a persistent root
filesystem. M5 is blocked by M4.

## M6 - not started

No network driver, no stack, no protocol code. `docs/NETWORK_ARCHITECTURE.md` is
a design note only.

## M7 - partial precursor

GOP banner, framebuffer boot and shell console, bitmap font, PS/2 polling input.
Open: compositor, USB HID, modesetting, any GPU driver.

## M8 - not started

Performance suite, hardware compatibility matrix, long-run benchmarks.
Measurements exist only as individual commands such as `bench` and `sysbench`.

## Ongoing work

Documentation, tests, and the rule that no subsystem ships without evidence.
ADRs in `docs/adr/` record decisions that were not obvious.
