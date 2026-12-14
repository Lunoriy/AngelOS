# ADR-0005: The kernel shell owns the VFS and the accounts

- Status: Accepted, to be reversed
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

The filesystem, the account table and the permission check landed while there
was no syscall for opening a file. The shell was already the only interactive
surface, so it became the client of the VFS: `write`, `cat`, `ls`, `mkdir`,
`useradd`, `su` and `fly` are all shell commands in the kernel
(`kernel/src/shell.rs:2570`).

## Decision

For this version, the kernel shell is the only program that touches AngelFS.

| Concern | Owner | Where |
| --- | --- | --- |
| Path resolution, nodes, permissions | `vfs` | `kernel/src/vfs.rs` |
| Records, superblocks, CRC | `store` | `kernel/src/store.rs` |
| Account table, passwords | `users` | `kernel/src/users.rs` |
| Commands (`ls`, `write`, `cat`, `su`, ...) | the kernel shell | `kernel/src/shell.rs:2570` |
| File access from ring 3 | none | `kernel/src/syscall.rs` has no `open` |

A ring-3 program can read and write descriptors 0..2 only, which are the console
(`kernel/src/syscall.rs:299`).

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| Add `open`/`read`/`write`/`close` on files now | needs a per-process descriptor table, a path cache and a blocking read path |
| A file server in ring 3 | needs IPC, which the ABI does not have |
| Mount points and multiple filesystems | there is exactly one device and one store |
| Let `ush` read files through the shell | no IPC, and a kernel pointer would cross the boundary |

## Consequences

- `ush` and every other ring-3 program are stateless: they print and exit.
- A file operation runs in ring 0 with kernel privileges, so a bug in a command
  is a kernel bug, not a process crash.
- The account identity belongs to the shell session, not to a process; a spawned
  program inherits `uid`/`gid` from the caller and cannot change them
  (`kernel/src/syscall.rs:434`).
- The VFS API has no caller other than `shell.rs`, so it is not yet shaped by a
  real client.
- The documentation says this plainly and the roadmap makes it a target: file
  I/O from user space is the next big boundary.

## Limits

- The reverse of this decision (file syscalls, a descriptor table, a per-process
  working directory) is not designed in the tree.
- The record does not say how permissions should be enforced once a ring-3
  process can open a file: against the caller's credentials, the file's mode, or
  both.

## See also

- [Architecture: vfs](../architecture/vfs.md)
- [Architecture: angelfs](../architecture/angelfs.md)
- [Architecture: userland](../architecture/userland.md)
- [Architecture: security](../architecture/security.md)
- [Decision index](README.md)
