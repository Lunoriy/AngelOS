# Interrupts

Read from commit `e091c09`. Line numbers refer to that tree.

The kernel installs its own IDT over the firmware's, takes the 8259 PIC out of
the vector range it uses, moves the clock to the LAPIC timer when the timer
proves that it delivers, and routes PCI INTx lines through the IOAPIC with a
vector taken from a 159-entry window. Exceptions do not resume: a kernel fault
reports the frame and halts. A ring-3 fault ends one process.

## The IDT

`kernel/src/interrupts.rs:48` defines the gate as a packed 16-byte record. Every
gate is built with `type_attr = 0x8E` (`kernel/src/interrupts.rs:74`): present,
DPL0, 64-bit interrupt gate. The DPL means no ring-3 `int n` instruction reaches
any gate; user code enters the kernel only through `SYSCALL`.

The table is a static array of 256 entries (`kernel/src/interrupts.rs:88`).
`install_idt` fills exceptions, both timer gates, the two routing test gates, the
three IPI gates and the spurious gate (`kernel/src/interrupts.rs:758`).
`load_idt` loads it with limit 4095 (`kernel/src/interrupts.rs:871`). Entries
that are never written stay `EMPTY`, so a stray vector raises #GP, which is
fatal by policy.

### Vector map

| Vector | Constant | Gate | IST |
| --- | --- | --- | --- |
| `0x00`-`0x1F` | CPU exceptions | `angel_exc_0`..`angel_exc_31` | 1, 2, 3, 4 or 5, see below |
| `0x20` | `TIMER_VECTOR` | `angel_timer_stub`, later `angel_pit_sched_stub` | 0 |
| `0x40` | `apic::TIMER_VECTOR` | `angel_lapic_measure_stub`, later `angel_lapic_timer_stub` | 0 |
| `0x41` | `RESCHED_VECTOR` | `angel_resched_stub` | 0 |
| `0x42` | `TLB_VECTOR` | `angel_tlb_stub` | 0 |
| `0x43` | `WAKE_VECTOR` | `angel_wake_stub` | 0 |
| `0x50` | `IOAPIC_VECTOR` | `angel_ioapic_irq_stub` | 0 |
| `0x51` | `ONESHOT_VECTOR` | `angel_oneshot_stub` | 0 |
| `0x60`-`0xFE` | device window, 159 vectors | `angel_irq_0`..`angel_irq_158` | 0 |
| `0xFF` | spurious APIC | `angel_spurious_stub` | 0 |

199 gates in total. Constants: `kernel/src/interrupts.rs:18` (0x20, 0x41-0x43,
0x50, 0x51), `kernel/src/apic.rs:29` (0x40), `kernel/src/irq.rs:24` (0x60,
count 159, end 0xFE), `kernel/src/apic.rs:50` (spurious 0xFF).

The system call is not a vector. `syscall::install` sets `EFER.SCE`, `STAR`,
`LSTAR` and `FMASK` (`kernel/src/syscall.rs:170`); `FMASK` clears TF, IF, DF and
AC on entry (`kernel/src/syscall.rs:178`). There is no `0x80` gate.

## Exception entry

Each vector has its own stub so that the vector number is on the stack and not
read from a global. Vectors that push an error code on their own are listed in
`ERROR_CODE_VECTORS` = `[8, 10, 11, 12, 13, 14, 17, 21, 29, 30]`
(`kernel/src/interrupts.rs:31`); those stubs only push the vector. Every other
stub pushes a zero error code first, so all 32 entry paths produce one frame:

```
[rsp +  0] vector
[rsp +  8] error code
[rsp + 16] RIP
[rsp + 24] CS
[rsp + 32] RFLAGS
[rsp + 40] RSP
[rsp + 48] SS
```

The comment above the stubs states this layout (`kernel/src/interrupts.rs:92`).
`angel_exc_common` then pushes all 15 general registers, passes `rsp + 120` as
the frame pointer and calls `angel_exception` (`kernel/src/interrupts.rs:168`).
The call is 16-byte aligned.

`angel_exception` never returns. It reads the six frame words plus CR2 when the
vector is 14 (`kernel/src/interrupts.rs:661`), stores the interrupted RSP in a
per-CPU slot (`kernel/src/interrupts.rs:673`), and prints:

| Printed | Source |
| --- | --- |
| `exception N (name) error=0x..` | vector and error word |
| `cpu=.. vector=.. error=.. ist=..` | `smp::current_index()`, `arch::ist_for_vector` |
| `rip=.. rsp=.. cs=.. rflags=..` | frame words 2 to 5 |
| `cr2=.. (page fault linear address)` | only for vector 14 |
| `stack=.. frame=.. (cpu N ISTm stack)` | TSS IST top for that vector |
| `fatal: stage 2 has no fault recovery - halting` | fixed text |

