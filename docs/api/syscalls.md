# System call ABI

All values are 64-bit. The call number goes in `RAX`, the arguments in `RDI`,
`RSI`, `RDX`, `R10`, `R8`, `R9`, the result comes back in `RAX`. A negative
result is an error. Descriptor and file calls return the negated error number
(for example `-9` for `EBADF`); the older calls that do not touch a file return
`-1` and are marked below.

The kernel entry clears interrupt delivery, direction flag and alignment check
before any Rust code runs, and validates every user pointer against the process
page table.

## Calls

| number | name | arguments | returns |
|--------|------|-----------|---------|
| 0 | `write` | `fd`, `const void *buffer`, `size_t count` | bytes written, or `-errno` |
| 1 | `read` | `fd`, `void *buffer`, `size_t count` | bytes read (0 at end of file), or `-errno` |
| 2 | `exit` | `int status` | does not return |
| 3 | `getpid` | - | pid |
| 4 | `yield` | - | 0 |
| 5 | `sleep` | milliseconds (capped at 60000) | 0 |
| 6 | `mmap` | `size_t length`, `int prot` | address, or `-1` |
| 7 | `munmap` | `void *address`, `size_t length` | 0, or `-1` |
| 8 | `spawn` | `const char *name` | child pid, or `-1` |
| 9 | `wait` | `int pid` | child exit status, or `-1` |
| 10 | `close` | `fd` | 0, or `-errno` |
| 11 | `spawn_args` | `name`, `argv`, `argc`, `envp`, `envc` | child pid, or `-1` |
| 12 | `getuid` | - | uid |
| 13 | `getgid` | - | gid |
| 14 | `proc_list` | `struct proc_info *out`, `size_t count` | entries written, or `-1` |
| 15 | `open` | `const char *path`, `u32 flags` | descriptor, or `-errno` |
| 16 | `lseek` | `fd`, `i64 offset`, `u32 whence` | new offset, or `-errno` |
| 17 | `stat` | `const char *path`, `struct stat *out` | 0, or `-errno` |
| 18 | `fstat` | `fd`, `struct stat *out` | 0, or `-errno` |

## `open`

`flags` is a bit mask:

| name | value (octal) | meaning |
|------|---------------|---------|
| `O_RDONLY` | 0 | read only |
| `O_WRONLY` | 1 | write only |
| `O_RDWR` | 2 | read and write |
| `O_CREAT` | 0100 | create the file when it does not exist |
| `O_TRUNC` | 01000 | empty an existing file |
| `O_APPEND` | 02000 | every write starts at the current end of file |

Any other bit is `EINVAL`. `O_CREAT` and `O_TRUNC` need a writable mode, otherwise
the call fails with `EACCES`. Only regular files can be opened: a directory is
`EISDIR`. The descriptor is the lowest free slot, so a process that closed 2 and
then opens a file gets 2 back. A full table is `EMFILE`, and nothing on disk is
changed.

The path is copied into the kernel with `PATH_MAX` (160) bytes, NUL terminated.

## `read` and `write`

`read` starts at the descriptor's offset and advances it by the returned count.
At or past end of file it returns 0; a read that crosses the end returns the
bytes that exist. `write` starts at the offset (or at the file size with
`O_APPEND`) and advances it by the count. The VFS stores at most 4096 bytes per
file, so a write that does not fit is short, and a write with no room left is
`ENOSPC`.

Reading a write-only descriptor or writing a read-only one is `EBADF`.

Descriptor 0, 1 and 2 are the serial console. Writing to 1 or 2 prints on the
serial line. Reading from 0 returns the bytes that are buffered; with nothing
buffered it returns 0 instead of blocking, and userland must yield and retry.

## `lseek`

`whence` is 0 (`SEEK_SET`), 1 (`SEEK_CUR`) or 2 (`SEEK_END`). Seeking past the
end of file is allowed and a later write fills the gap with zeros. A negative
result is `EINVAL`; a console descriptor is `ESPIPE`.

## `stat` and `fstat`

Both fill this 32-byte, `repr(C)` structure:

```c
struct stat {
    u64 ino;    /* inode number in the live VFS table, 0 for the console */
    u64 size;   /* bytes */
    u32 mode;   /* permission bits, for example 0644 */
    u32 uid;    /* owner */
    u32 gid;    /* group */
    u32 kind;   /* 0 regular file, 1 directory, 2 console */
};
```

`stat` resolves the path with the process credentials and returns `ENOENT` for a
missing path; `fstat` uses the open description, so it still works after the path
was renamed, and reports `ENOENT` once the file is unlinked.

## Errors

| name | value |
|------|-------|
| `ENOENT` | -2 |
| `EBADF` | -9 |
| `EACCES` | -13 |
| `EFAULT` | -14 |
| `EISDIR` | -21 |
| `EINVAL` | -22 |
| `EMFILE` | -24 |
| `ENOSPC` | -28 |
| `ESPIPE` | -29 |

`user/runtime.h` defines the numbers and inline wrappers; `user/syscall_test.c`
is the ring-3 test for this interface.
