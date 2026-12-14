# Security

Read from commit `e091c09`. Line numbers refer to that tree.

AngelOS runs with full machine privileges and has no signature check, no ASLR
and no Secure Boot support (`SECURITY.md`). The security work is therefore
about the boundary between ring 3 and ring 0, and about the limits of the
account model. This page lists what the code enforces, what it only prototypes,
and what is absent.

## What is enforced today

| Mechanism | Code | What it stops |
| --- | --- | --- |
| Own page tables, own `CR3` | `kernel/src/paging.rs:168`, `kernel/src/paging.rs:642` | user code running with the firmware map |
| Kernel text read-only and executable | `kernel/src/paging.rs:181` | writing code into the kernel image |
| Writable pages non-executable | `kernel/src/paging.rs:10` | executing heap, stacks or page tables |
| `EFER.NXE` before the own `CR3` | `kernel/src/paging.rs:252` | NX bits being ignored |
| `CR0.WP` | `kernel/src/paging.rs:274` | ring-0 writes to read-only pages |
| SMEP and SMAP when the CPU has them | `kernel/src/paging.rs:303` | ring-0 fetch from, or access to, user pages |
| W+X rejected when mapping a user page | `kernel/src/paging.rs:715` | a writable executable user page |
| W+X rejected in an ELF segment | `kernel/src/elf.rs:169` | loading a writable executable segment |
| Entry point must be executable | `kernel/src/elf.rs:187` | entering ring 3 on data |
| User range check on every pointer | `kernel/src/paging.rs:759` | a syscall touching kernel memory |
| Per-call 1 MiB copy bound | `kernel/src/syscall.rs:192` | unbounded copies from user space |
| `STAC`/`CLAC` around user copies | `kernel/src/paging.rs:335`, `kernel/src/syscall.rs:316` | accidental SMAP bypass |
| Guard page below each user stack | `kernel/src/user.rs:11` | silent stack overflow into the image |
| Ring 3 entry only by `IRETQ` with CS=0x33 | `kernel/src/user.rs:7` | ring-0 execution of user code |
| Process kill on a ring-3 fault | `kernel/src/user.rs:400` | a faulting process taking the kernel down |

The kernel proves part of this to itself. `paging::wx_self_test` reads the page
tables and the CPU control registers and checks `EFER.NXE`, `CR0.WP`, the RX
text range and the RW+NX data range (`kernel/src/paging.rs:1100`,
`kernel/src/paging.rs:1103`).

## Address space layout

| Range | Use | Code |
| --- | --- | --- |
| `0x0` up to 512 GiB | kernel identity map, 2 MiB leaves, never above PML4[0] | `kernel/src/paging.rs:58` |
| `0x80_0000_0000` - `0x80_4000_0000` | user window (512 GiB, 1 GiB long), private subtree per process | `kernel/src/paging.rs:54` |
| `0x80_1000_0000` | user stack top, 15 mapped pages plus guard | `kernel/src/user.rs:11` |

The user window sits in PML4 slot 1, which the identity map cannot reach.
`destroy_user_root` frees the copied PDPT under PML4[0] and everything under
PML4[1] and above, and never frees a table the kernel owns
(`kernel/src/paging.rs:805`). Every level of a user mapping carries the user bit,
so ring 3 can traverse it (`kernel/src/paging.rs:667`).

The window is fixed and the images are `ET_EXEC` at `0x80_0000_0000`
(`user/user.ld:7`), so there is no address randomisation anywhere: not for the
kernel, not for the user image, not for the stack.

## The system call boundary

`SYSCALL` enters through `MSR_LSTAR` with `MSR_STAR` set for CS 0x08 and SS 0x23,
and leaves with `SYSRETQ` (`kernel/src/syscall.rs:169`). `MSR_FMASK` clears TF,
IF, DF and AC on entry, so the kernel starts with interrupts off, direction
flag clear and SMAP active (`kernel/src/syscall.rs:178`).

Argument pointers are never dereferenced before they are checked. The pattern is
the same in every call that moves memory:

```
kernel/src/syscall.rs:191  fn copy_user_bytes(root, pointer, length, writable)
kernel/src/syscall.rs:192      if length > 1 MiB || !user_range_ok(root, pointer, length, writable, false) { None }
kernel/src/syscall.rs:316      paging::user_access_begin();   // stac
kernel/src/syscall.rs:318      paging::user_access_end();     // clac
```

`user_range_ok` walks the pages of the process root from `USER_BASE` to
`USER_LIMIT`, rejects a gap, a missing user bit, a non-writable page for a write
and an NX page for an execute request, and never touches the memory itself
(`kernel/src/paging.rs:759`). The check runs against the process root, not
against the active `CR3`, so a process cannot pass a pointer that is valid only
in another address space.

The window is enforced twice: `user_range_ok` rejects an address or an end
outside `USER_BASE..USER_LIMIT` (`kernel/src/paging.rs:766`), and
`map_user_page` refuses to create such a mapping in the first place
(`kernel/src/paging.rs:713`).

## Ring 3 and W^X

The ELF loader accepts only `ET_EXEC`/`EM_X86_64` (`kernel/src/elf.rs:116`),
requires a load segment whose permissions include execute for the entry point
(`kernel/src/elf.rs:187`), and rejects any segment that is both writable and
executable (`kernel/src/elf.rs:169`). Segments are mapped one page at a time
through `map_user_page` with the segment's own flags
(`kernel/src/elf.rs:221`), and that function rejects `writable && executable`
again (`kernel/src/paging.rs:715`). The check exists at both layers on purpose:
the loader is the policy, the mapper is the invariant.