The 15 saved general registers stay on the IST stack and are **not** printed.
The dump gives RIP, RSP, RFLAGS, CS and, for a page fault, CR2. Reading the rest
needs the frame address from the last line.

After the dump the CPU is stopped with `cli; hlt` in a loop
(`kernel/src/interrupts.rs:192`, `kernel/src/interrupts.rs:1031`).

### Ring 3

If `CS & 3 == 3` the frame belongs to a process, not to the kernel. The handler
calls `user::handle_user_fault` (`kernel/src/interrupts.rs:678`) before it
prints anything. That function logs the vector, error, RIP, CR2 and pid and ends
the process through `sched::exit_code(-1)` (`kernel/src/user.rs:410`), which
switches the CPU to its idle thread (`kernel/src/sched.rs:910`). The kernel
stays alive.

### Panic and double fault

The panic handler does not use the exception path. It writes `[kernel] panic`
and the `PanicInfo` text to the serial line only, then calls
`interrupts::halt` (`kernel/src/main.rs:106`). It does not dump registers, does
not print to the framebuffer and does not stop the other CPUs.

A double fault is vector 8, runs on IST1 (`kernel/src/arch.rs:136`) and takes
the same common path: it is reported as `exception 8 (double fault)` and halts.
There is no separate double-fault handler and no stack-overflow detection.

## Stacks

Every CPU gets its own set in `arch::install_cpu` (`kernel/src/arch.rs:153`).
Sizes are constants in `kernel/src/arch.rs:43`.

| Stack | Size | Used by |
| --- | --- | --- |
| kernel stack | 32 KiB | `RSP0` for a ring-3 to ring-0 transition |
| IST1 | 16 KiB | vector 8, double fault |
| IST2 | 4 KiB | vector 2, NMI |
| IST3 | 4 KiB | vector 18, machine check |
| IST4 | 16 KiB | vector 14, page fault |
| IST5 | 16 KiB | all other exception vectors |

`ist_for_vector` is the single mapping (`kernel/src/arch.rs:136`): 8 to IST1, 2
to IST2, 18 to IST3, 14 to IST4, everything else to IST5. The gate field is
masked to three bits when the gate is built (`kernel/src/interrupts.rs:69`).

The PIT gate is the exception: it has `ist = 0` in the IDT, and
`angel_timer_stub` swaps `RSP` to a single 32 KiB static stack, saves the old
`RSP` in a global, and restores it before `iretq`
(`kernel/src/interrupts.rs:244`). That stack is one global, not one per CPU.
Only the BSP receives vector `0x20`, because the PIC is only unmasked for IRQ0
and only until the LAPIC timer takes over.

## Controller bring-up

The order in `kernel_main` is fixed (`kernel/src/main.rs:549`):

1. `arch::install()` builds GDT, TSS and the IST stacks.
2. `syscall::install()`.
3. `interrupts::init(tick_hz)` installs the IDT, remaps the PIC, programs the
   PIT and enables interrupts (`kernel/src/interrupts.rs:1053`).
4. `irq::init()` installs the 159 device gates (`kernel/src/irq.rs:508`).
5. `bench::calibrate_tsc()` measures the TSC against the PIT
   (`kernel/src/bench.rs:37`).
6. `apic::init(tick_hz)` programs the IOAPIC and the LAPIC and decides the clock
   source (`kernel/src/apic.rs:642`).

### 8259 PIC and 8254 PIT

`remap_pic` moves the master to `0x20` and the slave to `0x28`, wires the slave
on IRQ2 and unmasks only IRQ0: `0xFE` to the master mask, `0xFF` to the slave
(`kernel/src/interrupts.rs:888`). The PIT runs channel 0 in mode 3 with base
1_193_182 Hz; the divisor is the base divided by the request, and the request is
clamped to 19..10_000 Hz (`kernel/src/interrupts.rs:912`). `angel_timer_tick`
adds one to `TICKS` and sends `0x20` to the master PIC (`kernel/src/interrupts.rs:609`).

The kernel shell can fall back at runtime with `apic pit`. The `legacy-pic`
feature is still declared in `kernel/Cargo.toml:19`, but no code branches on it:
`kernel/src/main.rs:568` calls `apic::init` on every build, so the LAPIC timer
always starts when the hardware delivers.

### IOAPIC

The base address comes from the MADT, with `0xFEC0_0000` as the default
(`kernel/src/apic.rs:442`). The page must be page aligned and `map_mmio` must
succeed. The entry count is `((version >> 16) & 0xFF) + 1`; a count of 0 or more
than 240 is rejected (`kernel/src/apic.rs:461`). Each entry is masked and read
back; `IOAPIC_READY` is true only when every mask bit stuck
(`kernel/src/apic.rs:471`).

