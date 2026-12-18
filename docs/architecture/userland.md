# Userland

> **Ring-3 userland note.** Each process has a private PML4: the kernel low half
> is cloned supervisor-only, the user window (`0x80_0000_0000`..`0x80_4000_0000`)
> is mapped on demand with U/S=1 and NX on data and stack pages, and
> `destroy_user_root` frees the user frames on exit. Entry is `syscall`/`sysret`
> with a full register frame and a per-thread kernel stack; ring-3 faults kill
> only the faulting process. The shell command `run <name>` loads a static ELF64
> image from the boot volume (FAT32 ESP, 8.3 name), then the built-in image
> table, then the VFS; it waits for the child and always prints its exit status.
> The boot-volume files `R3HELLO.ELF` (write syscall, exit 42), `R3FAULT.ELF`
> (unmapped write, `#PF`) and `R3PRIV.ELF` (`cli` from ring 3, `#GP`) are copied
> into `build/esp` by `scripts/build.sh` and into the ESP image by
> `scripts/make-image.sh`; they are not embedded in the kernel.
> `kernel/src/ring3.rs` holds the pure page-table flag, kernel-PDPT clone and
> user-range rules used by `paging.rs`; `tests/ring3_userland.rs` checks them on
> the host and `scripts/ring3-proof.sh` proves the exit status, fault kill and
> shell recovery in QEMU (screenshot `docs/images/latest/ring3-proof.png`).
>
> The current native userland also has VFS file and directory calls (`open`,
> `close`, `stat`, `readdir`, `brk`), pipes, signals, IPC, PTY and a partial
> Linux x86-64 ABI layer (`linux-run`); see [Ring 3](../RING3.md), [System
> calls](syscalls.md) and [Processes](../PROCESSES.md).
>
> The line-by-line notes below read from commit `e091c09` and cover the older
> embedded-image userland; they are kept as history.

User programs are freestanding ELF64 executables. They are compiled separately
from the kernel, embedded in the kernel image as byte arrays, or loaded from the
boot volume and the VFS. There is no libc and no dynamic linker on `main`.

## What an image is

| Property | Value | Where |
| --- | --- | --- |
| Format | ELF64 `ET_EXEC`, `EM_X86_64`, `PT_LOAD` only | `kernel/src/elf.rs:13`, `kernel/src/elf.rs:14`, `kernel/src/elf.rs:103` |
| Link address | `0x0000_0080_0000_0000` (512 GiB), written `0x8000000000` | `user/user.ld:7` |
| Entry symbol | `_start` | `user/user.ld:1` |
| C flags | `-ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -mno-red-zone -mcmodel=large -Werror` | `scripts/build-user.sh:16` |
| C++ flags | C++17, `-fno-exceptions -fno-rtti -fno-threadsafe-statics -mcmodel=large` | `scripts/build-user.sh:22` |
| Rust flags | `-C panic=abort -C relocation-model=static -C code-model=large` | `scripts/build-user.sh:51` |
| Link flags | `-nostdlib -static -no-pie -Wl,-T,user/user.ld -Wl,-e,_start` | `scripts/build-user.sh:24` |
| Output | `build/user/<name>.elf` | `scripts/build-user.sh:7` |

The large code model is not a style choice: an image sits at 512 GiB, and an
absolute address that high needs a 64-bit immediate rather than a 32-bit
displacement (`scripts/build-user.sh:11`). One change to the link address
without the other breaks every image.

The first `PT_LOAD` must be readable and executable, never writable and
executable: `elf::validate` rejects a segment with `PF_W|PF_X`
(`kernel/src/elf.rs:169`) and rejects a segment with no permission bits
(`kernel/src/elf.rs:172`). The entry point must fall inside an executable
segment (`kernel/src/elf.rs:187`).

## Kernel side

`scripts/build-user.sh` runs before the kernel build, because the kernel embeds
the results with `include_bytes!`:

| Symbol | File | Line |
| --- | --- | --- |
| `HELLO` | `build/user/hello.elf` | `kernel/src/elf.rs:21` |
| `HELLO_CPP` | `build/user/hello_cpp.elf` | `kernel/src/elf.rs:22` |
| `HELLO_RUST` | `build/user/hello_rust.elf` | `kernel/src/elf.rs:23` |
| `PYTHON` | `build/user/python.elf` | `kernel/src/elf.rs:24` |
| `USH` | `build/user/ush.elf` | `kernel/src/elf.rs:31` |
| `INIT` | `build/user/init.elf` | `kernel/src/elf.rs:32` |
| `SERVICE` | `build/user/service.elf` | `kernel/src/elf.rs:33` |
| `BAD`, `BAD_MAGIC`, `BAD_WX` | malformed test images | `kernel/src/elf.rs:48`-`50` |

The name a user types at the shell is mapped to one of these arrays in
`kernel/src/user.rs:16`. That match is the whole command table: an unknown name
returns `None` and `user run <name>` prints a rejection line
(`kernel/src/user.rs:334`).

Three images exist only to test the loader and are never started:
`bad.elf` (truncated program headers), `badmagic.elf` (wrong magic byte) and
`badwx.elf` (writable and executable first segment), built at
`scripts/build-user.sh:59` to `scripts/build-user.sh:65` and exercised by
`user badelf` through `user::run_bad_elf` (`kernel/src/user.rs:377`).

## Runtime contract

`user/runtime.c` holds the entire runtime:

| Function | Contract | Line |
| --- | --- | --- |
| `_start` | assembly; reads `argc` at `(%rsp)`, `argv` at `8(%rsp)`, `envp` at `16(%rsp)`, aligns `RSP`, calls `main`, then `syscall 2` with the return value in `EDI` | `user/runtime.c:66`-`78` |
| `puts` | one `write(1, text, strlen(text))` | `user/runtime.c:13` |
| `put_u64` | decimal digits, one `write` per digit | `user/runtime.c:32`, `user/runtime.c:49` |
| `memcpy`, `memset` | byte loops, no `rep movsb` | `user/runtime.c:15` |

The kernel writes the three bootstrap words at the top of the user stack before
it enters ring 3: `argc`, `argv`, `envp` (`kernel/src/user.rs:90`,
`kernel/src/user.rs:146`). A C prologue would move `RSP` before those words are
read, which is why `_start` is assembly (`user/runtime.c:64`).

System calls use the `syscall` instruction. The wrappers are inline asm in
`user/runtime.h`: number in `RAX`, arguments in `RDI`, `RSI`, `RDX`, `R10`, `R8`,
`R9` (`user/runtime.h:24`-`73`). `user/runtime.h:111` selects the two-argument
`main(int argc, char **argv, char **envp)` declaration when `ANGEL_MAIN_ARGS` is
defined; only `service.c` and `args.c` define it
(`scripts/build-user.sh:38`, `user/args.c:1`).

## Address space

| Region | Address | Where |
| --- | --- | --- |
| Image | linked at `0x0000_0080_0000_0000` | `user/user.ld:7` |
| Stack top | `0x0000_0080_1000_0000` | `kernel/src/user.rs:12` |
| Mapped stack | 15 pages below the guard page | `kernel/src/user.rs:13` |
| Guard page | `0x0000_0080_0FFF_0000`, first page below the mapped stack | `kernel/src/user.rs:77` |

`user/fault.c:5` still writes `0x4fff0000`, the guard page of the old 1 GiB
window. That address is below `USER_BASE` now, so the image dies on an unmapped
address outside the window rather than on the stack guard; the check still
passes, but it no longer tests what its comment says.
`user/stackoverflow.c` recurses with 256-byte frames until the same guard page
stops it. Every process gets a private PML4 (`kernel/src/user.rs:6`).