A ring-3 exception prints the vector, error code, `RIP`, `CR2` and pid, then
calls `sched::exit_code(-1)` for that process
(`kernel/src/user.rs:400`). The kernel keeps running and the shell prompt
returns. Kernel faults still take the fatal path in `interrupts`.

Four user images exist to attack these rules and are listed by the kernel's own
test set: `fault`, `stackoverflow`, `kernelaccess` and `codewrite`
(`kernel/src/user.rs:352`). Their outcome is checked in `scripts/test.sh`:
the process ends, the kernel does not.

## Accounts

| Concept | Implementation | Code |
| --- | --- | --- |
| Account table | 8 records on `AngelData` | `kernel/src/store.rs:41` |
| Identity | uid and gid per account, first non-root uid from `FIRST_UID` | `kernel/src/users.rs:28`, `kernel/src/users.rs:82` |
| Permission check | owner, then group, then other mode bits | `kernel/src/vfs.rs:91` |
| Root | uid 0 passes every check | `kernel/src/vfs.rs:92` |
| Elevation | `su` switches the shell identity, `fly` authenticates and runs one command as root | `kernel/src/shell.rs`, `command_su`, `command_elevate` |
| Lock | a locked account cannot authenticate, root included | `kernel/src/users.rs`, `authenticate_at` |
| Login gate | the boot asks for a user name and a password before the shell starts | `kernel/src/login.rs`, `run` |

There is no setuid bit and no per-process credential: the identity belongs to
the shell session, and a program started from that session inherits it. The
mode is fixed when the object is created, 0755 for a new directory
(`kernel/src/vfs.rs:25`) and 0644 for a new file (`kernel/src/vfs.rs:28`). There
is no ACL, no sticky bit and no capability model.

## Credentials

Passwords are not stored in clear. Each account keeps an 8-byte salt and a
32-byte PBKDF2-HMAC-SHA256 hash, and the comparison is constant time:

```
kernel/src/login.rs    pub const PBKDF2_ITERATIONS: u32 = 50_000;
kernel/src/login.rs    pub fn authenticate(credential: Option<&Credential>, password: &str, failures: &mut Failures, now: u64) -> Auth
kernel/src/crypto.rs   pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, output: &mut [u8])
```

The record on disk carries the salt, the hash and a flags byte with the locked
and password-set bits (`kernel/src/store.rs`, `AccountRecord`, format version
2). The salt is a per-account counter mixed with SplitMix64, not a random
number, because the kernel has no entropy pool yet.

Consequences that follow from the code:

- PBKDF2-HMAC-SHA256 is not memory hard. 50 000 iterations is twelve times below
  OWASP's current guidance, so an attacker who reads the `AngelData` partition
  can test candidate passwords offline at a cost the boot path could afford.
- The salt is unique per account but predictable. `docs/LOGIN.md` lists this as
  the largest remaining gap.
- Three wrong passwords in a row lock the account for 30 seconds, and every
  refusal is logged (`kernel/src/login.rs`, `MAX_FAILURES`, `LOCKOUT_SECS`).
  The counter lives in memory, so a reboot clears it.
- The credential is checked by the kernel shell only. A ring-3 program cannot
  authenticate, and it cannot read the account table.
- A fresh system ships no default password: the first boot asks for the root
  password before the shell starts (`docs/LOGIN.md`).

## What is a prototype, not a defence

- The account database is a fixed table on an unencrypted partition. Physical
  access to the disk gives write access to every record.
- The kernel shell runs as the logged-in session and owns the VFS commands.
  Ring-3 programs reach files through `read`/`write` on descriptors 0 to 2 only.
- Kernel pointers are printed in logs and shell output, which is fine for a
  single-user debug system and not fine for anything else.
- The installer erases the target disk after a typed `ERASE`. That is a
  deliberate, documented destructive operation, not a vulnerability
  (`SECURITY.md`).

## What is not there

- No KASLR or ASLR. The kernel is linked at `0x0400_0000` and the user images at
  `0x80_0000_0000` (`kernel/kernel.ld:6`, `user/user.ld:7`).
- No stack canary, no shadow stack and no control-flow integrity. The
  `stackoverflow` image exists to show that the guard page catches a runaway
  stack, not to prove overflow detection.
- No signature check and no Secure Boot. The loader is unsigned.
- No audit log on disk. Login refusals and lockouts are printed to the console
  and the serial log, but nothing is written to the filesystem.
- No encryption at rest and no key management.
- No user-namespace, sandbox or seccomp-like filter. A process gets the whole
  syscall table.
- No per-process resource limits: a process can allocate until the frame
  allocator is empty.
- No `PTI`/KPTI. The kernel identity map and the user window share one `CR3`,
  protected by the user bit and SMEP/SMAP rather than by a separate map.
- No way to revoke a running process's file access.

## Limits

- The password scheme must not be reused outside this system. A real one would
  use a memory-hard KDF, a random salt from a real entropy source, and more
  iterations; `docs/LOGIN.md` states the measured cost and what is missing.
- The kernel cannot protect itself from a process that is allowed to halt the
  machine through a documented syscall; that is listed as out of scope in
  `SECURITY.md`.
- Every test above ran in QEMU with OVMF, not on hardware. A CPU without SMEP or
  SMAP falls back to the checks in the page tables only, and the boot log says
  so (`kernel/src/main.rs:231`).
- The kernel is 0.1.0 code with no external review.

## See also

- [Documentation index](../README.md)
- [Memory](memory.md)
- [Processes](process.md)
- [Syscalls](syscalls.md)
- [VFS](vfs.md)
- [AngelFS](angelfs.md)
- [Boot](boot.md)
- [Hardware status](../hardware/support-matrix.md)
- [Debugging](../guides/debug.md)
