# ADR-0010: Kernel faults halt, ring-3 faults kill the process

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

An exception in ring 0 means the kernel's own invariant is broken. Continuing
after it means running on unknown state. An exception in ring 3 usually means one
program has a bug, and killing the machine for it makes the system unusable while
a shell sits in `wait`.

## Decision

Two paths, chosen by the saved code segment.

| Path | Detection | Action | Where |
| --- | --- | --- | --- |
| kernel fault | the saved CS is not the user selector | print a fatal report and halt | `kernel/src/interrupts.rs` |
| ring-3 fault | saved CS is `0x33` | print vector, error, RIP, CR2, pid, then `exit_code(-1)` | `kernel/src/interrupts.rs:678`, `kernel/src/user.rs:400` |

The kernel never tries to recover: there is no fault handler table, no safe point,
no longjmp. `fatal: stage 2 has no fault recovery` is the literal string
`scripts/test.sh` asserts on.

The four attack images — `fault`, `stackoverflow`, `kernelaccess`, `codewrite` —
must each die without taking the kernel with them, and `user::security()`
requires exactly that (`kernel/src/user.rs:350`).

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| Recover from kernel faults | there is no state to undo; the kernel has no transactions |
| Reboot on a kernel fault | hides the bug and loses the log |
| Kill the whole session on a ring-3 fault | the shell could not survive its children |
| Restart the faulting process | the supervisor would need a policy for a crash loop |

## Consequences

- A kernel bug ends the run. In QEMU that is a hang until the host timeout; on
  hardware it is a dead machine with a serial log.
- A user fault is reported as `wait` returning `-1`, which is also the timeout
  value, so the shell cannot distinguish a crash from a hung child.
- `stackoverflow` is caught by the guard page under the stack
  (`kernel/src/user.rs:11`), not by a canary.
- Every exception gate must be present and correct, because a missing gate is a
  triple fault.

## Limits

- Not decided here: what a future supervisor does with a crash loop, and whether
  a kernel fault should attempt a panic dump to disk.
- The record does not cover machine-check or NMI handling beyond the IST slots.

## See also

- [Architecture: interrupts](../architecture/interrupts.md)
- [Architecture: processes](../architecture/process.md)
- [Architecture: security](../architecture/security.md)
- [Guides: debug](../guides/debug.md)
- [Decision index](README.md)
