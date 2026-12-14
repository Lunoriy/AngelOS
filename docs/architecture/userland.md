# Userland

Read from commit `e091c09`. Line numbers refer to that tree.

User programs are freestanding ELF64 executables. They are compiled separately
from the kernel, embedded in the kernel image as byte arrays, and started by the
kernel loader. There is no libc, no dynamic linker and no filesystem for them.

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
no file access: the syscall set it links has no directory call and it never
opens a file.

## The shell file commands

The kernel shell owns the file commands. They are not private helpers: each one
runs through `libs/angel-shell`, the same engine the host tests exercise.

| Command | Behaviour | Descriptor use |
| --- | --- | --- |
| `ls [-l] [path]` | names, one per line; `-l` adds owner, mode, type and size | writes descriptor 1 |
| `cat [path...]` | copies the files, or descriptor 0 when no path is given | reads 0 or an opened file, writes 1 |
| `cp <source> <destination>` | copies every byte | `open`, then `read` and `write` |
| `mv <source> <destination>` | copy, then unlink; not atomic | `ShellFs::rename` |
| `rm <path>` | removes a file | `ShellFs::unlink` |
| `mkdir <path>` | creates a directory | `ShellFs::mkdir` |
| `rmdir <path>` | removes an empty directory | `ShellFs::rmdir` |
| `write <path> [text...]` | create or overwrite | `open` with `O_CREAT` and `O_TRUNC` |
| `echo [text...]` | writes its arguments and a newline | descriptor 1 |

File content goes through the descriptor layer: the engine calls
`angel_fd::open`, `read` and `write`, backed by `kernel/src/process/fd.rs`, so
the permissions, offsets and errno values are the ones a ring-3 process gets.
Directory calls have no descriptor form and use the functions the shell adapter
provides (`kernel/src/shell_files.rs`).

### Redirection

`>`, `>>`, `<` and `2>` replace descriptors 1, 1 in append mode, 0 and 2 for one
command. The engine opens the target, binds the slot and releases it when the
command returns. The command never learns that its output is a file, which is
why `ls /tmp > /tmp/names` needs no second code path.

A redirection that cannot open its target is a normal error and the command
does not run. `2>` receives the reason text of a failing command.

The kernel shell is not a process, so it builds this small table per command
line and drops it afterwards. Nothing is inherited and nothing leaks.

### Pipes

`left | right` binds descriptor 1 of the left stage to a pipe and descriptor 0
of the right stage to the same pipe. The stages are command contexts inside one
process, so they run one after the other:

- the buffer holds 64 bytes (`PIPE_CAPACITY` in `libs/angel-shell`);
- bytes past the cap stay in the buffer and are counted as spill, because a
  writer that blocked would deadlock against its own reader;
- the reader sees end of file after the writer closed and the buffer drained;
- at most four stages; there is no quoting and no globbing.

The pipe is not a kernel object and a ring-3 process cannot create one. It
joins two stages of the shell, not two processes.

### Dup2

`dup2(fd, target)` (syscall 19) replaces one exact descriptor slot instead of
taking the lowest free one, which is what redirection needs. The table shares
the open file description, so the new slot keeps the offset. `dup2` is part of
the table in `libs/angel-fd` and has a host test.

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

`user/init.c` supervises one service and is the only program that uses
`spawn_args` with an attempt number.

| Step | Behaviour | Line |
| --- | --- | --- |
| Start delay | sleeps 1500 ms so the shell prompt is printed first | `user/init.c:24` |
| Loop | three attempts | `user/init.c:29` |
| Spawn | `spawn_args("service", argv, 2, 0, 0)` | `user/init.c:32` |
| Wait | sleeps 200 ms before attempt 1, 2000 ms before attempt 2, then `wait` | `user/init.c:46` |
| Attempt 3 | no wait: the third child is meant to stay alive | `user/init.c:40` |

`user/service.c` returns 1 on attempt 1, prints three heartbeats and returns 0 on
attempt 2, and loops forever on attempt 3 (`user/service.c:21`, `user/service.c:26`,
`user/service.c:35`). The supervisor does not fork: all three are independent
processes created by the kernel on request.

## Corrections to older pages

`README.md` and the "what works" list say a ring-3 fault ends the session. In
this tree the fault kills only the faulting process and the shell continues
(`kernel/src/user.rs:400`, `kernel/src/user.rs:410`).
`docs/wiki/Architecture.md` says `ush` has four commands; that is correct
(`user/ush.c:33`-`50`), but it also links `docs/LANGUAGES.md`, which does not
exist in this tree.

## Limits

- Ring 3 can `open`, `read`, `write`, `lseek`, `stat`, `fstat` and `dup2` a
  file descriptor, but there is no directory syscall: user space cannot list a
  directory, create, rename or unlink a name. Only the kernel shell does that.
- The kernel shell rebinds its own descriptors 0, 1 and 2 for one command. It
  has no process table of its own and keeps no descriptor between lines.
- `mv` is a copy followed by an unlink. A failure between the two leaves both
  names behind; AngelFS has no rename record yet.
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
- [Shell guide](../guides/shell.md)
- [Performance baseline](../performance/baseline.md)
- [Visual direction](../design/visual-direction.md)
