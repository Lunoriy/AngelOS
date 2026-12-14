# Roadmap

A milestone counts as done only when its acceptance criteria are met and a run
behind it exists. For most milestones that run is QEMU with OVMF, and the table
says so. This page is the summary; the architecture chapters carry the detail.

| Milestone | Subject | State |
| --- | --- | --- |
| M0 | UEFI boot, shell, test setup | done for QEMU/OVMF |
| M1 | Paging, heap, ACPI, APIC, loader split | mostly done; hardware boot baseline open |
| M2 | SMP, preemptive scheduler, IPIs | accepted for QEMU/OVMF |
| M3 | Ring 3, address spaces, syscalls, ELF loader | accepted for QEMU/OVMF |
| M3.5 | Kernel performance work | started |
| M4 | Storage and filesystem | partial |
| M5 | User environment | partial (M5.1) |
| M6 | Network | first slice, QEMU only |
| M7 | Graphics and terminal | code and host tests, not wired at boot |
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

## M6 - first slice, QEMU only

`kernel/src/net/` brings up an Intel e1000 and speaks Ethernet, ARP, IPv4, ICMP
echo, UDP and DNS. `scripts/test-net.sh` boots twice and `docs/NETWORK.md`
records the result: three ICMP replies through QEMU's user-mode network, and a
66-check parser suite with no failures.

Open: sockets and TCP, DHCP (on `feat/dhcp`), IPv6, routing, and a run on
physical hardware.

## M7 - graphics code, not on screen

GOP banner, framebuffer boot and shell console, bitmap font, PS/2 polling input.

A compositor is implemented in `kernel/src/gfx/` and a terminal widget in
`kernel/src/terminal/`, both with host tests. Nothing starts them at boot and
`gfx` is not a shell command, so the console is still the only thing on screen.
Open: wiring both at boot, USB HID on real hardware, modesetting, any GPU driver.

## M8 - not started

Performance suite, hardware compatibility matrix, long-run benchmarks.
Measurements exist only as individual commands such as `bench` and `sysbench`.

## Ongoing work

Documentation, tests, and the rule that no subsystem ships without evidence.
ADRs in `docs/adr/` record decisions that were not obvious.
