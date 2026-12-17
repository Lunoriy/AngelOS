# Ring 3 userland

The native Ring-3 ABI runs static ELF64 images on the boot volume (FAT32 ESP,
8.3 names), in the built-in image table or in the VFS. `run <name> [args...]`
waits for the child and prints its exit status. Faults kill only the child and
the shell continues.

## System calls

Numbers are in `kernel/src/syscall/dispatch.rs`; arguments are in `RDI`, `RSI`,
`RDX`, `R10` and errors are negative errno values unless noted. Every pointer
is checked against the user window and the process page tables.

| Call | Number | Arguments | Returns |
| --- | --- | --- | --- |
| `write` | 0 | fd, buffer, length | bytes written or negative errno |
| `read` | 1 | fd, buffer, length | bytes read, 0 at EOF or negative errno |
| `exit` | 2 | status | never returns |
| `close` | 10 | fd | 0 or `-EBADF` |
| `open` | 31 | path, flags, mode | fd or negative errno |
| `brk` | 34 | new break (0 queries) | new break on success, old break on failure |
| `readdir` | 35 | fd, name buffer, capacity | name length, 0 at end or negative errno |

Native descriptors share the 16-slot per-process table with stdio and pipes.
`open` uses `ANGEL_O_RDONLY` (0), `ANGEL_O_WRONLY` (1), `ANGEL_O_RDWR` (2),
`ANGEL_O_CREAT` (0100), `ANGEL_O_TRUNC` (01000), `ANGEL_O_APPEND` (02000) and
`ANGEL_O_DIRECTORY` (0200000). VFS owner, group and mode checks apply to open,
read, write, create, truncate and directory listing; each directory descriptor
holds the sorted listing snapshot captured at open time. `readdir` writes one
NUL-terminated name per call.

`SYS_STAT` (4) remains path based and encodes the 144-byte `struct stat`,
including directory entries. Bad user pointers return `-EFAULT` instead of
dereferencing.

`brk` grows the 8 MiB native heap window lazily: it moves the program break and
zero pages are mapped only when ring 3 touches them (`process::linux_page_fault`
-> `process::native_page_fault`). Reads and writes to lazy pages fault them in;
executing a heap page is refused. Directory listings and the complete syscall
details are in `scripts/ring3-proof.sh`.

## argv layout

`run name arg1 arg2` builds `argv[0] = name` plus the remaining words. The
loader places the strings and the NULL-terminated `argv`/`envp` pointer arrays
at the bottom of the mapped stack and writes `argc`, `argv`, `envp` at
`STACK_TOP - 32`. The pure layout helper and pointer range checks live in
`kernel/src/ring3.rs` (`layout_native_stack`, `user_copy_range_ok`) and are
host-tested by `tests/ring3_userland.rs`. Empty argv and envp work: the two
arrays still hold their NULL terminator and the bootstrap `argv`/`envp` word is
zero.

## Boot-volume programs

| File | Source | Purpose |
| --- | --- | --- |
| `R3HELLO.ELF` | `user/r3hello.c` | write syscall, exits 42 |
| `R3FAULT.ELF` | `user/r3fault.c` | unmapped write killed by `#PF` |
| `R3PRIV.ELF` | `user/r3priv.c` | `cli` from ring 3 killed by `#GP` |
| `R3CAT.ELF` | `user/r3cat.c` | prints argv, reads/copies a VFS file, lists a directory, checks bad pointers |
| `R3HEAP.ELF` | `user/r3heap.c` | grows the lazy brk heap and touches eight pages |

`scripts/build-user.sh` builds them, `scripts/build.sh` copies them to
`build/esp`, and `scripts/make-image.sh` packages them into the GPT ESP.
`scripts/ring3-proof.sh` boots the image in QEMU and verifies argv arrival,
file contents, a copied file, `readdir` output, lazy heap pages, rejected bad
syscall pointers, fault isolation and shell recovery. The stripped serial log
is saved at `docs/images/ring3-proof-serial.log` and the screenshot at
`docs/images/latest/ring3-proof.png`.

Limits: no spawn/exec/fork from native Ring 3, no `dup` of native file
descriptors, and no working-directory change. Files are capped by the VFS at
256 KiB and paths at 255 bytes.