Argument limits are fixed: at most 8 arguments, at most 8 environment strings,
128 bytes each (`kernel/src/user.rs:48`, `kernel/src/user.rs:49`). The strings
and the two pointer arrays go at the bottom of the stack, and the builder fails
if they would come within 1 KiB of the bootstrap words
(`kernel/src/user.rs:142`).

## The program set

| Source | Purpose | Evidence |
| --- | --- | --- |
| `user/hello.c` | smallest ring-3 program: one `write`, exit 0 | `user/hello.c:4` |
| `user/hello_cpp.cpp` | C++17 with no libstdc++ | `user/hello_cpp.cpp:3` |
| `user/hello_rust.rs` | `no_std` Rust, own `_start`, raw `syscall` | `user/hello_rust.rs:30` |
| `user/info.c` | prints pid and `ring=3` | `user/info.c:5` |
| `user/id.c` | prints uid and gid from `getuid`/`getgid` | `user/id.c:6` |
| `user/ring.c` | reads `CS` and fails unless `CPL==3` | `user/ring.c:5` |
| `user/memtest.c` | `mmap` one page, write both ends, `munmap` | `user/memtest.c:4` |
| `user/syscall_test.c` | bad syscall number, unmapped pointer, `W+X mmap`, double `close` must all fail | `user/syscall_test.c:13`-`34` |
| `user/spawn_test.c` | `spawn("hello")`, `wait`, check status 0 | `user/spawn_test.c:4` |
| `user/multi.c` | two children with different pids, both reaped | `user/multi.c:4` |
| `user/isolation.c` | parent page keeps its value after the child writes its own | `user/isolation.c:4` |
| `user/exitcode.c` | returns 7 | `user/exitcode.c:4` |
| `user/exitstatus.c` | checks that `wait` returns that 7 | `user/exitstatus.c:9` |
| `user/args.c` | checks `argc`, `argv[]` and `envp[]` exactly | `user/args.c:15` |
| `user/argspawn.c` | passes argv and envp through `spawn_args` | `user/argspawn.c:11` |
| `user/sleepyield.c` | ten yields, then a 2 s sleep | `user/sleepyield.c:5` |
| `user/sysbench.c` | 100000 `getpid` calls, prints cycles per call from `rdtsc` | `user/sysbench.c:11` |
| `user/ps.c` | reads `SYS_PROC_LIST` into 16 records | `user/ps.c:32` |
| `user/fault.c` | write to `0x4fff0000` below the window, must be killed | `user/fault.c:5` |
| `user/kernelaccess.c` | reads `0x100000`, must be killed | `user/kernelaccess.c:4` |
| `user/codewrite.c` | writes to `0x4000_0180` below the window, must be killed | `user/codewrite.c:4` |
| `user/stackoverflow.c` | unbounded recursion, must be killed at the guard page | `user/stackoverflow.c:13` |

`user test` runs 15 of these and prints one `PASS`/`FAIL` line each
(`kernel/src/shell.rs:708`-`722`). `user security` runs the four destructive
images and passes only when each wait returns `-1`, which means the process was
killed and the shell survived (`kernel/src/user.rs:350`, `kernel/src/user.rs:360`).

A ring-3 fault is reported and ends only the faulting process: the exception
handler calls `user::handle_user_fault`, which prints vector, error, `RIP`, `CR2`
and pid, then exits with status `-1` (`kernel/src/user.rs:400`,
`kernel/src/user.rs:410`).

## ush

`user/ush.c` is the ring-3 shell. It is 54 lines and links only against
`user/runtime.c`.

| Part | Implementation | Line |
| --- | --- | --- |
| Line buffer | `char line[64]` | `user/ush.c:15` |
| Prompt | `ush> ` | `user/ush.c:18` |
| Input | `read(0, &ch, 1)` in a loop, `yield` when the call returns 0 | `user/ush.c:20`-`26` |
| Commands | `hello`, `info`, `memtest`, `exit` | `user/ush.c:33`, `38`, `43`, `48` |
| Execution | `spawn(name)`, then `wait(pid)` | `user/ush.c:34`-`36` |
| Unknown input | prints `ush: unknown command` | `user/ush.c:51` |

