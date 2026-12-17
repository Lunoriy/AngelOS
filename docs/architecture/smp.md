# SMP

Read from commit `3c50100`; the SMP modules were then split into testable
parts (`madt.rs`, `smp_abi.rs`, `runqueue.rs`).

`kernel/src/smp.rs` owns the CPU table, the AP bring-up sequence and the
per-CPU block. `kernel/src/madt.rs` parses the MADT enabled-CPU list,
`kernel/src/smp_abi.rs` validates the committed `ap_tramp.bin` layout before
bring-up, `kernel/src/apic.rs` sends the IPIs and `kernel/src/ap_tramp.S` is the
16-bit entry stub. Online APs run the same per-CPU scheduler, LAPIC timer and
ring-3 dispatch path as the BSP.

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
| `proc_runs` | — | ring-3 process dispatches on this CPU, shown by `cpus` |
| `active_root` | — | user CR3 currently loaded on this CPU for targeted TLB shootdown |

The IDT gates are shared read-only; each CPU has its own GDT, TSS and IST
stacks so exceptions and ring-3 entry land on that CPU's stacks.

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
`(0, 0)` instead of waiting. It disables interrupts, bumps `TLB_SEQ`, clears the
ack slot of every online AP, sends the IPI, flushes the local TLB, and waits up
to 100 ms for each ack. Missing acks are counted, not turned into an error.

`tlb_shootdown_root(root)` is the page-table-change path: `map_user_page` and
`unmap_user_page` call it after changing a leaf. It targets only online APs
whose `active_root` equals `root`; `switch_user_root` records the current root
on every context switch. Current user threads (including `clone` siblings) are
pinned to one CPU, so a page-table change normally finds no remote CPU with the
root and returns without an IPI. The broadcast path is exercised by `smp ipi`.
Coverage limit: if user threads are later allowed to share an address space
across CPUs, this synchronous single-flight shootdown is not a complete TLB
protocol; a queued/non-blocking protocol is needed to avoid waiting under
locks.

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

## `cpus` command and proof

The shell `cpus` command prints every BSP/online AP with its APIC ID, role
(`boot` or `app`), ring-3 process dispatch count from `PerCpu.proc_runs` and
context switches. `kernel/src/sched.rs` increments `proc_runs` whenever
`switch_to` dispatches a user thread on that CPU.

`scripts/test-smp.sh` boots QEMU with `-smp 4` (4 CPUs online, `smp test`,
`user parallel` on all 4 CPUs, `cpus` counts nonzero on CPUs 0..3, `sched test`,
`sched steal`, screendump, ACPI S5 poweroff) and with `-smp 1` (single-CPU
fallback, `cpus`, `sched test`, reboot). Saved evidence:

- [smp-4cpu-serial.log](../images/smp-4cpu-serial.log)
- [smp-1cpu-serial.log](../images/smp-1cpu-serial.log)
- [smp-4cpu.png](../images/latest/smp-4cpu.png)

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
- An AP whose CPUID APIC ID is not a started MADT slot parks itself; it never
  falls back to slot 0.

## Limits

- 64 CPUs, xAPIC only. APIC IDs above 255 are refused; x2APIC is not enabled.
- Each AP runs a background kernel worker plus the same scheduler as the BSP;
  there is no CPU hotplug and no periodic load balancer.
- A failed AP is never retried. It stays `STATE_FAILED` and the boot continues.
- APs share the BSP's kernel page tables; per-process user roots are separate.
- `tlb_shootdown` / `tlb_shootdown_root` give up after 100 ms and report the
  shortfall; concurrent callers silently get `(0, 0)`. User address spaces are
  currently CPU-affine, so the targeted path is a safety net, not a full shared
  address-space protocol.
- `current_index()` costs one MSR read and up to 64 comparisons on every tick.
- The proof ran QEMU/OVMF with 1 and 4 vCPUs for tens of seconds. Physical
  multi-core machines, x2APIC-only systems and hotplug are untested.

## See also

- [Scheduler](scheduler.md) — run queues, stealing and the tick.
- [Interrupts](interrupts.md) — the IDT and the vector table.
- [Boot](boot.md) — the handoff that leaves firmware MSRs and page tables behind.
- [Security](security.md) — SMEP/SMAP enabling per CPU.
- [Hardware support matrix](../hardware/support-matrix.md) — SMP status.
- [Documentation index](../README.md)