`set_redirection_flags` keeps the upper half of the low word, writes vector,
polarity, trigger and mask, writes `destination << 24` to the high word, and
reads both words back (`kernel/src/apic.rs:246`). Delivery mode is fixed and the
destination mode is physical; nothing in the tree programs logical delivery or
lowest-priority mode.

### LAPIC

`IA32_APIC_BASE` decides the address. If the MSR base is non-zero and the MADT
disagrees, the MSR wins and the mismatch is reported
(`kernel/src/apic.rs:503`). `IA32_APIC_BASE` with `x2APIC` set is refused, so
the kernel never uses the x2APIC MSR interface (`kernel/src/apic.rs:504`). The
spurious-vector register is programmed with enable bit 8 and vector `0xFF`, and
TPR is set to 0 (`kernel/src/apic.rs:550`).

### Clock source decision

The LAPIC timer is only trusted after two measurements:

- calibration: free-running counter against the TSC over 10 ms
  (`kernel/src/apic.rs:572`);
- delivery: a periodic tick at the requested rate, measured over 20 interrupts
  (`kernel/src/apic.rs:604`).

A rate outside +/-10 % of the request is rejected and the attempt is repeated,
three times in total (`kernel/src/apic.rs:672`). On success
`interrupts::activate_lapic` sets the source, stores the rate and masks the PIC
timer (`kernel/src/interrupts.rs:945`). On failure `fallback_to_pit` stops the
LAPIC timer, restores the PIT rate and unmasks IRQ0
(`kernel/src/interrupts.rs:952`). The boot log prints which one won.

## Device routing

`irq.rs` owns the device window and a `SLOTS` table of 159 entries
(`kernel/src/irq.rs:101`). A slot holds vector, GSI, destination, polarity,
trigger, PCI address, handler, owner and a delivery counter, all atomics. The
dispatcher reads only atomics and takes no lock.

| Step | Function | Detail |
| --- | --- | --- |
| allocate | `alloc_vector` | lowest free bit in a 3-word bitmap, 159 bits |
| publish | `route_gsi_on` | slot filled before the redirection is unmasked |
| program | `apic::set_redirection_flags` | readback must match, else the slot is freed |
| release | `unroute` | mask, read back, then clear the slot and the bit |
| move | `set_affinity` | rewrite the high word, keep vector and trigger |

`route_pci_on` maps a root-bus INTx pin to a GSI: the swizzle is
`(device + pin - 1) & 3`, except ICH9 slots 25-31, where the pin maps straight
to its PIRQ link (`kernel/src/irq.rs:818`). On ICH9 the GSI is `16 + link`. If no
PIRQ byte is usable, the firmware `Interrupt Line` is translated through the
MADT ISA overrides (`kernel/src/irq.rs:870`). Devices behind a bridge are
rejected.

Dispatch is one assembly path for all 159 vectors. The stub pushes its index,
the common path saves the registers, computes `index + 0x60` and calls
`angel_irq_dispatch` (`kernel/src/irq.rs:298`). The dispatcher increments the
per-vector counter, calls the registered handler, and only then sends the LAPIC
EOI (`kernel/src/irq.rs:1016`). A level-triggered handler must clear its device
before it returns, otherwise the line stays asserted and fires again
immediately.

The three IPI handlers do the opposite order: EOI first, then the per-CPU work,
so a long TLB flush cannot block a second IPI behind a pending EOI
(`kernel/src/interrupts.rs:521`).

## Timer policy

The tick rate is a profile field, not a constant. `kernel_main` reads it from
the active profile (`kernel/src/main.rs:549`):

| Profile | Tick rate | Source |
| --- | --- | --- |
| `ANGEL MAX PERFORMANCE` (default) | 250 Hz | `kernel/src/profile.rs:94` |
| `ANGEL ULTRA LOW LATENCY` | 1000 Hz | `kernel/src/profile.rs:102` |
| `ANGEL NETWORK` | 500 Hz | `kernel/src/profile.rs:110` |
| `ANGEL STORAGE` | 100 Hz | `kernel/src/profile.rs:118` |
| `ANGEL BALANCED` | 100 Hz | `kernel/src/profile.rs:126` |

`profile::apply` calls `interrupts::set_tick_hz`, which reprograms the active
source and falls back to the PIT when the LAPIC refuses the new rate
(`kernel/src/interrupts.rs:961`).

`TICKS` is a single relaxed `AtomicU64` (`kernel/src/interrupts.rs:33`) and is
the only uptime source. Both the LAPIC scheduler stub and the PIT stub add to it.

## Observing it

