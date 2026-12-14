# Decision records

Read from commit `e091c09`.

Each record states one decision that the code already makes, the context that
forced it, what was rejected and what it costs. They are written after the fact:
they describe the tree at `e091c09`, not a plan.

| Number | Decision | Status |
| --- | --- | --- |
| [ADR-0001](0001-uefi-only.md) | Boot through UEFI only, no BIOS/CSM path | Accepted |
| [ADR-0002](0002-no-std-no-crates.md) | `no_std` kernel with no external crates | Accepted |
| [ADR-0003](0003-own-loader-separate-kernel.md) | Own UEFI loader, kernel as a separate ELF at a fixed address | Accepted |
| [ADR-0004](0004-framebuffer-console-first.md) | Framebuffer console before any compositor | Accepted |
| [ADR-0005](0005-kernel-shell-owns-storage.md) | The kernel shell owns the VFS and the accounts | Accepted, to be reversed |
| [ADR-0006](0006-syscall-abi.md) | One `SYSCALL` ABI with fifteen calls and `-1` errors | Accepted |
| [ADR-0007](0007-fixed-table-store.md) | A fixed-table persistent store instead of a journaled filesystem | Accepted, temporary |
| [ADR-0008](0008-one-thread-per-process.md) | One user thread per process, sixteen process slots | Accepted |
| [ADR-0009](0009-branch-and-merge-policy.md) | `main` only, squash merges, the owner merges | Accepted |
| [ADR-0010](0010-fault-policy.md) | Kernel faults halt the machine, ring-3 faults kill the process | Accepted |
| [ADR-0011](0011-profiles-as-policy.md) | Performance profiles are one policy object; only the tick rate is enforced | Accepted |

## Format

| Section | Content |
| --- | --- |
| Context | what the code had to deal with at the time |
| Decision | the rule the code follows now |
| Alternatives rejected | what was not done, and why |
| Consequences | what it costs, including the debt it creates |
| Limits | what the record does not cover |
| See also | related pages |

A new record takes the next number. Do not rewrite an accepted record: add one
that supersedes it and say so in both.

## Limits

- These records are reconstructed from the tree at `e091c09`. Where the code has
  no comment explaining a choice, the context is inferred from the code and
  marked as such.
- The numbering starts at 0001 here. Any earlier decision record that existed in
  another repository layout is not in this tree.
- A record describes the decision, not its quality. Several of them document
  debt on purpose.

## See also

- [Documentation index](../README.md)
- [Architecture: boot](../architecture/boot.md)
- [Architecture: syscalls](../architecture/syscalls.md)
- [Architecture: angelfs](../architecture/angelfs.md)
- [Guides: contribute](../guides/contribute.md)
- [Guides: release](../guides/release.md)
