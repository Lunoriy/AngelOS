# ADR-0011: Profiles are one policy object; only the tick rate is enforced

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

The kernel already had a timer rate and was about to grow placement, migration,
interrupt distribution, I/O queue depth and NUMA behaviour. Those choices
interact: a low-latency profile wants a fast tick and no migration, a storage
profile wants a slow tick and batched completion. Scattering them across modules
guarantees disagreement.

## Decision

One profile object, five named profiles, one enforced field.

| Element | Value | Where |
| --- | --- | --- |
| Profiles | Max, UltraLowLatency, Network, Storage, Balanced | `kernel/src/profile.rs:16` |
| Enforced field | `tick_hz` | `kernel/src/profile.rs:144` |
| Documentation-only fields | placement, migration, irq, io, numa | `kernel/src/profile.rs:21` |
| Boot default | Max, 250 Hz | `kernel/src/profile.rs:137` |
| Switch | `profile <name>` in the shell | `kernel/src/shell.rs:2612` |

The policy struct carries five strings that no code reads yet. They exist so the
next stage consumes the same object instead of inventing a second source of
truth.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| A separate tunable per subsystem | the combinations would drift and nothing would document which ones are coherent |
| Only the tick rate, no object | the tick rate is already a policy; naming it would be lost later |
| Runtime auto-tuning | needs load measurement and a control loop that does not exist |
| Enforcing every field now | placement and NUMA have no consumer until the scheduler grows them |

## Consequences

- A profile switch changes preemption granularity and the `bench` sample window
  at the same time, so two benchmark runs at different profiles are not
  comparable (`docs/performance/baseline.md`).
- The five string fields are documentation in code. A reader cannot tell from a
  type that they do nothing.
- The default is Max at 250 Hz, while the test run switches to UltraLowLatency at
  1000 Hz before it benchmarks, so the README's "1000 Hz tick" describes the
  tested profile, not the boot default.
- `Storage` and `Balanced` share a 100 Hz tick and differ only in strings.

## Limits

- No profile is validated against the hardware: 1000 Hz on a slow machine costs
  real time in the timer handler.
- This record does not define what a future `placement` implementation would do.

## See also

- [Architecture: interrupts](../architecture/interrupts.md)
- [Architecture: scheduler](../architecture/scheduler.md)
- [Performance baseline](../performance/baseline.md)
- [Decision index](README.md)
