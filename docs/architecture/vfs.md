# VFS and the file descriptor layer

The kernel has two layers between a user program and a file:

- the **VFS** (`kernel/src/vfs.rs`), which owns the directory tree, the file
  table, permissions and persistence;
- the **descriptor layer** (`libs/angel-fd` plus `kernel/src/process/fd.rs`), which owns
  the per-process descriptor table, the open file descriptions and the file
  offsets.

Ring 0 code (the `angel` shell, the account database, the image loader) can call
the VFS by path. Ring 3 code cannot: every file operation goes through a
descriptor, so a process can only touch what it opened.

## The VFS

- In-memory tree of `MAX_NODES` (64) nodes, each with name, parent, owner, group,
  mode and either children (directory) or content (file).
- Files hold up to 4096 bytes (`FILE_CONTENT_MAX`). A write that does not fit is
  short; the caller gets the number of bytes that were stored.
- Path resolution is relative to the tree's single working directory and
  understands `.`, `..`, `/` and absolute paths.
- Permissions are checked against the caller's uid/gid; uid 0 bypasses them.
- Directories and files are persisted to the `AngelData` partition through
  `store.rs` after every successful mutation. Without that partition the tree is
  RAM-only and the VFS says so; it does not pretend the write reached a disk.

The VFS keeps its path API and reports failures as messages, because the kernel
shell prints them. The descriptor layer calls `stat`, `read_file`, `write_file`
and `create_file` and translates those messages into error numbers in one place
(`kernel/src/process/fd.rs`). A file is at most 4096 bytes, so a read copies the
whole file and the descriptor applies its offset afterwards. Two processes that
write the same file at the same time can lose an update, because the VFS has no
read-modify-write transaction; the layer documents this limit instead of hiding
it.

## The descriptor table

`libs/angel-fd` holds the table; the kernel gives it a VFS-backed `Files`
implementation. Keeping the table in a library is what makes it testable on the
host (`cargo test -p angel-fd`).

- One table per process, `MAX_FDS = 64` slots, indexed by descriptor number.
- A slot holds `Option<Arc<OpenFile>>`. Reference counting is `Arc`: the last
  close drops the description and frees it.
- `OpenFile` is the **open file description**. It owns:
  - the path (or the console marker),
  - the access mode and `O_APPEND`,
  - the offset, an `AtomicU64`.
- Two descriptors that share one `Arc` share one offset. Two separate `open`
  calls on the same path create two descriptions with independent offsets, the
  way POSIX does it.

### Slots 0, 1 and 2

Every process starts with three console descriptors:

| fd | target | access |
|----|--------|--------|
| 0  | serial console (stdin) | read |
| 1  | serial console (stdout) | write |
| 2  | serial console (stderr) | write |

They are ordinary slots: a process may close them, and a second close returns
`EBADF`. They are not re-created for the life of the process. Console I/O does
not go through the VFS; the syscall layer reads and writes the serial port
directly, and `seek` on a console descriptor returns `ESPIPE`.

### Allocation

`open` uses the lowest free slot. A full table is `EMFILE` and changes nothing:
the file is not created and not truncated. The slot is reserved before the file
is touched, so an `O_CREAT | O_TRUNC` open that fails with `EMFILE` leaves the
existing file intact.

### Lifetime and sharing

- `close(fd)` removes the slot and drops one reference. The description and its
  offset survive while any other descriptor still references them.
- A child process inherits the parent's descriptors as **shared descriptions**:
  `fork`-style offset sharing without a `fork` syscall. `process::allocate` asks
  the descriptor layer for a table; it copies the parent's `Arc`s. A read in the
  parent therefore moves the offset the child sees, and the other way round.
- Slot 0, 1 and 2 are always created for a new process. If the parent had closed
  its own stdout, the child still starts with a working stdout; this is a
  deliberate deviation from POSIX, documented because there is no job control or
  redirection yet that would make an inherited closed console useful.
- On exit every slot is drained: `mark_exit`, `release` and `wait` all call the
  same idempotent close-all, so a process cannot leak a description no matter
  which exit path it takes. The drained `Arc`s are dropped after the table lock
  is released, so no deallocation runs while the spinlock is held.

### Limits that are real

- One thread per process. Two threads of one process never race on one offset.
  A parent and a child can, because they share the description; the offset is
  atomic per operation, not per sequence of read and update.
- There is no `dup` syscall yet. The table implements `dup` and the tests use
  it; userland gets the same effect only through inheritance until the syscall
  exists.
- There are no pipes, no unlinked-but-open files, and a path is resolved again
  on every operation, so `unlink` between operations turns the next read into
  `ENOENT`.

## Descriptors over a mount point

The descriptor layer never touches a disk itself. It calls the VFS by path, so a
path below a mount point reaches the AngelFS volume through
`kernel/src/fs_mount.rs` and everything else stays in the in-memory tree. One
operation holds the volume lock for its whole length, so two writers cannot
interleave inside one write.

A failure from the volume arrives as a message from the VFS and `fd.rs`
translates it once, like every other VFS error. A block device that refuses a
sector reaches the caller as `EIO`. New data goes to free blocks before the inode
names them, so a failed write leaves the previous content reachable.

## Error values

Descriptor syscalls return the negated error number, never `-1`:

| name | value | when |
|------|-------|------|
| `ENOENT` | 2 | the path does not exist, or the file behind an open descriptor is gone |
| `EBADF` | 9 | the descriptor is not open, is out of range, or the access mode forbids the operation |
| `EACCES` | 13 | the VFS permission check failed |
| `EFAULT` | 14 | the user pointer or its range failed validation |
| `EISDIR` | 21 | the path names a directory |
| `EINVAL` | 22 | unknown open flag, empty path, or a negative seek result |
| `EMFILE` | 24 | the per-process table is full |
| `ENOSPC` | 28 | the file is at its 4096-byte limit |
| `ESPIPE` | 29 | `seek` on the console |

A short read is not an error: `read` at end of file returns 0, and a read that
crosses the end returns the bytes that exist. A short write at the file limit
returns the bytes that were stored.

## Syscall ABI

The full table is in `docs/api/syscalls.md`. In short: `open`, `read`, `write`,
`close`, `lseek`, `stat` and `fstat` operate on descriptors, `stat` and `open`
take a NUL-terminated path, and `stat`/`fstat` fill a 32-byte `Stat` structure.

## Tests

- `cargo test -p angel-fd --target x86_64-unknown-linux-gnu` runs the table tests
  on the host: allocation, exhaustion with `EMFILE`, double close, close with a
  second reference, seek then read, append mode, offset sharing between two
  descriptors, inherited sharing, short reads and typed open errors.
- `user/syscall_test.c` exercises the same layer from ring 3 and prints one line
  per check; `scripts/test.sh` asserts those lines after a real boot.