| Command | What it shows |
| --- | --- |
| `irq` | window, active routes, free vectors, deliveries, PIRQ bytes, one line per route |
| `irq alloc` | allocates all 159 vectors, checks reuse, frees them, prints PASS/FAIL (`kernel/src/irq.rs:645`) |
| `irq test [cpu]` | routes ISA IRQ0 and moves it to another CPU |
| `apic` | LAPIC and IOAPIC state, clock source, measured rate |
| `apic test` | 5 ticks measured while the shell runs (`kernel/src/apic.rs:791`) |
| `apic route` | ISA IRQ0 through the IOAPIC, needs 8 real deliveries (`kernel/src/apic.rs:291`) |
| `apic oneshot` | one 10 ms LAPIC one-shot, with the HPET delta next to it (`kernel/src/apic.rs:364`) |
| `apic pit` | forces the PIT fallback |
| `apic drift <s>` | tick count against the TSC over N seconds, PASS under 50 permille |

## Invariants

- Every gate that can fire is present. All gates are DPL0; ring 3 has no gate
  (`kernel/src/interrupts.rs:74`).
- Every exception gate names an IST slot; no exception runs on an unknown stack
  (`kernel/src/interrupts.rs:771`).
- No stub allocates, takes a lock or formats text except the fatal dumps.
- The dispatcher is lock-free; device handlers are not, and run with IF=0 on the
  interrupted stack.
- EOI comes after the device handler; an IPI EOIs before its work.
- A slot is published before its redirection is unmasked, and a vector is only
  reusable after the mask bit reads back.
- The clock source changes only after measured delivery, never on a written
  register alone.

## Corrections to older pages

These three statements in the existing documents do not match this tree.

- `README.md` says "1000 Hz tick". The default profile is `ANGEL MAX
  PERFORMANCE` at 250 Hz (`kernel/src/profile.rs:94`); 1000 Hz is the ULTRA LOW
  LATENCY profile. The boot log prints `profile ANGEL MAX PERFORMANCE`.
- `README.md` says "159 vectors allocated and reused". 159 is the size of the
  window and the number of gates installed at boot (`kernel/src/irq.rs:508`).
  Zero routes are allocated until a driver calls `route_gsi`; `irq alloc` is the
  command that allocates all 159.
- `docs/HARDWARE.md` describes an NMI stub that increments a counter and
  returns. In this tree vector 2 is `exc_stub_plain!(2)`
  (`kernel/src/interrupts.rs:126`) and goes through the common exception path,
  which reports and halts. The `interrupts::nmi_count()` call that the older
  page refers to is gone from `kernel/src/main.rs`; the NMI path has no counter
  because it has no stub of its own.

## Limits

- Kernel exceptions do not resume. A page fault in kernel mode halts the
  machine; page-in and demand paging are not implemented
  (`kernel/src/interrupts.rs:724`).
- The panic path prints to the serial port only and does not stop other CPUs
  (`kernel/src/main.rs:106`).
- There is no stack-overflow guard and no separate double-fault handler; a
  broken stack reaches IST1 and the generic dump.
- No MSI or MSI-X programming. Capabilities are read by `pci.rs`, nothing is
  enabled; all device interrupts are INTx through the IOAPIC.
- One IOAPIC. A second IOAPIC in the MADT is not used, and GSIs above the first
  controller's entry count are refused (`kernel/src/apic.rs:255`).
- x2APIC is refused, not supported (`kernel/src/apic.rs:504`).
- No ACPI SCI handler. The power-button status bit is readable but nothing
  consumes the event.
- No interrupt affinity balancing. `set_affinity` moves one route on request;
  nothing rebalances on load.
- Shared INTx lines are not demultiplexed: one handler per vector.
- The NMI path is an ordinary exception gate in name only: vector 2 has no
  counter, no report and no recovery. The `nmi_count` call site that made the
  older page say the tree would not build is no longer in `kernel/src/main.rs`.
- The PIT timer stack is one global buffer, not one per CPU
  (`kernel/src/interrupts.rs:244`).
- Handlers run with interrupts disabled on the interrupted stack; a slow handler
  delays every other interrupt on that CPU.

## See also

- [README](../README.md) — the index of this documentation set.
- [Boot](boot.md) — the handoff that ends with interrupts enabled.
- [Memory](memory.md) — page-fault causes and the NX/W^X checks behind vector 14.
- [Scheduler](scheduler.md) — what the timer and reschedule IPIs do.
- [SMP](smp.md) — INIT/SIPI, per-CPU state and the three IPI vectors.
- [Syscalls](syscalls.md) — the SYSCALL path that replaces a software interrupt.
- [Processes](process.md) — how a ring-3 fault ends a process.
- [Security](security.md) — SMEP/SMAP and why kernel faults are fatal.
- [Support matrix](../hardware/support-matrix.md) — the state of APIC, PIC and SMP.
- [Debug guide](../guides/debug.md) — reading the serial log and a GDB stop.
- [Baseline](../performance/baseline.md) — tick rate and interrupt latency numbers.