There are four commands. No arguments, no pipes, no redirection, no environment,
no file access: the syscall set it links has no open, no read of a file and no
directory call.

## Python subset

`user/python.c` is a line-oriented interpreter, not CPython. Its input is a
script compiled into the binary (`user/python.c:50`); it reads no file and takes
no argument.

| Limit | Value | Line |
| --- | --- | --- |
| Lines | 64 | `user/python.c:12` |
| Characters per line | 160 | `user/python.c:13` |
| Variables | 16 | `user/python.c:14` |
| Name length | 20 | `user/python.c:15` |
| String length | 96 | `user/python.c:16` |
| `while` iterations | 10000, then error | `user/python.c:724` |
| `range()` span | 100000, then error | `user/python.c:663` |

Supported: integers, single- and double-quoted strings, `+ - * / // %`,
comparisons, `and`, `or`, `not`, `if`/`else`, `while`, `for ... in range()`,
`print`, assignment, `pass`. There are no lists, dictionaries, floats,
functions, classes, imports or file I/O. The binary is its own test: the built-in
script sums 1 to 5 and must end with `total == 15` (`user/python.c:817`).

## init and service

`user/init.c` reads `/etc/init.conf` (`name`, `path`, `args`, `restart`,
`after`), starts services in `after` order and falls back to the three-attempt
`service` demo when the file is missing or broken. It logs start, exit,
restarts and a status line, restarts with 100-1600 ms backoff, publishes state
for `init status`, and stops services in reverse order on `shutdown now`.
The pure parser, order and backoff code is `user/initlib.c` (host test
`tests/init.c`); `user/service.c` is the test service.

## Corrections to older pages

`README.md` and the "what works" list say a ring-3 fault ends the session. In
this tree the fault kills only the faulting process and the shell continues
(`kernel/src/user.rs:400`, `kernel/src/user.rs:410`).
`docs/wiki/Architecture.md` says `ush` has four commands; that is correct
(`user/ush.c:33`-`50`), but it also links `docs/LANGUAGES.md`, which does not
exist in this tree.

## Limits

- No file or directory system calls. User space cannot open, read or list a
  file; only the kernel shell touches the VFS.
- Only descriptors 0, 1 and 2 exist, and they are not redirected.
- No dynamic loading and no shared libraries. Every image is embedded in the
  kernel binary, so the kernel and the images are built together.
- At most 8 arguments and 8 environment strings, 128 bytes each
  (`kernel/src/user.rs:48`).
- `put_u64` emits one syscall per digit (`user/runtime.c:49`), so formatted
  output costs a transition per character.
- `ush` reads one byte per syscall and busy-yields on an empty queue
  (`user/ush.c:22`).
- No per-process accounting beyond pid, parent, state, uid, gid and a 16-byte
  name (`user/ps.c:1`-`10`).

## See also

- [Boot](boot.md)
- [Memory](memory.md)
- [Scheduler](scheduler.md)
- [SMP](smp.md)
- [Interrupts](interrupts.md)
- [Storage](storage.md)
- [AngelFS](angelfs.md)
- [VFS](vfs.md)
- [Syscalls](syscalls.md)
- [Process](process.md)
- [Net](net.md)
- [Graphics](graphics.md)
- [Security](security.md)
- [Documentation index](../README.md)
- [Decision records](../adr/README.md)
- [Hardware support matrix](../hardware/support-matrix.md)
- [Build guide](../guides/build.md)
- [Boot guide](../guides/boot.md)
- [Test guide](../guides/test.md)
- [Performance baseline](../performance/baseline.md)
- [Visual direction](../design/visual-direction.md)
