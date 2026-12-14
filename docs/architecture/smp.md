# SMP

Read from commit `e091c09`. Line numbers refer to that tree.

`kernel/src/smp.rs` owns the CPU table, the AP bring-up sequence and the
per-CPU block. `kernel/src/apic.rs` sends the IPIs and `kernel/src/ap_tramp.S`
is the 16-bit entry stub. The module comment at `kernel/src/smp.rs:1` states the
scope: APs run their own scheduler and worker, not an arbitrary set of threads
handed to them by the BSP.

## CPU discovery

`ACPI` builds the CPU list from the MADT. The array is fixed at 64 entries
(`kernel/src/acpi.rs:27`, `kernel/src/acpi.rs:104`); a larger MADT sets an
overflow flag (`kernel/src/acpi.rs:563`) and `smp::init` refuses to start
(`kernel/src/smp.rs:317`). The BSP APIC ID comes from CPUID leaf 1
(`kernel/src/acpi.rs:245`).

Each slot has one of six states (`kernel/src/smp.rs:25`):

| State | Value | Set when |
| --- | --- | --- |
| `STATE_ABSENT` | 0 | slot never filled |
| `STATE_DISCOVERED` | 1 | MADT listed it, not started |
| `STATE_STARTING` | 2 | stack allocated, INIT/SIPI in flight |
| `STATE_ONLINE` | 3 | the AP ran `angel_ap_entry` (never from firmware data alone) |
| `STATE_FAILED` | 4 | no stack, INIT/SIPI rejected, or timeout |
| `STATE_BSP` | 5 | matches the CPUID bootstrap APIC ID |

`smp::init` (`kernel/src/smp.rs:304`) fills the slots, moves the BSP's GDT/TSS/IST
to its real slot when the firmware lists the BSP at a non-zero index
(`kernel/src/smp.rs:341`), sets the GS base, and starts one AP at a time.

## AP bring-up

| Step | Code | Behaviour |
| --- | --- | --- |
| Copy the trampoline to 0x8000 | `prepare_trampoline` (`kernel/src/smp.rs:216`) | fails if the page was not reserved at boot or the blob exceeds 4 KiB |
| Patch the page | `program_trampoline` (`kernel/src/smp.rs:235`) | PML4 at +0x10, entry at +0x18, stack top at +0x20, GDT limit/base at +0x60 |
| Refuse unusable pointers | `kernel/src/smp.rs:245` | PML4 or GDT base above 4 GiB would be truncated by the 32-bit stage |
| Make the page RX | `kernel/src/smp.rs:235` | writable only while patching; APs start one at a time |
| INIT | `apic::send_init` (`kernel/src/apic.rs:759`) | rejected if the ICR is not accepted |
| Wait 10 ms | `kernel/src/smp.rs:275` | |
| SIPI, vector 0x08 | `apic::send_sipi` (`kernel/src/apic.rs:764`) | |
| Wait 200 µs, SIPI again | `kernel/src/smp.rs:279` | the documented two-SIPI sequence |
| Wait for `STATE_ONLINE` | `kernel/src/smp.rs:286` | 200 ms timeout, then `STATE_FAILED` |

APIC IDs above 255 are refused before any IPI, because xAPIC cannot address them
(`kernel/src/smp.rs:266`).

The stub (`kernel/src/ap_tramp.S`) is entered in 16-bit mode with `CS = 0x8000`,
does a far jump to make its linked addresses real, loads a local GDT, turns on
PAE, loads the BSP PML4 into CR3, sets LME and NXE in EFER, sets PG/PE/MP/WP in
CR0, then reloads the BSP's own GDT before entering long mode. It ends with
`movq stack, %rsp; callq *entry`. The patch offsets are listed at
`kernel/src/ap_tramp.S:7`.

`angel_ap_entry` (`kernel/src/smp.rs:720`) then:

1. reads its APIC ID from CPUID and maps it to a slot,
2. installs its own GDT, TSS and five IST stacks with `arch::install_cpu`,
3. writes its per-CPU base into `IA32_GS_BASE`,
4. enables SMEP/SMAP for this CPU,
5. enables its LAPIC (`apic::enable_ap`, `kernel/src/apic.rs:727`),
6. stores `STATE_ONLINE` and increments `ONLINE_APS`,
7. enters `sched::ap_main` (`kernel/src/sched.rs:1094`).

