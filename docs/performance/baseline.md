# Performance baseline

Read from commit `e091c09`. Line numbers refer to that tree.

Every number below comes from the kernel's own counters. There is no estimate in
`bench`, and no number in this page was produced by a run of this commit: see
[Limits](#limits).

## How a measurement is taken

| Step | What happens | Code |
| --- | --- | --- |
| 1 | The shell runs `bench [tsc\|mem\|alu\|alloc\|all]` | `kernel/src/shell.rs:2448` |
| 2 | Each metric runs three times, the median is reported | `kernel/src/bench.rs:22` |
| 3 | One sample runs until the tick counter advances `tick_hz / 20` ticks | `kernel/src/bench.rs:38` |
| 4 | Elapsed work is scaled by `tick_hz` and divided by the elapsed ticks | `kernel/src/bench.rs:89` |
| 5 | The report prints CPU, core count, TSC MHz, active profile and the method | `kernel/src/shell.rs:2462` |

The time base is `interrupts::TICKS`, an `AtomicU64` incremented by the timer
handler (`kernel/src/interrupts.rs:33`, `kernel/src/interrupts.rs:610`). It is
not a wall clock and it does not count missed ticks. `bench` does not use a
hardware timer for the sample window; it polls the tick counter.

The TSC is calibrated against the same counter at boot, over a `hz / 20` window
(`kernel/src/bench.rs:37`), and stored with `cpu::set_tsc_hz`
(`kernel/src/main.rs:565`). `sched bench` uses the TSC directly for its three
250 ms windows (`kernel/src/sched.rs:1360`).

### Sample window

`SAMPLE_MS` is 50 (`kernel/src/bench.rs:15`) and the report prints it
(`kernel/src/shell.rs:2464`). The actual window is `tick_hz / 20` ticks, so it
is only 50 ms at 500 Hz and above:

| Profile | `tick_hz` | Budget ticks | Window |
| --- | --- | --- | --- |
| `max` | 250 | 12 | 48 ms |
| `latency` | 1000 | 50 | 50 ms |
| `network` | 500 | 25 | 50 ms |
| `storage` | 100 | 5 | 50 ms |
| `balanced` | 100 | 5 | 50 ms |

At the boot default (`max`) a sample is 48 ms, not the 50 ms the report states.

### Units

The command defines each unit, so a number cannot be read as a different metric
(`kernel/src/shell.rs:2449`):

| Metric | Unit | What is counted | Code |
| --- | --- | --- | --- |
| `tsc` | MHz | PIT-calibrated TSC, plus the invariant-TSC flag | `kernel/src/bench.rs:37` |
| `memcpy` | MiB/s | 8-byte volatile copy over a 4 MiB buffer, read counted once | `kernel/src/bench.rs:74` |
| `alu` | Mops/s | dependent xor-shift/multiply chain, four operations per step | `kernel/src/bench.rs:93` |
| `frame alloc` | ops/s | one 4 KiB allocate + free pair | `kernel/src/bench.rs:118` |

The two buffers are 4 MiB each and 64-byte aligned (`kernel/src/bench.rs:12`,
`kernel/src/bench.rs:26`), so the copy does not fit in L2 on any current core.

## Profiles

Five profiles exist (`kernel/src/profile.rs:16`). Only `tick_hz` is enforced:
`apply` calls `interrupts::set_tick_hz` and stores the profile
(`kernel/src/profile.rs:144`). The other five policy fields are strings with no
consumer yet (`kernel/src/profile.rs:13`).

| Profile | Name printed | `tick_hz` | Line |
| --- | --- | --- | --- |
| Max | ANGEL MAX PERFORMANCE | 250 | `kernel/src/profile.rs:94` |
| UltraLowLatency | ANGEL ULTRA LOW LATENCY | 1000 | `kernel/src/profile.rs:102` |
| Network | ANGEL NETWORK | 500 | `kernel/src/profile.rs:110` |
| Storage | ANGEL STORAGE | 100 | `kernel/src/profile.rs:118` |
| Balanced | ANGEL BALANCED | 100 | `kernel/src/profile.rs:126` |

`Max` is the boot default (`kernel/src/profile.rs:137`). Changing the profile
changes the sample window and the preemption granularity at the same time, so
two `bench` runs at different profiles are not comparable.

## Numbers that exist in the repository

Nothing in the tree records a `bench` result. The values below are the ones that
were written down, all of them from the boot log or from the hardware notes.

| Measurement | Value | Produced by | Machine | QEMU / OVMF | Mode | Date | Source |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Boot to shell prompt | 310 ms | `kernel/src/main.rs:655` from the TSC delta | q35, 2 vCPU, 512 MiB | OVMF, Debian bookworm | TCG | 2026-12-13 | `docs/UEFI_BOOT.md:210` |
| Memory map | 125 regions, 125 descriptors, 455 MiB usable | loader handoff | q35, 2 vCPU, 512 MiB | OVMF, Debian bookworm | TCG | 2026-12-13 | `docs/UEFI_BOOT.md:205` |
| Kernel image | 12189 KiB loaded from a 753992-byte ELF | loader | same | same | TCG | 2026-12-13 | `docs/UEFI_BOOT.md:203` |
| Framebuffer | 1280x800, stride 1280 | loader / GOP | same | same | TCG | 2026-12-13 | `docs/UEFI_BOOT.md:200` |
| LAPIC timer deliveries | 250 Hz measured | timer calibration | q35, 4 vCPU, 512 MiB | OVMF | TCG | not dated | `docs/HARDWARE.md:92` |
| ECAM config pages | 8199 | PCI enumeration | q35, 4 vCPU, 512 MiB | OVMF | TCG | not dated | `docs/HARDWARE.md:92` |
| NVMe namespace | 32768 x 512 B | NVMe identify | q35 + `-device nvme`, 16 MiB image | OVMF | TCG | not dated | `docs/HARDWARE.md:93` |
| Legacy PCI scan | 6 devices, 11 functions | 0xCF8/0xCFC | `-machine pc`, 2 vCPU | OVMF | TCG | not dated | `docs/HARDWARE.md:94` |

The hardware notes state the QEMU version as 7.2 (`docs/HARDWARE.md:87`) and
that no physical machine has run this code (`docs/HARDWARE.md:8`).

These measurements are produced but not recorded anywhere in the tree:

| Measurement | Command | Code |
| --- | --- | --- |
| Context switches per second, 3 x 250 ms | `sched bench` | `kernel/src/sched.rs:1325` |
| memcpy, ALU, frame alloc | `bench all` | `kernel/src/shell.rs:2470` |
| Boot phases: gdt, irq, tsc-cal, apic | boot log | `kernel/src/main.rs:647` |
| Syscall cost in cycles per call | `user bench` | `user/sysbench.c:20` |

## TCG or KVM

Every script runs QEMU without an accelerator. `scripts/run.sh:29` passes
`-machine`, `-m`, `-cpu`, `-smp`, `-display`, `-serial`, `-no-reboot` and the two
pflash drives, and none of them is `-accel`. No file under `scripts/` contains
`-enable-kvm` or `-accel`; `scripts/test.sh` builds the same command line.

Consequence: there is no KVM number in this repository. A TCG result measures
the emulator, and TCG is roughly an order of magnitude slower than hardware for
CPU-bound work. A TCG number is only comparable with another TCG number from the
same QEMU version, machine type and vCPU count.

## How to add a row

1. Build and boot the exact commit: `make build`, `make run`.
2. In the shell run `profile` (record the active profile), then `bench all`,
   `sched bench`, `uptime` and `sysinfo`.
3. Copy the lines verbatim. Each line already carries the CPU model, the core
   count and the tick rate (`kernel/src/shell.rs:2462`).
4. Record the environment: QEMU version from `qemu-system-x86_64 --version`, the
   OVMF directory printed by `scripts/emulator-env.sh`, `-machine`, `-cpu`,
   `-smp`, `-m`, and whether an accelerator is in use.
5. Add one row to the table above with the date and the source: `bench` output in
   the commit message, or a file under `docs/performance/`.

Do not compare a row from a different profile or a different vCPU count with an
existing row without saying so.

## Limits

- No run of this commit produced a number. The call to a missing
  `interrupts::nmi_count()` that broke `0d0e0db` is gone from the entry at
  `e091c09`, but nothing here was built or booted. The values in the table were
  recorded in `docs/UEFI_BOOT.md` and `docs/HARDWARE.md` by earlier boot runs,
  and the code has changed since.
- `bench` measures a 48 ms window at the default profile while the report says
  50 ms (`kernel/src/bench.rs:15`, `kernel/src/shell.rs:2464`).
- Three samples and a median hide variance. No standard deviation, no minimum,
  no percentile is reported.
- The tick counter is the time base, so a missed timer interrupt inflates every
  result. `bench` does not check that the tick rate is the requested one; the
  boot-time LAPIC check does (`docs/HARDWARE.md:57`).
- `frame alloc` measures one frame at a time; it says nothing about fragmentation
  or about the order-10 paths the buddy allocator also has.
- `sched bench` counts switches from per-CPU counters, which include idle
  threads. A quiet system and a busy one are not distinguished in the report.
- There is no KVM path and no bare-metal path in the scripts, so no comparison
  between the two exists.
- Long-run behaviour is unmeasured. Every recorded run lasted about 25 seconds
  (`docs/UEFI_BOOT.md:254`).

## See also

- [Architecture: scheduler](../architecture/scheduler.md) — what `sched bench` switches.
- [Architecture: memory](../architecture/memory.md) — the frame allocator behind `frame alloc`.
- [Architecture: interrupts](../architecture/interrupts.md) — the tick counter and the clock source.
- [Architecture: boot](../architecture/boot.md) — where `boot_time_ms` is measured.
- [Guides: debug](../guides/debug.md) — reading the serial log after a run.
- [Guides: test](../guides/test.md) — the scripts that boot the kernel.
- [Hardware support matrix](../hardware/support-matrix.md) — what is emulated and what is not.
- [Documentation index](../README.md)
