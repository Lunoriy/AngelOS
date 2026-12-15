# Kernel

The kernel is `no_std` Rust. It owns the page tables, GDT, TSS, IDT, scheduler, syscalls, drivers and the VFS. There are no external crates; the few shared libraries are local crates under `libs/` (`angel-bootinfo`, `angelfs`, `angeldns`, `angeldhcp`, `files-view`). The kernel lives in `kernel/src/`.

## Interrupts and time

The kernel installs its own IDT with 256 gates. Exceptions 0..31 have dedicated entries, with separate IST stacks for the ones that need them (NMI, double fault, machine check and others). The legacy 8259 PIC is remapped during early boot and the 8254 PIT provides the first timer. Later LAPIC timers are calibrated against the TSC. IOAPIC routing reserves a 159-vector window starting at `0x60` for device interrupts, with allocation, free and reuse tracked in `kernel/src/irq.rs`.

The timer tick is driven by the LAPIC. Profiles switch between tick rates in the 100 to 1000 Hz range; `ANGEL ULTRA LOW LATENCY` is 1000 Hz. The kernel also uses the TSC for deadlines and boot timing. MSI and MSI-X are not enabled, even when PCI records the capability. The HPET is a diagnostic timebase only. SMP bring-up uses an INIT-SIPI-SIPI trampoline, per-CPU state and IPIs for reschedule, wake and TLB shootdown. The CPU table holds at most 64 CPUs.

## Scheduler

`sched.rs` runs kernel threads and ring-3 threads on per-CPU queues. A thread is a kernel stack plus a saved interrupt frame; switching stacks swaps the frame in and out for real. Each kernel stack is 64 KiB. A queue holds up to 32 threads, a quantum is 2 timer ticks, and there are four priority levels (0..3). Work stealing moves kernel threads between CPUs; user threads stay on the CPU they were placed on. Sleepers are kept in a 32-entry table and zombies in another 32-entry table.

There is no kernel mutex with wait queues, no load balancer, and no migration of running user threads. The scheduler's own self-tests (`sched test`, `sched steal`, `sched bench`) run from the shell; the steal test is why the SMP balancing branch is currently out of `main`.

## Processes

The process table has 16 slots, so a PID is the slot index plus one. Each process has a parent, a state, a UID/GID, a name of up to 16 bytes and its own PML4 address space. A ring-3 process gets user memory starting at `0x80_0000_0000`. Its stack top is `0x80_1000_0000`, 15 pages plus a guard page. There is one thread per process. `mmap` is a simple bump cursor over the process's user range, `munmap` is not implemented, and page permissions follow W^X: no page is both writable and executable.

A notable limit: there is no `fork`, no `exec`, no `kill` and no shared memory between processes. Processes are created from the 27 embedded images, run, and exit with a status that `wait` returns. `init` is started as PID 1 as a service supervisor; its restart policy and the `ps` output are part of the boot self-test. A ring-3 fault kills only that process. A kernel fault prints a report and halts.

## Syscalls

The syscall boundary uses `SYSCALL`/`SYSRETQ`. The number is in `RAX`, arguments in `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`. The kernel clears TF, IF, DF and AC on entry through `FMASK`, validates user pointers against the process's address space, and caps copies at 1 MiB. Errors are returned as `-1` (`u64::MAX`), not as a negative errno.

There are 15 calls:

| Number | Name | Number | Name |
| --- | --- | --- | --- |
| 0 | `write` | 8 | `spawn` |
| 1 | `read` | 9 | `wait` |
| 2 | `exit` | 10 | `close` |
| 3 | `getpid` | 11 | `spawn_args` |
| 4 | `yield` | 12 | `getuid` |
| 5 | `sleep` | 13 | `getgid` |
| 6 | `mmap` | 14 | `proc_list` |
| 7 | `munmap` |  |  |

`read` and `write` work on file descriptors opened by the kernel side of the user runtime; there is no general open/create syscall and no socket syscall. The full ABI is in [System calls](../architecture/syscalls.md).

## How a ring-3 program starts

`scripts/build-user.sh` compiles the freestanding programs, including the C runtime and `ush`, into ELF64 files under `build/user/`. They are linked at `0x80_0000_0000` and embedded into the kernel image, so the set is fixed at build time. The source tree has the user programs under `user/`.

When the shell runs `user run <name>` or `ush`, the kernel:

1. Looks up the embedded image by name.
2. Validates the ELF with `kernel/src/elf.rs`: 64-bit x86-64 `ET_EXEC`, `PT_LOAD` segments only, no segment writable and executable at once, mappings inside the user range.
3. Creates a fresh PML4 through `process::create_user_root` and maps the image plus the user stack with its guard page.
4. Builds the initial stack with `argc`, `argv` and `envp`.
5. Allocates a process slot, copies the name, and submits it to `sched::spawn_user_affinity` for a CPU.
6. Enters ring 3 with an `IRETQ` frame using user code selector `0x33` and data selector `0x2B`.

The user code returns to the kernel only through `syscall`. When it exits, its pages and slot are freed and the parent or the shell sees the status. There is no dynamic loader, no shared libraries, no ELF interpreter and no demand paging: every page is mapped before the process runs.

## Limits

- 16 processes, one thread per process, no `fork`/`exec`/`kill`.
- `mmap` only allocates; `munmap` does not release pages back.
- Kernel faults halt; ring-3 faults kill the process.
- SMP has been observed in QEMU only; no physical multi-core machine has run it.
- No kernel mutex wait queues, no load balancing of user threads, no MSI/MSI-X.