An AP is online only after step 6. Firmware enumeration alone never sets it.

APs run on the BSP's page tables. The trampoline loads one PML4 and the
scheduler switches CR3 per ring-3 thread; there is no per-CPU kernel page table.

## Per-CPU data

`PerCpu` (`kernel/src/smp.rs:36`) is a `#[repr(C)]` struct in a static array of
64 (`kernel/src/smp.rs:69`), addressed through `IA32_GS_BASE`
(`MSR 0xC000_0101`, `kernel/src/smp.rs:88`).

| Field | Offset | Used by |
| --- | --- | --- |
| `syscall_rsp` | `gs:0` | SYSCALL entry stub loads it as the kernel stack |
| `syscall_user_rsp` | `gs:8` | SYSCALL stub saves the user RSP |
| `apic_id` | — |  |
| `state` | — | the six states above |
| `work` | — | AP progress counter for `smp test` |
| `stack_top` | — | AP stack for the trampoline |
| `current` | — | the running `Thread` pointer |
| `idle` | — | this CPU's idle thread |
| `sched_ready` | — | false until `start_shell`/`ap_main` finished setup |
| `switches` | — | context switches on this CPU, read by `sched bench` |

`current()` (`kernel/src/smp.rs:124`) reads the MSR on every call and falls back
to slot 0 while the base is zero. `current_index()` (`kernel/src/smp.rs:134`)
reads the same MSR and linearly compares it against all 64 slots.

The kernel clears the firmware's GS base early with `reset_gs_base`
(`kernel/src/main.rs:135`), because firmware MSRs survive the handoff and a
stale base would make `current()` dereference firmware memory.

## IPIs

| Vector | Name | Sender | Handler |
| --- | --- | --- | --- |
| 0x41 | `RESCHED_VECTOR` (`kernel/src/interrupts.rs:19`) | `smp::request_reschedule` (`kernel/src/smp.rs:413`) | `handle_resched_ipi` (`kernel/src/smp.rs:427`) sets a pending flag; the tick reads it with `take_resched` (`kernel/src/smp.rs:422`) and zeroes the quantum |
| 0x42 | `TLB_VECTOR` (`kernel/src/interrupts.rs:20`) | `smp::tlb_shootdown` (`kernel/src/smp.rs:467`) | `angel_tlb_ipi` (`kernel/src/interrupts.rs:527`) flushes the local TLB, then `handle_tlb_ipi` (`kernel/src/smp.rs:438`) stores the sequence number as an ack |
| 0x43 | `WAKE_VECTOR` (`kernel/src/interrupts.rs:21`) | `smp::wake` (`kernel/src/smp.rs:417`) | `handle_wake_ipi` (`kernel/src/smp.rs:433`) counts the wake; it does not move a thread |

Gates are installed once in `install_idt` (`kernel/src/interrupts.rs:791`). The
send path (`send_ipi`, `kernel/src/smp.rs:405`) only accepts a slot that is
`STATE_ONLINE`, so the BSP cannot IPI itself and a failed AP is never a target.
`enqueue` sends a reschedule IPI when it pushes work onto another CPU, so an
idle AP does not wait for its next timer (`kernel/src/sched.rs:579`).

`tlb_shootdown` is single-flight: a second caller while `TLB_BUSY` is set gets
`(0, 0)` instead of waiting (`kernel/src/smp.rs:468`). It disables interrupts,
bumps `TLB_SEQ`, clears the ack slot of every online AP, sends the IPI, flushes
the local TLB, and waits up to 100 ms for each ack. Missing acks are counted,
not turned into an error.

`smp ipi` and `smp test` measure the three paths (`ipi_test`,
`kernel/src/smp.rs:517`). The counters are advanced by the handlers, so a
missing IDT gate or a wrong vector shows up as a failed assertion. The BSP is
not a target; the report is about APs only.

## Locking

`kernel/src/sync.rs` is the only lock. `SpinLock<T>` is a test-and-test-and-set
`AtomicBool` with acquire/release ordering and a guard that releases on drop
(`kernel/src/sync.rs:14`). It does not disable interrupts. Callers that can be
interrupted around the data take `interrupts::irq_save` first
(`kernel/src/interrupts.rs:1004`); the file comment gives the order
`HEAP_LOCK -> FRAME_LOCK` (`kernel/src/sync.rs:3`).

| Structure | Lock | Interrupts off? |
| --- | --- | --- |
| run queue of one CPU | `QUEUES[i]` (`kernel/src/sched.rs:333`) | yes in `enqueue` (`kernel/src/sched.rs:572`) |
| sleep list | `SLEEPERS` (`kernel/src/sched.rs:473`) | yes in `sleep_ms` |
| zombie list | `ZOMBIES` (`kernel/src/sched.rs:335`) | no, but only taken with interrupts already off or from idle |
| heap, frame allocator | their own locks | allocator guard |

The scheduler never holds two queue locks at once: `pop_best` peeks a priority,
drops the guard, then takes the victim's lock to pop
(`kernel/src/sched.rs:584`). This avoids a lock chain between CPUs at the cost
of a second pass when the queue changed in between.

## Startup order

| Order | Step | Where |
| --- | --- | --- |
| 1 | clear the firmware GS base | `kernel/src/main.rs:135` |
| 2 | ACPI, APIC and IOAPIC setup | `kernel/src/main.rs:568` |
| 3 | `smp::init` and the parallel check | `kernel/src/main.rs:595` |
| 4 | VFS, store, users, first ring-3 process | `kernel/src/main.rs:661` |
| 5 | BSP scheduler takes over | `kernel/src/main.rs:698` |

An AP reaches its own scheduler entry inside `smp::init`, before the BSP has one.
That is why `parallel_test` (`kernel/src/smp.rs:620`) waits for each AP's
`sched_ready` before it samples `work`.

## With one CPU

`-smp 1` is a valid configuration and is tested:

| Command | Result | Why |
| --- | --- | --- |
| `sched test` | PASS | one worker on the BSP meets `cpus == spawned` (`kernel/src/sched.rs:1392`) |
| `sched steal` | FAIL | `steal_passed` requires more than one CPU (`kernel/src/sched.rs:1308`) |
| `smp test` | FAIL | `parallel_test` returns zero APs (`kernel/src/smp.rs:629`), `ipi_test` has no target (`kernel/src/smp.rs:455`) |
| `user smp` | FAIL | no online AP to run on (`kernel/src/shell.rs:773`) |

These failures are the assertion working, not a broken boot.

## Invariants

- A slot is `STATE_ONLINE` only after its Rust entry ran.
- The trampoline page is RX while an AP executes it.
- An AP has its own GDT, TSS and IST stacks before interrupts are enabled.
- Every per-CPU pointer points into the static `PER_CPU` array; GS is never set
  to anything else.
- IPIs go only to `STATE_ONLINE` slots.
- No lock is held across an IPI wait except the caller's interrupt mask.

## Limits

- 64 CPUs, xAPIC only. APIC IDs above 255 are refused
  (`kernel/src/smp.rs:266`); x2APIC is not enabled.
- APs run one fixed worker and the idle loop. There is no per-AP thread pool and
  no CPU hotplug.
- A failed AP is never retried. It stays `STATE_FAILED` and the boot continues.
- APs share the BSP's kernel page tables.
- `tlb_shootdown` gives up after 100 ms and reports the shortfall; concurrent
  callers silently get `(0, 0)`.
- `current_index()` costs one MSR read and up to 64 comparisons on every tick.
- `set_gs_base_for_ap` (`kernel/src/smp.rs:169`) is unused; `angel_ap_entry`
  writes the MSR directly.
- Every measurement came from QEMU/OVMF with 2 to 4 vCPUs. No physical
  multi-socket machine was tested and no run exceeded about 25 seconds.

## See also

- [Scheduler](scheduler.md) — run queues, stealing and the tick.
- [Interrupts](interrupts.md) — the IDT and the vector table.
- [Boot](boot.md) — the handoff that leaves firmware MSRs and page tables behind.
- [Security](security.md) — SMEP/SMAP enabling per CPU.
- [Hardware support matrix](../hardware/support-matrix.md) — SMP status.
- [Documentation index](../README.md)
